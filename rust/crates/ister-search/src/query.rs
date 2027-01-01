//! Asking the index.

use ister_wire::enums::SearchEntityType;
use uuid::Uuid;

use crate::client::{TypesenseClient, TypesenseError, text_of};
use crate::config::TypesenseProperties;
use crate::document::parse_type;

/// One hit, in the order of relevance Typesense gave. The row itself is in PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchHit {
    pub entity_type: SearchEntityType,
    pub entity_id: Uuid,
}

#[derive(Debug, Clone)]
pub struct SearchQueryService {
    client: TypesenseClient,
    properties: TypesenseProperties,
}

impl SearchQueryService {
    pub fn new(client: TypesenseClient, properties: TypesenseProperties) -> Self {
        Self { client, properties }
    }

    pub fn is_enabled(&self) -> bool {
        self.properties.enabled
    }

    /// The best `size` hits for `term`.
    ///
    /// `allowed_library_ids` are the libraries the caller may see, `None` for a caller who may
    /// see all of them. A document outside that set never comes back, and neither does one
    /// without a library. `library_id` narrows the search to one library; the caller has
    /// checked that it is an allowed one.
    pub async fn search(
        &self,
        term: &str,
        size: i32,
        library_id: Option<Uuid>,
        allowed_library_ids: Option<&[Uuid]>,
    ) -> Result<Vec<SearchHit>, TypesenseError> {
        let answer =
            self.client.search(&self.properties.collection, term, size, library_id, allowed_library_ids).await?;
        let Some(answer) = answer else { return Ok(Vec::new()) };
        let hits = answer["hits"].as_array().map(Vec::as_slice).unwrap_or_default();
        hits.iter().map(|hit| hit_of(&hit["document"])).collect()
    }
}

fn hit_of(document: &serde_json::Value) -> Result<SearchHit, TypesenseError> {
    let entity_type = parse_type(&text_of(&document["type"]));
    let entity_id = Uuid::parse_str(&text_of(&document["id"])).ok();
    match (entity_type, entity_id) {
        (Some(entity_type), Some(entity_id)) => Ok(SearchHit { entity_type, entity_id }),
        _ => Err(TypesenseError::Hit(document.to_string())),
    }
}
