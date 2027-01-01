//! What a scan writes for the files of game and photo libraries.

mod common;

use chrono::{DateTime, Local, NaiveDate, Utc};
use common::world::World;
use ister_disk::scan::persist::{find_photo_asset, photo_root, register_photo};
use ister_disk::store::DirectoryContext;
use ister_wire::EventType;
use ister_wire::messages::{GameFoundData, MediaFileFoundData, PhotoFileFoundData};
use uuid::Uuid;

type GameRow = (String, i64, i32, Option<String>, Option<String>, Option<Uuid>);

async fn game(world: &World, name: &str) -> GameRow {
    sqlx::query_as(
        "select form, size_bytes, file_count, root_path, entry_path, directory_entity_id from game_entity where name = $1",
    )
    .bind(name)
    .fetch_one(world.pool())
    .await
    .unwrap()
}

fn game_found(world: &World) -> usize {
    world.sent_of::<GameFoundData>(EventType::GameFound).len()
}

#[tokio::test]
async fn a_rom_is_the_entry_file_of_its_game_and_the_totals_follow_the_files() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let rom = world.write(&ctx, "n64/Super Mario 64 (1996)/Super Mario 64.z64", b"rom");
    world.file_scan(&ctx, &rom, 42).await;
    let file = world.media_file(&ctx, &rom).await.unwrap();
    assert!(file.game_entry_file);
    assert_eq!(file.size, 42);
    assert_eq!(world.value::<String>("select platform from game_entity").await, "N64");
    assert_eq!(world.value::<i32>("select path_year from game_entity").await, 1996);
    let (form, size, count, root, entry, directory) = game(&world, "Super Mario 64").await;
    assert_eq!((form.as_str(), size, count), ("ROM", 42, 1));
    assert_eq!((root, entry, directory), (None, None, None), "a single-file game has no folder of its own");
    assert_eq!(game_found(&world), 1, "the new game is announced");

    // Unchanged: nothing written to the file, nothing announced.
    let before = file.date_updated;
    world.file_scan(&ctx, &rom, 42).await;
    assert_eq!(world.media_file(&ctx, &rom).await.unwrap().date_updated, before);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_bin_next_to_a_cue_is_a_companion_and_counts_in_the_totals() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let cue = world.write(&ctx, "psx/Crash Bandicoot (1996)/Crash Bandicoot.cue", b"cue");
    let bin = world.write(&ctx, "psx/Crash Bandicoot (1996)/Crash Bandicoot.bin", b"bin");
    world.file_scan(&ctx, &cue, 10).await;
    world.file_scan(&ctx, &bin, 700).await;
    assert!(world.media_file(&ctx, &cue).await.unwrap().game_entry_file);
    assert!(!world.media_file(&ctx, &bin).await.unwrap().game_entry_file);
    let (form, size, count, ..) = game(&world, "Crash Bandicoot").await;
    assert_eq!((form.as_str(), size, count), ("ROM", 710, 2));

    // A file whose size or part changed is written again, and the totals with it.
    world.execute(&format!("update media_file_entity set game_entry_file = true, size = 1 where path = '{bin}'")).await;
    world.file_scan(&ctx, &bin, 99).await;
    let file = world.media_file(&ctx, &bin).await.unwrap();
    assert!(!file.game_entry_file);
    assert_eq!(file.size, 99);
    assert_eq!(game(&world, "Crash Bandicoot").await.1, 109);
    world.close().await;
}

#[tokio::test]
async fn the_form_of_a_game_is_that_of_the_file_it_is_started_by() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    for (relative, name, form) in [
        ("pc/Portable (2010)/Portable.zip", "Portable", "PC_PORTABLE_ZIP"),
        ("linux/Stardew Valley/setup_stardew.sh", "Stardew Valley", "PC_LINUX_INSTALLER"),
        ("linux/Celeste/celeste.tar.xz", "Celeste", "PC_LINUX_PORTABLE"),
    ] {
        let path = world.write(&ctx, relative, b"x");
        world.file_scan(&ctx, &path, 1).await;
        assert_eq!(game(&world, name).await.0, form, "{relative}");
    }
    // A game that was known under another form is corrected by its entry file.
    world.execute("update game_entity set form = 'ROM' where name = 'Portable'").await;
    let path = format!("{}/pc/Portable (2010)/Portable.zip", ctx.directory.path);
    world.file_scan(&ctx, &path, 1).await;
    assert_eq!(game(&world, "Portable").await.0, "PC_PORTABLE_ZIP");
    world.close().await;
}

