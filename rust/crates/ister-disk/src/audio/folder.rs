//! The texts of an album or a person were asked for again: what was stored is thrown away, and
//! the NFO and the artwork in their folder on this node are read once more.

use async_trait::async_trait;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::{Album, Directory, Person};
use ister_wire::EventType;
use ister_wire::enums::SearchEntityType;
use ister_wire::messages::{AlbumFoundData, FileScanRequestedData, NfoFileFoundData, PersonFoundData};
use uuid::Uuid;

use crate::activity::{self, Subject};
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::path_strings;
use crate::scan::library::list_shallow;
use crate::scanner::{BookPathObject, MusicPathObject, ScanEntry};
use crate::store::{self, DirectoryContext};
use crate::types::{FileType, LibraryType};

/// The library directories of one library that this node can read: its own local ones and the
/// S3 ones it is attached to.
async fn library_directories(deps: &DiskDeps, library_id: Uuid) -> Result<Vec<DirectoryContext>, HandlerError> {
    let node = deps.node.get_or_create(&deps.pool).await.map_err(anyhow::Error::from)?;
    let columns: String =
        Directory::COLUMNS.split(", ").map(|column| format!("d.{column}")).collect::<Vec<_>>().join(", ");
    let directories: Vec<Directory> = sqlx::query_as(ister_db::sql(format!(
        "select {columns} from directory_entity d
         join directory_node dn on dn.directory_entity_id = d.id
         where dn.node_entity_id = $1 and d.directory_type = 'LIBRARY' and d.library_entity_id = $2
         order by d.name"
    )))
    .bind(node.id)
    .bind(library_id)
    .fetch_all(&deps.pool)
    .await?;
    let mut contexts = Vec::with_capacity(directories.len());
    for directory in directories {
        contexts.push(store::context_of(&deps.pool, directory).await?);
    }
    Ok(contexts)
}

/// Asks for the NFO of a folder to be read again, when the scan registered one.
async fn request_nfo(
    deps: &DiskDeps,
    events: &mut Events,
    ctx: &DirectoryContext,
    nfo_path: String,
) -> Result<(), HandlerError> {
    let registered: bool = sqlx::query_scalar(
        "select exists(select 1 from other_path_file_entity where directory_entity_id = $1 and path = $2)",
    )
    .bind(ctx.directory.id)
    .bind(&nfo_path)
    .fetch_one(&deps.pool)
    .await?;
    if registered {
        let data = NfoFileFoundData {
            event_type: Some(EventType::NfoFileFound),
            directory_entity_uuid: Some(ctx.directory.id),
            path: Some(nfo_path),
            ..Default::default()
        };
        events.push_scoped(EventType::NfoFileFound, &ctx.directory.name, &data);
    }
    Ok(())
}

/// Asks for one file of a folder to be scanned again. The scan finds the row the file already
/// has and links it to what its path stands for.
fn request_scan(events: &mut Events, ctx: &DirectoryContext, file: &ScanEntry) {
    let data = FileScanRequestedData {
        event_type: Some(EventType::FileScanRequested),
        path: Some(file.path.clone()),
        regular_file: Some(true),
        size: file.size,
        last_modified: file.last_modified,
        directory_entity_uuid: Some(ctx.directory.id),
        ..Default::default()
    };
    events.push_scoped(EventType::FileScanRequested, &ctx.directory.name, &data);
}

/// Deletes the texts of one album or person and sends what was collected, in that order: the
/// consumers of those messages write texts of their own, which the delete must not take along.
async fn delete_texts_then_publish(
    deps: &DiskDeps,
    column: &'static str,
    id: Uuid,
    events: Events,
) -> Result<(), HandlerError> {
    let mut tx = deps.pool.begin().await?;
    sqlx::query(ister_db::sql(format!("delete from metadata_entity where {column} = $1")))
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}

pub struct AlbumFoundHandler {
    deps: DiskDeps,
}

impl AlbumFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl Handler for AlbumFoundHandler {
    type Message = AlbumFoundData;

