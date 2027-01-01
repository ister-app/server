mod common;
mod playback_fixtures;

use common::{api, user};
use playback_fixtures::Seed;
use serde_json::{Value, json};
use uuid::Uuid;

const PLAYLIST: &str = "id name type libraryId libraryType itemCount filterKind sorting sortingOrder
    filter { match limit conditions { field operator value } groups { match conditions { field } groups { match } } }
    items { id position type track { id number } movie { id } episode { id } book { id } podcastEpisode { id } }";

fn track_numbers(playlist: &Value) -> Vec<i64> {
    playlist["items"].as_array().unwrap().iter().map(|item| item["track"]["number"].as_i64().unwrap()).collect()
}

#[tokio::test]
async fn a_manual_playlist_is_put_together_by_hand() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let directory = seed.directory().await;
    let (_, album, tracks) = seed.album(library, "Blue", 3).await;
    let (_, second_album, more) = seed.album(library, "Green", 1).await;
    let blue = seed.image(directory, "album_entity_id", album, "COVER", None).await;
    let green = seed.image(directory, "album_entity_id", second_album, "COVER", None).await;
    let (me, other) = (user("me"), user("other"));

    let create = format!("mutation {{ createPlaylist(input: {{name: \"Mix\", libraryId: \"{library}\", type: MANUAL}}) {{ {PLAYLIST} }} }}");
    assert_eq!(api.refusal(&create, None).await, "UNAUTHORIZED");
    let created = api.data(&create, Some(&me)).await["createPlaylist"].clone();
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["name"], "Mix");
    assert_eq!(created["type"], "MANUAL");
    assert_eq!(created["libraryId"], library.to_string());
    assert_eq!(created["libraryType"], "MUSIC");
    assert_eq!(created["itemCount"], 0);
    assert_eq!(created["filter"], Value::Null);
    assert_eq!(created["filterKind"], Value::Null);
    assert_eq!(created["items"], json!([]));

    let add = |media: Uuid, after: Option<&str>| {
        let after = after.map(|item| format!(", afterPlaylistItemId: \"{item}\"")).unwrap_or_default();
        format!("mutation {{ addPlaylistItem(playlistId: \"{id}\", mediaId: \"{media}\"{after}) {{ {PLAYLIST} }} }}")
    };
    assert_eq!(api.refusal(&add(tracks[0], None), None).await, "UNAUTHORIZED");
    let mut playlist = Value::Null;
    for track in [tracks[0], tracks[1], tracks[2]] {
        playlist = api.data(&add(track, None), Some(&me)).await["addPlaylistItem"].clone();
    }
    assert_eq!(track_numbers(&playlist), [1, 2, 3]);
    assert_eq!(playlist["itemCount"], 3);
    assert_eq!(playlist["items"][0]["type"], "TRACK");
    assert_eq!(playlist["items"][0]["track"]["id"], tracks[0].to_string());
    assert_eq!(playlist["items"][0]["movie"], Value::Null);
    assert_eq!(playlist["items"][0]["episode"], Value::Null);
    assert_eq!(playlist["items"][0]["book"], Value::Null);
    assert_eq!(playlist["items"][0]["podcastEpisode"], Value::Null);
    assert!(playlist["items"][0]["position"].as_f64().unwrap() < playlist["items"][1]["position"].as_f64().unwrap());
    let items: Vec<String> = playlist["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_string()).collect();
    // The other album's track goes in after the first entry.
    let playlist = api.data(&add(more[0], Some(&items[0])), Some(&me)).await["addPlaylistItem"].clone();
    assert_eq!(playlist["items"][1]["track"]["id"], more[0].to_string());

    let moved = api
        .data(&format!("mutation {{ movePlaylistItem(playlistId: \"{id}\", playlistItemId: \"{}\", afterPlaylistItemId: \"{}\") {{ {PLAYLIST} }} }}", items[0], items[2]), Some(&me))
        .await["movePlaylistItem"]
        .clone();
    assert_eq!(moved["items"].as_array().unwrap().last().unwrap()["id"], items[0]);
    let front = api
        .data(&format!("mutation {{ movePlaylistItem(playlistId: \"{id}\", playlistItemId: \"{}\") {{ {PLAYLIST} }} }}", items[0]), Some(&me))
        .await["movePlaylistItem"]
        .clone();
    assert_eq!(front["items"][0]["id"], items[0]);
    let removed = api
        .data(&format!("mutation {{ removePlaylistItem(playlistId: \"{id}\", playlistItemId: \"{}\") {{ {PLAYLIST} }} }}", items[1]), Some(&me))
        .await["removePlaylistItem"]
        .clone();
    assert_eq!(removed["itemCount"], 3);
    assert!(removed["items"].as_array().unwrap().iter().all(|item| item["id"] != items[1].as_str()));

    // Read back: by id, in the list, and under its library; the covers of its first entries.
    let by_id = format!("{{ playlistById(id: \"{id}\") {{ {PLAYLIST} coverImages {{ id }} }} }}");
    let read = api.data(&by_id, Some(&me)).await["playlistById"].clone();
    assert_eq!(read["items"], removed["items"]);
    assert_eq!(read["itemCount"], 3);
    assert_eq!(read["coverImages"], json!([{"id": blue.to_string()}, {"id": green.to_string()}]));
    let listed = api.data(&format!("{{ playlists {{ {PLAYLIST} }} }}"), Some(&me)).await["playlists"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["items"], removed["items"]);
    let narrowed = api.data(&format!("{{ playlists(libraryId: \"{library}\") {{ id }} }}"), Some(&me)).await;
    assert_eq!(narrowed["playlists"], json!([{"id": id}]));
    let elsewhere = api.data(&format!("{{ playlists(libraryId: \"{}\") {{ id }} }}", Uuid::new_v4()), Some(&me)).await;
    assert_eq!(elsewhere["playlists"], json!([]));
    let under = api.data(&format!("{{ libraryById(id: \"{library}\") {{ playlists {{ id name itemCount }} }} }}"), Some(&me)).await;
    assert_eq!(under["libraryById"]["playlists"], json!([{"id": id, "name": "Mix", "itemCount": 3}]));

    // A playlist is its owner's alone.
    assert_eq!(api.data(&by_id, Some(&other)).await["playlistById"], Value::Null);
    assert_eq!(api.data("{ playlists { id } }", Some(&other)).await["playlists"], json!([]));
    let under = api.data(&format!("{{ libraryById(id: \"{library}\") {{ playlists {{ id }} }} }}"), Some(&other)).await;
    assert_eq!(under["libraryById"]["playlists"], json!([]));
    let answer = api.run(&add(tracks[0], None), Some(&other)).await;
    assert_eq!(answer["errors"][0]["message"], "Playlist not found");
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST");
    let answer = api.run(&format!("mutation {{ deletePlaylist(id: \"{id}\") }}"), Some(&other)).await;
    assert_eq!(answer["errors"][0]["message"], "Playlist not found");
    assert_eq!(api.refusal(&by_id, None).await, "UNAUTHORIZED");
    assert_eq!(api.refusal("{ playlists { id } }", None).await, "UNAUTHORIZED");

    // Refusals say why.
    let answer = api.run(&add(Uuid::new_v4(), None), Some(&me)).await;
    assert_eq!(answer["errors"][0]["message"], "Media item not found");
    let answer = api
        .run(&format!("mutation {{ movePlaylistItem(playlistId: \"{id}\", playlistItemId: \"{0}\", afterPlaylistItemId: \"{0}\") {{ id }} }}", items[0]), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "Cannot move an item after itself");
    let answer = api
        .run(&format!("mutation {{ removePlaylistItem(playlistId: \"{id}\", playlistItemId: \"{}\") {{ id }} }}", Uuid::new_v4()), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "Item not in playlist");
    let answer = api
        .run(&format!("mutation {{ createPlaylist(input: {{name: \" \", libraryId: \"{library}\", type: MANUAL}}) {{ id }} }}"), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "A playlist needs a name");

    // Renamed; gone with its entries.
    let renamed = api
        .data(&format!("mutation {{ updatePlaylist(id: \"{id}\", input: {{name: \"Road\", libraryId: \"{library}\", type: MANUAL}}) {{ name itemCount items {{ id }} }} }}"), Some(&me))
        .await["updatePlaylist"]
        .clone();
    assert_eq!((&renamed["name"], &renamed["itemCount"]), (&json!("Road"), &json!(3)));
    assert_eq!(renamed["items"].as_array().unwrap().len(), 3);
    let answer = api
        .run(&format!("mutation {{ updatePlaylist(id: \"{id}\", input: {{name: \"Road\", libraryId: \"{library}\", type: SMART}}) {{ id }} }}"), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "A playlist cannot change type");
    assert_eq!(api.refusal(&format!("mutation {{ deletePlaylist(id: \"{id}\") }}"), None).await, "UNAUTHORIZED");
    assert_eq!(api.data(&format!("mutation {{ deletePlaylist(id: \"{id}\") }}"), Some(&me)).await["deletePlaylist"], true);
    assert_eq!(api.data(&by_id, Some(&me)).await["playlistById"], Value::Null);
    assert_eq!(seed.count("select count(*) from playlist_item_entity").await, 0);
    api.db.close().await;
}

