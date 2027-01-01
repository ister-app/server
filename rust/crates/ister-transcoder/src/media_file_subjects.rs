//! Describes a media file for the activity screen: the file name as subject (with "S06E22" in
//! front for an episode), the show, movie, album, book or podcast it belongs to as context, and
//! the directory and library it lives in.
//!
//! One read-only query per description, on a connection that goes back to the pool before the
//! transcode starts: an FFmpeg pass runs for the length of a film and holds no connection.

use ister_core::activity;
use ister_db::PgPool;
use sqlx::Row;
use sqlx::postgres::PgRow;
use uuid::Uuid;

pub const SHOW: &str = "show";
pub const MOVIE: &str = "movie";
pub const ALBUM: &str = "album";
pub const BOOK: &str = "book";
pub const PODCAST: &str = "podcast";

/// Everything the activity screen can show about one work item; any part may be missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subject {
    pub title: Option<String>,
    pub context_type: Option<&'static str>,
    pub context_id: Option<String>,
    pub context: Option<String>,
    pub directory: Option<String>,
    pub library: Option<String>,
}

impl Subject {
    /// Tells the activity screen; does nothing outside the handling of a message.
    pub fn report(&self) {
        if let Some(title) = &self.title {
            activity::subject(title.clone());
        }
        if let Some(kind) = self.context_type {
            activity::context(kind, self.context_id.as_deref().unwrap_or(""), self.context.as_deref().unwrap_or(""));
        }
        if self.directory.is_some() || self.library.is_some() {
            activity::directory(self.directory.as_deref(), self.library.as_deref());
        }
    }

    fn with_context(mut self, kind: &'static str, id: Uuid, title: Option<String>) -> Self {
        self.context_type = Some(kind);
        self.context_id = Some(id.to_string());
        self.context = title;
        self
    }
}

/// The media file with everything a description names. What a file belongs to is decided in
/// [`subject_of`], in one order for every file; a book is the file's own or its chapter's.
const DESCRIBE: &str = "
    select mf.path,
           d.name as directory, l.name as library,
           e.number as episode_number, se.number as season_number, sh.id as show_id, sh.name as show_name,
           m.id as movie_id, m.name as movie_name, m.release_year as movie_year,
           al.id as album_id, al.name as album_name, alp.name as album_artist,
           b.id as book_id, b.title as book_title, b.name as book_name, bp.name as book_author,
           p.id as podcast_id, p.title as podcast_title
      from media_file_entity mf
      join directory_entity d on d.id = mf.directory_entity_id
      left join library_entity l on l.id = d.library_entity_id
      left join episode_entity e on e.id = mf.episode_entity_id
      left join season_entity se on se.id = e.season_entity_id
      left join show_entity sh on sh.id = e.show_entity_id
      left join movie_entity m on m.id = mf.movie_entity_id
      left join track_entity t on t.id = mf.track_entity_id
      left join album_entity al on al.id = t.album_entity_id
      left join person_entity alp on alp.id = al.person_entity_id
      left join chapter_entity ch on ch.id = mf.chapter_entity_id
      left join book_entity b on b.id = coalesce(mf.book_entity_id, ch.book_entity_id)
      left join person_entity bp on bp.id = b.person_entity_id
      left join podcast_episode_entity pe on pe.id = mf.podcast_episode_entity_id
      left join podcast_entity p on p.id = pe.podcast_entity_id
     where mf.id = $1";

/// Looks media files up for the activity screen.
#[derive(Clone)]
pub struct MediaFileSubjects {
    pool: PgPool,
}

impl MediaFileSubjects {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The subject of a media file; `None` when the row is gone. Never fails: the description
    /// is what the activity screen shows, and a failure here must not fail the transcode that
    /// was asked for.
    pub async fn describe(&self, media_file_id: Uuid) -> Option<Subject> {
        match self.look_up(media_file_id).await {
            Ok(subject) => subject,
            Err(error) => {
                tracing::warn!("Could not describe mediaFileId={media_file_id} for the activity screen: {error}");
                None
            }
        }
    }

    /// The subject for the media file id of a pass key; `None` for a key that is no id or a row
    /// that is gone. Pass keys are strings because not every pass is keyed by a media file.
    pub async fn describe_key(&self, media_file_id: &str) -> Option<Subject> {
        self.describe(media_file_id_of(media_file_id)?).await
    }

