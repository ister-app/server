//! TMDB's cast of a film, a series or an episode. Actors only; the crew is not asked for.

use super::TmdbImageBase;
use super::client::TmdbClient;
use super::model::CastMember;
use crate::error::ProviderError;

/// How a person takes part, as the credit rows name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreditType {
    Cast,
    GuestStar,
}

impl CreditType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cast => "CAST",
            Self::GuestStar => "GUEST_STAR",
        }
    }
}

/// One role of one person. A series lists a person once per role they played in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastCredit {
    pub person_tmdb_id: i64,
    pub person_name: Option<String>,
    /// The person's portrait on TMDB's image host, as a path like `/abc.jpg`.
    pub profile_path: Option<String>,
    pub character_name: Option<String>,
    pub credit_type: CreditType,
    pub cast_order: Option<i32>,
    pub tmdb_credit_id: Option<String>,
}

/// A person's portrait to download: where from, and the provenance its image row gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileImage {
    pub url: String,
    /// `TMDB://<profile path>`
    pub source_uri: String,
}

/// The language a portrait is stored under.
pub const PROFILE_IMAGE_LANGUAGE: &str = "eng";

impl ProfileImage {
    pub fn of(image_base: &TmdbImageBase, profile_path: &str) -> Self {
        Self { url: image_base.url(profile_path), source_uri: format!("TMDB://{profile_path}") }
    }
}

/// An answer without a body is an empty cast: the item's former credits are gone either way.
pub async fn for_movie(client: &TmdbClient, tmdb_movie_id: i64) -> Result<Vec<CastCredit>, ProviderError> {
    let credits = client.movie_credits(tmdb_movie_id).await?;
    Ok(credits.map(|credits| members(credits.cast, CreditType::Cast)).unwrap_or_default())
}

/// One credit per role of each cast member, over all seasons.
pub async fn for_show(client: &TmdbClient, tmdb_series_id: i64) -> Result<Vec<CastCredit>, ProviderError> {
    let Some(credits) = client.tv_series_aggregate_credits(tmdb_series_id).await? else { return Ok(Vec::new()) };
    Ok(credits
        .cast
        .into_iter()
        .flat_map(|member| {
            let (id, name, profile_path, order) = (member.id, member.name, member.profile_path, member.order);
            member.roles.into_iter().map(move |role| CastCredit {
                person_tmdb_id: id,
                person_name: name.clone(),
                profile_path: profile_path.clone(),
                character_name: role.character,
                credit_type: CreditType::Cast,
                cast_order: order,
                tmdb_credit_id: role.credit_id,
            })
        })
        .collect())
}

/// The regular cast first, then the guest stars.
pub async fn for_episode(
    client: &TmdbClient,
    tmdb_series_id: i64,
    season_number: i32,
    episode_number: i32,
) -> Result<Vec<CastCredit>, ProviderError> {
    let Some(credits) = client.tv_episode_credits(tmdb_series_id, season_number, episode_number).await? else {
        return Ok(Vec::new());
    };
    let mut all = members(credits.cast, CreditType::Cast);
    all.extend(members(credits.guest_stars, CreditType::GuestStar));
    Ok(all)
}

/// The year a person was born, which tells a TMDB actor from a same-named person the library
/// already has. `None` when TMDB does not know the birthday.
pub async fn birth_year(client: &TmdbClient, tmdb_person_id: i64) -> Result<Option<i32>, ProviderError> {
    let details = client.person_details(tmdb_person_id).await?;
    Ok(details.and_then(|details| details.birthday).and_then(|birthday| birthday.get(0..4)?.parse().ok()))
}

