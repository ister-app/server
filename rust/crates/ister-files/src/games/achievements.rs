//! Achievements as the client reports them, which reads them from the files of the emulator or
//! the store on its own machine after a session. A report carries the whole list of what the
//! game has (so that "7 of 42" is right) with the unlocks the client saw; a definition is one
//! row per (game, source, external id), and the moment of an unlock never moves forward. Icons
//! arrive one by one as PNG bodies and become `ICON` images in the cache store, which also
//! keeps the cache sweep from taking them.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, TimeZone, Utc};
use ister_db::rows::{GameAchievement, Image};
use ister_disk::store::{self, NewImage};
use ister_disk::types::ImageType;
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::{hex, storage_error};
use crate::{FilesDeps, FilesError, FilesResult};

/// Where the definitions and unlocks of a game come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Source {
    /// The trophy files of RPCS3.
    Ps3Trophy,
    /// Steam's local stats cache.
    Steam,
    /// Kept for RetroAchievements.
    Retroachievements,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ps3Trophy => "PS3_TROPHY",
            Self::Steam => "STEAM",
            Self::Retroachievements => "RETROACHIEVEMENTS",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        [Self::Ps3Trophy, Self::Steam, Self::Retroachievements].into_iter().find(|source| source.as_str() == name)
    }
}

/// One achievement as the client saw it. `unlocked_at` is nothing while it is locked; a client
/// may leave `hidden` and `sortOrder` out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reported {
    pub external_id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub grade: Option<String>,
    #[serde(deserialize_with = "or_default")]
    pub hidden: bool,
    #[serde(deserialize_with = "or_default")]
    pub sort_order: i32,
    #[serde(deserialize_with = "moment")]
    pub unlocked_at: Option<DateTime<Utc>>,
}

/// A value that may also be written as `null`.
fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(deserializer: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A moment as text (`2026-01-02T03:04:05Z`) or as seconds since 1970.
fn moment<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Written {
        Text(DateTime<Utc>),
        Seconds(f64),
    }
    Ok(match Option::<Written>::deserialize(deserializer)? {
        None => None,
        Some(Written::Text(moment)) => Some(moment),
        Some(Written::Seconds(seconds)) => {
            let nanos = (seconds.fract() * 1e9).round() as u32;
            Some(Utc.timestamp_opt(seconds.floor() as i64, nanos.min(999_999_999)).single().ok_or_else(|| {
                serde::de::Error::custom(format!("{seconds} is no moment"))
            })?)
        }
    })
}

/// How many achievements a game has, and how many of them the caller unlocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub total: i64,
    pub unlocked: i64,
}

/// Records a report. With `complete` the client vouches that `reported` is all the game has
/// for `source` (a trophy configuration, a Steam schema): definitions of that source the
/// report does not name are stale (a set an earlier client credited to the wrong game) and go,
/// with everybody's unlocks of them. A partial or empty report never removes anything.
pub async fn report(
    pool: &PgPool,
    user: Uuid,
    game: Uuid,
    source: Source,
    reported: &[Reported],
    device_name: Option<&str>,
    complete: bool,
) -> sqlx::Result<Summary> {
    let mut transaction = pool.begin().await?;
    let mut existing: HashMap<String, GameAchievement> = definitions(&mut transaction, game, source)
        .await?
        .into_iter()
        .map(|definition| (definition.external_id.clone(), definition))
        .collect();
    let mut unlocks: HashMap<String, (Uuid, DateTime<Utc>)> = sqlx::query_as(
        "select a.external_id, u.id, u.unlocked_at from user_game_achievement_entity u
         join game_achievement_entity a on a.id = u.game_achievement_entity_id
         where u.user_entity_id = $1 and a.game_entity_id = $2 and a.source = $3",
    )
    .bind(user)
    .bind(game)
    .bind(source.as_str())
    .fetch_all(&mut *transaction)
    .await?
    .into_iter()
    .map(|(external_id, id, unlocked_at): (String, Uuid, DateTime<Utc>)| (external_id, (id, unlocked_at)))
    .collect();

    for item in reported {
        let (Some(external_id), Some(name)) = (&item.external_id, &item.name) else { continue };
        if external_id.trim().is_empty() {
            continue;
        }
        let definition =
            upsert_definition(&mut transaction, &mut existing, game, source, external_id, name, item).await?;
        if let Some(unlocked_at) = item.unlocked_at {
            upsert_unlock(&mut transaction, &mut unlocks, user, definition, external_id, unlocked_at, device_name)
                .await?;
        }
    }
    if complete && !reported.is_empty() {
        let current: HashSet<&str> = reported.iter().filter_map(|item| item.external_id.as_deref()).collect();
        let stale: Vec<Uuid> = existing
            .values()
            .filter(|definition| !current.contains(definition.external_id.as_str()))
            .map(|definition| definition.id)
            .collect();
        if !stale.is_empty() {
            tracing::info!(
                "Dropping {} {} achievement(s) of game {game} the client's complete set does not carry",
                stale.len(),
                source.as_str()
            );
            sqlx::query("delete from user_game_achievement_entity where game_achievement_entity_id = any($1)")
                .bind(&stale)
                .execute(&mut *transaction)
                .await?;
            sqlx::query("delete from game_achievement_entity where id = any($1)")
                .bind(&stale)
                .execute(&mut *transaction)
                .await?;
        }
    }
    let unlocked: i64 = sqlx::query_scalar(
        "select count(*) from user_game_achievement_entity u
         join game_achievement_entity a on a.id = u.game_achievement_entity_id
         where u.user_entity_id = $1 and a.game_entity_id = $2",
    )
    .bind(user)
    .bind(game)
    .fetch_one(&mut *transaction)
    .await?;
    let total: i64 = sqlx::query_scalar("select count(*) from game_achievement_entity where game_entity_id = $1")
        .bind(game)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Summary { total, unlocked })
}