#[tokio::test]
async fn a_smart_playlist_is_a_filter() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let library = seed.library("MUSIC", true).await;
    let (_, _, tracks) = seed.album(library, "Blue", 2).await;
    let me = user("me");
    let input = |filter: &str| {
        format!(
            "mutation {{ createPlaylist(input: {{name: \"Recent\", libraryId: \"{library}\", type: SMART, filterKind: TRACK,
                sorting: NAME, sortingOrder: DESCENDING, filter: {filter}}}) {{ {PLAYLIST} coverImages {{ id }} }} }}"
        )
    };
    let created = api
        .data(&input("{match: ANY, limit: 25, conditions: [{field: RELEASE_YEAR, operator: GREATER_THAN, value: \"1990\"}], groups: [{match: ALL, conditions: [{field: TITLE, operator: IS_SET}]}]}"), Some(&me))
        .await["createPlaylist"]
        .clone();
    assert_eq!(created["type"], "SMART");
    assert_eq!(created["filterKind"], "TRACK");
    assert_eq!(created["sorting"], "NAME");
    assert_eq!(created["sortingOrder"], "DESCENDING");
    // How many a filter yields follows from running it.
    assert_eq!(created["itemCount"], Value::Null);
    assert_eq!(created["items"], json!([]));
    assert_eq!(
        created["filter"],
        json!({"match": "ANY", "limit": 25,
               "conditions": [{"field": "RELEASE_YEAR", "operator": "GREATER_THAN", "value": "1990"}],
               "groups": [{"match": "ALL", "conditions": [{"field": "TITLE"}], "groups": []}]})
    );
    assert_eq!(created["coverImages"], json!([]));
    let id = created["id"].as_str().unwrap();
    let read = api.data(&format!("{{ playlistById(id: \"{id}\") {{ {PLAYLIST} }} }}"), Some(&me)).await["playlistById"].clone();
    assert_eq!(read["filter"], created["filter"]);
    assert_eq!(read["items"], json!([]));

    let answer = api
        .run(&format!("mutation {{ addPlaylistItem(playlistId: \"{id}\", mediaId: \"{}\") {{ id }} }}", tracks[0]), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "A smart playlist's items come from its filter");
    // What the filter engine cannot run for this kind is refused.
    let answer = api.run(&input("{match: ALL, conditions: [{field: BIRTH_YEAR, operator: EQUALS, value: \"1950\"}]}"), Some(&me)).await;
    assert_eq!(answer["errors"][0]["extensions"]["classification"], "BAD_REQUEST", "{answer}");
    let answer = api
        .run(&format!("mutation {{ createPlaylist(input: {{name: \"Recent\", libraryId: \"{library}\", type: SMART}}) {{ id }} }}"), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "A smart playlist needs a filter with filterKind");
    let answer = api
        .run(&format!("mutation {{ createPlaylist(input: {{name: \"X\", libraryId: \"{}\", type: MANUAL}}) {{ id }} }}", Uuid::new_v4()), Some(&me))
        .await;
    assert_eq!(answer["errors"][0]["message"], "Library not found");
    api.db.close().await;
}