fn members(cast: Vec<CastMember>, credit_type: CreditType) -> Vec<CastCredit> {
    cast.into_iter()
        .map(|member| CastCredit {
            person_tmdb_id: member.id,
            person_name: member.name,
            profile_path: member.profile_path,
            character_name: member.character,
            credit_type,
            cast_order: member.order,
            tmdb_credit_id: member.credit_id,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::testing::client;
    use super::*;

    async fn tmdb(at: &str, body: Value) -> (MockServer, TmdbClient) {
        let server = MockServer::start().await;
        Mock::given(path(at))
            .and(query_param("language", "en-US"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let (client, _) = client(&server.uri());
        (server, client)
    }

    #[tokio::test]
    async fn movie_credits_are_the_cast_and_not_the_crew() {
        let (_server, client) = tmdb(
            "/3/movie/603/credits",
            json!({
                "cast": [{"id": 5, "name": "Actor", "character": "Neo", "order": 0, "credit_id": "c1", "profile_path": "/p.jpg"}],
                "crew": [{"id": 6, "name": "Director"}]}),
        )
        .await;

        let credits = for_movie(&client, 603).await.unwrap();

        assert_eq!(
            credits,
            vec![CastCredit {
                person_tmdb_id: 5,
                person_name: Some("Actor".into()),
                profile_path: Some("/p.jpg".into()),
                character_name: Some("Neo".into()),
                credit_type: CreditType::Cast,
                cast_order: Some(0),
                tmdb_credit_id: Some("c1".into()),
            }]
        );
    }

    #[tokio::test]
    async fn show_credits_are_one_per_role() {
        let (_server, client) = tmdb(
            "/3/tv/1399/aggregate_credits",
            json!({"cast": [{"id": 5, "name": "Actor", "order": 2, "profile_path": null, "roles": [
                {"character": "Role A", "credit_id": "r1"}, {"character": "Role B", "credit_id": "r2"}]}]}),
        )
        .await;

        let credits = for_show(&client, 1399).await.unwrap();

        assert_eq!(credits.len(), 2);
        assert_eq!(credits[0].character_name.as_deref(), Some("Role A"));
        assert_eq!(credits[1].character_name.as_deref(), Some("Role B"));
        assert_eq!(credits[0].credit_type, CreditType::Cast);
        assert_eq!(credits[0].cast_order, Some(2));
        assert_eq!(credits[0].person_tmdb_id, 5);
        assert_eq!(credits[0].profile_path, None);
        assert_eq!(credits[1].tmdb_credit_id.as_deref(), Some("r2"));
    }

    #[tokio::test]
    async fn episode_credits_are_the_cast_and_the_guest_stars() {
        let (_server, client) = tmdb(
            "/3/tv/1399/season/2/episode/3/credits",
            json!({
                "cast": [{"id": 5, "name": "Actor", "character": "Lead", "order": 0, "credit_id": "c1"}],
                "guest_stars": [{"id": 9, "name": "Guest", "character": "Villain", "order": 10, "credit_id": "g1"}]}),
        )
        .await;

        let credits = for_episode(&client, 1399, 2, 3).await.unwrap();

        assert_eq!(credits.len(), 2);
        assert_eq!(credits[0].credit_type, CreditType::Cast);
        assert_eq!(credits[0].character_name.as_deref(), Some("Lead"));
        assert_eq!(credits[1].credit_type, CreditType::GuestStar);
        assert_eq!(credits[1].character_name.as_deref(), Some("Villain"));
        assert_eq!(credits[1].person_tmdb_id, 9);
        assert_eq!(credits[1].person_name.as_deref(), Some("Guest"));
        assert_eq!(CreditType::GuestStar.as_str(), "GUEST_STAR");
    }

    #[tokio::test]
    async fn an_answer_without_a_body_is_an_empty_cast() {
        let server = MockServer::start().await;
        Mock::given(path("/3/movie/603/credits")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
        let (client, _) = client(&server.uri());

        assert!(for_movie(&client, 603).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_birth_year_is_the_year_of_the_birthday() {
        let (_server, client) = tmdb("/3/person/6384", json!({"birthday": "1964-09-02"})).await;
        assert_eq!(birth_year(&client, 6384).await.unwrap(), Some(1964));
    }

    #[tokio::test]
    async fn a_missing_or_unreadable_birthday_is_no_birth_year() {
        for body in [json!({}), json!({"birthday": null}), json!({"birthday": "196"}), json!({"birthday": "unknown"})] {
            let (_server, client) = tmdb("/3/person/1", body).await;
            assert_eq!(birth_year(&client, 1).await.unwrap(), None);
        }
    }

    #[test]
    fn a_portrait_is_known_by_its_tmdb_path() {
        let image = ProfileImage::of(&TmdbImageBase::new("https://image.tmdb.org/t/p/original"), "/reed.jpg");
        assert_eq!(image.url, "https://image.tmdb.org/t/p/original/reed.jpg");
        assert_eq!(image.source_uri, "TMDB:///reed.jpg");
    }
}
