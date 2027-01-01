use chrono::{NaiveDate, NaiveDateTime};
use ister_disk::PhotoKind;
use ister_disk::photos::exif::{self, PhotoMetadata};
use ister_disk::photos::paths;

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(year, month, day).and_then(|date| date.and_hms_opt(hour, minute, second))
}

// ---- paths ----

#[test]
fn kind_follows_the_extension_whatever_its_case() {
    assert_eq!(Some(PhotoKind::Image), paths::kind_of("/photos/anna/IMG_1.JPG"));
    assert_eq!(Some(PhotoKind::Image), paths::kind_of("s3://bucket/anna/a.heic"));
    assert_eq!(Some(PhotoKind::Image), paths::kind_of("/photos/raw/DSC_1.NEF"));
    assert_eq!(Some(PhotoKind::Video), paths::kind_of("/photos/anna/IMG_1.MOV"));
    assert_eq!(None, paths::kind_of("/photos/anna/notes.txt"));
    assert_eq!(None, paths::kind_of("/photos/anna/Thumbs.db"));
    assert_eq!(None, paths::kind_of("/photos/anna/noextension"));
}

#[test]
fn hidden_files_are_not_photos() {
    // macOS writes a "._IMG_1.JPG" resource fork next to every file it copies to a share.
    assert_eq!(None, paths::kind_of("/photos/anna/._IMG_1.JPG"));
}

#[test]
fn the_root_is_the_first_folder_and_an_album_folder_counts_as_one() {
    assert_eq!("anna", paths::root_name_of("anna/2024/05/a.jpg"));
    assert_eq!("anna", paths::root_name_of("anna/a.jpg"));
    assert_eq!("", paths::root_name_of("loose.jpg"));
    assert_eq!("albums/Summer 2024", paths::root_name_of("albums/Summer 2024/a.jpg"));
    assert_eq!("albums/Summer 2024", paths::root_name_of("albums/Summer 2024/sub/a.jpg"));
    // A file loose in albums/ belongs to no album.
    assert_eq!("", paths::root_name_of("albums/a.jpg"));
}

#[test]
fn relative_and_folder() {
    assert_eq!("anna/2024/a.jpg", paths::relative("/photos", "/photos/anna/2024/a.jpg"));
    assert_eq!("anna/2024/a.jpg", paths::relative("/photos/", "/photos/anna/2024/a.jpg"));
    assert_eq!("anna/a.jpg", paths::relative("s3://bucket/photos", "s3://bucket/photos/anna/a.jpg"));
    assert_eq!("anna/2024", paths::folder_of("anna/2024/a.jpg"));
    assert_eq!("", paths::folder_of("a.jpg"));
}

#[test]
fn the_still_and_the_clip_of_a_live_photo_share_a_base_name() {
    assert_eq!(paths::base_name_of("IMG_0001.HEIC"), paths::base_name_of("/x/img_0001.mov"));
}

#[test]
fn the_date_in_a_file_name_is_read() {
    assert_eq!(at(2024, 5, 1, 12, 30, 45), paths::taken_at_from_file_name("IMG_20240501_123045.jpg"));
    assert_eq!(at(2023, 1, 1, 10, 10, 10), paths::taken_at_from_file_name("PXL_20230101_101010123.jpg"));
    assert_eq!(at(2024, 5, 1, 12, 30, 45), paths::taken_at_from_file_name("2024-05-01 12.30.45.jpg"));
    // A messenger only records the day.
    assert_eq!(at(2024, 5, 1, 12, 0, 0), paths::taken_at_from_file_name("IMG-20240501-WA0007.jpg"));
    assert_eq!(None, paths::taken_at_from_file_name("IMG_0001.JPG"));
    // Digits that look like a date but are not one.
    assert_eq!(None, paths::taken_at_from_file_name("scan_20241399.jpg"));
}

#[test]
fn a_name_is_made_safe_for_every_filesystem() {
    assert_eq!("Summer 2024", paths::safe_name(Some("Summer: 2024"), "x"));
    assert_eq!("a b", paths::safe_name(Some("a/b"), "x"));
    assert_eq!("hidden", paths::safe_name(Some("..hidden"), "x"));
    assert_eq!("trailing", paths::safe_name(Some("trailing. "), "x"));
    assert_eq!("fallback", paths::safe_name(Some("///"), "fallback"));
    assert_eq!("fallback", paths::safe_name(None, "fallback"));
    assert_eq!(120, paths::safe_name(Some(&"a".repeat(300)), "x").len());
}

#[test]
fn only_browser_formats_are_served_as_they_are() {
    assert!(paths::browser_decodable("a.JPG"));
    assert!(paths::browser_decodable("a.webp"));
    assert!(!paths::browser_decodable("a.heic"));
    assert!(!paths::browser_decodable("a.dng"));
    assert_eq!("image/heic", paths::mime_type_of("a.HEIC"));
    assert_eq!("video/quicktime", paths::mime_type_of("a.mov"));
}

// ---- what exiftool says (output captured from exiftool 13.55, `-j -n`) ----

