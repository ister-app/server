use std::fs::{self, File};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, TimeZone, Utc};
use ister_disk::games::{self, SteamManifest, TreeStats};

fn modified() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 1, 12, 0, 0).unwrap()
}

fn local_tree(dir: &tempfile::TempDir) -> PathBuf {
    let root = dir.path().join("Game (2010)");
    fs::create_dir_all(root.join("PS3_GAME/USRDIR")).unwrap();
    fs::create_dir_all(root.join(".ister-upload/session")).unwrap();
    fs::write(root.join("PS3_GAME/PARAM.SFO"), [0u8; 10]).unwrap();
    fs::write(root.join("PS3_GAME/USRDIR/EBOOT.BIN"), [0u8; 100]).unwrap();
    fs::write(root.join(".DS_Store"), [0u8; 5]).unwrap();
    fs::write(root.join(".ister-upload/session/part"), [0u8; 7]).unwrap();
    let seconds = u64::try_from(modified().timestamp()).unwrap();
    File::options()
        .write(true)
        .open(root.join("PS3_GAME/PARAM.SFO"))
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
        .unwrap();
    root
}

#[test]
fn lists_local_files_sorted_with_sizes_and_skips_dot_segments() {
    let dir = tempfile::tempdir().unwrap();
    let root = local_tree(&dir);

    let files = games::list_local(root.to_str().unwrap()).unwrap();

    let paths: Vec<&str> = files.iter().map(|file| file.relative_path.as_str()).collect();
    assert_eq!(vec!["PS3_GAME/PARAM.SFO", "PS3_GAME/USRDIR/EBOOT.BIN"], paths);
    assert_eq!(10, files[0].size);
    assert_eq!(modified(), files[0].last_modified);
    assert_eq!(100, files[1].size);
}

#[test]
fn a_missing_local_root_lists_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope");
    let files = games::list_local(missing.to_str().unwrap()).unwrap();
    assert!(files.is_empty());
    assert_eq!(TreeStats { total_bytes: 0, file_count: 0 }, games::stats(&files));
}

#[test]
fn stats_sum_the_listed_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = local_tree(&dir);
    let files = games::list_local(root.to_str().unwrap()).unwrap();
    assert_eq!(TreeStats { total_bytes: 110, file_count: 2 }, games::stats(&files));
}

#[test]
fn a_local_folder_is_there_or_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = local_tree(&dir);
    let root = root.to_str().unwrap();
    assert!(games::is_local_directory(root, "PS3_GAME"));
    assert!(!games::is_local_directory(root, "PS3_GAME/PARAM.SFO"));
    assert!(!games::is_local_directory(root, "missing"));
}

#[test]
fn lists_an_s3_prefix_relative_to_the_game_folder() {
    let stored = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
    // What a listing of the prefix "games/ps3/Game (2010)/" gives, plus the folder marker object.
    let objects = [
        ("games/ps3/Game (2010)/PS3_GAME/USRDIR/EBOOT.BIN", 10),
        ("games/ps3/Game (2010)/PS3_GAME/PARAM.SFO", 3),
        ("games/ps3/Game (2010)/.hidden/junk", 1),
        ("games/ps3/Game (2010)/", 0),
    ]
    .map(|(key, size)| (key.to_owned(), size, stored));

    let files = games::tree_from_objects("games/ps3/Game (2010)/", objects);

    let paths: Vec<&str> = files.iter().map(|file| file.relative_path.as_str()).collect();
    assert_eq!(vec!["PS3_GAME/PARAM.SFO", "PS3_GAME/USRDIR/EBOOT.BIN"], paths);
    assert_eq!(3, files[0].size);
    assert_eq!(stored, files[0].last_modified);
    assert_eq!(TreeStats { total_bytes: 13, file_count: 2 }, games::stats(&files));
}

// ---- the Steam manifest ----

const MANIFEST: &str = r#""AppState"
{
    "appid"      "220"
    "name"       "Half-Life 2"
    "installdir" "Half-Life 2"
    "buildid"    "9876543"
}
"#;

#[test]
fn a_steam_manifest_names_the_app_the_install_dir_and_the_build() {
    assert_eq!(
        Some(SteamManifest {
            app_id: 220,
            name: Some("Half-Life 2".to_owned()),
            install_dir: "Half-Life 2".to_owned(),
            build_id: Some(9_876_543),
        }),
        games::steam_manifest(MANIFEST, Some(220))
    );
}

#[test]
fn app_id_falls_back_to_the_manifest_file_name() {
    let manifest = "\"AppState\"\n{\n    \"installdir\" \"Half-Life 2\"\n}\n";
    assert_eq!(
        Some(SteamManifest { app_id: 220, name: None, install_dir: "Half-Life 2".to_owned(), build_id: None }),
        games::steam_manifest(manifest, Some(220))
    );
}

#[test]
fn malformed_manifest_is_not_a_game() {
    assert_eq!(None, games::steam_manifest("\"AppState\" { \"appid\" \"220\" ", Some(220)));
}

#[test]
fn manifest_without_install_dir_is_not_a_game() {
    assert_eq!(None, games::steam_manifest("\"AppState\" { \"appid\" \"220\" \"name\" \"Half-Life 2\" }", Some(220)));
}

#[test]
fn install_dir_with_path_separator_is_rejected() {
    assert_eq!(
        None,
        games::steam_manifest("\"AppState\" { \"appid\" \"220\" \"installdir\" \"../etc\" }", Some(220))
    );
    assert_eq!(
        None,
        games::steam_manifest("\"AppState\" { \"appid\" \"220\" \"installdir\" \"a\\\\b\" }", Some(220))
    );
}

#[test]
fn non_positive_app_id_is_rejected() {
    assert_eq!(
        None,
        games::steam_manifest("\"AppState\" { \"appid\" \"0\" \"installdir\" \"Half-Life 2\" }", Some(220))
    );
}