#[tokio::test]
async fn a_known_file_of_another_game_or_of_none_is_attached_to_its_game() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let rom = world.write(&ctx, "n64/Super Mario 64 (1996)/Super Mario 64.z64", b"rom");
    let other = world.write(&ctx, "n64/Other/Other.z64", b"rom");
    world.file_scan(&ctx, &rom, 42).await;
    world.file_scan(&ctx, &other, 1).await;
    let right: Uuid = world.value("select id from game_entity where name = 'Super Mario 64'").await;
    let wrong: Uuid = world.value("select id from game_entity where name = 'Other'").await;
    for value in [format!("'{wrong}'"), "null".to_string()] {
        world.execute(&format!("update media_file_entity set game_entity_id = {value} where path = '{rom}'")).await;
        world.file_scan(&ctx, &rom, 42).await;
        assert_eq!(world.media_file(&ctx, &rom).await.unwrap().game_entity_id, Some(right));
    }
    world.close().await;
}

#[tokio::test]
async fn a_ps3_game_is_one_row_with_its_folder_and_no_row_per_file() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let marker = world.write(&ctx, "ps3/Demon's Souls (2009)/PS3_GAME/PARAM.SFO", b"12345");
    world.write(&ctx, "ps3/Demon's Souls (2009)/PS3_GAME/USRDIR/EBOOT.BIN", b"12345");
    world.file_scan(&ctx, &marker, 5).await;
    let root = format!("{}/ps3/Demon's Souls (2009)", ctx.directory.path);
    let (form, size, count, root_path, entry, directory) = game(&world, "Demon's Souls").await;
    assert_eq!((form.as_str(), size, count), ("PS3_FOLDER", 10, 2));
    assert_eq!(root_path.as_deref(), Some(root.as_str()));
    assert_eq!(entry.as_deref(), Some("PS3_GAME/USRDIR/EBOOT.BIN"));
    assert_eq!(directory, Some(ctx.directory.id));
    assert_eq!(world.count("media_file_entity").await, 0);
    assert!(game_found(&world) >= 1);

    // Unchanged: not announced again.
    world.file_scan(&ctx, &marker, 5).await;
    assert_eq!(game_found(&world), 0);

    // A changed tree has the game read again.
    world.write(&ctx, "ps3/Demon's Souls (2009)/PS3_GAME/USRDIR/extra.bin", b"1234567890");
    world.file_scan(&ctx, &marker, 5).await;
    let (_, size, count, ..) = game(&world, "Demon's Souls").await;
    assert_eq!((size, count), (20, 3));
    assert_eq!(game_found(&world), 1);

    // So has a game that was known under another form.
    world.execute("update game_entity set form = 'ROM'").await;
    world.file_scan(&ctx, &marker, 5).await;
    assert_eq!(game(&world, "Demon's Souls").await.0, "PS3_FOLDER");
    assert_eq!(game_found(&world), 1);
    world.close().await;
}

#[tokio::test]
async fn a_wrapper_folder_around_a_ps3_game_stays_in_its_entry_path() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let marker = world.write(&ctx, "ps3/Demon's Souls (2009)/BLUS30443/PS3_GAME/PARAM.SFO", b"sfo");
    world.file_scan(&ctx, &marker, 3).await;
    let (_, _, _, root_path, entry, _) = game(&world, "Demon's Souls").await;
    assert_eq!(root_path, Some(format!("{}/ps3/Demon's Souls (2009)", ctx.directory.path)));
    assert_eq!(entry.as_deref(), Some("BLUS30443/PS3_GAME/USRDIR/EBOOT.BIN"));
    world.close().await;
}

