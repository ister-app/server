//! Who may see and who may remote-control a user's playback sessions.
//!
//! Seeing defaults to everyone, steering to the owner only. Both are set per user, each with
//! its own allowlist, and steering can be overridden per session. The owner always sees and
//! steers their own sessions; someone who is refused is treated as if the session did not exist.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ister_wire::enums::RemoteControlScope;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::Result;
use crate::enums::{self, SharingCapability, SharingScope};

/// How long a user's sharing settings are kept: the now-playing filter asks once per session
/// per emission. A change on another node takes effect within this time at worst.
const CACHE_TTL: Duration = Duration::from_secs(15);

/// A user's effective sharing settings: the two scopes and their allowlists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerSharing {
    pub now_playing_scope: SharingScope,
    pub control_scope: RemoteControlScope,
    pub view_allowed: HashSet<Uuid>,
    pub control_allowed: HashSet<Uuid>,
}

#[derive(Default)]
pub struct PlaybackSharing {
    cache: Mutex<HashMap<Uuid, (OwnerSharing, Instant)>>,
}

impl PlaybackSharing {
    pub fn new() -> Self {
        Self::default()
    }

    /// A user's sharing settings; the defaults when they saved none.
    pub async fn for_owner(&self, conn: &mut PgConnection, owner_id: Uuid) -> Result<OwnerSharing> {
        if let Some((sharing, expires_at)) = self.lock().get(&owner_id)
            && *expires_at > Instant::now()
        {
            return Ok(sharing.clone());
        }
        let sharing = compute(conn, owner_id).await?;
        self.lock().insert(owner_id, (sharing.clone(), Instant::now() + CACHE_TTL));
        Ok(sharing)
    }

    /// Whether `viewer_id` may see `owner_id`'s sessions.
    pub async fn can_view(
        &self,
        conn: &mut PgConnection,
        viewer_id: Option<Uuid>,
        owner_id: Option<Uuid>,
    ) -> Result<bool> {
        let (Some(viewer_id), Some(owner_id)) = (viewer_id, owner_id) else { return Ok(false) };
        if viewer_id == owner_id {
            return Ok(true);
        }
        Ok(view_allowed_by(viewer_id, &self.for_owner(conn, owner_id).await?))
    }

    /// Whether `viewer_id` may remote-control a session of `owner_id`.
    ///
    /// `scope_override` is the session's own setting, `None` for the account's;
    /// `session_allowed` the session's own allowlist, which only counts when the override says
    /// allowlist.
    pub async fn can_control(
        &self,
        conn: &mut PgConnection,
        viewer_id: Option<Uuid>,
        owner_id: Option<Uuid>,
        scope_override: Option<RemoteControlScope>,
        session_allowed: Option<&HashSet<Uuid>>,
    ) -> Result<bool> {
        let (Some(viewer_id), Some(owner_id)) = (viewer_id, owner_id) else { return Ok(false) };
        if viewer_id == owner_id {
            return Ok(true);
        }
        let sharing = self.for_owner(conn, owner_id).await?;
        Ok(match scope_override.unwrap_or(sharing.control_scope) {
            RemoteControlScope::Private => false,
            RemoteControlScope::Everyone => true,
            RemoteControlScope::Allowlist => match scope_override {
                Some(_) => session_allowed.is_some_and(|allowed| allowed.contains(&viewer_id)),
                None => sharing.control_allowed.contains(&viewer_id),
            },
            RemoteControlScope::SameAsNowPlaying => view_allowed_by(viewer_id, &sharing),
        })
    }

    /// For whoever changes a scope or an allowlist, so that it applies at once.
    pub fn invalidate_cache(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, (OwnerSharing, Instant)>> {
        self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn view_allowed_by(viewer_id: Uuid, sharing: &OwnerSharing) -> bool {
    match sharing.now_playing_scope {
        SharingScope::Everyone => true,
        SharingScope::Private => false,
        SharingScope::Allowlist => sharing.view_allowed.contains(&viewer_id),
    }
}

async fn compute(conn: &mut PgConnection, owner_id: Uuid) -> Result<OwnerSharing> {
    let settings: Option<(String, String)> =
        sqlx::query_as("select now_playing_scope, control_scope from user_sharing_settings where user_entity_id = $1")
            .bind(owner_id)
            .fetch_optional(&mut *conn)
            .await?;
    let (now_playing_scope, control_scope) = match settings {
        Some((now_playing, control)) => (enums::parse(&now_playing)?, enums::parse(&control)?),
        None => (SharingScope::Everyone, RemoteControlScope::Private),
    };
    Ok(OwnerSharing {
        now_playing_scope,
        control_scope,
        view_allowed: grantee_ids(conn, owner_id, SharingCapability::View).await?,
        control_allowed: grantee_ids(conn, owner_id, SharingCapability::Control).await?,
    })
}

/// The users an owner granted one capability.
pub async fn grantee_ids(
    conn: &mut PgConnection,
    owner_id: Uuid,
    capability: SharingCapability,
) -> Result<HashSet<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "select grantee_entity_id from user_sharing_grant where owner_entity_id = $1 and capability = $2",
    )
    .bind(owner_id)
    .bind(enums::name(&capability))
    .fetch_all(conn)
    .await?;
    Ok(ids.into_iter().collect())
}

/// The users one session's own control allowlist names.
pub async fn session_grantee_ids(conn: &mut PgConnection, play_queue_id: Uuid) -> Result<HashSet<Uuid>> {
    let ids: Vec<Uuid> =
        sqlx::query_scalar("select grantee_entity_id from play_queue_control_grant where play_queue_entity_id = $1")
            .bind(play_queue_id)
            .fetch_all(conn)
            .await?;
    Ok(ids.into_iter().collect())
}