    async fn look_up(&self, media_file_id: Uuid) -> sqlx::Result<Option<Subject>> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("set transaction read only").execute(&mut *transaction).await?;
        let row = sqlx::query(DESCRIBE).bind(media_file_id).fetch_optional(&mut *transaction).await?;
        transaction.commit().await?;
        row.as_ref().map(subject_of).transpose()
    }
}

/// An id in the form it is written in; a rendition label or any other key is none.
fn media_file_id_of(key: &str) -> Option<Uuid> {
    if key.len() != 36 {
        return None;
    }
    Uuid::try_parse(key).ok()
}

fn subject_of(row: &PgRow) -> sqlx::Result<Subject> {
    let path: String = row.try_get("path")?;
    let name = file_name(&path).to_string();
    let base = Subject {
        directory: Some(row.try_get("directory")?),
        library: row.try_get("library")?,
        ..Subject::default()
    };
    let (subject, title) = if let Some(show_id) = row.try_get::<Option<Uuid>, _>("show_id")? {
        let season: Option<i32> = row.try_get("season_number")?;
        let episode: i32 = row.try_get::<Option<i32>, _>("episode_number")?.unwrap_or_default();
        let title = join(Some(&episode_code(season, episode)), Some(&name), " · ");
        (base.with_context(SHOW, show_id, row.try_get("show_name")?), title)
    } else if let Some(movie_id) = row.try_get::<Option<Uuid>, _>("movie_id")? {
        let movie: String = row.try_get::<Option<String>, _>("movie_name")?.unwrap_or_default();
        let year: i32 = row.try_get::<Option<i32>, _>("movie_year")?.unwrap_or_default();
        let context = if year > 0 { format!("{movie} ({year})") } else { movie };
        (base.with_context(MOVIE, movie_id, Some(context)), Some(name))
    } else if let Some(album_id) = row.try_get::<Option<Uuid>, _>("album_id")? {
        let artist: Option<String> = row.try_get("album_artist")?;
        let album: Option<String> = row.try_get("album_name")?;
        (base.with_context(ALBUM, album_id, join(artist.as_deref(), album.as_deref(), " – ")), Some(name))
    } else if let Some(book_id) = row.try_get::<Option<Uuid>, _>("book_id")? {
        let author: Option<String> = row.try_get("book_author")?;
        let title: Option<String> = row.try_get("book_title")?;
        let book = match title.filter(|title| !title.trim().is_empty()) {
            Some(title) => Some(title),
            None => row.try_get("book_name")?,
        };
        (base.with_context(BOOK, book_id, join(author.as_deref(), book.as_deref(), " – ")), Some(name))
    } else if let Some(podcast_id) = row.try_get::<Option<Uuid>, _>("podcast_id")? {
        (base.with_context(PODCAST, podcast_id, row.try_get("podcast_title")?), Some(name))
    } else {
        (base, Some(name))
    };
    Ok(Subject { title, ..subject })
}

/// "S06E22": zero-padded, so that the codes sort and line up.
fn episode_code(season: Option<i32>, episode: i32) -> String {
    match season {
        Some(season) => format!("S{season:02}E{episode:02}"),
        None => format!("E{episode:02}"),
    }
}