#[tokio::test]
async fn a_ps3_game_in_a_bucket_is_sized_from_its_objects() {
    let Some(world) = World::create().await else { return };
    let library = world.library("GAME").await;
    let ctx = world.s3_directory("games-s3", &library, "games").await;
    let marker = world.put(&ctx, "ps3/Demon's Souls (2009)/PS3_GAME/PARAM.SFO", b"12345");
    world.put(&ctx, "ps3/Demon's Souls (2009)/PS3_GAME/USRDIR/EBOOT.BIN", b"1234567");
    world.file_scan(&ctx, &marker, 5).await;
    let (form, size, count, root_path, ..) = game(&world, "Demon's Souls").await;
    assert_eq!((form.as_str(), size, count), ("PS3_FOLDER", 12, 2));
    assert_eq!(root_path.as_deref(), Some("s3://media/games/ps3/Demon's Souls (2009)"));
    world.close().await;
}

const MANIFEST: &str = "\"AppState\"\n{\n\t\"appid\"\t\t\"220\"\n\t\"name\"\t\t\"Half-Life 2\"\n\t\"installdir\"\t\t\"Half-Life 2\"\n\
                        \t\"buildid\"\t\t\"9876543\"\n}\n";

type SteamRow = (Option<i64>, Option<String>, Option<i64>, Option<String>);

async fn steam(world: &World) -> SteamRow {
    sqlx::query_as("select steam_app_id, steam_install_dir, steam_build_id, title from game_entity")
        .fetch_one(world.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_steam_game_is_read_from_its_manifest_and_sized_by_its_install_folder() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let marker = world.write(&ctx, "steam/Half-Life 2 (2004)/appmanifest_220.acf", MANIFEST.as_bytes());
    world.write(&ctx, "steam/Half-Life 2 (2004)/Half-Life 2/hl2.exe", b"1234");
    world.file_scan(&ctx, &marker, 500).await;
    let (form, size, count, root_path, entry, directory) = game(&world, "Half-Life 2").await;
    assert_eq!((form.as_str(), size, count), ("STEAM", 4, 1));
    assert_eq!(root_path, Some(format!("{}/steam/Half-Life 2 (2004)", ctx.directory.path)));
    assert_eq!(entry, None);
    assert_eq!(directory, Some(ctx.directory.id));
    assert_eq!(
        steam(&world).await,
        (Some(220), Some("Half-Life 2".to_string()), Some(9_876_543), Some("Half-Life 2".to_string()))
    );
    assert_eq!(world.count("media_file_entity").await, 0);
    assert!(game_found(&world) >= 1);

    // A title from elsewhere is kept, and an unchanged game is not announced again.
    world.execute("update game_entity set title = 'Half-Life 2: Metadata Title'").await;
    world.file_scan(&ctx, &marker, 500).await;
    assert_eq!(steam(&world).await.3.as_deref(), Some("Half-Life 2: Metadata Title"));
    assert_eq!(game_found(&world), 0);

    // A new build has it read again.
    world.execute("update game_entity set steam_build_id = 1").await;
    world.file_scan(&ctx, &marker, 500).await;
    assert_eq!(steam(&world).await.2, Some(9_876_543));
    assert_eq!(game_found(&world), 1);
    world.close().await;
}

#[tokio::test]
async fn the_app_id_of_a_steam_game_falls_back_to_the_name_of_the_manifest() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let marker = world.write(
        &ctx,
        "steam/Half-Life 2 (2004)/appmanifest_220.acf",
        b"\"AppState\"\n{\n\t\"installdir\"\t\t\"Half-Life 2\"\n}\n",
    );
    world.write(&ctx, "steam/Half-Life 2 (2004)/Half-Life 2/hl2.exe", b"1");
    world.file_scan(&ctx, &marker, 500).await;
    assert_eq!(steam(&world).await, (Some(220), Some("Half-Life 2".to_string()), None, None));
    world.close().await;
}

