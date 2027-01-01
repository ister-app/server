//! Corrects albums from before the music grammar read the year in front of a format:
//! `Album (2015) [FLAC]` became an album named "Album (2015)" without a year. The scanners now
//! look for "Album" of 2015, so without this a track added to the folder would start a second
//! album.

use ister_core::HandlerError;
use ister_db::rows::Album;
use ister_domain::merge;
use uuid::Uuid;

use crate::deps::DiskDeps;
use crate::events::Events;
use crate::scanner::MusicPathObject;
use crate::store::DirectoryContext;
use crate::types::LibraryType;

/// In a transaction of its own, before the scan: the files the scan finds are handled meanwhile
/// by consumers that look the album up.
pub async fn correct(deps: &DiskDeps, ctx: &DirectoryContext) -> Result<(), HandlerError> {
    let Some(library) = ctx.library.as_ref().filter(|_| ctx.library_type() == Some(LibraryType::Music)) else {
        return Ok(());
    };
    let mut events = Events::new();
    let mut tx = deps.pool.begin().await?;
    // Albums whose name ends in "(YYYY)": the year of the folder, where it should be in the year.
    let albums: Vec<Album> = sqlx::query_as(ister_db::sql(format!(
        "select {} from album_entity where library_entity_id = $1 and name like '%(____)'",
        Album::COLUMNS
    )))
    .bind(library.id)
    .fetch_all(&mut *tx)
    .await?;
    for album in albums {
        let file: Option<(Uuid, String)> = sqlx::query_as(
            "select m.id, m.path from media_file_entity m join track_entity t on t.id = m.track_entity_id
             where t.album_entity_id = $1 and m.directory_entity_id = $2 order by m.path limit 1",
        )
        .bind(album.id)
        .bind(ctx.directory.id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((_, path)) = file else { continue };
        let folder = MusicPathObject::parse(&ctx.directory.path, &path, false);
        let Some(name) = folder.album_name else { continue };
        // Only a name that is wrong in this very way; "Live (2015)" may well be what an album is called.
        if album.name == format!("{name} ({})", folder.album_year) {
            merge::rename_album(&mut tx, events.domain(), &album, &name, folder.album_year).await?;
        }
    }
    tx.commit().await?;
    deps.publisher.publish(events).await?;
    Ok(())
}