#[tokio::test]
async fn a_playlist_holds_what_its_library_holds() {
    let Some(api) = api().await else { return };
    let seed = Seed::of(&api);
    let me = user("me");
    let fields = "items { type movie { id } episode { id } book { id } podcastEpisode { id } track { id } }";
    let movies = seed.library("MOVIE", true).await;
    let shows = seed.library("SHOW", true).await;
    let books = seed.library("BOOK", true).await;
    let podcasts = seed.library("PODCAST", true).await;
    let film = seed.movie(movies, "Heat").await;
    let (_, episodes) = seed.show(shows, "Seinfeld", 1).await;
    let (book, _) = seed.book(books, "Dune", None, 0).await;
    let (_, podcast_episode) = seed.podcast(podcasts, "The Daily").await;
    for (library, media, kind, key) in [
        (movies, film, "MOVIE", "movie"),
        (shows, episodes[0], "EPISODE", "episode"),
        (books, book, "BOOK", "book"),
        (podcasts, podcast_episode, "PODCAST_EPISODE", "podcastEpisode"),
    ] {
        let created = api
            .data(&format!("mutation {{ createPlaylist(input: {{name: \"List\", libraryId: \"{library}\", type: MANUAL}}) {{ id libraryType }} }}"), Some(&me))
            .await["createPlaylist"]
            .clone();
        let id = created["id"].as_str().unwrap();
        let added = api
            .data(&format!("mutation {{ addPlaylistItem(playlistId: \"{id}\", mediaId: \"{media}\") {{ {fields} }} }}"), Some(&me))
            .await["addPlaylistItem"]
            .clone();
        assert_eq!(added["items"][0]["type"], kind);
        assert_eq!(added["items"][0][key]["id"], media.to_string());
        // Something of another library is no item of this one.
        let answer = api.run(&format!("mutation {{ addPlaylistItem(playlistId: \"{id}\", mediaId: \"{}\") {{ id }} }}", Uuid::new_v4()), Some(&me)).await;
        assert_eq!(answer["errors"][0]["message"], "Media item not found");
    }
    let by_library = api.data("{ playlists { libraryType itemCount } }", Some(&me)).await["playlists"].clone();
    assert_eq!(by_library.as_array().unwrap().len(), 4);
    assert!(by_library.as_array().unwrap().iter().all(|playlist| playlist["itemCount"] == 1));
    api.db.close().await;
}
