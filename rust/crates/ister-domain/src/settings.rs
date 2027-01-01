//! A user's playback preferences; a user who never saved any gets the defaults.

use chrono::Utc;
use ister_db::rows::UserSettings as Row;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::Result;
use crate::users::{self, Caller};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSettings {
    pub preferred_audio_languages: Vec<String>,
    pub preferred_subtitle_languages: Vec<String>,
    pub direct_play: bool,
    pub transcode: bool,
    pub max_video_height: Option<i32>,
    pub auto_skip_intro: bool,
    pub hide_subtitles_matching_audio: bool,
}

impl UserSettings {
    /// What a user has who never saved settings: the server's languages (`app.ister.languages`),
    /// direct play, no cap on the video quality.
    pub fn defaults(default_languages: &[String]) -> Self {
        Self {
            preferred_audio_languages: default_languages.to_vec(),
            preferred_subtitle_languages: default_languages.to_vec(),
            direct_play: true,
            transcode: false,
            max_video_height: None,
            auto_skip_intro: false,
            hide_subtitles_matching_audio: false,
        }
    }

    fn from_row(row: Row) -> Self {
        Self {
            preferred_audio_languages: split_tags(&row.preferred_audio_languages),
            preferred_subtitle_languages: split_tags(&row.preferred_subtitle_languages),
            direct_play: row.direct_play,
            transcode: row.transcode,
            max_video_height: row.max_video_height,
            auto_skip_intro: row.auto_skip_intro,
            hide_subtitles_matching_audio: row.hide_subtitles_matching_audio,
        }
    }
}

/// A language list is stored as one comma-separated column.
fn split_tags(column: &str) -> Vec<String> {
    column.split(',').map(str::trim).filter(|tag| !tag.is_empty()).map(str::to_string).collect()
}

pub async fn get(conn: &mut PgConnection, caller: &Caller, default_languages: &[String]) -> Result<UserSettings> {
    let user = users::get_or_create(conn, caller).await?;
    Ok(for_user(conn, user.id, default_languages).await?)
}

pub async fn for_user(
    conn: &mut PgConnection,
    user_id: Uuid,
    default_languages: &[String],
) -> sqlx::Result<UserSettings> {
    let row: Option<Row> =
        sqlx::query_as(ister_db::sql(format!("select {} from user_settings where user_entity_id = $1", Row::COLUMNS)))
            .bind(user_id)
            .fetch_optional(conn)
            .await?;
    Ok(row.map_or_else(|| UserSettings::defaults(default_languages), UserSettings::from_row))
}

pub async fn update(conn: &mut PgConnection, caller: &Caller, settings: &UserSettings) -> Result<UserSettings> {
    let user = users::get_or_create(conn, caller).await?;
    let audio = settings.preferred_audio_languages.join(",");
    let subtitles = settings.preferred_subtitle_languages.join(",");
    let existing: Option<Uuid> = sqlx::query_scalar("select id from user_settings where user_entity_id = $1")
        .bind(user.id)
        .fetch_optional(&mut *conn)
        .await?;
    let now = Utc::now();
    match existing {
        Some(id) => {
            sqlx::query(
                "update user_settings set preferred_audio_languages = $2, preferred_subtitle_languages = $3,
                   direct_play = $4, transcode = $5, max_video_height = $6, auto_skip_intro = $7,
                   hide_subtitles_matching_audio = $8, date_updated = $9
                 where id = $1",
            )
            .bind(id)
            .bind(&audio)
            .bind(&subtitles)
            .bind(settings.direct_play)
            .bind(settings.transcode)
            .bind(settings.max_video_height)
            .bind(settings.auto_skip_intro)
            .bind(settings.hide_subtitles_matching_audio)
            .bind(now)
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query(
                "insert into user_settings (id, date_created, date_updated, user_entity_id, preferred_audio_languages,
                   preferred_subtitle_languages, direct_play, transcode, max_video_height, auto_skip_intro,
                   hide_subtitles_matching_audio)
                 values ($1, $2, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(user.id)
            .bind(&audio)
            .bind(&subtitles)
            .bind(settings.direct_play)
            .bind(settings.transcode)
            .bind(settings.max_video_height)
            .bind(settings.auto_skip_intro)
            .bind(settings.hide_subtitles_matching_audio)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(settings.clone())
}