#[tokio::test]
async fn a_steam_manifest_that_names_no_usable_install_folder_is_no_game() {
    let Some(world) = World::create().await else { return };
    let ctx = world.library_directory("GAME", "games").await;
    let folder = "steam/Half-Life 2 (2004)";
    for manifest in [
        "not a manifest at all {{{",
        "\"AppState\"\n{\n\t\"appid\"\t\t\"220\"\n}\n",
        "\"AppState\"\n{\n\t\"appid\"\t\t\"220\"\n\t\"installdir\"\t\t\"../escape\"\n}\n",
        "\"AppState\"\n{\n\t\"appid\"\t\t\"220\"\n\t\"installdir\"\t\t\"a/b\"\n}\n",
        "\"AppState\"\n{\n\t\"appid\"\t\t\"0\"\n\t\"installdir\"\t\t\"Half-Life 2\"\n}\n",
        // A good manifest whose install folder is not there (yet).
        MANIFEST,
    ] {
        let marker = world.write(&ctx, &format!("{folder}/appmanifest_220.acf"), manifest.as_bytes());
        world.file_scan(&ctx, &marker, 500).await;
        assert_eq!(world.count("game_entity").await, 0, "{manifest}");
        assert!(world.sent().is_empty());
    }
    // A manifest that is gone by the time it is read is no game either.
    let gone = format!("{}/{folder}/appmanifest_221.acf", ctx.directory.path);
    world.file_scan(&ctx, &gone, 500).await;
    assert_eq!(world.count("game_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn a_steam_game_in_a_bucket_needs_objects_in_its_install_folder() {
    let Some(world) = World::create().await else { return };
    let library = world.library("GAME").await;
    let ctx = world.s3_directory("games-s3", &library, "games").await;
    let marker = world.put(&ctx, "steam/Half-Life 2 (2004)/appmanifest_220.acf", MANIFEST.as_bytes());
    world.file_scan(&ctx, &marker, 500).await;
    assert_eq!(world.count("game_entity").await, 0);
    world.put(&ctx, "steam/Half-Life 2 (2004)/Half-Life 2/hl2.exe", b"1234");
    world.file_scan(&ctx, &marker, 500).await;
    let (form, size, count, ..) = game(&world, "Half-Life 2").await;
    assert_eq!((form.as_str(), size, count), ("STEAM", 4, 1));
    world.close().await;
}

async fn user(world: &World) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "insert into user_entity (id, date_created, date_updated, external_id, name, email)
         values ($1, now(), now(), $2, 'anna', 'anna@example.org')",
    )
    .bind(id)
    .bind(id.to_string())
    .execute(world.pool())
    .await
    .unwrap();
    id
}

fn photo_events(world: &World) -> (Vec<PhotoFileFoundData>, Vec<MediaFileFoundData>) {
    let sent = world.sent();
    (
        sent.iter().filter_map(|m| m.as_message()).collect(),
        sent.iter().filter_map(|m| m.as_message()).collect(),
    )
}

async fn photos(world: &World) -> DirectoryContext {
    world.library_directory("PHOTO", "photos").await
}

#[tokio::test]
async fn a_file_that_is_no_photo_is_not_registered() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = world.write(&ctx, "anna/notes.txt", b"text");
    assert!(register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().is_none());
    world.file_scan(&ctx, &path, 10).await;
    assert_eq!(world.count("photo_asset_entity").await + world.count("photo_root_entity").await, 0);
    assert!(world.sent().is_empty());
    world.close().await;
}