/// The last name of a path or of an `s3://bucket/key`; the path itself when it has none.
fn file_name(path: &str) -> &str {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

/// Both parts around the separator, or the one that says something.
fn join(a: Option<&str>, b: Option<&str>, separator: &str) -> Option<String> {
    let blank = |text: &str| text.trim().is_empty();
    match (a, b) {
        (Some(a), Some(b)) if !blank(a) && !blank(b) => Some(format!("{a}{separator}{b}")),
        (Some(a), b) if blank(a) => b.map(str::to_string),
        (None, b) => b.map(str::to_string),
        (Some(a), _) => Some(a.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;

    struct Library {
        db: TestDb,
        library: Uuid,
        directory: Uuid,
    }

    impl Library {
        /// The directory "movies" of the library "Movies".
        async fn create() -> Option<Self> {
            let db = TestDb::create().await?;
            let (node, library, directory) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), 'node', 'http://node')")
                .bind(node)
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query(
                "insert into library_entity (id, date_created, date_updated, library_type, name)
                 values ($1, now(), now(), 'MOVIE', 'Movies')",
            )
            .bind(library)
            .execute(&db.pool)
            .await
            .unwrap();
            sqlx::query(
                "insert into directory_entity (id, date_created, date_updated, node_entity_id, library_entity_id, name, path, directory_type)
                 values ($1, now(), now(), $2, $3, 'movies', '/media/movies', 'LIBRARY')",
            )
            .bind(directory)
            .bind(node)
            .bind(library)
            .execute(&db.pool)
            .await
            .unwrap();
            Some(Self { db, library, directory })
        }

        fn subjects(&self) -> MediaFileSubjects {
            MediaFileSubjects::new(self.db.pool.clone())
        }

        /// Inserts a row with `id, date_created, date_updated` in front of the given columns.
        async fn insert(&self, table: &str, columns: &str, values: &str, ids: &[Uuid]) -> Uuid {
            let id = Uuid::new_v4();
            let statement = format!(
                "insert into {table} (id, date_created, date_updated, {columns}) values ($1, now(), now(), {values})"
            );
            let mut query = sqlx::query(ister_db::sql(statement)).bind(id);
            for other in ids {
                query = query.bind(other);
            }
            query.execute(&self.db.pool).await.unwrap();
            id
        }

        /// A media file in the directory, belonging to `owner` through `column` when given.
        async fn media_file(&self, path: &str, owner: Option<(&str, Uuid)>) -> Uuid {
            let quoted = path.replace('\'', "''");
            match owner {
                Some((column, owner)) => {
                    self.insert(
                        "media_file_entity",
                        &format!("directory_entity_id, path, size, {column}"),
                        &format!("$2, '{quoted}', 1, $3"),
                        &[self.directory, owner],
                    )
                    .await
                }
                None => {
                    self.insert(
                        "media_file_entity",
                        "directory_entity_id, path, size",
                        &format!("$2, '{quoted}', 1"),
                        &[self.directory],
                    )
                    .await
                }
            }
        }

        async fn person(&self, name: &str) -> Uuid {
            self.insert("person_entity", "name", &format!("'{name}'"), &[]).await
        }
    }

    #[tokio::test]
    async fn describes_the_file_with_its_directory_and_library() {
        let Some(library) = Library::create().await else { return };
        let media_file = library.media_file("/media/movies/Big Movie (2020).mkv", None).await;

        let described = library.subjects().describe(media_file).await.unwrap();

        assert_eq!(described.title.as_deref(), Some("Big Movie (2020).mkv"));
        assert_eq!(described.directory.as_deref(), Some("movies"));
        assert_eq!(described.library.as_deref(), Some("Movies"));
        assert_eq!((described.context_type, described.context_id, described.context), (None, None, None));
        library.db.close().await;
    }

    /// The lookup reads and nothing else, on a connection that is back in the pool when the
    /// description is: what follows it is an FFmpeg pass.
    #[tokio::test]
    async fn looks_the_file_up_read_only_and_holds_no_connection_afterwards() {
        let Some(library) = Library::create().await else { return };
        let media_file = library.media_file("/media/movies/Big Movie (2020).mkv", None).await;

        library.subjects().describe(media_file).await.unwrap();

        // a connection goes back to the pool a moment after the transaction that held it ends
        for _ in 0..200 {
            if library.db.pool.num_idle() == library.db.pool.size() as usize {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(library.db.pool.num_idle(), library.db.pool.size() as usize);
        library.db.close().await;
    }

    /// The description is cosmetic; it must never take the transcode down with it.
    #[tokio::test]
    async fn swallows_a_lookup_failure() {
        let Some(library) = Library::create().await else { return };
        let media_file = library.media_file("/media/movies/Big Movie (2020).mkv", None).await;
        let subjects = library.subjects();
        library.db.pool.close().await;

        assert_eq!(subjects.describe(media_file).await, None);
        library.db.close().await;
    }

    #[tokio::test]
    async fn empty_for_a_missing_row() {
        let Some(library) = Library::create().await else { return };

        assert_eq!(library.subjects().describe(Uuid::new_v4()).await, None);
        library.db.close().await;
    }

    #[tokio::test]
    async fn empty_for_a_non_uuid_pass_key_without_touching_the_database() {
        let Some(library) = Library::create().await else { return };
        let subjects = library.subjects();
        // a closed pool answers every query with an error, and that would be logged as one
        library.db.pool.close().await;

        assert_eq!(subjects.describe_key("video_720p").await, None);
        assert_eq!(media_file_id_of("video_720p"), None);
        library.db.close().await;
    }

    #[tokio::test]
    async fn accepts_a_pass_key_that_is_a_media_file_id() {
        let Some(library) = Library::create().await else { return };
        let media_file = library.media_file("/media/movies/Big Movie (2020).mkv", None).await;

        let described = library.subjects().describe_key(&media_file.to_string()).await.unwrap();

        assert_eq!(described.title.as_deref(), Some("Big Movie (2020).mkv"));
        library.db.close().await;
    }

    #[tokio::test]
    async fn an_episode_is_under_its_show_with_its_code_in_front() {
        let Some(library) = Library::create().await else { return };
        let show = library.insert("show_entity", "library_entity_id, name, release_year", "$2, 'Seinfeld', 1989", &[library.library]).await;
        let season = library.insert("season_entity", "show_entity_id, number", "$2, 6", &[show]).await;
        let episode =
            library.insert("episode_entity", "show_entity_id, season_entity_id, number", "$2, $3, 22", &[show, season]).await;
        let media_file = library.media_file("/media/movies/Seinfeld/s06e22.mkv", Some(("episode_entity_id", episode))).await;

        let described = library.subjects().describe(media_file).await.unwrap();

        assert_eq!(described, Subject {
            title: Some("S06E22 · s06e22.mkv".to_string()),
            context_type: Some(SHOW),
            context_id: Some(show.to_string()),
            context: Some("Seinfeld".to_string()),
            directory: Some("movies".to_string()),
            library: Some("Movies".to_string()),
        });
        library.db.close().await;
    }

    #[tokio::test]
    async fn a_movie_is_the_context_with_its_year_when_it_has_one() {
        let Some(library) = Library::create().await else { return };
        let with_year = library.insert("movie_entity", "library_entity_id, name, release_year", "$2, 'Big Movie', 2020", &[library.library]).await;
        let without = library.insert("movie_entity", "library_entity_id, name, release_year", "$2, 'Undated', 0", &[library.library]).await;
        let first = library.media_file("/media/movies/Big Movie (2020)/film.mkv", Some(("movie_entity_id", with_year))).await;
        let second = library.media_file("/media/movies/Undated/film.mkv", Some(("movie_entity_id", without))).await;

        let described = library.subjects().describe(first).await.unwrap();
        assert_eq!(described.title.as_deref(), Some("film.mkv"));
        assert_eq!(
            (described.context_type, described.context_id, described.context.as_deref()),
            (Some(MOVIE), Some(with_year.to_string()), Some("Big Movie (2020)"))
        );
        assert_eq!(library.subjects().describe(second).await.unwrap().context.as_deref(), Some("Undated"));
        library.db.close().await;
    }

    #[tokio::test]
    async fn a_track_is_under_its_album_with_the_artist_in_front() {
        let Some(library) = Library::create().await else { return };
        let artist = library.person("Olivia Rodrigo").await;
        let album = library
            .insert("album_entity", "library_entity_id, person_entity_id, name, release_year", "$2, $3, 'GUTS', 2023", &[library.library, artist])
            .await;
        let track = library
            .insert("track_entity", "person_entity_id, album_entity_id, number, disc_number", "$2, $3, 1, 1", &[artist, album])
            .await;
        let media_file = library.media_file("/media/movies/01 - all-american bitch.flac", Some(("track_entity_id", track))).await;

        let described = library.subjects().describe(media_file).await.unwrap();

        assert_eq!(described.title.as_deref(), Some("01 - all-american bitch.flac"));
        assert_eq!(
            (described.context_type, described.context_id, described.context.as_deref()),
            (Some(ALBUM), Some(album.to_string()), Some("Olivia Rodrigo – GUTS"))
        );
        library.db.close().await;
    }

    #[tokio::test]
    async fn an_epub_and_an_audiobook_chapter_are_under_the_same_book() {
        let Some(library) = Library::create().await else { return };
        let author = library.person("Frank Herbert").await;
        let titled = library
            .insert(
                "book_entity",
                "library_entity_id, person_entity_id, name, release_year, path_year, title",
                "$2, $3, 'Dune (1965)', 1965, 1965, 'Dune'",
                &[library.library, author],
            )
            .await;
        let untitled = library
            .insert("book_entity", "library_entity_id, name, release_year, path_year, title", "$2, 'Anonymous Tales', 0, 0, ' '", &[library.library])
            .await;
        let chapter =
            library.insert("chapter_entity", "person_entity_id, book_entity_id, number", "$2, $3, 1", &[author, titled]).await;
        let epub = library.media_file("/media/movies/Frank Herbert/Dune.epub", Some(("book_entity_id", titled))).await;
        let mp3 = library.media_file("/media/movies/Frank Herbert/Dune/001_Chapter.mp3", Some(("chapter_entity_id", chapter))).await;
        let tales = library.media_file("/media/movies/Anonymous Tales.epub", Some(("book_entity_id", untitled))).await;

        let subjects = library.subjects();
        let described = subjects.describe(epub).await.unwrap();
        assert_eq!(described.title.as_deref(), Some("Dune.epub"));
        assert_eq!(
            (described.context_type, described.context_id, described.context.as_deref()),
            (Some(BOOK), Some(titled.to_string()), Some("Frank Herbert – Dune"))
        );
        let described = subjects.describe(mp3).await.unwrap();
        assert_eq!(described.title.as_deref(), Some("001_Chapter.mp3"));
        assert_eq!(
            (described.context_type, described.context_id, described.context.as_deref()),
            (Some(BOOK), Some(titled.to_string()), Some("Frank Herbert – Dune"))
        );
        // no author and a blank title: the name of the folder is all there is
        assert_eq!(subjects.describe(tales).await.unwrap().context.as_deref(), Some("Anonymous Tales"));
        library.db.close().await;
    }

    #[tokio::test]
    async fn a_podcast_download_is_under_its_podcast() {
        let Some(library) = Library::create().await else { return };
        let podcast = library
            .insert("podcast_entity", "library_entity_id, feed_url, title, active", "$2, 'https://feed.example/rss', 'The Daily', true", &[library.library])
            .await;
        let episode = library
            .insert(
                "podcast_episode_entity",
                "podcast_entity_id, guid, enclosure_url, duration_hint_in_milliseconds",
                "$2, 'guid-1', 'https://feed.example/1.mp3', 0",
                &[podcast],
            )
            .await;
        let media_file = library.media_file("/cache/podcasts/1.mp3", Some(("podcast_episode_entity_id", episode))).await;

        let described = library.subjects().describe(media_file).await.unwrap();

        assert_eq!(described.title.as_deref(), Some("1.mp3"));
        assert_eq!(
            (described.context_type, described.context_id, described.context.as_deref()),
            (Some(PODCAST), Some(podcast.to_string()), Some("The Daily"))
        );
        library.db.close().await;
    }

    #[test]
    fn the_title_is_the_last_name_of_a_path_or_an_object_key() {
        assert_eq!(file_name("/media/movies/Big Movie (2020).mkv"), "Big Movie (2020).mkv");
        assert_eq!(file_name("s3://bucket/shows/Seinfeld/s06e22.mkv"), "s06e22.mkv");
        assert_eq!(file_name("film.mkv"), "film.mkv");
        assert_eq!(file_name("/media/movies/"), "movies");
        assert_eq!(file_name("/"), "/");
    }

    #[test]
    fn two_parts_are_joined_and_a_blank_one_is_left_out() {
        assert_eq!(join(Some("a"), Some("b"), " – ").as_deref(), Some("a – b"));
        assert_eq!(join(Some(" "), Some("b"), " – ").as_deref(), Some("b"));
        assert_eq!(join(None, Some("b"), " – ").as_deref(), Some("b"));
        assert_eq!(join(Some("a"), Some(""), " – ").as_deref(), Some("a"));
        assert_eq!(join(Some("a"), None, " – ").as_deref(), Some("a"));
        assert_eq!(join(None, None, " – "), None);
        assert_eq!(episode_code(Some(6), 22), "S06E22");
        assert_eq!(episode_code(None, 3), "E03");
    }
}
