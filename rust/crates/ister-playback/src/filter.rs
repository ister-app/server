//! Filter definitions as they are kept in rows: on a saved view, on a smart playlist, pinned on
//! a play queue. The engine that runs them is behind [`crate::seams::FilterQueries`].

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::{FilterKind, SortingEnum, SortingOrder};
use crate::{Result, invalid};

/// One row of a filter group. Field and operator are kept as their names: which of them exist
/// is the engine's knowledge, and it says so when it validates a filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterCondition {
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub operator: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
}

/// One filter group: conditions and nested groups, combined by `match` (`ALL` or `ANY`). The
/// limit caps the total and only counts on the outermost group.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaFilter {
    #[serde(rename = "match", default)]
    pub match_: Option<String>,
    #[serde(default)]
    pub conditions: Option<Vec<FilterCondition>>,
    #[serde(default)]
    pub groups: Option<Vec<MediaFilter>>,
    #[serde(default)]
    pub limit: Option<i32>,
}

/// The filter a queue was made from, frozen onto it: editing the saved view or the playlist
/// must not reshape a queue that is playing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedFilter {
    pub kind: FilterKind,
    pub filter: MediaFilter,
    #[serde(default)]
    pub library_id: Option<Uuid>,
    #[serde(default)]
    pub sorting: Option<SortingEnum>,
    #[serde(default)]
    pub sorting_order: Option<SortingOrder>,
}

pub fn write_pinned(pinned: &PinnedFilter) -> Result<String> {
    serde_json::to_string(pinned).map_err(|_| invalid("Filter cannot be serialized"))
}

pub fn read_pinned(json: &str) -> Result<PinnedFilter> {
    serde_json::from_str(json).map_err(|_| invalid("Stored filter cannot be parsed"))
}

pub fn write_filter(filter: &MediaFilter) -> Result<String> {
    serde_json::to_string(filter).map_err(|_| invalid("Filter cannot be serialized"))
}

pub fn read_filter(json: &str) -> Result<MediaFilter> {
    serde_json::from_str(json).map_err(|_| invalid("Stored filter cannot be parsed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_filter_is_written_the_way_the_java_server_writes_it() {
        let library = Uuid::parse_str("3f2b8d4e-0d3c-4d0a-9b1e-6a1f2c3d4e5f").unwrap();
        let pinned = PinnedFilter {
            kind: FilterKind::Track,
            filter: MediaFilter {
                match_: Some("ALL".into()),
                conditions: Some(vec![FilterCondition {
                    field: Some("GENRE".into()),
                    operator: Some("EQUALS".into()),
                    value: Some("Jazz".into()),
                }]),
                groups: None,
                limit: Some(25),
            },
            library_id: Some(library),
            sorting: Some(SortingEnum::Name),
            sorting_order: None,
        };
        let json = write_pinned(&pinned).unwrap();
        assert_eq!(
            json,
            "{\"kind\":\"TRACK\",\"filter\":{\"match\":\"ALL\",\"conditions\":[{\"field\":\"GENRE\",\
             \"operator\":\"EQUALS\",\"value\":\"Jazz\"}],\"groups\":null,\"limit\":25},\
             \"libraryId\":\"3f2b8d4e-0d3c-4d0a-9b1e-6a1f2c3d4e5f\",\"sorting\":\"NAME\",\"sortingOrder\":null}"
        );
        assert_eq!(read_pinned(&json).unwrap(), pinned);
    }

    #[test]
    fn a_row_of_a_newer_server_still_parses() {
        let filter = read_filter("{\"match\":\"ANY\",\"later\":true,\"conditions\":[{\"field\":\"YEAR\",\"extra\":1}]}").unwrap();
        assert_eq!(filter.match_.as_deref(), Some("ANY"));
        assert_eq!(filter.conditions.unwrap()[0].field.as_deref(), Some("YEAR"));
        assert!(read_filter("not json").is_err());
    }
}
