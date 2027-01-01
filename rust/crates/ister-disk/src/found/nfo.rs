//! NFO_FILE_FOUND: what an nfo file says about the movie, show, episode, artist, album, author
//! or book its path stands for, as a metadata row of that item.
//!
//! The item is found or made from the path first, whether or not the file can be read: the nfo
//! of an episode may well be scanned before the episode's video.

use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::Directory;
use ister_domain::{book_series, scanner};
use ister_wire::EventType;
use ister_wire::enums::SearchEntityType;
use ister_wire::messages::NfoFileFoundData;
use sqlx::PgConnection;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::metadata::{self, Owner, first_of_year};
use super::to_iso3;
use crate::activity::Subject;
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::nfo::{self, AlbumNfo};
use crate::path_strings;
use crate::scanner::{BookPathObject, MusicPathObject, PathObject};
use crate::store::{self, DirectoryContext};
use crate::text;
use crate::types::{DirType, LibraryType};

pub struct NfoFileFoundHandler {
    deps: DiskDeps,
}

impl NfoFileFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

/// What the path of an nfo file says it describes.
#[derive(Debug, Clone, PartialEq)]
enum Target {
    Artist { name: String, year: i32 },
    Album { artist: String, artist_year: i32, name: String, year: i32 },
    Author { name: String, year: i32 },
    Book { author: String, author_year: i32, name: String, year: i32 },
    Movie { name: String, year: i32 },
    Show { name: String, year: i32 },
    Episode { show: String, year: i32, season: i32, episode: i32 },
}

/// A music library has artist.nfo and album.nfo; a book library uses the same two for the author
/// and the book; everywhere else the path is read as that of a movie or a show.
fn target_of(ctx: &DirectoryContext, path: &str) -> Option<Target> {
    match ctx.library_type() {
        Some(LibraryType::Music) => {
            let music = MusicPathObject::guess(&ctx.directory.path, path);
            match music.dir_type {
                DirType::Artist => Some(Target::Artist { name: music.artist_name?, year: music.artist_year }),
                DirType::Album => Some(Target::Album {
                    artist: music.artist_name?,
                    artist_year: music.artist_year,
                    name: music.album_name?,
                    year: music.album_year,
                }),
                _ => None,
            }
        }
        Some(LibraryType::Book) => {
            let book = BookPathObject::guess(&ctx.directory.path, path);
            match book.dir_type {
                DirType::Artist => Some(Target::Author { name: book.author_name?, year: book.author_year }),
                DirType::Album => Some(Target::Book {
                    author: book.author_name?,
                    author_year: book.author_year,
                    name: book.book_name?,
                    year: book.book_year,
                }),
                _ => None,
            }
        }
        _ => {
            let object = PathObject::parse(path);
            match object.dir_type {
                DirType::Movie => Some(Target::Movie { name: object.name?, year: object.year }),
                DirType::Show => Some(Target::Show { name: object.name?, year: object.year }),
                DirType::Episode => Some(Target::Episode {
                    show: object.name?,
                    year: object.year,
                    season: object.season,
                    episode: object.episode,
                }),
                _ => None,
            }
        }
    }
}

/// The bytes of the nfo, or why there are none.
enum Content {
    Bytes(Vec<u8>),
    Missing,
    Unreadable,
}

impl Content {
    async fn read(deps: &DiskDeps, directory: &Directory, path: &str) -> Self {
        let mut body = match deps.files.open(directory, path).await {
            Ok(body) => body,
            Err(e) if e.is_not_found() => return Content::Missing,
            Err(e) => {
                tracing::warn!("Cannot read nfo {path}: {e}");
                return Content::Unreadable;
            }
        };
        let mut bytes = Vec::new();
        match body.read_to_end(&mut bytes).await {
            Ok(_) => Content::Bytes(bytes),
            Err(e) => {
                tracing::warn!("Cannot read nfo {path}: {e}");
                Content::Unreadable
            }
        }
    }

    fn parse<T>(&self, path: &str, parser: fn(&[u8]) -> Option<T>) -> Option<T> {
        match self {
            Content::Bytes(bytes) => parser(bytes),
            Content::Missing => {
                tracing::error!("Something went wrong when nfo parsing: {path}");
                None
            }
            Content::Unreadable => None,
        }
    }
}

/// The release date of an album.nfo: its date, else January first of its year.
fn released(album: &AlbumNfo) -> Option<NaiveDate> {
    album.releasedate.or_else(|| first_of_year(album.year))
}

/// The nfo's own row in `other_path_file_entity` points at the metadata it gave.
async fn link(conn: &mut PgConnection, directory_id: Uuid, path: &str, metadata_id: Uuid) -> sqlx::Result<()> {
    sqlx::query(
        "update other_path_file_entity set metadata_entity_id = $1, date_updated = $2
         where directory_entity_id = $3 and path = $4 and metadata_entity_id is distinct from $1",
    )
    .bind(metadata_id)
    .bind(Utc::now())
    .bind(directory_id)
    .bind(path)
    .execute(conn)
    .await?;
    Ok(())
}

