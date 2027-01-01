//! Photos: who may see and change one ([`access`]), the lists ([`query`]), and the changes
//! that need no file access ([`library`]).
//!
//! Unlike every other media type, access is not decided by the library. A photo belongs to the
//! owner of its root; it is also visible to everybody with library access when the root is
//! shared with all, and to the owner and members of every album it is in. The admin role opens
//! nothing here. The lists carry these rules in their SQL: a query can only return what its
//! scope lets the caller see, and nothing is filtered afterwards.

pub mod access;
pub mod library;
pub mod query;
pub mod store;

use std::str::FromStr;

use chrono::NaiveDateTime;
use uuid::Uuid;

/// What a member of a shared album may do; the owner is not a member and may do everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhotoAlbumRole {
    /// Look only.
    Viewer,
    /// Also add photos, and remove the ones they added.
    Contributor,
    /// Also manage members and remove anybody's photos.
    Manager,
}

impl PhotoAlbumRole {
    pub fn name(self) -> &'static str {
        match self {
            Self::Viewer => "VIEWER",
            Self::Contributor => "CONTRIBUTOR",
            Self::Manager => "MANAGER",
        }
    }

    pub fn can_contribute(self) -> bool {
        self != Self::Viewer
    }

    pub fn can_manage(self) -> bool {
        self == Self::Manager
    }
}

impl FromStr for PhotoAlbumRole {
    type Err = crate::Error;

    fn from_str(text: &str) -> crate::Result<Self> {
        match text {
            "VIEWER" => Ok(Self::Viewer),
            "CONTRIBUTOR" => Ok(Self::Contributor),
            "MANAGER" => Ok(Self::Manager),
            _ => Err(crate::invalid(format!("Unknown album role {text}"))),
        }
    }
}

/// What a photo asset is: a still, a video, or a still with a short motion clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhotoKind {
    Image,
    Video,
    Live,
}

impl PhotoKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "IMAGE",
            Self::Video => "VIDEO",
            Self::Live => "LIVE",
        }
    }
}

/// The pool of photos a list draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhotoScope {
    /// Photos in the caller's own roots: the personal timeline.
    Mine,
    /// Photos in roots shared with everybody.
    Shared,
    /// One album (needs `album_id`). Whoever asks for it has checked the caller's access to
    /// the album first: the list itself does not.
    Album,
    /// Everything the caller may see: own, shared with all, and through albums.
    All,
    /// What the caller put in the trash, or what was trashed from their own roots.
    Trash,
}

/// Which photos a list shows. The scope picks the pool; the other fields narrow it and are all
/// optional. Trashed photos and the clips of live photos never show, except that
/// [`PhotoScope::Trash`] shows the trashed ones.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoFilter {
    pub scope: PhotoScope,
    pub album_id: Option<Uuid>,
    pub folder: Option<String>,
    pub directory_id: Option<Uuid>,
    pub favorite: Option<bool>,
    pub kind: Option<PhotoKind>,
    pub place_id: Option<Uuid>,
    /// Taken at or after this local time.
    pub from: Option<NaiveDateTime>,
    /// Taken before this local time.
    pub to: Option<NaiveDateTime>,
    /// A part of the file name, whatever its case.
    pub file_name: Option<String>,
    pub south: Option<f64>,
    pub west: Option<f64>,
    pub north: Option<f64>,
    pub east: Option<f64>,
}

impl PhotoFilter {
    pub fn of(scope: PhotoScope) -> Self {
        Self {
            scope,
            album_id: None,
            folder: None,
            directory_id: None,
            favorite: None,
            kind: None,
            place_id: None,
            from: None,
            to: None,
            file_name: None,
            south: None,
            west: None,
            north: None,
            east: None,
        }
    }

    pub fn album(album_id: Uuid) -> Self {
        Self { album_id: Some(album_id), ..Self::of(PhotoScope::Album) }
    }

    pub fn with_scope(&self, scope: PhotoScope) -> Self {
        Self { scope, ..self.clone() }
    }

    /// The four sides of a map view, when all of them are given.
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        Some((self.south?, self.west?, self.north?, self.east?))
    }
}

/// The local time a string from a client means (`2024-05-01T10:15:30`, seconds and a fraction
/// optional); nothing for an absent or blank one.
pub fn parse_local(value: Option<&str>) -> crate::Result<Option<NaiveDateTime>> {
    let Some(value) = value.filter(|value| !crate::text::is_blank(value)) else { return Ok(None) };
    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
        .map(Some)
        .ok_or_else(|| crate::invalid(format!("Not a local date and time: {value}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_time_reads_with_and_without_seconds() {
        assert_eq!(parse_local(None).unwrap(), None);
        assert_eq!(parse_local(Some("  ")).unwrap(), None);
        let full = parse_local(Some("2024-05-01T10:15:30")).unwrap().unwrap();
        assert_eq!(full.to_string(), "2024-05-01 10:15:30");
        let short = parse_local(Some("2024-05-01T10:15")).unwrap().unwrap();
        assert_eq!(short.to_string(), "2024-05-01 10:15:00");
        let fraction = parse_local(Some("2024-05-01T10:15:30.250")).unwrap().unwrap();
        assert_eq!(fraction.to_string(), "2024-05-01 10:15:30.250");
        assert!(parse_local(Some("2024-05-01")).is_err());
    }

    #[test]
    fn a_viewer_looks_a_contributor_adds_a_manager_manages() {
        assert!(!PhotoAlbumRole::Viewer.can_contribute());
        assert!(PhotoAlbumRole::Contributor.can_contribute());
        assert!(!PhotoAlbumRole::Contributor.can_manage());
        assert!(PhotoAlbumRole::Manager.can_manage());
        assert_eq!("MANAGER".parse::<PhotoAlbumRole>().unwrap(), PhotoAlbumRole::Manager);
        assert!("OWNER".parse::<PhotoAlbumRole>().is_err());
    }

    #[test]
    fn a_map_view_needs_all_four_sides() {
        let mut filter = PhotoFilter::of(PhotoScope::Mine);
        filter.south = Some(1.0);
        filter.west = Some(2.0);
        filter.north = Some(3.0);
        assert_eq!(filter.bounds(), None);
        filter.east = Some(4.0);
        assert_eq!(filter.bounds(), Some((1.0, 2.0, 3.0, 4.0)));
        assert_eq!(filter.with_scope(PhotoScope::All).scope, PhotoScope::All);
        assert_eq!(PhotoFilter::album(Uuid::nil()).scope, PhotoScope::Album);
    }
}