    fn handles(&self) -> EventType {
        EventType::AlbumFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let deps = &self.deps;
        let album: Option<Album> =
            sqlx::query_as(ister_db::sql(format!("select {} from album_entity where id = $1", Album::COLUMNS)))
                .bind(message.album_id)
                .fetch_optional(&deps.pool)
                .await?;
        let Some(album) = album else {
            return Ok(());
        };
        let artist: Option<String> = sqlx::query_scalar("select name from person_entity where id = $1")
            .bind(album.person_entity_id)
            .fetch_optional(&deps.pool)
            .await?;
        let artist = artist.ok_or_else(|| anyhow::anyhow!("Album {} has no artist", album.id))?;

        let mut events = Events::new();
        // The search index follows the removed texts; the NFO that is read again fills it anew.
        events.domain().search_index(SearchEntityType::Album, album.id);
        let folder_name =
            if album.release_year > 0 { format!("{} ({})", album.name, album.release_year) } else { album.name.clone() };
        for ctx in library_directories(deps, album.library_entity_id).await? {
            let folder = path_strings::join(&path_strings::join(&ctx.directory.path, &artist), &folder_name);
            request_nfo(deps, &mut events, &ctx, path_strings::join(&folder, "album.nfo")).await?;
            // The artwork in the folder (cover.jpg, folder.jpg): nothing else looks at the folder
            // again until the next scan of the library.
            for file in list_shallow(deps, &ctx, &folder).await {
                if MusicPathObject::parse(&ctx.directory.path, &file.path, false).file_type == FileType::Image {
                    request_scan(&mut events, &ctx, &file);
                }
            }
        }
        delete_texts_then_publish(deps, "album_entity_id", album.id, events).await
    }
}

pub struct PersonFoundHandler {
    deps: DiskDeps,
}

impl PersonFoundHandler {
    pub fn new(deps: DiskDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl Handler for PersonFoundHandler {
    type Message = PersonFoundData;

    fn handles(&self) -> EventType {
        EventType::PersonFound
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let deps = &self.deps;
        let person: Option<Person> =
            sqlx::query_as(ister_db::sql(format!("select {} from person_entity where id = $1", Person::COLUMNS)))
                .bind(message.person_id)
                .fetch_optional(&deps.pool)
                .await?;
        let Some(person) = person else {
            return Ok(());
        };
        Subject::default()
            .with_title(person.name.clone())
            .with_context(activity::PERSON, person.id, Some(person.name.clone()))
            .report();

        let mut events = Events::new();
        // The search index follows the removed texts; the NFO that is read again fills it anew.
        events.domain().search_index(SearchEntityType::Person, person.id);
        // A person without a library (known from the cast of a film only) has no folder anywhere.
        let directories = match person.library_entity_id {
            Some(library_id) => library_directories(deps, library_id).await?,
            None => Vec::new(),
        };
        for ctx in directories {
            for folder_name in folder_names(&person) {
                let folder = path_strings::join(&ctx.directory.path, &folder_name);
                request_nfo(deps, &mut events, &ctx, path_strings::join(&folder, "artist.nfo")).await?;
                // The artwork in the folder (artist.jpg, folder.jpg, background.jpg).
                for file in list_shallow(deps, &ctx, &folder).await {
                    if file.regular_file && is_person_image(&ctx, &file.path) {
                        request_scan(&mut events, &ctx, &file);
                    }
                }
            }
        }
        delete_texts_then_publish(deps, "person_entity_id", person.id, events).await
    }
}

/// The folder an artist or author can live in: `Name`, or `Name (birth year)` as the path
/// grammar also accepts. The row does not record which of the two is on disk, so both are
/// tried; the absent one has no NFO row and lists no files.
fn folder_names(person: &Person) -> Vec<String> {
    match person.birth_year {
        Some(birth_year) if birth_year > 0 => vec![person.name.clone(), format!("{} ({birth_year})", person.name)],
        _ => vec![person.name.clone()],
    }
}

fn is_person_image(ctx: &DirectoryContext, path: &str) -> bool {
    let file_type = if ctx.library_type() == Some(LibraryType::Book) {
        BookPathObject::parse(&ctx.directory.path, path, false).file_type
    } else {
        MusicPathObject::parse(&ctx.directory.path, path, false).file_type
    };
    file_type == FileType::Image
}