#[tokio::test]
async fn a_new_image_is_registered_from_its_path_and_queued_for_reading() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let uploader = user(&world).await;
    let path = world.write(&ctx, "anna/2024/05/IMG_20240501_123456.jpg", b"jpeg");
    let asset = register_photo(&world.deps, &ctx, &path, 4_096, Some(uploader)).await.unwrap().unwrap();

    let root: Uuid = world.value("select id from photo_root_entity where name = 'anna'").await;
    assert_eq!(asset.directory_entity_id, ctx.directory.id);
    assert_eq!(asset.path, path);
    assert_eq!(asset.photo_root_entity_id, root);
    assert_eq!(asset.folder, "anna/2024/05");
    assert_eq!(asset.file_name, "IMG_20240501_123456.jpg");
    assert_eq!(asset.kind, "IMAGE");
    assert_eq!(asset.size, 4_096);
    assert_eq!(asset.mime_type.as_deref(), Some("image/jpeg"));
    // The date in the file name beats the modification time.
    let taken = NaiveDate::from_ymd_opt(2024, 5, 1).unwrap().and_hms_opt(12, 34, 56).unwrap();
    assert_eq!(asset.taken_at, taken);
    let modified: DateTime<Utc> = std::fs::metadata(&path).unwrap().modified().unwrap().into();
    let stored = asset.file_last_modified_time.unwrap();
    assert!((stored - modified).num_milliseconds().abs() < 2, "{stored} vs {modified}");
    assert_eq!(asset.uploaded_by_user_entity_id, Some(uploader));
    assert!(!asset.processed);
    assert!(!asset.purge_requested);
    assert!(!world.value::<bool>("select visible_to_all from photo_root_entity").await);
    assert_eq!(world.value::<Option<Uuid>>("select owner_user_entity_id from photo_root_entity").await, None);

    let sent = world.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].queue, "app.ister.server.PhotoFileFound.photos");
    let event: PhotoFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(event.event_type, Some(EventType::PhotoFileFound));
    assert_eq!(event.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!(event.photo_asset_entity_uuid, Some(asset.id));
    assert_eq!(event.path.as_deref(), Some(path.as_str()));
    // An image is no media file, and is in no album.
    assert_eq!(world.count("media_file_entity").await + world.count("photo_album_asset_entity").await, 0);
    world.close().await;
}

#[tokio::test]
async fn without_a_date_in_the_name_the_modification_time_is_the_provisional_shot_date() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = world.write(&ctx, "anna/holiday.png", b"png");
    let asset = register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    let modified: DateTime<Utc> = std::fs::metadata(&path).unwrap().modified().unwrap().into();
    let expected = modified.with_timezone(&Local).naive_local();
    assert!((asset.taken_at - expected).num_milliseconds().abs() < 2);
    assert_eq!(asset.mime_type.as_deref(), Some("image/png"));
    assert_eq!(asset.uploaded_by_user_entity_id, None);
    world.close().await;
}

#[tokio::test]
async fn a_file_that_cannot_be_statted_is_still_registered() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = format!("{}/anna/holiday.png", ctx.directory.path);
    let before = Utc::now() - chrono::Duration::milliseconds(5);
    let asset = register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    let stored = asset.file_last_modified_time.unwrap();
    assert!(stored >= before && stored <= Utc::now() + chrono::Duration::milliseconds(5));
    assert_eq!(world.sent().len(), 1);
    world.close().await;
}

#[tokio::test]
async fn a_file_loose_in_the_directory_belongs_to_the_nameless_root() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = world.write(&ctx, "loose.jpg", b"jpeg");
    let asset = register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    let nameless: Uuid = world.value("select id from photo_root_entity where name = ''").await;
    assert_eq!(asset.photo_root_entity_id, nameless);
    assert_eq!(asset.folder, "");
    world.close().await;
}

#[tokio::test]
async fn a_file_in_the_folder_of_an_album_is_put_in_that_album() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let uploader = user(&world).await;
    let album = Uuid::new_v4();
    sqlx::query(
        "insert into photo_album_entity (id, date_created, date_updated, owner_user_entity_id, name)
         values ($1, now(), now(), $2, 'Summer 2024')",
    )
    .bind(album)
    .bind(uploader)
    .execute(world.pool())
    .await
    .unwrap();
    let mut conn = world.pool().acquire().await.unwrap();
    let root = photo_root(&mut conn, ctx.directory.id, "albums/Summer 2024").await.unwrap();
    drop(conn);
    world.execute(&format!("update photo_root_entity set photo_album_entity_id = '{album}' where id = '{}'", root.id)).await;

    let path = world.write(&ctx, "albums/Summer 2024/a.jpg", b"jpeg");
    let asset = register_photo(&world.deps, &ctx, &path, 10, Some(uploader)).await.unwrap().unwrap();
    assert_eq!(asset.photo_root_entity_id, root.id);
    let link: (Uuid, Uuid, Option<Uuid>) = sqlx::query_as(
        "select photo_album_entity_id, photo_asset_entity_id, added_by_user_entity_id from photo_album_asset_entity",
    )
    .fetch_one(world.pool())
    .await
    .unwrap();
    assert_eq!(link, (album, asset.id, Some(uploader)));
    world.close().await;
}

