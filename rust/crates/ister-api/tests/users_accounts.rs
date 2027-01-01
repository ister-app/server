mod common;
mod playback_fixtures;

use common::{admin, api, principal, user};
use ister_web::Role;
use playback_fixtures::Seed;
use serde_json::{Value, json};
use uuid::Uuid;

#[tokio::test]
async fn the_caller_is_who_the_login_says() {
    let Some(api) = api().await else { return };
    assert_eq!(api.refusal("{ me { id } }", None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal("{ me { id } }", Some(&principal("node", &[Role::Node]))).await, "FORBIDDEN");
    let me = user("me");
    let first = api.data("{ me { id name email isAdmin } }", Some(&me)).await["me"].clone();
    assert_eq!(first["id"], api.user_id(&me).await.to_string());
    assert_eq!(first["name"], "Name of me");
    assert_eq!(first["email"], "me@example.test");
    assert_eq!(first["isAdmin"], false);
    assert_eq!(api.data("{ me { isAdmin } }", Some(&admin("boss"))).await["me"]["isAdmin"], true);
    // The role of this login counts, not what an earlier login left in the row.
    assert_eq!(api.data("{ me { id isAdmin } }", Some(&admin("me"))).await["me"], json!({"id": first["id"], "isAdmin": true}));
    assert_eq!(api.data("{ me { isAdmin } }", Some(&me)).await["me"]["isAdmin"], false);
    api.db.close().await;
}

#[tokio::test]
async fn playback_settings_go_with_the_account() {
    let Some(api) = api().await else { return };
    let (me, other) = (user("me"), user("other"));
    let fields = "preferredAudioLanguages preferredSubtitleLanguages directPlay transcode maxVideoHeight autoSkipIntro hideSubtitlesMatchingAudio";
    let read = format!("{{ userSettings {{ {fields} }} }}");
    assert_eq!(api.refusal(&read, None).await, "UNAUTHORIZED");
    // Nothing saved: the server's languages, and everything a client can do allowed.
    let defaults = api.data(&read, Some(&me)).await["userSettings"].clone();
    assert_eq!(defaults["preferredAudioLanguages"], json!(["en", "nl"]));
    assert_eq!(defaults["preferredSubtitleLanguages"], json!(["en", "nl"]));
    assert_eq!(defaults["maxVideoHeight"], Value::Null);
    let update = |input: &str| format!("mutation {{ updateUserSettings(input: {{{input}}}) {{ {fields} }} }}");
    let first = update("preferredAudioLanguages: [\"nl\", \"ja\"], preferredSubtitleLanguages: [], directPlay: false, transcode: true, maxVideoHeight: 720, autoSkipIntro: true, hideSubtitlesMatchingAudio: true");
    assert_eq!(api.refusal(&first, None).await, "UNAUTHORIZED");
    let saved = api.data(&first, Some(&me)).await["updateUserSettings"].clone();
    assert_eq!(
        saved,
        json!({"preferredAudioLanguages": ["nl", "ja"], "preferredSubtitleLanguages": [], "directPlay": false, "transcode": true,
               "maxVideoHeight": 720, "autoSkipIntro": true, "hideSubtitlesMatchingAudio": true})
    );
    assert_eq!(api.data(&read, Some(&me)).await["userSettings"], saved);
    // A second save replaces the first; what the input leaves out is off.
    let again = api
        .data(&update("preferredAudioLanguages: [\"en\"], preferredSubtitleLanguages: [\"en\"], directPlay: true, transcode: false"), Some(&me))
        .await["updateUserSettings"]
        .clone();
    assert_eq!(
        again,
        json!({"preferredAudioLanguages": ["en"], "preferredSubtitleLanguages": ["en"], "directPlay": true, "transcode": false,
               "maxVideoHeight": null, "autoSkipIntro": false, "hideSubtitlesMatchingAudio": false})
    );
    assert_eq!(Seed::of(&api).count("select count(*) from user_settings").await, 1);
    assert_eq!(api.data(&read, Some(&other)).await["userSettings"], defaults);
    api.db.close().await;
}

#[tokio::test]
async fn an_admin_decides_who_sees_which_library() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let (boss, me) = (admin("boss"), user("me"));
    let my_id = api.user_id(&me).await;
    api.user_id(&boss).await;
    let first = seed.library("MOVIE", false).await;
    let second = seed.library("MUSIC", false).await;
    let users = "{ users { id name email isAdmin grantedLibraries { id } } }";
    let grant = |user: Uuid, library: Uuid, granted: bool| {
        format!("mutation {{ setUserLibraryAccess(userId: \"{user}\", libraryId: \"{library}\", granted: {granted}) }}")
    };
    let visible = |library: Uuid, visible: bool| format!("mutation {{ setLibraryVisibleToAll(libraryId: \"{library}\", visibleToAll: {visible}) }}");
    for query in [users.to_string(), grant(my_id, first, true), visible(first, true)] {
        assert_eq!(api.refusal(&query, None).await, "UNAUTHORIZED");
        assert_eq!(api.refusal(&query, Some(&me)).await, "FORBIDDEN");
    }
    let listed = api.data(users, Some(&boss)).await["users"].clone();
    let row = |listed: &Value, id: Uuid| listed.as_array().unwrap().iter().find(|user| user["id"] == id.to_string()).unwrap().clone();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(
        row(&listed, my_id),
        json!({"id": my_id.to_string(), "name": "Name of me", "email": "me@example.test", "isAdmin": false, "grantedLibraries": []})
    );
    assert!(listed.as_array().unwrap().iter().any(|user| user["isAdmin"] == true));

    let mine = "{ libraries { id } }";
    assert_eq!(api.data(mine, Some(&me)).await["libraries"], json!([]));
    // Granted by name, twice over is once, in the order of granting.
    assert_eq!(api.data(&grant(my_id, second, true), Some(&boss)).await["setUserLibraryAccess"], true);
    assert_eq!(api.data(&grant(my_id, second, true), Some(&boss)).await["setUserLibraryAccess"], true);
    assert_eq!(api.data(&grant(my_id, first, true), Some(&boss)).await["setUserLibraryAccess"], true);
    assert_eq!(seed.count("select count(*) from user_library_access").await, 2);
    assert_eq!(
        row(&api.data(users, Some(&boss)).await["users"], my_id)["grantedLibraries"],
        json!([{"id": second.to_string()}, {"id": first.to_string()}])
    );
    // It applies at once.
    assert_eq!(api.data(mine, Some(&me)).await["libraries"].as_array().unwrap().len(), 2);
    assert_eq!(api.data(&grant(my_id, second, false), Some(&boss)).await["setUserLibraryAccess"], true);
    assert_eq!(api.data(&grant(my_id, second, false), Some(&boss)).await["setUserLibraryAccess"], true);
    assert_eq!(api.data(mine, Some(&me)).await["libraries"], json!([{"id": first.to_string()}]));
    // Open to everybody, and closed again.
    assert_eq!(api.data(&visible(second, true), Some(&boss)).await["setLibraryVisibleToAll"], true);
    assert_eq!(api.data(&visible(second, true), Some(&boss)).await["setLibraryVisibleToAll"], true);
    assert_eq!(api.data(mine, Some(&me)).await["libraries"].as_array().unwrap().len(), 2);
    assert_eq!(api.data(&visible(second, false), Some(&boss)).await["setLibraryVisibleToAll"], true);
    assert_eq!(api.data(mine, Some(&me)).await["libraries"], json!([{"id": first.to_string()}]));
    // A user who never signed in and a library that is not there are not found.
    assert_eq!(api.refusal(&grant(Uuid::new_v4(), first, true), Some(&boss)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&grant(my_id, Uuid::new_v4(), true), Some(&boss)).await, "NOT_FOUND");
    assert_eq!(api.refusal(&visible(Uuid::new_v4(), true), Some(&boss)).await, "NOT_FOUND");
    api.db.close().await;
}

