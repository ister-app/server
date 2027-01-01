use std::sync::RwLock;
use std::time::Duration;

use sqlx::PgPool;

/// Well before the 14 hours a node token lives, so that a request never races its expiry. The
/// previous token stays valid for two hours after a refresh, which covers transcodes under way.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

/// The tokens this node presents to other nodes: one to read media files with, one to push
/// results back.
pub struct NodeTokenManager {
    pool: PgPool,
    tokens: RwLock<(String, String)>,
}

impl NodeTokenManager {
    /// With tokens already made: a node does not start without them.
    pub async fn start(pool: PgPool) -> sqlx::Result<Self> {
        let manager = Self { pool, tokens: RwLock::new((String::new(), String::new())) };
        manager.refresh().await?;
        Ok(manager)
    }

    /// With fixed tokens and a pool that is never asked.
    pub fn fixed(pool: PgPool, download: &str, upload: &str) -> Self {
        Self { pool, tokens: RwLock::new((download.to_string(), upload.to_string())) }
    }

    /// Run every [`REFRESH_INTERVAL`].
    pub async fn refresh(&self) -> sqlx::Result<()> {
        let download = ister_domain::tokens::create_node_download_token(&self.pool).await?.token.to_string();
        let upload = ister_domain::tokens::create_node_upload_token(&self.pool).await?.token.to_string();
        *self.tokens.write().unwrap_or_else(|e| e.into_inner()) = (download, upload);
        Ok(())
    }

    pub fn download_token(&self) -> String {
        self.tokens.read().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    pub fn upload_token(&self) -> String {
        self.tokens.read().unwrap_or_else(|e| e.into_inner()).1.clone()
    }
}