#[test]
fn a_camera_jpeg_is_read_in_full() {
    let m = exif::parse(
        r#"[{
          "SourceFile": "src.jpg",
          "DateTimeOriginal": "2024:05:01 12:00:00",
          "OffsetTimeOriginal": "+02:00",
          "ImageWidth": 4000,
          "ImageHeight": 3000,
          "Orientation": 6,
          "Make": "Canon",
          "Model": "EOS R6",
          "LensModel": "RF35mm",
          "FNumber": 2.8,
          "ExposureTime": 0.005,
          "ISO": 400,
          "FocalLength": 35,
          "GPSLatitude": 52.1,
          "GPSLongitude": 5.1
        }]"#,
    );
    assert_eq!(at(2024, 5, 1, 12, 0, 0), m.taken_at);
    assert_eq!(Some(120), m.offset_minutes);
    // Orientation 6 is a quarter turn: the picture is shown 3000 wide and 4000 high.
    assert_eq!(Some(3000), m.width);
    assert_eq!(Some(4000), m.height);
    assert_eq!(Some("Canon"), m.make.as_deref());
    assert_eq!(Some("1/200"), m.exposure_time.as_deref());
    assert_eq!(Some(2.8), m.f_number);
    assert_eq!(Some(400), m.iso);
    assert_eq!(Some(52.1), m.latitude);
    assert_eq!(Some(5.1), m.longitude);
    assert_eq!(None, m.motion_length);
}

#[test]
fn a_video_takes_its_date_and_offset_from_the_quicktime_dates() {
    let m = exif::parse(
        r#"[{"SourceFile":"clip.mov","CreationDate":"2024:05:01 14:00:00+02:00",
          "CreateDate":"2024:05:01 12:00:00+00:00","ImageWidth":1920,"ImageHeight":1080,
          "Rotation":90,"Duration":2.5,"ContentIdentifier":"ABC-123"}]"#,
    );
    // Apple's CreationDate carries the real local time; CreateDate is UTC-based.
    assert_eq!(at(2024, 5, 1, 14, 0, 0), m.taken_at);
    assert_eq!(Some(120), m.offset_minutes);
    assert_eq!(Some(1080), m.width, "a rotated video is portrait");
    assert_eq!(Some(1920), m.height);
    assert_eq!(Some(2500), m.duration_ms);
    assert_eq!(Some("ABC-123"), m.content_identifier.as_deref());
}

#[test]
fn a_clock_that_was_never_set_is_no_date() {
    assert_eq!(None, exif::parse(r#"[{"DateTimeOriginal":"0000:00:00 00:00:00"}]"#).taken_at);
    assert_eq!(None, exif::parse(r#"[{"DateTimeOriginal":"2024:13:45 99:00:00"}]"#).taken_at);
}

#[test]
fn a_gps_without_a_fix_is_no_place() {
    let m = exif::parse(r#"[{"GPSLatitude":0,"GPSLongitude":0}]"#);
    assert_eq!(None, m.latitude);
    assert_eq!(None, m.longitude);
    // Half a coordinate is none.
    assert_eq!(None, exif::parse(r#"[{"GPSLatitude":52.1}]"#).latitude);
}

#[test]
fn a_motion_photo_says_how_long_its_clip_is() {
    assert_eq!(Some(123_456), exif::parse(r#"[{"MicroVideo":1,"MicroVideoOffset":123456}]"#).motion_length);
    // The newer container directory: the length of the item whose semantic is MotionPhoto.
    assert_eq!(
        Some(98_765),
        exif::parse(
            r#"[{"MotionPhoto":1,"DirectoryItemSemantic":["Primary","MotionPhoto"],"DirectoryItemLength":[0,98765]}]"#
        )
        .motion_length
    );
}

#[test]
fn what_exiftool_cannot_read_yields_nothing_rather_than_an_error() {
    assert_eq!(PhotoMetadata::default(), exif::parse(""));
    assert_eq!(PhotoMetadata::default(), exif::parse("[]"));
    assert_eq!(PhotoMetadata::default(), exif::parse("not json"));
    assert_eq!(None, exif::parse(r#"[{"SourceFile":"bad.jpg"}]"#).taken_at);
}

#[test]
fn exposure_times_read_like_a_camera_shows_them() {
    assert_eq!(Some("1/200"), exif::exposure(Some(0.005)).as_deref());
    assert_eq!(Some("1/30"), exif::exposure(Some(1.0 / 30.0)).as_deref());
    assert_eq!(Some("2"), exif::exposure(Some(2.0)).as_deref());
    assert_eq!(Some("2.5"), exif::exposure(Some(2.5)).as_deref());
    assert_eq!(None, exif::exposure(Some(0.0)));
    assert_eq!(None, exif::exposure(None));
}

#[test]
fn offsets_in_every_notation() {
    assert_eq!(Some(120), exif::parse_offset(Some("+02:00")));
    assert_eq!(Some(-330), exif::parse_offset(Some("-0530")));
    assert_eq!(Some(0), exif::parse_offset(Some("Z")));
    assert_eq!(None, exif::parse_offset(Some("")));
    assert_eq!(None, exif::parse_offset(Some("nonsense")));
}

#[test]
fn the_arguments_ask_for_json_with_plain_numbers() {
    assert_eq!(["-j", "-n"], exif::EXIFTOOL_ARGUMENTS[..2]);
}
