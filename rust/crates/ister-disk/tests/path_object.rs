use ister_disk::scanner::PathObject;
use ister_disk::{DirType, FileType};

fn assert_path(path: &str, name: Option<&str>, year: i32, season: i32, episode: i32, dir: DirType, file: FileType) {
    let subject = PathObject::parse(path);
    assert_eq!(year, subject.year, "{path}");
    assert_eq!(name, subject.name.as_deref(), "{path}");
    assert_eq!(season, subject.season, "{path}");
    assert_eq!(episode, subject.episode, "{path}");
    assert_eq!(dir, subject.dir_type, "{path}");
    assert_eq!(file, subject.file_type, "{path}");
}

#[test]
fn not_correct_path() {
    assert_path("/disk/shows", None, 0, 0, 0, DirType::None, FileType::None);
}

#[test]
fn not_correct_missing_show_path() {
    assert_path("/disk/shows/Season 08/s08e08.mkv", None, 0, 0, 0, DirType::None, FileType::None);
}

#[test]
fn movie_test() {
    assert_path("/disk/movies/Movie (2024).mkv", Some("Movie"), 2024, 0, 0, DirType::Movie, FileType::Media);
}

#[test]
fn image_file_for_movie_test() {
    assert_path("/disk/movies/Movie (2024)-thumb.jpg", Some("Movie"), 2024, 0, 0, DirType::Movie, FileType::Image);
}

#[test]
fn image_thumb_file_for_movie_test() {
    assert_path("/disk/movies/Movie (2024).jpg", Some("Movie"), 2024, 0, 0, DirType::Movie, FileType::Image);
}

// A forgotten closing paren after the year is tolerated on purpose: "Show (2002" still parses.
#[test]
fn show_directory_with_missing_closing_paren_test() {
    assert_path("/disk/shows/Show (2002", Some("Show"), 2002, 0, 0, DirType::Show, FileType::None);
}

#[test]
fn episode_in_show_directory_with_missing_closing_paren_test() {
    assert_path("/disk/shows/Show (2002/Season 01/s01e01.mkv", Some("Show"), 2002, 1, 1, DirType::Episode, FileType::Media);
}

#[test]
fn image_in_show_directory_with_missing_closing_paren_test() {
    let subject = PathObject::parse("/disk/shows/Show (2002/cover.jpg");
    assert_eq!(2002, subject.year);
    assert_eq!(Some("Show"), subject.name.as_deref());
    assert_eq!(DirType::Show, subject.dir_type);
    assert_eq!(FileType::Image, subject.file_type);
}

#[test]
fn show_test() {
    assert_path("/disk/shows/Show (2024)", Some("Show"), 2024, 0, 0, DirType::Show, FileType::None);
}

#[test]
fn cover_show_test() {
    assert_path("/disk/shows/Show (2024)/cover.png", Some("Show"), 2024, 0, 0, DirType::Show, FileType::Image);
}

#[test]
fn nfo_file_for_show_test() {
    assert_path("/disk/shows/Show (2024)/tvshow.nfo", Some("Show"), 2024, 0, 0, DirType::Show, FileType::Nfo);
}

#[test]
fn season_test() {
    assert_path("/disk/shows/Show (2024)/Season 01", Some("Show"), 2024, 1, 0, DirType::Season, FileType::None);
}

#[test]
fn image_season_test() {
    assert_path("/disk/shows/Show (2024)/Season 01/cover.png", Some("Show"), 2024, 1, 0, DirType::Season, FileType::Image);
}

#[test]
fn episode_test() {
    for (path, season, episode) in [
        ("/disk/shows/Show (2024)/s01e12.mkv", 1, 12),
        ("/disk/shows/Show (2024)/Season 02/s02e99.mkv", 2, 99),
        ("/disk/shows/Show (2024)/Season 05/S05E05.mkv", 5, 5),
    ] {
        let subject = PathObject::parse(path);
        assert_path(path, Some("Show"), 2024, season, episode, DirType::Episode, FileType::Media);
        assert_eq!(episode, subject.episode_end);
        assert_eq!(vec![episode], subject.episodes());
    }
}

