use ister_disk::scanner::BookPathObject;
use ister_disk::{DirType, FileType};

const ROOT: &str = "/books";

#[test]
fn author_directory() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("Tommy Wieringa"), subject.author_name.as_deref());
    assert_eq!(0, subject.author_year);
}

#[test]
fn author_directory_with_dots_in_name_is_not_mistaken_for_a_file() {
    let subject = BookPathObject::parse(ROOT, "/books/J.K. Rowling", true);
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("J.K. Rowling"), subject.author_name.as_deref());
}

#[test]
fn book_directory_with_dots_in_name_is_not_mistaken_for_a_file() {
    let subject = BookPathObject::parse(ROOT, "/books/J.K. Rowling/Boek dl. 1", true);
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("J.K. Rowling"), subject.author_name.as_deref());
    assert_eq!(Some("Boek dl. 1"), subject.book_name.as_deref());
}

#[test]
fn epub_under_author_with_dots_in_name() {
    let subject = BookPathObject::guess(ROOT, "/books/J.K. Rowling/Harry Potter en de steen der wijzen.epub");
    assert_eq!(FileType::Epub, subject.file_type);
    assert_eq!(Some("J.K. Rowling"), subject.author_name.as_deref());
    assert_eq!(Some("Harry Potter en de steen der wijzen"), subject.book_name.as_deref());
}

#[test]
fn chapter_under_author_with_dots_in_name() {
    let subject =
        BookPathObject::guess(ROOT, "/books/J.K. Rowling/Harry Potter en de steen der wijzen/003_Hoofdstuk_1.mp3");
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(Some("J.K. Rowling"), subject.author_name.as_deref());
    assert_eq!(Some("Harry Potter en de steen der wijzen"), subject.book_name.as_deref());
    assert_eq!(3, subject.chapter_number);
}

#[test]
fn author_directory_with_birth_year() {
    let subject = BookPathObject::guess(ROOT, "/books/John Flanagan (1944)");
    assert_eq!(DirType::Artist, subject.dir_type);
    assert_eq!(Some("John Flanagan"), subject.author_name.as_deref());
    assert_eq!(1944, subject.author_year);
}

#[test]
fn epub_directly_under_author() {
    let subject =
        BookPathObject::guess(ROOT, "/books/John Flanagan (1944)/De Grijze Jager - De brandende brug.epub");
    assert_eq!(FileType::Epub, subject.file_type);
    assert_eq!(Some("John Flanagan"), subject.author_name.as_deref());
    assert_eq!(1944, subject.author_year);
    assert_eq!(Some("De Grijze Jager - De brandende brug"), subject.book_name.as_deref());
    assert_eq!(0, subject.book_year);
}

#[test]
fn karaoke_suffix_is_stripped_from_book_name_only() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen (karaoke).epub");
    assert_eq!(FileType::Epub, subject.file_type);
    assert_eq!(Some("Dit zijn de namen"), subject.book_name.as_deref());
}

#[test]
fn karaoke_suffix_with_year_is_stripped_in_any_order() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen (2012) (karaoke).epub");
    assert_eq!(Some("Dit zijn de namen"), subject.book_name.as_deref());
    assert_eq!(2012, subject.book_year);
}

#[test]
fn book_directory() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
    assert_eq!(Some("Dit zijn de namen"), subject.book_name.as_deref());
}

#[test]
fn zero_based_underscore_chapter_number() {
    let subject =
        BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen/000_Dit_zijn_de_namen_door_.mp3");
    assert_eq!(DirType::Album, subject.dir_type);
    assert_eq!(FileType::Audio, subject.file_type);
    assert_eq!(Some("Dit zijn de namen"), subject.book_name.as_deref());
    assert_eq!(0, subject.chapter_number);
}

#[test]
fn chapter_number_formats() {
    for (file_name, expected) in [
        ("005_Hoofdstuk_1_Het_echte_d.mp3", 5),
        ("01 - Chapter one.mp3", 1),
        ("12. Chapter twelve.mp3", 12),
        ("047_Boekgegevens.mp3", 47),
    ] {
        let subject = BookPathObject::guess(ROOT, &format!("/books/Author/Book/{file_name}"));
        assert_eq!(FileType::Audio, subject.file_type, "{file_name}");
        assert_eq!(expected, subject.chapter_number, "{file_name}");
    }
}

#[test]
fn cover_image_in_book_directory() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen/cover.jpg");
    assert_eq!(FileType::Image, subject.file_type);
    assert_eq!(DirType::Album, subject.dir_type);
}

#[test]
fn album_nfo_in_book_directory() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen/album.nfo");
    assert_eq!(FileType::Nfo, subject.file_type);
    assert_eq!(DirType::Album, subject.dir_type);
}

#[test]
fn artist_nfo_at_author_level() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/artist.nfo");
    assert_eq!(FileType::Nfo, subject.file_type);
    assert_eq!(DirType::Artist, subject.dir_type);
}

#[test]
fn epub_inside_book_directory_takes_name_from_directory() {
    let subject = BookPathObject::guess(ROOT, "/books/Owl (1950)/Night Flight (2015)/Night Flight.epub");
    assert_eq!(FileType::Epub, subject.file_type);
    assert_eq!(Some("Night Flight"), subject.book_name.as_deref());
    assert_eq!(2015, subject.book_year);
}

#[test]
fn unknown_file_is_ignored() {
    let subject = BookPathObject::guess(ROOT, "/books/Tommy Wieringa/Dit zijn de namen/notes.txt");
    assert_eq!(FileType::None, subject.file_type);
}

#[test]
fn path_outside_root_is_ignored() {
    let subject = BookPathObject::guess(ROOT, "/music/Artist/Album/01 - Track.mp3");
    assert_eq!(DirType::None, subject.dir_type);
    assert_eq!(FileType::None, subject.file_type);
}
