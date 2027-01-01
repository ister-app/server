//! Downloads the enclosure of a podcast episode into this node's cache and registers it as a
//! media file. From there the audio pipeline takes over (streams and duration, playlists), so
//! an episode plays exactly as a track or a chapter does.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use ister_config::ConfigError;
use ister_core::HandlerError;
use ister_core::messaging::Handler;
use ister_db::rows::PodcastEpisode;
use ister_wire::EventType;
use ister_wire::messages::{AudioFileFoundData, PodcastEpisodeDownloadRequestedData};
use reqwest::header::{CONTENT_TYPE, LOCATION, USER_AGENT};
use reqwest::{StatusCode, Url};
use sqlx::PgPool;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::activity::{PODCAST, Subject};
use crate::deps::DiskDeps;
use crate::events::Events;
use crate::store::{self, NewMediaFile};

/// An enclosure sits behind a chain of tracking redirects that is regularly longer than an
/// HTTP client follows by itself, and that may step down from https to http. They are followed
/// here, this many at most.
const MAX_REDIRECTS: usize = 10;

const AGENT: &str = "IsterServer/1.0 (info@ister.app)";

pub struct PodcastEpisodeDownloadRequestedHandler {
    deps: DiskDeps,
    /// `app.ister.server.tmp-dir`: where a download lands before it is whole.
    tmp_dir: PathBuf,
    http: reqwest::Client,
}

