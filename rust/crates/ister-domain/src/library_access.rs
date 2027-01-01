//! Which libraries the calling user may see: every library for admins, otherwise the
//! visible-to-all libraries plus the user's explicit grants.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ister_db::rows::User;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::users::{self, Caller};

/// How long an answer is kept. A revocation on another node takes effect within this at worst;
/// on this node the management mutations call [`LibraryAccess::invalidate_cache`].
const CACHE_TTL: Duration = Duration::from_secs(15);

/// `None` stands for "all of them" (an admin), so admin queries keep their unfiltered path.
pub type Allowed = Option<HashSet<Uuid>>;

/// Answers are cached per user for a few seconds, so that one page render does not ask the
/// database once per resolver.
#[derive(Default)]
pub struct LibraryAccess {
    cache: Mutex<HashMap<String, (Allowed, Instant)>>,
}

impl LibraryAccess {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the caller is an admin: the role in the login token, or for a stream token (which
    /// carries no roles) the snapshot on the user row.
    pub async fn is_admin(&self, conn: &mut PgConnection, caller: &Caller) -> sqlx::Result<bool> {
        if caller.admin_role {
            return Ok(true);
        }
        if caller.jwt.is_some() {
            return Ok(false);
        }
        Ok(users::find_by_external_id(conn, &caller.external_id).await?.is_some_and(|user| user.admin))
    }

    pub async fn allowed_library_ids(&self, conn: &mut PgConnection, caller: &Caller) -> sqlx::Result<Allowed> {
        if let Some(cached) = self.cached(&caller.external_id) {
            return Ok(cached);
        }
        let allowed = if self.is_admin(conn, caller).await? {
            None
        } else {
            Some(granted_library_ids(conn, &caller.external_id).await?)
        };
        self.store(&caller.external_id, allowed.clone());
        Ok(allowed)
    }

    /// For flows that only have the owning user's row at hand (a play queue that extends itself).
    /// The admin bypass is the snapshot on the row, as for a stream token.
    pub async fn allowed_library_ids_for_user(&self, conn: &mut PgConnection, user: &User) -> sqlx::Result<Allowed> {
        if let Some(cached) = self.cached(&user.external_id) {
            return Ok(cached);
        }
        let allowed = if user.admin { None } else { Some(granted_library_ids(conn, &user.external_id).await?) };
        self.store(&user.external_id, allowed.clone());
        Ok(allowed)
    }

    /// No library is never accessible.
    pub async fn can_access(
        &self,
        conn: &mut PgConnection,
        library_id: Option<Uuid>,
        caller: &Caller,
    ) -> sqlx::Result<bool> {
        let Some(library_id) = library_id else { return Ok(false) };
        Ok(self.allowed_library_ids(conn, caller).await?.is_none_or(|allowed| allowed.contains(&library_id)))
    }

    /// Called by the management mutations so grants and visibility changes apply at once.
    pub fn invalidate_cache(&self) {
        self.lock().clear();
    }

    fn cached(&self, external_id: &str) -> Option<Allowed> {
        let cache = self.lock();
        let (allowed, expires_at) = cache.get(external_id)?;
        (*expires_at > Instant::now()).then(|| allowed.clone())
    }

    fn store(&self, external_id: &str, allowed: Allowed) {
        self.lock().insert(external_id.to_string(), (allowed, Instant::now() + CACHE_TTL));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Allowed, Instant)>> {
        self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

async fn granted_library_ids(conn: &mut PgConnection, external_id: &str) -> sqlx::Result<HashSet<Uuid>> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "select id from library_entity where visible_to_all
         union
         select a.library_entity_id from user_library_access a
         join user_entity u on u.id = a.user_entity_id where u.external_id = $1",
    )
    .bind(external_id)
    .fetch_all(conn)
    .await?;
    Ok(ids.into_iter().collect())
}
