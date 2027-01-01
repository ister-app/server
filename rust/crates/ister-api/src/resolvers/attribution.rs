//! The providers whose metadata and images are on this server, with the name, the link and
//! the notice each of them asks for.

use std::collections::HashSet;

use serde_json::json;

use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::ApiResult;

const TMDB_NOTICE: &str = "This product uses the TMDB API but is not endorsed or certified by TMDB.";

/// The providers that are credited: source, name, link. Files of the library itself, podcast
/// feeds and what an admin added are nobody to credit.
const PROVIDERS: &[(&str, &str, Option<&str>)] = &[
    ("TMDB", "TMDB", Some("https://www.themoviedb.org")),
    ("MUSICBRAINZ", "MusicBrainz", Some("https://musicbrainz.org")),
    ("COVER_ART_ARCHIVE", "Cover Art Archive", Some("https://coverartarchive.org")),
    ("WIKIMEDIA_COMMONS", "Wikimedia Commons", Some("https://commons.wikimedia.org")),
    ("WIKIPEDIA", "Wikipedia", Some("https://www.wikipedia.org")),
    ("WIKIDATA", "Wikidata", Some("https://www.wikidata.org")),
    ("OPEN_LIBRARY", "Open Library", Some("https://openlibrary.org")),
    ("STEAM", "Steam", Some("https://store.steampowered.com")),
    ("USER", "User", None),
];

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("attributions", attributions);
}

/// Readable without a login, as an about page is.
async fn attributions(call: Call<'_, App>) -> ApiResult<Json> {
    let in_use: HashSet<String> = sqlx::query_scalar(
        "select distinct source from metadata_entity where source is not null
         union select distinct source from image_entity where source is not null",
    )
    .fetch_all(&call.state.pool)
    .await?
    .into_iter()
    .collect();
    Ok(PROVIDERS
        .iter()
        .filter(|(source, ..)| in_use.contains(*source))
        .map(|(source, name, url)| {
            json!({
                "source": source,
                "name": name,
                "url": url,
                "notice": (*source == "TMDB").then_some(TMDB_NOTICE),
                "license": match *source {
                    "WIKIPEDIA" => Some("CC BY-SA 4.0"),
                    "WIKIMEDIA_COMMONS" => Some("Varies per file (see Wikimedia Commons)"),
                    _ => None,
                },
            })
        })
        .collect())
}