async fn definitions(conn: &mut PgConnection, game: Uuid, source: Source) -> sqlx::Result<Vec<GameAchievement>> {
    sqlx::query_as(ister_db::sql(format!(
        "select {} from game_achievement_entity where game_entity_id = $1 and source = $2",
        GameAchievement::COLUMNS
    )))
    .bind(game)
    .bind(source.as_str())
    .fetch_all(conn)
    .await
}

/// The id of the definition, made or brought up to date with what the client says of it.
async fn upsert_definition(
    conn: &mut PgConnection,
    existing: &mut HashMap<String, GameAchievement>,
    game: Uuid,
    source: Source,
    external_id: &str,
    name: &str,
    item: &Reported,
) -> sqlx::Result<Uuid> {
    let Some(definition) = existing.get_mut(external_id) else {
        let created: GameAchievement = sqlx::query_as(ister_db::sql(format!(
            "insert into game_achievement_entity
               (id, date_created, date_updated, game_entity_id, source, external_id, name, description, grade,
                hidden, sort_order)
             values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10) returning {}",
            GameAchievement::COLUMNS
        )))
        .bind(Uuid::new_v4())
        .bind(Utc::now())
        .bind(game)
        .bind(source.as_str())
        .bind(external_id)
        .bind(name)
        .bind(&item.description)
        .bind(&item.grade)
        .bind(item.hidden)
        .bind(item.sort_order)
        .fetch_one(conn)
        .await?;
        let id = created.id;
        existing.insert(external_id.to_string(), created);
        return Ok(id);
    };
    let changed = definition.name != name
        || definition.description != item.description
        || definition.grade != item.grade
        || definition.hidden != item.hidden
        || definition.sort_order != item.sort_order;
    if changed {
        *definition = sqlx::query_as(ister_db::sql(format!(
            "update game_achievement_entity
             set name = $2, description = $3, grade = $4, hidden = $5, sort_order = $6, date_updated = $7
             where id = $1 returning {}",
            GameAchievement::COLUMNS
        )))
        .bind(definition.id)
        .bind(name)
        .bind(&item.description)
        .bind(&item.grade)
        .bind(item.hidden)
        .bind(item.sort_order)
        .bind(Utc::now())
        .fetch_one(conn)
        .await?;
    }
    Ok(definition.id)
}

async fn upsert_unlock(
    conn: &mut PgConnection,
    unlocks: &mut HashMap<String, (Uuid, DateTime<Utc>)>,
    user: Uuid,
    definition: Uuid,
    external_id: &str,
    unlocked_at: DateTime<Utc>,
    device_name: Option<&str>,
) -> sqlx::Result<()> {
    match unlocks.get_mut(external_id) {
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "insert into user_game_achievement_entity
                   (id, date_created, date_updated, user_entity_id, game_achievement_entity_id, unlocked_at,
                    device_name)
                 values ($1, $2, $2, $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(Utc::now())
            .bind(user)
            .bind(definition)
            .bind(unlocked_at)
            .bind(device_name)
            .execute(conn)
            .await?;
            unlocks.insert(external_id.to_string(), (id, unlocked_at));
        }
        // An earlier, more precise moment (that of the trophy file) replaces a "first seen" one.
        Some((id, known)) if unlocked_at < *known => {
            sqlx::query("update user_game_achievement_entity set unlocked_at = $2, date_updated = $3 where id = $1")
                .bind(*id)
                .bind(unlocked_at)
                .bind(Utc::now())
                .execute(conn)
                .await?;
            *known = unlocked_at;
        }
        Some(_) => {}
    }
    Ok(())
}

