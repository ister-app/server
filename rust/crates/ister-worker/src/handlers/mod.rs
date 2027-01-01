//! The consumers of the worker's events. Each handler has a `run` that does the work up to and
//! including its commit and returns what is to be published; `handle` publishes it.

pub mod album_found;
pub mod analyze_data;
pub mod book_found;
pub mod comic_series_found;
pub mod continue_watching;
pub mod episode_found;
pub mod game_found;
pub mod metadata_backfill;
pub mod movie_found;
pub mod person_found;
pub mod photo_place_lookup;
pub mod podcast_refresh;
pub mod schedules;
pub mod show_found;
pub mod tmdb_store;