#[async_trait]
impl Handler for NfoFileFoundHandler {
    type Message = NfoFileFoundData;

    fn handles(&self) -> EventType {
        EventType::NfoFileFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let ctx = store::directory_context(&self.deps.pool, message.directory_entity_uuid).await?;
        let path = message.path.as_deref().ok_or_else(|| HandlerError::permanent("an nfo without a path"))?;
        Subject::of_directory(&ctx).with_title(path_strings::file_name(path)).report();
        let Some(target) = target_of(&ctx, path) else { return Ok(()) };
        let library_id = ctx.library_id()?;
        let content = Content::read(&self.deps, &ctx.directory, path).await;
        let source_uri = format!("file://{path}");
        let directory_id = ctx.directory.id;

        let mut events = Events::new();
        let mut tx = self.deps.pool.begin().await?;
        match target {
            Target::Artist { name, year } | Target::Author { name, year } => {
                let person = scanner::get_or_create_person(&mut tx, events.domain(), library_id, &name, year).await?;
                if let Some(parsed) = content.parse(path, nfo::parse_artist) {
                    let id = metadata::upsert(&mut tx, Owner::Person(person.id), &source_uri, |texts| {
                        texts.title = parsed.name.or(Some(name));
                        texts.description = parsed.biography;
                        texts.genre = parsed.genre;
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    events.domain().search_index(SearchEntityType::Person, person.id);
                }
            }
            Target::Album { artist, artist_year, name, year } => {
                let person =
                    scanner::get_or_create_person(&mut tx, events.domain(), library_id, &artist, artist_year).await?;
                let album =
                    scanner::get_or_create_album(&mut tx, events.domain(), library_id, person.id, &name, year).await?;
                if let Some(parsed) = content.parse(path, nfo::parse_album) {
                    let released = released(&parsed);
                    let id = metadata::upsert(&mut tx, Owner::Album(album.id), &source_uri, |texts| {
                        texts.title = parsed.title.or(Some(name));
                        texts.description = parsed.review;
                        texts.released = released;
                        texts.genre = parsed.genre;
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    events.domain().search_index(SearchEntityType::Album, album.id);
                }
            }
            Target::Book { author, author_year, name, year } => {
                let person =
                    scanner::get_or_create_person(&mut tx, events.domain(), library_id, &author, author_year).await?;
                let mut book =
                    scanner::get_or_create_book(&mut tx, events.domain(), library_id, person.id, &name, year).await?;
                if let Some(parsed) = content.parse(path, nfo::parse_album) {
                    let released = released(&parsed);
                    let id = metadata::upsert(&mut tx, Owner::Book(book.id), &source_uri, |texts| {
                        texts.title = parsed.title.clone().or(Some(name));
                        texts.description = parsed.review.clone();
                        texts.released = released;
                        texts.genre = parsed.genre.clone();
                        texts.language = to_iso3(parsed.language.as_deref());
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    if let Some(set_name) = parsed.set_name.as_deref().filter(|set| !text::is_blank(set)) {
                        let index = nfo::series_index(Some(set_name), parsed.title.as_deref(), parsed.review.as_deref());
                        book_series::assign_from_nfo(&mut tx, events.domain(), &mut book, Some(set_name), index).await?;
                    }
                    scanner::refresh_book_release_year(&mut tx, &mut book).await?;
                    events.domain().search_index(SearchEntityType::Book, book.id);
                }
            }
            Target::Movie { name, year } => {
                let movie = scanner::get_or_create_movie(&mut tx, events.domain(), library_id, &name, year).await?;
                if let Some(parsed) = content.parse(path, nfo::parse_movie) {
                    let id = metadata::upsert(&mut tx, Owner::Movie(movie.id), &source_uri, |texts| {
                        texts.title = parsed.title;
                        texts.description = parsed.plot;
                        texts.released = parsed.premiered;
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    events.domain().search_index(SearchEntityType::Movie, movie.id);
                }
            }
            Target::Show { name, year } => {
                let show = scanner::get_or_create_show(&mut tx, events.domain(), library_id, &name, year).await?;
                if let Some(parsed) = content.parse(path, nfo::parse_show) {
                    let id = metadata::upsert(&mut tx, Owner::Show(show.id), &source_uri, |texts| {
                        texts.title = parsed.title;
                        texts.description = parsed.plot;
                        texts.released = parsed.premiered;
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    events.domain().search_index(SearchEntityType::Show, show.id);
                }
            }
            Target::Episode { show, year, season, episode } => {
                let row =
                    scanner::get_or_create_episode(&mut tx, events.domain(), library_id, &show, year, season, episode)
                        .await?;
                if let Some(parsed) = content.parse(path, nfo::parse_episode) {
                    let id = metadata::upsert(&mut tx, Owner::Episode(row.id), &source_uri, |texts| {
                        texts.title = parsed.title;
                        texts.description = parsed.plot;
                        texts.released = parsed.aired;
                    })
                    .await?;
                    link(&mut tx, directory_id, path, id).await?;
                    events.domain().search_index(SearchEntityType::Episode, row.id);
                }
            }
        }
        tx.commit().await?;
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