/// Stores an icon for a definition; `None` when the game has no such definition. The stored
/// path carries a digest of the bytes, so a different icon is a different image row with a
/// different download URL: that URL is served with a day of `max-age`, and clients would keep
/// showing the old picture under an id that is used again. The replaced row is deleted, which
/// leaves its file to the cache sweep; the same bytes again use the same row.
pub async fn store_icon(
    deps: &FilesDeps,
    max_bytes: u64,
    game: Uuid,
    source: Source,
    external_id: &str,
    png: Vec<u8>,
) -> FilesResult<Option<Image>> {
    if png.len() as u64 > max_bytes {
        return Err(FilesError::bad_request(format!("Icon larger than {max_bytes}B")));
    }
    let mut connection = deps.pool().acquire().await?;
    let found = definitions(&mut connection, game, source).await?;
    let Some(definition) = found.into_iter().find(|definition| definition.external_id == external_id) else {
        return Ok(None);
    };
    // The write happens without a connection in hand: the cache store may be a bucket.
    drop(connection);
    let cache = deps.disk.cache.store().await.map_err(storage_error)?;
    let digest = hex(&Sha256::digest(&png)[..6]);
    let key = format!(
        "achievements/{game}/{}/{}-{digest}.png",
        source.as_str().to_lowercase(),
        file_name_of(external_id)
    );
    let stored_path = cache.write_bytes(&key, png, Some("image/png")).await.map_err(storage_error)?;
    let directory = cache.directory().id;

    let mut transaction = deps.pool().begin().await?;
    let now = Utc::now();
    let image = match store::find_image(&mut transaction, directory, &stored_path).await? {
        Some(image) => image,
        None => {
            let source_uri = format!("achievement://{game}/{}/{external_id}", source.as_str());
            let new = NewImage {
                directory_id: directory,
                path: &stored_path,
                image_type: Some(ImageType::Icon),
                source_uri: Some(&source_uri),
                file_creation_time: Some(now),
                file_last_modified_time: Some(now),
                game_id: Some(game),
                ..Default::default()
            };
            store::insert_image(&mut transaction, &new).await?
        }
    };
    let image: Image = sqlx::query_as(ister_db::sql(format!(
        "update image_entity set game_entity_id = $2, file_last_modified_time = $3, date_updated = $3
         where id = $1 returning {}",
        Image::COLUMNS
    )))
    .bind(image.id)
    .bind(game)
    .bind(now)
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query("update game_achievement_entity set icon_image_entity_id = $2, date_updated = $3 where id = $1")
        .bind(definition.id)
        .bind(image.id)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
    if let Some(previous) = definition.icon_image_entity_id.filter(|previous| *previous != image.id) {
        sqlx::query("delete from image_entity where id = $1").bind(previous).execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    Ok(Some(image))
}

/// An external id as part of a file name: everything but letters, digits, `.`, `_` and `-`
/// becomes `_`.
fn file_name_of(external_id: &str) -> String {
    let mut name = String::with_capacity(external_id.len());
    for c in external_id.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            name.push(c);
        } else {
            // One per UTF-16 unit, so that every node gives the same name to the same id.
            (0..c.len_utf16()).for_each(|_| name.push('_'));
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_may_leave_out_what_it_does_not_know() {
        let item: Reported = serde_json::from_str(r#"{"externalId":"1","name":"First","extra":true}"#).unwrap();
        assert_eq!(item, Reported { external_id: Some("1".into()), name: Some("First".into()), ..Default::default() });
        let item: Reported = serde_json::from_str(
            r#"{"externalId":"2","name":"N","hidden":null,"sortOrder":null,"unlockedAt":null,"grade":"GOLD"}"#,
        )
        .unwrap();
        assert!(!item.hidden && item.sort_order == 0 && item.unlocked_at.is_none());
        assert_eq!(item.grade.as_deref(), Some("GOLD"));
    }

    #[test]
    fn a_moment_is_text_or_seconds() {
        let text: Reported = serde_json::from_str(r#"{"unlockedAt":"2026-01-02T03:04:05Z"}"#).unwrap();
        let seconds: Reported = serde_json::from_str(r#"{"unlockedAt":1767323045}"#).unwrap();
        assert_eq!(text.unlocked_at, seconds.unlocked_at);
        assert_eq!(text.unlocked_at.unwrap().to_rfc3339(), "2026-01-02T03:04:05+00:00");
        assert!(serde_json::from_str::<Reported>(r#"{"unlockedAt":"yesterday"}"#).is_err());
    }

    #[test]
    fn a_source_is_one_of_three() {
        assert_eq!(Source::parse("PS3_TROPHY"), Some(Source::Ps3Trophy));
        assert_eq!(Source::parse("steam"), None);
        assert_eq!(serde_json::from_str::<Source>("\"RETROACHIEVEMENTS\"").unwrap().as_str(), "RETROACHIEVEMENTS");
    }

    #[test]
    fn an_external_id_becomes_a_safe_file_name() {
        assert_eq!(file_name_of("ACH_1.a-b"), "ACH_1.a-b");
        assert_eq!(file_name_of("../é 1"), "..___1");
        assert_eq!(file_name_of("😀"), "__");
    }
}
