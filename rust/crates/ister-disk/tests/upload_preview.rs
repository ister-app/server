//! The preview against the real scanner decisions. What the database and the storage would
//! answer in between is handed in by the test.

use std::collections::HashSet;

use ister_disk::upload::{
    self, Entry, IgnoreReason, PlanRequest, PreviewEntry, PreviewError, PreviewResponse, PreviewStatus, UploadDirectory,
};
use ister_disk::{LibraryType, ScanDirectory};
use uuid::Uuid;

fn directory(library_type: LibraryType, path: &str) -> UploadDirectory {
    UploadDirectory {
        id: Uuid::from_u128(7),
        name: library_type.as_str().to_lowercase(),
        library_directory: true,
        scan: ScanDirectory::new(path, Some(library_type)),
    }
}

fn request(target_parent: Option<&str>, root_name: Option<&str>, overwrite: bool, paths: &[&str]) -> PlanRequest {
    PlanRequest {
        directory_id: None,
        target_parent: target_parent.map(str::to_owned),
        root_name: root_name.map(str::to_owned),
        overwrite,
        entries: Some(paths.iter().map(|path| Entry { relative_path: Some((*path).to_owned()), size: 100 }).collect()),
    }
}

/// A preview of files of which none is there or on its way.
fn preview(directory: &UploadDirectory, request: &PlanRequest) -> PreviewResponse {
    let nothing = HashSet::new();
    upload::plan(directory, request).unwrap().finish(&nothing, &nothing, &nothing)
}

fn entry<'a>(response: &'a PreviewResponse, relative_path: &str) -> &'a PreviewEntry {
    response.entries.iter().find(|e| e.relative_path.as_deref() == Some(relative_path)).unwrap()
}

fn levels(response: &PreviewResponse) -> Vec<&str> {
    response.roots.iter().map(|root| root.level.as_str()).collect()
}

#[test]
fn whole_show_with_a_renamed_root() {
    let shows = directory(LibraryType::Show, "/media/shows");
    let response = preview(
        &shows,
        &request(
            None,
            Some("The Show (2019)"),
            false,
            &[
                "Season 01/The.Show.s01e01.mkv",
                "Season 01/The.Show.s01e01.srt",
                "Season 04/The.Show.s04e06-e07.mkv",
                "poster.jpg",
                "notes.txt",
            ],
        ),
    );

    let episode = entry(&response, "Season 01/The.Show.s01e01.mkv");
    assert_eq!(PreviewStatus::Recognised, episode.status);
    assert_eq!(Some("/media/shows/The Show (2019)/Season 01/The.Show.s01e01.mkv"), episode.target_path.as_deref());
    let recognition = episode.recognition.as_ref().unwrap();
    assert_eq!(Some("The Show"), recognition.title.as_deref());
    assert_eq!(Some(2019), recognition.year);
    assert_eq!(Some(1), recognition.season);
    assert_eq!(Some(vec![1]), recognition.episodes);
    assert_eq!(
        Some(vec![6, 7]),
        entry(&response, "Season 04/The.Show.s04e06-e07.mkv").recognition.as_ref().unwrap().episodes
    );
    assert_eq!(PreviewStatus::Recognised, entry(&response, "Season 01/The.Show.s01e01.srt").status);
    assert_eq!(PreviewStatus::Recognised, entry(&response, "poster.jpg").status);

    let notes = entry(&response, "notes.txt");
    assert_eq!(PreviewStatus::Ignored, notes.status);
    assert_eq!(Some(IgnoreReason::UnsupportedFile), notes.ignore_reason);

    assert_eq!(1, response.roots.len());
    assert_eq!("The Show (2019)", response.roots[0].name);
    assert_eq!("SHOW", response.roots[0].level);
    assert_eq!(4, response.upload_files);
    assert_eq!(400, response.upload_bytes);
}

