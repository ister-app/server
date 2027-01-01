use ister_disk::scanner::GamePathObject;
use ister_disk::{DirType, FileType, GameForm, GamePlatform};

const ROOT: &str = "/media/games";

fn file(relative: &str) -> GamePathObject {
    GamePathObject::parse(ROOT, &format!("{ROOT}/{relative}"), false)
}

fn dir(relative: &str) -> GamePathObject {
    GamePathObject::parse(ROOT, &format!("{ROOT}/{relative}"), true)
}

#[test]
fn platform_folder_is_recognised() {
    let path = dir("n64");
    assert_eq!(Some(GamePlatform::N64), path.platform);
    assert_eq!(DirType::GamePlatform, path.dir_type);
    assert_eq!(None, path.game_name);
}

#[test]
fn unknown_platform_folder_is_ignored() {
    let path = file("xbox/Halo (2001)/halo.iso");
    assert_eq!(None, path.platform);
    assert_eq!(DirType::None, path.dir_type);
    assert_eq!(FileType::None, path.file_type);
}

#[test]
fn game_folder_carries_name_and_year() {
    let path = dir("n64/Super Mario 64 (1996)");
    assert_eq!(DirType::Game, path.dir_type);
    assert_eq!(Some("Super Mario 64"), path.game_name.as_deref());
    assert_eq!(1996, path.path_year);
    assert_eq!(Some("/media/games/n64/Super Mario 64 (1996)"), path.game_root_path.as_deref());
}

#[test]
fn rom_is_the_entry_file() {
    let path = file("n64/Super Mario 64 (1996)/Super Mario 64.z64");
    assert_eq!(FileType::Game, path.file_type);
    assert_eq!(Some(GameForm::Rom), path.form);
    assert!(path.entry_file);
    assert_eq!(Some("Super Mario 64"), path.game_name.as_deref());
    assert_eq!(Some("Super Mario 64.z64"), path.relative_in_game.as_deref());
}

#[test]
fn cue_is_entry_and_bin_is_companion_on_psx() {
    let cue = file("psx/Crash (1996)/Crash.cue");
    let bin = file("psx/Crash (1996)/Crash.bin");
    assert!(cue.entry_file);
    assert_eq!(FileType::Game, bin.file_type);
    assert!(!bin.entry_file);
}

#[test]
fn rom_directly_under_platform_folder_is_ignored() {
    let path = file("gbc/Tetris.gbc");
    assert_eq!(FileType::None, path.file_type);
    assert_eq!(None, path.game_name);
}

#[test]
fn game_without_year_still_parses() {
    let path = file("gbc/Tetris/Tetris.gbc");
    assert_eq!(Some("Tetris"), path.game_name.as_deref());
    assert_eq!(0, path.path_year);
    assert_eq!(FileType::Game, path.file_type);
}

#[test]
fn cover_image_in_game_folder_is_an_image() {
    let path = file("gbc/Tetris (1989)/cover.jpg");
    assert_eq!(FileType::Image, path.file_type);
    assert_eq!(Some("Tetris"), path.game_name.as_deref());
}

#[test]
fn nested_files_of_rom_platforms_are_not_part_of_the_grammar() {
    let path = file("gbc/Tetris (1989)/extras/manual.pdf");
    assert_eq!(FileType::None, path.file_type);
    let dir = dir("gbc/Tetris (1989)/extras");
    assert_eq!(DirType::GameTree, dir.dir_type);
    assert!(!dir.descend_into_tree());
}

#[test]
fn ps3_param_sfo_is_the_marker() {
    let path = file("ps3/Demon's Souls (2009)/PS3_GAME/PARAM.SFO");
    assert_eq!(FileType::GameMarker, path.file_type);
    assert_eq!(Some(GameForm::Ps3Folder), path.form);
    assert_eq!(Some("PS3_GAME/USRDIR/EBOOT.BIN"), path.ps3_entry_path().as_deref());
    assert_eq!(Some("Demon's Souls"), path.game_name.as_deref());
    assert!(path.descend_into_tree());
}

#[test]
fn ps3_marker_accepts_one_wrapper_folder() {
    let path = file("ps3/Demon's Souls (2009)/BLUS30443/PS3_GAME/PARAM.SFO");
    assert_eq!(FileType::GameMarker, path.file_type);
    assert_eq!(Some("BLUS30443/PS3_GAME/USRDIR/EBOOT.BIN"), path.ps3_entry_path().as_deref());
    let too_deep = file("ps3/Demon's Souls (2009)/a/b/PS3_GAME/PARAM.SFO");
    assert_eq!(FileType::GameTreeFile, too_deep.file_type);
}

#[test]
fn other_ps3_files_are_tree_files() {
    let path = file("ps3/Demon's Souls (2009)/PS3_GAME/USRDIR/EBOOT.BIN");
    assert_eq!(FileType::GameTreeFile, path.file_type);
    assert_eq!(Some("PS3_GAME/USRDIR/EBOOT.BIN"), path.relative_in_game.as_deref());
}

#[test]
fn steam_manifest_is_the_marker_with_its_app_id() {
    let path = file("steam/Stardew Valley (2016)/appmanifest_413150.acf");
    assert_eq!(FileType::GameMarker, path.file_type);
    assert_eq!(Some(GameForm::Steam), path.form);
    assert_eq!(Some(413150), path.steam_app_id);
    let tree = file("steam/Stardew Valley (2016)/Stardew Valley/Stardew Valley.exe");
    assert_eq!(FileType::GameTreeFile, tree.file_type);
    assert_eq!(Some("Stardew Valley/Stardew Valley.exe"), tree.relative_in_game.as_deref());
}

#[test]
fn pc_and_linux_forms_follow_the_extension() {
    assert_eq!(Some(GameForm::PcPortableZip), file("pc/Game (2010)/game.zip").form);
    assert_eq!(Some(GameForm::PcLinuxInstaller), file("linux/Game (2010)/setup_game.sh").form);
    assert_eq!(Some(GameForm::PcLinuxPortable), file("linux/Game (2010)/game.tar.xz").form);
    assert_eq!(FileType::None, file("pc/Game (2010)/readme.txt").file_type);
}

#[test]
fn root_with_trailing_slash_works() {
    let path = GamePathObject::parse(&format!("{ROOT}/"), &format!("{ROOT}/gbc/Tetris (1989)/Tetris.gbc"), false);
    assert_eq!(FileType::Game, path.file_type);
}
