//! Custom media filters: which fields and operators exist, and the engine that turns a
//! definition into SQL over the media tables.
//!
//! A definition ([`MediaFilter`]) keeps its fields and operators as names; this module is where
//! those names get their meaning, and where a definition that cannot be run is refused.

mod engine;

use std::str::FromStr;

pub use engine::{FilterEngine, FilterRow, Page, PageRequest};
pub use ister_playback::enums::{FilterKind, SortingEnum, SortingOrder};
pub use ister_playback::filter::{FilterCondition, MediaFilter};
pub use ister_playback::seams::{ChunkPage, FilterScope};

/// The value shape a filter field compares against; decides which operators apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterValueType {
    String,
    Number,
    Date,
    Boolean,
}

macro_rules! named {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The name the value is stored and sent under.
            pub fn name(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }

        impl FromStr for $name {
            type Err = ();
            fn from_str(text: &str) -> Result<Self, ()> {
                match text { $($text => Ok($name::$variant),)+ _ => Err(()) }
            }
        }
    };
}

named!(
    /// The fields a filter can compare on. Which of them apply to which [`FilterKind`], and
    /// against which columns, is the engine's knowledge ([`supported_fields`]).
    FilterField {
        /// The item's own title: the name column, or the metadata title for tracks and episodes.
        Title => "TITLE",
        ArtistName => "ARTIST_NAME",
        AlbumName => "ALBUM_NAME",
        ReleaseYear => "RELEASE_YEAR",
        BirthYear => "BIRTH_YEAR",
        /// Free-text metadata genre, matched over every metadata row of the item and its parent.
        Genre => "GENRE",
        /// The calling user's own rating.
        Rating => "RATING",
        /// How often the calling user played the track. Tracks only.
        PlayCount => "PLAY_COUNT",
        /// When the calling user last played the track. Tracks only.
        LastPlayedAt => "LAST_PLAYED_AT",
        /// Duration of the item's media file, in milliseconds.
        Duration => "DURATION",
        /// Whether the calling user watched the item to the end. Movies and episodes.
        Watched => "WATCHED",
        /// When the item was added to the library.
        DateAdded => "DATE_ADDED",
    }
);

impl FilterField {
    pub fn value_type(self) -> FilterValueType {
        match self {
            Self::Title | Self::ArtistName | Self::AlbumName | Self::Genre => FilterValueType::String,
            Self::ReleaseYear | Self::BirthYear | Self::Rating | Self::PlayCount | Self::Duration => {
                FilterValueType::Number
            }
            Self::LastPlayedAt | Self::DateAdded => FilterValueType::Date,
            Self::Watched => FilterValueType::Boolean,
        }
    }
}

named!(
    /// The comparison of a filter condition; each value shape allows some of them.
    FilterOperator {
        Equals => "EQUALS",
        NotEquals => "NOT_EQUALS",
        Contains => "CONTAINS",
        NotContains => "NOT_CONTAINS",
        LessThan => "LESS_THAN",
        GreaterThan => "GREATER_THAN",
        Before => "BEFORE",
        After => "AFTER",
        /// Within the last N days, counted back from now or from a queue's freeze point.
        InLastDays => "IN_LAST_DAYS",
        IsSet => "IS_SET",
        IsNotSet => "IS_NOT_SET",
    }
);

impl FilterOperator {
    pub fn applies_to(self, value_type: FilterValueType) -> bool {
        use FilterOperator::*;
        match value_type {
            FilterValueType::String => matches!(self, Equals | NotEquals | Contains | NotContains | IsSet | IsNotSet),
            FilterValueType::Number => matches!(self, Equals | NotEquals | LessThan | GreaterThan | IsSet | IsNotSet),
            FilterValueType::Date => matches!(self, Before | After | InLastDays | IsSet | IsNotSet),
            FilterValueType::Boolean => matches!(self, Equals),
        }
    }

    /// Whether the operator compares against a value; `IS_SET` and `IS_NOT_SET` take none.
    pub fn needs_value(self) -> bool {
        !matches!(self, Self::IsSet | Self::IsNotSet)
    }
}

named!(
    /// How the conditions and groups of one filter group combine.
    FilterMatch {
        All => "ALL",
        Any => "ANY",
    }
);

/// The fields a filter for this kind may use.
pub fn supported_fields(kind: FilterKind) -> &'static [FilterField] {
    use FilterField::*;
    match kind {
        FilterKind::Artist => &[Title, BirthYear, Genre, DateAdded],
        FilterKind::Album => &[Title, ArtistName, ReleaseYear, Genre, Rating, DateAdded],
        FilterKind::Track => &[
            Title, ArtistName, AlbumName, ReleaseYear, Genre, Rating, PlayCount, LastPlayedAt, Duration, DateAdded,
        ],
        FilterKind::Movie => &[Title, ReleaseYear, Genre, Rating, Duration, Watched, DateAdded],
        FilterKind::Show => &[Title, ReleaseYear, Genre, Rating, DateAdded],
        FilterKind::Episode => &[Title, ReleaseYear, Genre, Rating, Duration, Watched, DateAdded],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_read_back() {
        for field in FilterField::ALL {
            assert_eq!(field.name().parse::<FilterField>(), Ok(*field));
        }
        for operator in FilterOperator::ALL {
            assert_eq!(operator.name().parse::<FilterOperator>(), Ok(*operator));
        }
        assert!("YEAR".parse::<FilterField>().is_err());
        assert_eq!("ANY".parse::<FilterMatch>(), Ok(FilterMatch::Any));
    }

    #[test]
    fn each_value_shape_has_its_operators() {
        assert!(FilterOperator::Contains.applies_to(FilterValueType::String));
        assert!(!FilterOperator::LessThan.applies_to(FilterValueType::String));
        assert!(FilterOperator::InLastDays.applies_to(FilterValueType::Date));
        assert!(!FilterOperator::IsSet.applies_to(FilterValueType::Boolean));
        assert!(!FilterOperator::IsSet.needs_value());
        assert!(FilterOperator::Equals.needs_value());
    }

    #[test]
    fn play_statistics_are_for_tracks_only() {
        assert!(supported_fields(FilterKind::Track).contains(&FilterField::PlayCount));
        assert!(!supported_fields(FilterKind::Movie).contains(&FilterField::PlayCount));
        assert!(!supported_fields(FilterKind::Artist).contains(&FilterField::Rating));
    }
}