#[test]
fn show_folder_without_a_year_is_not_scanned() {
    let shows = directory(LibraryType::Show, "/media/shows");
    let response = preview(&shows, &request(None, Some("The Show"), false, &["Season 01/The.Show.s01e01.mkv"]));

    let episode = entry(&response, "Season 01/The.Show.s01e01.mkv");
    assert_eq!(PreviewStatus::Ignored, episode.status);
    assert_eq!(Some(IgnoreReason::FolderNotScanned), episode.ignore_reason);
    assert_eq!(Some("The Show"), episode.detail.as_deref());
    assert_eq!(0, response.upload_files);
}

#[test]
fn album_under_an_artist_whose_name_has_dots() {
    let music = directory(LibraryType::Music, "/media/music");
    let response = preview(
        &music,
        &request(Some("R.E.M."), Some("Out of Time (1991)"), false, &["01 - Radio Song.flac", "cover.jpg", "booklet.pdf"]),
    );

    let track = entry(&response, "01 - Radio Song.flac");
    assert_eq!(PreviewStatus::Recognised, track.status);
    assert_eq!(Some("/media/music/R.E.M./Out of Time (1991)/01 - Radio Song.flac"), track.target_path.as_deref());
    let recognition = track.recognition.as_ref().unwrap();
    assert_eq!(Some("R.E.M."), recognition.artist.as_deref());
    assert_eq!(Some("Out of Time"), recognition.album.as_deref());
    assert_eq!(Some(1), recognition.track);
    assert_eq!(PreviewStatus::Recognised, entry(&response, "cover.jpg").status);
    assert_eq!(PreviewStatus::Ignored, entry(&response, "booklet.pdf").status);
    assert_eq!(vec!["ALBUM"], levels(&response));
}

#[test]
fn folder_full_of_artists_without_a_root_name() {
    let music = directory(LibraryType::Music, "/media/music");
    let response = preview(
        &music,
        &request(Some(""), None, false, &["Artist A/Album (2001)/01 - One.mp3", "Artist B/Album (2002)/01 - Two.mp3"]),
    );

    assert!(response.entries.iter().all(|e| e.status == PreviewStatus::Recognised));
    let roots: Vec<(&str, &str)> = response.roots.iter().map(|root| (root.name.as_str(), root.level.as_str())).collect();
    assert_eq!(vec![("Artist A", "ARTIST"), ("Artist B", "ARTIST")], roots);
}

#[test]
fn album_dropped_in_the_music_root_shows_up_as_an_artist() {
    let music = directory(LibraryType::Music, "/media/music");
    let response = preview(&music, &request(None, Some("Out of Time (1991)"), false, &["01 - Radio Song.flac"]));

    // the misplacement the admin has to be able to see before uploading
    assert_eq!(vec!["ARTIST"], levels(&response));
}

#[test]
fn book_author_with_dots_and_audiobook_chapters() {
    let books = directory(LibraryType::Book, "/media/books");
    let response = preview(
        &books,
        &request(None, Some("J.K. Rowling"), false, &["Harry Potter (1997).epub", "Harry Potter (1997)/001_Chapter.mp3"]),
    );

    let epub = entry(&response, "Harry Potter (1997).epub");
    assert_eq!(PreviewStatus::Recognised, epub.status);
    assert_eq!(Some("J.K. Rowling"), epub.recognition.as_ref().unwrap().author.as_deref());
    let chapter = entry(&response, "Harry Potter (1997)/001_Chapter.mp3");
    assert_eq!(PreviewStatus::Recognised, chapter.status);
    assert_eq!(Some(1), chapter.recognition.as_ref().unwrap().chapter);
}

#[test]
fn comic_volume_and_too_deep_nesting() {
    let comics = directory(LibraryType::Comic, "/media/comics");
    let response = preview(
        &comics,
        &request(None, Some("Dr. Stone (2017)"), false, &["Volume 27.cbz", "extras/deep/Volume 99.cbz"]),
    );

    let volume = entry(&response, "Volume 27.cbz");
    assert_eq!(PreviewStatus::Recognised, volume.status);
    let recognition = volume.recognition.as_ref().unwrap();
    assert_eq!(Some("Dr. Stone"), recognition.series.as_deref());
    assert_eq!(Some(27.0), recognition.volume);
    assert_eq!(PreviewStatus::Ignored, entry(&response, "extras/deep/Volume 99.cbz").status);
}

