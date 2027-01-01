//! What play queues, playlists and the playback history ask of the rest of the server
//! (`ister_playback::seams`), answered by the domain services and the filter engine, plus
//! the in-memory state playback needs per process.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ister_config::Config;
use ister_db::rows::{SavedView, WatchStatus};
use ister_domain::library_access::LibraryAccess;
use ister_domain::prefetch::{PlayQueuePrefetch, PrefetchConfig};
use ister_domain::users::{self, JwtClaims};
use ister_domain::{DomainError, continue_watching, devices, enums as domain_enums, media_library, preferences};
use ister_domain::{saved_views, watch_status};
use ister_playback::enums::{PlayQueueSourceType, SortingOrder};
use ister_playback::seams::{
    ContinueWatching, LibraryAccess as LibraryAccessSeam, MediaLibraries, PodcastPreferences, SavedViews, Seams,
    WatchStatuses, WatchTarget,
};
use ister_playback::sharing::PlaybackSharing;
use ister_playback::{Caller, Error, Result};
use ister_query::filter::FilterEngine;
use ister_wire::enums::DevicePlatform;
use sqlx::PgConnection;
use uuid::Uuid;

/// How long the name of a device is remembered: heartbeats come by every few seconds, and a
/// rename may take a minute to show.
const DEVICE_TTL: Duration = Duration::from_secs(60);
/// That a device has no name is remembered only briefly: a client may well play just before
/// it registers.
const NAMELESS_TTL: Duration = Duration::from_secs(5);

type Expiring<T> = (T, Instant);

/// The playback services of this process.
pub struct Playback {
    access: Arc<LibraryAccess>,
    pub filters: FilterEngine,
    pub prefetch: PlayQueuePrefetch,
    /// `app.ister.languages`: what a user who saved no settings plays in.
    pub default_languages: Vec<String>,
    /// How far back the continue-watching list looks.
    history_days: i64,
    session_devices: Mutex<HashMap<(Uuid, Uuid), Expiring<Option<String>>>>,
    follower_devices: Mutex<HashMap<(Uuid, String), Expiring<(Option<String>, Option<DevicePlatform>)>>>,
}

impl Playback {
    /// `access` is the server's one library-access cache.
    pub fn from_config(config: &Config, access: Arc<LibraryAccess>) -> ister_config::Result<Self> {
        let default_languages = config.strings("app.ister.languages")?;
        Ok(Self {
            access,
            filters: FilterEngine::new(),
            prefetch: PlayQueuePrefetch::new(PrefetchConfig::from_config(config)?, default_languages.clone()),
            default_languages,
            history_days: config.parse_or(
                "app.ister.server.continue-watching.history-days",
                "a number of days",
                continue_watching::DEFAULT_HISTORY_DAYS,
            )?,
            session_devices: Mutex::new(HashMap::new()),
            follower_devices: Mutex::new(HashMap::new()),
        })
    }

    pub fn seams<'a>(&'a self, sharing: &'a PlaybackSharing) -> Seams<'a> {
        Seams {
            access: self,
            libraries: self,
            filters: &self.filters,
            saved_views: self,
            podcast_preferences: self,
            watch_statuses: self,
            continue_watching: self,
            sharing,
        }
    }

    /// The name the owner gave the device a session plays on; `None` for a client that
    /// reports no device and for a device that is not registered.
    pub async fn session_device_name(
        &self,
        conn: &mut PgConnection,
        owner_id: Uuid,
        device_id: Option<Uuid>,
    ) -> sqlx::Result<Option<String>> {
        let Some(device_id) = device_id else { return Ok(None) };
        let key = (owner_id, device_id);
        if let Some(name) = cached(&self.session_devices, &key) {
            return Ok(name);
        }
        let name = devices::find_owned(conn, owner_id, device_id).await?.map(|device| device.name);
        let ttl = if name.is_some() { DEVICE_TTL } else { NAMELESS_TTL };
        store(&self.session_devices, key, name.clone(), ttl);
        Ok(name)
    }

    /// Name and platform of the device a user listens along on. Any text serves as the id of
    /// a follower; only one that is the id of a registered device has a name.
    pub async fn follower_device(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
        device_id: &str,
    ) -> sqlx::Result<(Option<String>, Option<DevicePlatform>)> {
        let key = (user_id, device_id.to_string());
        if let Some(device) = cached(&self.follower_devices, &key) {
            return Ok(device);
        }
        let device = match Uuid::parse_str(device_id) {
            Ok(id) => devices::find_owned(conn, user_id, id).await?,
            Err(_) => None,
        };
        let found = match device {
            Some(device) => (Some(device.name), ister_playback::enums::parse(&device.platform).ok()),
            None => (None, None),
        };
        store(&self.follower_devices, key, found.clone(), DEVICE_TTL);
        Ok(found)
    }
}

