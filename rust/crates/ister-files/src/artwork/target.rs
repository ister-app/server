//! The item an artwork action is about: exactly one kind of item plus its id.
//!
//! Every item that carries images hangs them off a nullable foreign key of the image row; this
//! is the one place that maps a kind to that column.

use ister_db::rows::Image;
use uuid::Uuid;

use super::ArtworkError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Movie,
    Show,
    Episode,
    Album,
    Person,
    Book,
    Podcast,
    Game,
    Series,
}

/// In the order the ids of a target are given in.
const KINDS: [TargetKind; 9] = [
    TargetKind::Movie,
    TargetKind::Show,
    TargetKind::Episode,
    TargetKind::Album,
    TargetKind::Person,
    TargetKind::Book,
    TargetKind::Podcast,
    TargetKind::Game,
    TargetKind::Series,
];

impl TargetKind {
    /// The column of `image_entity` that points at an item of this kind.
    pub fn column(self) -> &'static str {
        match self {
            Self::Movie => "movie_entity_id",
            Self::Show => "show_entity_id",
            Self::Episode => "episode_entity_id",
            Self::Album => "album_entity_id",
            Self::Person => "person_entity_id",
            Self::Book => "book_entity_id",
            Self::Podcast => "podcast_entity_id",
            Self::Game => "game_entity_id",
            Self::Series => "series_entity_id",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageTarget {
    pub kind: TargetKind,
    pub id: Uuid,
}

/// The shape a client names a target in: one optional id per kind, exactly one set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImageTargetIds {
    pub movie_id: Option<Uuid>,
    pub show_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub album_id: Option<Uuid>,
    pub person_id: Option<Uuid>,
    pub book_id: Option<Uuid>,
    pub podcast_id: Option<Uuid>,
    pub game_id: Option<Uuid>,
    pub series_id: Option<Uuid>,
}

impl ImageTargetIds {
    /// A bad request when none or several ids are given.
    pub fn target(&self) -> Result<ImageTarget, ArtworkError> {
        let ids = [
            self.movie_id,
            self.show_id,
            self.episode_id,
            self.album_id,
            self.person_id,
            self.book_id,
            self.podcast_id,
            self.game_id,
            self.series_id,
        ];
        let mut given = KINDS.into_iter().zip(ids).filter_map(|(kind, id)| id.map(|id| ImageTarget { kind, id }));
        match (given.next(), given.next()) {
            (Some(target), None) => Ok(target),
            _ => Err(ArtworkError::BadRequest("An image target must name exactly one item".to_string())),
        }
    }
}

impl ImageTarget {
    pub fn new(kind: TargetKind, id: Uuid) -> Self {
        Self { kind, id }
    }

    /// The target an existing image row belongs to; `None` for a row of something that is not
    /// a target (a season, an achievement icon).
    pub fn of_image(image: &Image) -> Option<Self> {
        let ids = [
            image.movie_entity_id,
            image.show_entity_id,
            image.episode_entity_id,
            image.album_entity_id,
            image.person_entity_id,
            image.book_entity_id,
            image.podcast_entity_id,
            image.game_entity_id,
            image.series_entity_id,
        ];
        KINDS.into_iter().zip(ids).find_map(|(kind, id)| id.map(|id| Self { kind, id }))
    }

    /// Whether a video frame can be the source: only items that own video files.
    pub fn has_video(&self) -> bool {
        matches!(self.kind, TargetKind::Movie | TargetKind::Episode)
    }

    /// The id for the column of `kind`, and nothing for every other.
    pub(super) fn id_for(&self, kind: TargetKind) -> Option<Uuid> {
        (self.kind == kind).then_some(self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_names_exactly_one_item() {
        let id = Uuid::new_v4();
        let one = ImageTargetIds { album_id: Some(id), ..Default::default() };
        assert_eq!(one.target().unwrap(), ImageTarget::new(TargetKind::Album, id));
        assert!(ImageTargetIds::default().target().is_err());
        let two = ImageTargetIds { movie_id: Some(id), series_id: Some(id), ..Default::default() };
        assert!(two.target().is_err());
    }

    #[test]
    fn only_films_and_episodes_have_a_video() {
        let id = Uuid::new_v4();
        assert!(ImageTarget::new(TargetKind::Movie, id).has_video());
        assert!(ImageTarget::new(TargetKind::Episode, id).has_video());
        assert!(!ImageTarget::new(TargetKind::Show, id).has_video());
    }
}