#[test]
fn game_rom_cover_and_nested_extras() {
    let games = directory(LibraryType::Game, "/media/games");
    let response = preview(
        &games,
        &request(
            None,
            Some("gbc"),
            false,
            &[
                "Tetris (1989)/Tetris.gbc",
                "Tetris (1989)/cover.jpg",
                "Tetris (1989)/readme.txt",
                "Tetris (1989)/extras/box.jpg",
            ],
        ),
    );

    let rom = entry(&response, "Tetris (1989)/Tetris.gbc");
    assert_eq!(PreviewStatus::Recognised, rom.status);
    let recognition = rom.recognition.as_ref().unwrap();
    assert_eq!(Some("GAME"), recognition.kind.as_deref());
    assert_eq!(Some("Tetris"), recognition.title.as_deref());
    assert_eq!(Some(1989), recognition.year);
    assert_eq!(Some("GBC"), recognition.platform.as_deref());
    assert_eq!(Some("ROM"), recognition.form.as_deref());
    assert_eq!(PreviewStatus::Recognised, entry(&response, "Tetris (1989)/cover.jpg").status);
    assert_eq!(Some(IgnoreReason::UnsupportedFile), entry(&response, "Tetris (1989)/readme.txt").ignore_reason);
    assert_eq!(Some(IgnoreReason::FolderNotScanned), entry(&response, "Tetris (1989)/extras/box.jpg").ignore_reason);
    assert_eq!(vec!["GAME_PLATFORM"], levels(&response));
}

#[test]
fn ps3_tree_is_accepted_through_its_marker_and_refused_without_it() {
    let games = directory(LibraryType::Game, "/media/games");
    let response = preview(
        &games,
        &request(
            Some("ps3"),
            None,
            false,
            &[
                "Demon Souls (2010)/PS3_GAME/PARAM.SFO",
                "Demon Souls (2010)/PS3_GAME/USRDIR/EBOOT.BIN",
                "Demon Souls (2010)/PS3_GAME/USRDIR/data/level1.bin",
                "Lost Game (2011)/PS3_GAME/USRDIR/EBOOT.BIN",
            ],
        ),
    );

    assert_eq!(
        Some("GAME_MARKER"),
        entry(&response, "Demon Souls (2010)/PS3_GAME/PARAM.SFO").recognition.as_ref().unwrap().kind.as_deref()
    );
    assert_eq!(PreviewStatus::Recognised, entry(&response, "Demon Souls (2010)/PS3_GAME/USRDIR/EBOOT.BIN").status);
    assert_eq!(PreviewStatus::Recognised, entry(&response, "Demon Souls (2010)/PS3_GAME/USRDIR/data/level1.bin").status);
    let orphan = entry(&response, "Lost Game (2011)/PS3_GAME/USRDIR/EBOOT.BIN");
    assert_eq!(PreviewStatus::Ignored, orphan.status);
    assert_eq!(Some(IgnoreReason::GameIncomplete), orphan.ignore_reason);
    assert!(orphan.detail.as_deref().unwrap().contains("PS3_GAME/PARAM.SFO"));
    assert_eq!(3, response.upload_files);
}

#[test]
fn steam_tree_travels_with_its_manifest() {
    let games = directory(LibraryType::Game, "/media/games");
    let response = preview(
        &games,
        &request(
            Some("steam"),
            Some("Stardew Valley (2016)"),
            false,
            &["appmanifest_413150.acf", "Stardew Valley/Stardew Valley.exe", "Stardew Valley/Content/data.xnb"],
        ),
    );

    assert_eq!(
        Some("STEAM"),
        entry(&response, "appmanifest_413150.acf").recognition.as_ref().unwrap().form.as_deref()
    );
    assert_eq!(PreviewStatus::Recognised, entry(&response, "Stardew Valley/Content/data.xnb").status);
    assert_eq!(vec!["GAME"], levels(&response));
}

