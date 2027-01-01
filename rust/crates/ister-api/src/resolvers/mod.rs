//! The resolvers of the schema, a module per subject. Each has a `register` that attaches its
//! fields; what the schema has and no module registers shows up in `Engine::unresolved`.
//!
//! Conventions every module keeps, so that a value one module returns can be resolved further
//! by another:
//!
//! - **An entity is its row.** The JSON of a `Movie`, `Episode`, `Album`, … is its row of
//!   `ister_db::rows` serialized ([`entity`]): the columns in camelCase, foreign keys included
//!   (`libraryEntityId`, `showEntityId`). The schema's fields with the same name as a column
//!   need no resolver; a field that is something else (`images`, `metadata`, `watchStatus`, a
//!   date as text) gets one, registered once, in the module of its subject. A resolver of
//!   such a field reads what it needs with `call.parent_field::<Uuid>("id")`.
//! - **A value of a union or interface** carries `__typename` ([`typed`]).
//! - **A field many siblings ask for** goes through `call.batch.load(...)`, one query for all
//!   parents; never a query per parent of a list.
//! - **Who may see what** is decided where the data is read: lists are narrowed to the
//!   libraries of the caller in their SQL, a single item of a library the caller may not
//!   access is null (or `ApiError::NotFound`, whichever the field has always answered).
//! - **Paging** is `page` (from 0) and `size`, answered as `{content, totalElements,
//!   totalPages, number, size}` or whatever the page type of the schema lists.

use serde::Serialize;

use crate::app::App;
use crate::gql::{Json, Resolvers, TYPENAME};
use crate::{ApiError, ApiResult};

pub mod activity_session;
pub mod admin_node;
pub mod album;
pub mod attribution;
pub mod book;
pub mod chapter;
pub mod consistency;
pub mod credit;
pub mod dead_letter;
pub mod device;
pub mod directory;
pub mod episode;
pub mod event_republish;
pub mod game;
pub mod image_admin;
pub mod library;
pub mod library_discover;
pub mod me;
pub mod media_file;
pub mod metadata_refresh;
pub mod movie;
pub mod person;
pub mod photo;
pub mod play_queue;
pub mod play_queue_follow;
pub mod playback_command;
pub mod playback_history;
pub mod playback_sharing;
pub mod playlist;
pub mod podcast;
pub mod podcast_episode;
pub mod rating;
pub mod recently_watched;
pub mod saved_view;
pub mod scanner;
pub mod search;
pub mod season;
pub mod series;
pub mod server_info;
pub mod show;
pub mod status;
pub mod support;
pub mod stream_token;
pub mod track;
pub mod transcode_state;
pub mod user_admin;
pub mod user_settings;
pub mod watch_status;

pub fn all() -> Resolvers<App> {
    let mut resolvers = Resolvers::new();
    activity_session::register(&mut resolvers);
    admin_node::register(&mut resolvers);
    album::register(&mut resolvers);
    attribution::register(&mut resolvers);
    book::register(&mut resolvers);
    chapter::register(&mut resolvers);
    consistency::register(&mut resolvers);
    credit::register(&mut resolvers);
    dead_letter::register(&mut resolvers);
    device::register(&mut resolvers);
    directory::register(&mut resolvers);
    episode::register(&mut resolvers);
    event_republish::register(&mut resolvers);
    game::register(&mut resolvers);
    image_admin::register(&mut resolvers);
    library::register(&mut resolvers);
    library_discover::register(&mut resolvers);
    me::register(&mut resolvers);
    media_file::register(&mut resolvers);
    metadata_refresh::register(&mut resolvers);
    movie::register(&mut resolvers);
    person::register(&mut resolvers);
    photo::register(&mut resolvers);
    play_queue::register(&mut resolvers);
    play_queue_follow::register(&mut resolvers);
    playback_command::register(&mut resolvers);
    playback_history::register(&mut resolvers);
    playback_sharing::register(&mut resolvers);
    playlist::register(&mut resolvers);
    podcast::register(&mut resolvers);
    podcast_episode::register(&mut resolvers);
    rating::register(&mut resolvers);
    recently_watched::register(&mut resolvers);
    saved_view::register(&mut resolvers);
    scanner::register(&mut resolvers);
    search::register(&mut resolvers);
    season::register(&mut resolvers);
    series::register(&mut resolvers);
    server_info::register(&mut resolvers);
    show::register(&mut resolvers);
    status::register(&mut resolvers);
    stream_token::register(&mut resolvers);
    track::register(&mut resolvers);
    transcode_state::register(&mut resolvers);
    user_admin::register(&mut resolvers);
    user_settings::register(&mut resolvers);
    watch_status::register(&mut resolvers);
    resolvers
}

/// The JSON of a row.
pub fn entity<T: Serialize>(row: &T) -> ApiResult<Json> {
    serde_json::to_value(row).map_err(ApiError::internal)
}

/// The JSON of a row that may not be there.
pub fn optional_entity<T: Serialize>(row: Option<&T>) -> ApiResult<Json> {
    row.map_or(Ok(Json::Null), entity)
}

pub fn entities<T: Serialize>(rows: &[T]) -> ApiResult<Json> {
    rows.iter().map(entity).collect::<ApiResult<Vec<_>>>().map(Json::Array)
}

/// The JSON of a row as a member of a union or interface.
pub fn typed<T: Serialize>(type_name: &str, row: &T) -> ApiResult<Json> {
    let mut json = entity(row)?;
    if let Json::Object(fields) = &mut json {
        fields.insert(TYPENAME.to_string(), Json::String(type_name.to_string()));
    }
    Ok(json)
}