#[tokio::test]
async fn a_filter_is_saved_under_a_name() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let closed = seed.library("MUSIC", false).await;
    let (me, other) = (user("me"), user("other"));
    let fields = "id name kind libraryId sorting sortingOrder filter { match limit conditions { field operator value } groups { match } }";
    let input = |name: &str, kind: &str, library: Option<Uuid>, filter: &str, rest: &str| {
        let library = library.map(|library| format!(", libraryId: \"{library}\"")).unwrap_or_default();
        format!("input: {{name: \"{name}\", kind: {kind}{library}, filter: {filter}{rest}}}")
    };
    let nineties = "{match: ALL, limit: 10, conditions: [{field: RELEASE_YEAR, operator: GREATER_THAN, value: \"1989\"}]}";
    let create = |input: &str| format!("mutation {{ createSavedView({input}) {{ {fields} }} }}");
    let first = create(&input("Nineties", "ALBUM", Some(library), nineties, ", sorting: NAME, sortingOrder: DESCENDING"));
    assert_eq!(api.refusal(&first, None).await, "UNAUTHORIZED");
    let saved = api.data(&first, Some(&me)).await["createSavedView"].clone();
    let id = saved["id"].as_str().unwrap().to_string();
    assert_eq!(saved["name"], "Nineties");
    assert_eq!(saved["kind"], "ALBUM");
    assert_eq!(saved["libraryId"], library.to_string());
    assert_eq!(saved["sorting"], "NAME");
    assert_eq!(saved["sortingOrder"], "DESCENDING");
    assert_eq!(
        saved["filter"],
        json!({"match": "ALL", "limit": 10, "groups": [],
               "conditions": [{"field": "RELEASE_YEAR", "operator": "GREATER_THAN", "value": "1989"}]})
    );
    // One across every library, of another kind.
    let everywhere = api
        .data(&create(&input("All titled", "TRACK", None, "{match: ANY, conditions: [{field: TITLE, operator: IS_SET}]}", "")), Some(&me))
        .await["createSavedView"]
        .clone();
    assert_eq!(everywhere["libraryId"], Value::Null);
    assert_eq!(everywhere["sorting"], Value::Null);

    let list = |arguments: &str| format!("{{ savedViews{arguments} {{ name }} }}");
    assert_eq!(api.refusal(&list(""), None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&list(""), Some(&me)).await["savedViews"], json!([{"name": "All titled"}, {"name": "Nineties"}]));
    assert_eq!(api.data(&list("(kind: ALBUM)"), Some(&me)).await["savedViews"], json!([{"name": "Nineties"}]));
    assert_eq!(api.data(&list(&format!("(libraryId: \"{library}\")")), Some(&me)).await["savedViews"], json!([{"name": "Nineties"}]));
    assert_eq!(api.data(&list(&format!("(libraryId: \"{library}\", kind: TRACK)")), Some(&me)).await["savedViews"], json!([]));
    assert_eq!(api.data(&list(""), Some(&other)).await["savedViews"], json!([]));
    let read = api.data(&format!("{{ savedViews(kind: ALBUM) {{ {fields} }} }}"), Some(&me)).await["savedViews"].clone();
    assert_eq!(read[0], saved);

    let update = |id: &str, input: &str| format!("mutation {{ updateSavedView(id: \"{id}\", {input}) {{ {fields} }} }}");
    let renamed = update(&id, &input("Eighties", "ALBUM", Some(library), "{match: ALL, conditions: [{field: RELEASE_YEAR, operator: LESS_THAN, value: \"1990\"}]}", ""));
    assert_eq!(api.refusal(&renamed, None).await, "UNAUTHORIZED");
    let changed = api.data(&renamed, Some(&me)).await["updateSavedView"].clone();
    assert_eq!(changed["id"], id);
    assert_eq!(changed["name"], "Eighties");
    assert_eq!(changed["sorting"], Value::Null);
    assert_eq!(changed["filter"]["conditions"][0]["operator"], "LESS_THAN");
    assert_eq!(changed["filter"]["limit"], Value::Null);
    // Not somebody else's to change or delete.
    let answer = api.run(&renamed, Some(&other)).await;
    assert_eq!(answer["errors"][0]["message"], "Saved view not found");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    let delete = format!("mutation {{ deleteSavedView(id: \"{id}\") }}");
    assert_eq!(api.refusal(&delete, None).await, "UNAUTHORIZED");
    assert_eq!(api.run(&delete, Some(&other)).await["errors"][0]["message"], "Saved view not found");

    // Refused: no name, a library the caller may not see, a filter the kind cannot run.
    let answer = api.run(&create(&input(" ", "ALBUM", None, nineties, "")), Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "A saved view needs a name");
    let answer = api.run(&create(&input("Hidden", "ALBUM", Some(closed), nineties, "")), Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Library not found");
    let answer = api
        .run(&create(&input("Wrong", "ALBUM", None, "{match: ALL, conditions: [{field: BIRTH_YEAR, operator: EQUALS, value: \"1950\"}]}", "")), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST", "{answer}");
    assert_eq!(seed.count("select count(*) from saved_view_entity").await, 2);

    assert_eq!(api.data(&delete, Some(&me)).await["deleteSavedView"], true);
    assert_eq!(api.run(&delete, Some(&me)).await["errors"][0]["message"], "Saved view not found");
    assert_eq!(api.data(&list(""), Some(&me)).await["savedViews"], json!([{"name": "All titled"}]));
    api.db.close().await;
}

#[tokio::test]
async fn a_stream_token_is_made_for_the_caller() {
    let Some(api) = api().await else { return };
    let me = user("me");
    let create = "mutation { createStreamToken { id token expiresAt } }";
    assert_eq!(api.refusal(create, None).await, "UNAUTHORIZED");
    let first = api.data(create, Some(&me)).await["createStreamToken"].clone();
    let second = api.data(create, Some(&me)).await["createStreamToken"].clone();
    assert_ne!(first["token"], second["token"]);
    assert!(first["expiresAt"].as_str().unwrap().ends_with('Z'));
    let owner: Uuid = sqlx::query_scalar("select user_entity_id from stream_token_entity where id = $1 and token::text = $2 and expires_at > now()")
        .bind(Uuid::parse_str(first["id"].as_str().unwrap()).unwrap())
        .bind(first["token"].as_str().unwrap())
        .fetch_one(&api.db.pool)
        .await
        .unwrap();
    assert_eq!(owner, api.user_id(&me).await);
    api.db.close().await;
}
