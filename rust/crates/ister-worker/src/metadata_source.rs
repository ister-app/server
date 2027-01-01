//! Which provider a text or an image came from.

/// The external provider of a metadata row or image, as the `source` columns name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetadataSource {
    Tmdb,
    Musicbrainz,
    CoverArtArchive,
    WikimediaCommons,
    Wikipedia,
    Wikidata,
    OpenLibrary,
    PodcastFeed,
    LocalFile,
    Steam,
    User,
}

impl MetadataSource {
    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => "TMDB",
            Self::Musicbrainz => "MUSICBRAINZ",
            Self::CoverArtArchive => "COVER_ART_ARCHIVE",
            Self::WikimediaCommons => "WIKIMEDIA_COMMONS",
            Self::Wikipedia => "WIKIPEDIA",
            Self::Wikidata => "WIKIDATA",
            Self::OpenLibrary => "OPEN_LIBRARY",
            Self::PodcastFeed => "PODCAST_FEED",
            Self::LocalFile => "LOCAL_FILE",
            Self::Steam => "STEAM",
            Self::User => "USER",
        }
    }
}