#[test]
fn other_video_containers_are_media() {
    for (path, dir_type) in [
        ("/disk/shows/Show (2024)/Season 01/s01e01.webm", DirType::Episode),
        ("/disk/shows/Show (2024)/Season 01/s01e01.M4V", DirType::Episode),
        ("/disk/shows/Show (2024)/Season 01/s01e01.flv", DirType::Episode),
        ("/disk/shows/Show (2024)/Season 01/s01e01.avi", DirType::Episode),
        ("/disk/movies/Movie (2024).webm", DirType::Movie),
        ("/disk/movies/Movie (2024).m4v", DirType::Movie),
    ] {
        let subject = PathObject::parse(path);
        assert_eq!(dir_type, subject.dir_type, "{path}");
        assert_eq!(FileType::Media, subject.file_type, "{path}");
    }
}

#[test]
fn unknown_container_is_not_media() {
    let subject = PathObject::parse("/disk/shows/Show (2024)/Season 01/s01e01.wmv");
    assert_eq!(FileType::None, subject.file_type);
}

#[test]
fn multi_episode_test() {
    for (path, season, episode, episode_end) in [
        ("/disk/shows/Show (2024)/Season 04/s04e06-e07.mkv", 4, 6, 7),
        ("/disk/shows/Show (2024)/Season 04/s04e06-07.mkv", 4, 6, 7),
        ("/disk/shows/Show (2024)/Season 04/s04e06e07.mkv", 4, 6, 7),
        ("/disk/shows/Show (2024)/Season 04/S04E11-E13.mkv", 4, 11, 13),
    ] {
        let subject = PathObject::parse(path);
        assert_eq!(season, subject.season, "{path}");
        assert_eq!(episode, subject.episode, "{path}");
        assert_eq!(episode_end, subject.episode_end, "{path}");
        assert_eq!((episode..=episode_end).collect::<Vec<_>>(), subject.episodes(), "{path}");
        assert_eq!(DirType::Episode, subject.dir_type, "{path}");
        assert_eq!(FileType::Media, subject.file_type, "{path}");
    }
}

// Backwards ranges, ranges spanning more than three episodes, and resolution suffixes that
// happen to parse as a range must all fall back to a single episode.
#[test]
fn implausible_range_falls_back_to_single_episode_test() {
    for (path, episode) in [
        ("/disk/shows/Show (2024)/Season 04/s04e07-e06.mkv", 7),
        ("/disk/shows/Show (2024)/Season 04/s04e01-e09.mkv", 1),
        ("/disk/shows/Show (2024)/Season 04/s04e06-1080.mkv", 6),
        ("/disk/shows/Show (2024)/Season 04/s04e06-e06.mkv", 6),
    ] {
        let subject = PathObject::parse(path);
        assert_eq!(episode, subject.episode, "{path}");
        assert_eq!(episode, subject.episode_end, "{path}");
        assert_eq!(vec![episode], subject.episodes(), "{path}");
        assert_eq!(DirType::Episode, subject.dir_type, "{path}");
    }
}

#[test]
fn nfo_file_for_episode_test() {
    assert_path("/disk/shows/Show (2024)/Season 02/s02e13.nfo", Some("Show"), 2024, 2, 13, DirType::Episode, FileType::Nfo);
}

#[test]
fn image_file_for_episode_test() {
    assert_path("/disk/shows/Show (2024)/Season 01/s01e12-thumb.jpg", Some("Show"), 2024, 1, 12, DirType::Episode, FileType::Image);
}

#[test]
fn subtitle_file_for_episode_test() {
    assert_path("/disk/shows/Show (2024)/Season 01/s01e12.en.srt", Some("Show"), 2024, 1, 12, DirType::Episode, FileType::Subtitle);
}

/// iTunes exports carry a "(1080p HD)" suffix, sometimes truncated: never a show named by the file.
#[test]
fn year_like_fragment_in_file_name_is_not_a_show() {
    for (path, name, year, season, episode) in [
        ("/disk/shows/Big Time Rush (2009)/Season 02/s02e19 Big Time Prom Kings (1080p HD).mp4", "Big Time Rush", 2009, 2, 19),
        ("/disk/shows/White Collar (2009)/S01E01, Pilot (1080p.mp4", "White Collar", 2009, 1, 1),
        ("/disk/shows/White Collar (2009)/S01E06, All In (1080.mp4", "White Collar", 2009, 1, 6),
        ("/disk/shows/Victorious (2010)/Season 00/s00e08 101 Bonus Content Season 3 (1080p HD.mp4", "Victorious", 2010, 0, 8),
    ] {
        assert_path(path, Some(name), year, season, episode, DirType::Episode, FileType::Media);
    }
}
