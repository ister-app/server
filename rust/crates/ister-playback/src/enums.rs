//! The enums these tables keep as text, by their Java constant names.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{Error, Result, invalid};

/// The constant name an enum is stored under.
pub fn name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        _ => String::new(),
    }
}

/// The enum a stored name stands for.
pub fn parse<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(text.to_string()))
        .map_err(|_| invalid(format!("Unknown value {text}")))
}

pub(crate) fn parse_opt<T: DeserializeOwned>(text: Option<&str>) -> Result<Option<T>> {
    text.map(parse).transpose()
}

macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
        pub enum $name { $($variant),+ }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&name(self))
            }
        }

        impl std::str::FromStr for $name {
            type Err = Error;
            fn from_str(text: &str) -> Result<Self> {
                parse(text)
            }
        }
    };
}

names!(
    /// What a play queue was made from.
    PlayQueueSourceType { Movie, Show, Album, Library, Book, Podcast, Artist, Filter, Playlist }
);
names!(
    /// Which ranked track list of an artist a queue plays.
    RankKind { RecentlyPlayed, MostPlayed, HighestRated, RecentlyAdded }
);
names!(
    /// The answer to "may I listen along with this queue". `NotFound` also covers a caller
    /// without control rights; `NoLibraryAccess` is only told to one who has them.
    FollowResult { Ok, NotFound, NoLibraryAccess }
);
names!(
    /// Who may see a user's playback sessions.
    SharingScope { Everyone, Allowlist, Private }
);
names!(
    /// What an account-level sharing grant allows.
    SharingCapability { View, Control }
);
names!(PlaylistType { Manual, Smart });
names!(
    /// The container a track history is asked for.
    TrackHistoryScope { Album, Artist }
);
names!(SortingEnum { DateCreated, Name, ReleaseYear });
names!(SortingOrder { Descending, Ascending });
names!(LibraryType { Movie, Show, Music, Book, Podcast, Comic, Game, Photo });
names!(
    /// The kind of item a filter yields.
    FilterKind { Artist, Album, Track, Movie, Show, Episode }
);