/// How a download ended other than with the file.
enum DownloadError {
    /// The publisher answers that the file does not exist (any more).
    Gone(String),
    Failed(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for DownloadError {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

impl PodcastEpisodeDownloadRequestedHandler {
    pub fn new(deps: DiskDeps) -> Result<Self, ConfigError> {
        let tmp_dir = PathBuf::from(deps.config.string("app.ister.server.tmp-dir")?);
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Ok(Self { deps, tmp_dir, http })
    }

    /// Writes the enclosure to `target`.
    async fn download(&self, enclosure_url: &str, target: &Path) -> Result<(), DownloadError> {
        let failed = |error: &dyn std::fmt::Display| anyhow::anyhow!("Could not download enclosure {enclosure_url}: {error}");
        let mut url = Url::parse(enclosure_url).map_err(|e| failed(&e))?;
        let mut response = self.get(url.clone()).await.map_err(|e| failed(&e))?;
        let mut hops = 0;
        while is_redirect(response.status()) && hops < MAX_REDIRECTS {
            // A redirect without a Location is judged by its status below.
            let Some(location) = response.headers().get(LOCATION).and_then(|value| value.to_str().ok()) else { break };
            url = url.join(location).map_err(|e| failed(&e))?;
            response = self.get(url.clone()).await.map_err(|e| failed(&e))?;
            hops += 1;
        }
        let status = response.status();
        let content_type =
            response.headers().get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("").to_string();
        // A page where the audio should be is an error page or a login wall.
        if status != StatusCode::OK || content_type.to_lowercase().starts_with("text/html") {
            if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
                return Err(DownloadError::Gone(format!(
                    "the enclosure {enclosure_url} is gone (status {})",
                    status.as_u16()
                )));
            }
            return Err(DownloadError::Failed(anyhow::anyhow!(
                "Enclosure download failed for {enclosure_url}: status={} contentType={content_type}",
                status.as_u16()
            )));
        }
        let mut file = tokio::fs::File::create(target).await.map_err(|e| failed(&e))?;
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(&e))? {
            file.write_all(&chunk).await.map_err(|e| failed(&e))?;
        }
        file.flush().await.map_err(|e| failed(&e))?;
        Ok(())
    }

    async fn get(&self, url: Url) -> reqwest::Result<reqwest::Response> {
        self.http.get(url).header(USER_AGENT, AGENT).send().await
    }
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// The extension of the file: from the path of the enclosure's address, else from its type,
/// else mp3.
fn extension_for(enclosure_url: &str, enclosure_type: Option<&str>) -> Result<String, HandlerError> {
    let url = Url::parse(enclosure_url)
        .map_err(|error| HandlerError::permanent(format!("the enclosure address {enclosure_url} cannot be read: {error}")))?;
    let path = url.path();
    if let Some(dot) = path.rfind('.')
        && path.len() - dot <= 5
    {
        return Ok(path[dot + 1..].to_lowercase());
    }
    Ok(match enclosure_type.unwrap_or("").to_lowercase().as_str() {
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" | "audio/opus" => "ogg",
        "audio/aac" => "aac",
        _ => "mp3",
    }
    .to_string())
}

async fn find_episode(pool: &PgPool, id: Uuid) -> sqlx::Result<Option<PodcastEpisode>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from podcast_episode_entity where id = $1",
        PodcastEpisode::COLUMNS
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

#[async_trait]
impl Handler for PodcastEpisodeDownloadRequestedHandler {
    type Message = PodcastEpisodeDownloadRequestedData;

    fn handles(&self) -> EventType {
        EventType::PodcastEpisodeDownloadRequested
    }

    async fn handle(&self, message: Self::Message) -> Result<(), HandlerError> {
        let pool = &self.deps.pool;
        let episode_id =
            message.podcast_episode_id.ok_or_else(|| HandlerError::permanent("a download request without an episode"))?;
        let Some(episode) = find_episode(pool, episode_id).await? else {
            tracing::warn!("Podcast episode {episode_id} not found, skipping download");
            return Ok(());
        };
        // The title of an episode is in its metadata rows; its number (or the feed's guid) is at hand.
        let podcast_title: Option<String> = sqlx::query_scalar("select title from podcast_entity where id = $1")
            .bind(episode.podcast_entity_id)
            .fetch_optional(pool)
            .await?;
        Subject::default()
            .with_context(PODCAST, episode.podcast_entity_id, podcast_title)
            .with_title(episode.episode_number.map(|number| format!("#{number}")).unwrap_or_else(|| episode.guid.clone()))
            .report();
        let downloaded: bool =
            sqlx::query_scalar("select exists (select 1 from media_file_entity where podcast_episode_entity_id = $1)")
                .bind(episode_id)
                .fetch_one(pool)
                .await?;
        if downloaded {
            return Ok(());
        }
        let cache = self.deps.cache.store().await.map_err(anyhow::Error::from)?;
        let directory = cache.directory().clone();

        let extension = extension_for(&episode.enclosure_url, episode.enclosure_type.as_deref())?;
        let relative_key = format!("podcasts/{episode_id}.{extension}");
        tokio::fs::create_dir_all(&self.tmp_dir).await?;
        let scratch = self.tmp_dir.join(format!("podcast-{}.{extension}", Uuid::new_v4()));
        match self.download(&episode.enclosure_url, &scratch).await {
            Ok(()) => tracing::info!("Downloaded podcast episode {episode_id} to {}", scratch.display()),
            Err(error) => {
                let _ = tokio::fs::remove_file(&scratch).await;
                return match error {
                    // No retry or replay brings the file back, so this is not a failed event:
                    // the episode stays without a download.
                    DownloadError::Gone(why) => {
                        tracing::warn!("Podcast episode {episode_id} cannot be downloaded: {why}");
                        Ok(())
                    }
                    DownloadError::Failed(error) => Err(error.into()),
                };
            }
        }
        let size = tokio::fs::metadata(&scratch).await?.len() as i64;
        let stored_path = match cache.write_file(&relative_key, &scratch, None).await {
            Ok(stored_path) => stored_path,
            Err(error) => {
                let _ = tokio::fs::remove_file(&scratch).await;
                return Err(anyhow::Error::from(error).context(format!("Downloaded episode file unreadable: {relative_key}")).into());
            }
        };

        let mut tx = pool.begin().await?;
        match store::find_media_file(&mut tx, directory.id, &stored_path).await? {
            Some(existing) if existing.podcast_episode_entity_id == Some(episode_id) => {}
            Some(existing) => {
                sqlx::query("update media_file_entity set podcast_episode_entity_id = $1, date_updated = now() where id = $2")
                    .bind(episode_id)
                    .bind(existing.id)
                    .execute(&mut *tx)
                    .await?;
            }
            None => {
                let file = NewMediaFile {
                    directory_id: directory.id,
                    path: &stored_path,
                    size,
                    podcast_episode_id: Some(episode_id),
                    ..NewMediaFile::default()
                };
                store::insert_media_file(&mut tx, &file).await?;
            }
        }
        tx.commit().await?;

        let mut events = Events::new();
        let found = AudioFileFoundData {
            event_type: Some(EventType::AudioFileFound),
            directory_entity_uuid: Some(directory.id),
            path: Some(stored_path),
            ..AudioFileFoundData::default()
        };
        events.push_scoped(EventType::AudioFileFound, &directory.name, &found);
        self.deps.publisher.publish(events).await?;
        Ok(())
    }
}