#[test]
fn flags_existing_busy_invalid_and_duplicate_entries() {
    let movies = directory(LibraryType::Movie, "/media/movies");
    let plan = upload::plan(
        &movies,
        &request(
            None,
            None,
            true,
            &[
                "Old (2001)/Old (2001).mkv",
                "Busy (2002)/Busy (2002).mkv",
                "New (2003)/New (2003).mkv",
                "New (2003)/New (2003).mkv",
                "../escape (2004).mkv",
                ".hidden/Film (2005).mkv",
            ],
        ),
    )
    .unwrap();
    assert_eq!(
        vec![
            "/media/movies/Old (2001)/Old (2001).mkv",
            "/media/movies/Busy (2002)/Busy (2002).mkv",
            "/media/movies/New (2003)/New (2003).mkv",
        ],
        plan.wanted()
    );

    let existing = HashSet::from(["/media/movies/Old (2001)/Old (2001).mkv".to_owned()]);
    let busy = HashSet::from(["/media/movies/Busy (2002)/Busy (2002).mkv".to_owned()]);
    let response = plan.finish(&existing, &busy, &HashSet::from(["/media/movies/Old (2001)".to_owned()]));

    let statuses: Vec<PreviewStatus> = response.entries.iter().map(|e| e.status).collect();
    assert_eq!(
        vec![
            PreviewStatus::Exists,
            PreviewStatus::Busy,
            PreviewStatus::Recognised,
            PreviewStatus::Duplicate,
            PreviewStatus::Invalid,
            PreviewStatus::Invalid,
        ],
        statuses
    );
    // overwrite is on: the existing one counts, the busy one never does
    assert_eq!(2, response.upload_files);
    assert!(levels(&response).iter().all(|level| *level == "MOVIE"));
    let existing_roots: Vec<(&str, bool)> = response.roots.iter().map(|r| (r.name.as_str(), r.existing)).collect();
    assert_eq!(vec![("Old (2001)", true), ("Busy (2002)", false), ("New (2003)", false)], existing_roots);
}

#[test]
fn refuses_podcast_libraries_and_cache_directories() {
    let empty = request(None, None, false, &[]);
    let podcasts = directory(LibraryType::Podcast, "/media/podcasts");
    assert_eq!(Err(PreviewError::PodcastLibrary), upload::plan(&podcasts, &empty).map(|_| ()));

    let cache = UploadDirectory {
        id: Uuid::from_u128(8),
        name: "cache".to_owned(),
        library_directory: false,
        scan: ScanDirectory::new("/cache", None),
    };
    assert_eq!(
        Err(PreviewError::NotALibraryDirectory("cache".to_owned())),
        upload::plan(&cache, &empty).map(|_| ())
    );
}

#[test]
fn refuses_an_unstorable_root_name() {
    let shows = directory(LibraryType::Show, "/media/shows");
    let escaping = request(None, Some("../elsewhere"), false, &["a.mkv"]);
    assert!(matches!(upload::plan(&shows, &escaping), Err(PreviewError::InvalidPath(_))));
}

#[test]
fn the_answer_is_the_json_the_client_reads() {
    let shows = directory(LibraryType::Show, "/media/shows");
    let response = preview(&shows, &request(None, Some("The Show (2019)"), false, &["notes.txt"]));
    assert_eq!(
        serde_json::json!({
            "directoryId": "00000000-0000-0000-0000-000000000007",
            "libraryType": "SHOW",
            "roots": [{"name": "The Show (2019)", "level": "SHOW", "existing": false}],
            "entries": [{
                "relativePath": "notes.txt",
                "targetPath": "/media/shows/The Show (2019)/notes.txt",
                "size": 100,
                "status": "IGNORED",
                "ignoreReason": "UNSUPPORTED_FILE"
            }],
            "uploadBytes": 0,
            "uploadFiles": 0
        }),
        serde_json::to_value(&response).unwrap()
    );
}