fn cached<K: std::hash::Hash + Eq, V: Clone>(cache: &Mutex<HashMap<K, Expiring<V>>>, key: &K) -> Option<V> {
    let cache = cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (value, expires_at) = cache.get(key)?;
    (*expires_at > Instant::now()).then(|| value.clone())
}

fn store<K: std::hash::Hash + Eq, V>(cache: &Mutex<HashMap<K, Expiring<V>>>, key: K, value: V, ttl: Duration) {
    cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(key, (value, Instant::now() + ttl));
}

/// The caller as the domain services know one. Whether the caller is an admin was settled
/// when the user was resolved, so it travels as the role.
pub fn domain_caller(caller: &Caller) -> users::Caller {
    users::Caller::jwt(caller.external_id.clone(), JwtClaims::default(), caller.admin)
}

fn from_domain(error: DomainError) -> Error {
    match error {
        DomainError::Database(error) => Error::Database(error),
        DomainError::NotFound(message) => Error::NotFound(message),
        DomainError::Invalid(message) => Error::InvalidArgument(message),
        other => Error::Other(other.into()),
    }
}

#[async_trait]
impl LibraryAccessSeam for Playback {
    async fn can_access(&self, conn: &mut PgConnection, caller: &Caller, library_id: Uuid) -> Result<bool> {
        Ok(self.access.can_access(conn, Some(library_id), &domain_caller(caller)).await?)
    }

    async fn allowed_library_ids_for_user(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
    ) -> Result<Option<HashSet<Uuid>>> {
        let user = users::find(conn, user_id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("User not found: {user_id}")))?;
        Ok(self.access.allowed_library_ids_for_user(conn, &user).await?)
    }
}

#[async_trait]
impl MediaLibraries for Playback {
    async fn library_of_source(
        &self,
        conn: &mut PgConnection,
        source_type: PlayQueueSourceType,
        source_id: Uuid,
    ) -> Result<Option<Uuid>> {
        let Some(source_type) = domain_enums::PlayQueueSourceType::parse(&source_type.to_string()) else {
            return Ok(None);
        };
        Ok(media_library::of_source(conn, source_type, source_id).await?.map(|library| library.id))
    }
}

#[async_trait]
impl SavedViews for Playback {
    async fn owned_view(&self, conn: &mut PgConnection, caller: &Caller, id: Uuid) -> Result<Option<SavedView>> {
        saved_views::owned_view(conn, &domain_caller(caller), id).await.map_err(from_domain)
    }
}

#[async_trait]
impl PodcastPreferences for Playback {
    async fn episode_order(&self, conn: &mut PgConnection, caller: &Caller, podcast_id: Uuid) -> Result<SortingOrder> {
        let order = preferences::episode_order(conn, &domain_caller(caller), podcast_id).await.map_err(from_domain)?;
        Ok(match order {
            domain_enums::SortingOrder::Ascending => SortingOrder::Ascending,
            domain_enums::SortingOrder::Descending => SortingOrder::Descending,
        })
    }
}

#[async_trait]
impl WatchStatuses for Playback {
    async fn get_or_create(
        &self,
        conn: &mut PgConnection,
        user_id: Uuid,
        play_queue_item_id: Uuid,
        target: WatchTarget,
    ) -> Result<WatchStatus> {
        Ok(match target {
            WatchTarget::Episode(id) => {
                watch_status::get_or_create(conn, user_id, play_queue_item_id, Some(id), None).await?
            }
            WatchTarget::Movie(id) => {
                watch_status::get_or_create(conn, user_id, play_queue_item_id, None, Some(id)).await?
            }
            WatchTarget::Track(id) => {
                watch_status::get_or_create_for_track(conn, user_id, play_queue_item_id, id).await?
            }
            WatchTarget::PodcastEpisode(id) => {
                watch_status::get_or_create_for_podcast_episode(conn, user_id, play_queue_item_id, id).await?
            }
            WatchTarget::Chapter(id) => watch_status::get_or_create_for_chapter(conn, user_id, id).await?,
            WatchTarget::Book(id) => watch_status::get_or_create_for_book(conn, user_id, id).await?,
        })
    }
}

#[async_trait]
impl ContinueWatching for Playback {
    async fn on_watch_status_changed(&self, conn: &mut PgConnection, watch_status: &WatchStatus) -> Result<()> {
        Ok(continue_watching::on_watch_status_changed(conn, watch_status).await?)
    }

    async fn rebuild_for_user(&self, conn: &mut PgConnection, user_id: Uuid) -> Result<()> {
        Ok(continue_watching::rebuild_for_user(conn, user_id, self.history_days).await?)
    }
}
