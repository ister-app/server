//! Keeping the index: one document at a time as rows change, and all of them on request.

use ister_wire::enums::SearchEntityType;
use sqlx::PgPool;
use uuid::Uuid;

use crate::client::{TypesenseClient, TypesenseError};
use crate::config::{Languages, TypesenseProperties};
use crate::document::{
    AlbumSource, BookSource, EpisodeSource, GameSource, MovieSource, PersonSource, PodcastSource, SearchDocument,
    ShowSource, TrackSource,
};
use crate::source::{self, Source};

/// How many rows a rebuild reads and sends at a time.
const PAGE_SIZE: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Typesense(#[from] TypesenseError),
}

impl From<SearchError> for ister_core::HandlerError {
    fn from(error: SearchError) -> Self {
        match error {
            SearchError::Database(error) => error.into(),
            // Typesense being away or refusing is what the retries and the dead-letter queue
            // are for: a replay once it is back indexes the row after all.
            SearchError::Typesense(error) => Self::Other(error.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchIndexService {
    pool: PgPool,
    client: TypesenseClient,
    properties: TypesenseProperties,
    languages: Languages,
}

impl SearchIndexService {
    pub fn new(pool: PgPool, client: TypesenseClient, properties: TypesenseProperties, languages: Languages) -> Self {
        Self { pool, client, properties, languages }
    }

    /// The service as the configuration describes it.
    pub fn from_config(pool: PgPool, config: &ister_config::Config) -> Result<Self, ister_config::ConfigError> {
        let properties = TypesenseProperties::from_config(config)?;
        let languages = Languages::from_config(config)?;
        Ok(Self::new(pool, TypesenseClient::new(&properties, languages.clone()), properties, languages))
    }

    pub fn is_enabled(&self) -> bool {
        self.properties.enabled
    }

    pub fn client(&self) -> &TypesenseClient {
        &self.client
    }

    pub fn properties(&self) -> &TypesenseProperties {
        &self.properties
    }

    /// Makes sure collection and alias exist when the node starts, so the first document does
    /// not meet a 404. Typesense being away must not keep the node from starting: the
    /// collection is then made by the first document that finds it missing.
    pub async fn initialize(&self) {
        if !self.properties.enabled {
            return;
        }
        if let Err(error) = self.ensure_collection().await {
            tracing::warn!(
                "Typesense is unreachable at startup; the search collection will be created once it is \
                 available: {error}"
            );
        }
    }

    /// Writes the document of a row, or removes it when the row is gone (deleted between the
    /// event and its handling).
    pub async fn upsert(&self, entity_type: SearchEntityType, entity_id: Uuid) -> Result<(), SearchError> {
        let collection = &self.properties.collection;
        let Some(document) = source::find_document(&self.pool, entity_type, entity_id, &self.languages).await? else {
            self.client.delete_document(collection, &entity_id.to_string()).await?;
            return Ok(());
        };
        match self.client.upsert_document(collection, &document).await {
            // The collection does not exist: Typesense was away when the node started, or lost
            // its volume. Without this every index event would end in the dead-letter queue
            // until somebody asks for a rebuild.
            Err(error) if error.is_not_found() => {
                self.ensure_collection().await?;
                self.client.upsert_document(collection, &document).await?;
            }
            other => other?,
        }
        Ok(())
    }

    pub async fn delete(&self, entity_id: Uuid) -> Result<(), SearchError> {
        self.client.delete_document(&self.properties.collection, &entity_id.to_string()).await?;
        Ok(())
    }

    /// Builds the index anew in a fresh collection and then points the alias at it, so searches
    /// are answered throughout. The collections of earlier builds are dropped afterwards.
    pub async fn reindex(&self) -> Result<(), SearchError> {
        let alias = &self.properties.collection;
        let new_collection = self.new_collection_name();
        tracing::info!("Reindexing search into collection {new_collection}");
        self.client.create_collection(&new_collection).await?;
        self.index_all::<MovieSource>(&new_collection).await?;
        self.index_all::<ShowSource>(&new_collection).await?;
        self.index_all::<EpisodeSource>(&new_collection).await?;
        self.index_all::<PersonSource>(&new_collection).await?;
        self.index_all::<AlbumSource>(&new_collection).await?;
        self.index_all::<TrackSource>(&new_collection).await?;
        self.index_all::<BookSource>(&new_collection).await?;
        self.index_all::<PodcastSource>(&new_collection).await?;
        self.index_all::<GameSource>(&new_collection).await?;
        self.client.upsert_alias(alias, &new_collection).await?;
        self.drop_old_collections(&new_collection).await?;
        tracing::info!("Search reindex finished; alias {alias} now points to {new_collection}");
        Ok(())
    }

    /// Makes an empty collection with the alias when there is no alias yet.
    pub async fn ensure_collection(&self) -> Result<(), SearchError> {
        let alias = &self.properties.collection;
        if self.client.alias_target(alias).await?.is_none() {
            let new_collection = self.new_collection_name();
            self.client.create_collection(&new_collection).await?;
            self.client.upsert_alias(alias, &new_collection).await?;
            tracing::info!("Created search collection {new_collection} with alias {alias}");
        }
        Ok(())
    }

    fn new_collection_name(&self) -> String {
        format!("{}_v{}", self.properties.collection, chrono::Utc::now().timestamp_millis())
    }

    /// Sends every row of one type, a page at a time. The pages follow the ids, so a row that
    /// is added or removed meanwhile neither repeats nor hides another.
    async fn index_all<S: Source>(&self, collection: &str) -> Result<(), SearchError> {
        let mut after = None;
        loop {
            let rows = source::page::<S>(&self.pool, after, PAGE_SIZE as i64).await?;
            let Some(last) = rows.last() else { break };
            after = Some(last.id());
            let documents: Vec<SearchDocument> = rows.iter().map(|row| row.document(&self.languages)).collect();
            self.client.import_documents(collection, &documents).await?;
            if rows.len() < PAGE_SIZE {
                break;
            }
        }
        Ok(())
    }

    async fn drop_old_collections(&self, current_collection: &str) -> Result<(), SearchError> {
        let prefix = format!("{}_v", self.properties.collection);
        for name in self.client.list_collection_names().await? {
            if name.starts_with(&prefix) && name != current_collection {
                self.client.drop_collection(&name).await?;
            }
        }
        Ok(())
    }
}