#[tokio::test]
async fn a_video_also_gets_a_media_file_row_and_the_regular_analysis() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = world.write(&ctx, "anna/VID_20240503_120000.mp4", b"video");
    world.file_scan(&ctx, &path, 2_000).await;
    let asset: Uuid = world.value("select id from photo_asset_entity where kind = 'VIDEO'").await;
    let file = world.media_file(&ctx, &path).await.unwrap();
    assert_eq!(file.photo_asset_entity_id, Some(asset));
    assert_eq!(file.size, 2_000);
    let sent = world.sent();
    let queues: Vec<_> = sent.iter().map(|m| m.queue.as_str()).collect();
    assert_eq!(queues, ["app.ister.server.MediaFileFound.photos", "app.ister.server.PhotoFileFound.photos"]);
    let media: MediaFileFoundData = sent[0].as_message().unwrap();
    assert_eq!(media.path.as_deref(), Some(path.as_str()));
    assert_eq!(media.directory_entity_uuid, Some(ctx.directory.id));
    assert_eq!((media.movie_entity_uuid, media.episode_entity_uuid), (None, None));
    world.close().await;
}

#[tokio::test]
async fn a_video_whose_media_file_row_exists_does_not_get_a_second_one() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let path = world.write(&ctx, "anna/clip.mov", b"video");
    sqlx::query(
        "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size, game_entry_file)
         values (gen_random_uuid(), now(), now(), $1, $2, 1, true)",
    )
    .bind(ctx.directory.id)
    .bind(&path)
    .execute(world.pool())
    .await
    .unwrap();
    register_photo(&world.deps, &ctx, &path, 10, None).await.unwrap().unwrap();
    assert_eq!(world.count("media_file_entity").await, 1);
    world.close().await;
}

#[tokio::test]
async fn a_known_file_is_queued_again_only_while_it_was_never_read() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let image = world.write(&ctx, "anna/a.jpg", b"jpeg");
    let video = world.write(&ctx, "anna/clip.mov", b"video");
    let first = register_photo(&world.deps, &ctx, &image, 10, None).await.unwrap().unwrap();
    register_photo(&world.deps, &ctx, &video, 10, None).await.unwrap().unwrap();
    world.sent();

    // Never read: queued again, and nothing is written.
    let again = register_photo(&world.deps, &ctx, &image, 10, None).await.unwrap().unwrap();
    assert_eq!(again.id, first.id);
    register_photo(&world.deps, &ctx, &video, 10, None).await.unwrap().unwrap();
    let (photo, media) = photo_events(&world);
    assert_eq!((photo.len(), media.len()), (2, 1));
    assert_eq!(world.count("photo_asset_entity").await, 2);

    // Read: left alone.
    world.execute("update photo_asset_entity set processed = true").await;
    let known = register_photo(&world.deps, &ctx, &image, 10, None).await.unwrap().unwrap();
    assert!(known.processed);
    assert!(world.sent().is_empty());
    let mut conn = world.pool().acquire().await.unwrap();
    assert_eq!(find_photo_asset(&mut conn, ctx.directory.id, &image).await.unwrap().map(|asset| asset.id), Some(first.id));
    drop(conn);
    world.close().await;
}

#[tokio::test]
async fn the_root_of_a_folder_is_made_once() {
    let Some(world) = World::create().await else { return };
    let ctx = photos(&world).await;
    let mut conn = world.pool().acquire().await.unwrap();
    let made = photo_root(&mut conn, ctx.directory.id, "anna").await.unwrap();
    let found = photo_root(&mut conn, ctx.directory.id, "anna").await.unwrap();
    drop(conn);
    assert_eq!(made.id, found.id);
    assert_eq!(made.name, "anna");
    assert!(!made.visible_to_all);
    assert_eq!(world.count("photo_root_entity").await, 1);
    world.close().await;
}
