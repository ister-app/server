//! The caller's playback settings. They are kept here and not in each client, so that they
//! go with the account from device to device, and so that pre-transcoding can keep to the
//! languages and qualities this user plays.

use ister_domain::settings::{self, UserSettings};
use serde::Deserialize;
use serde_json::json;

use super::support::playback_common::{domain_error, who};
use crate::app::App;
use crate::gql::{Call, Json, Resolvers};
use crate::{ApiError, ApiResult};

pub fn register(resolvers: &mut Resolvers<App>) {
    resolvers.query("userSettings", get).mutation("updateUserSettings", update);
}

fn settings_json(settings: &UserSettings) -> Json {
    json!({
        "preferredAudioLanguages": settings.preferred_audio_languages,
        "preferredSubtitleLanguages": settings.preferred_subtitle_languages,
        "directPlay": settings.direct_play,
        "transcode": settings.transcode,
        "maxVideoHeight": settings.max_video_height,
        "autoSkipIntro": settings.auto_skip_intro,
        "hideSubtitlesMatchingAudio": settings.hide_subtitles_matching_audio,
    })
}

async fn get(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let app = call.state;
    let mut connection = app.pool.acquire().await.map_err(ApiError::internal)?;
    let settings = settings::get(&mut connection, &who.domain, &app.playback.default_languages).await;
    Ok(settings_json(&settings.map_err(domain_error)?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    preferred_audio_languages: Vec<String>,
    preferred_subtitle_languages: Vec<String>,
    direct_play: bool,
    transcode: bool,
    max_video_height: Option<i32>,
    #[serde(default)]
    auto_skip_intro: bool,
    #[serde(default)]
    hide_subtitles_matching_audio: bool,
}

async fn update(call: Call<'_, App>) -> ApiResult<Json> {
    let who = who(&call).await?;
    let input: Input = call.arg("input")?;
    let wanted = UserSettings {
        preferred_audio_languages: input.preferred_audio_languages,
        preferred_subtitle_languages: input.preferred_subtitle_languages,
        direct_play: input.direct_play,
        transcode: input.transcode,
        max_video_height: input.max_video_height,
        auto_skip_intro: input.auto_skip_intro,
        hide_subtitles_matching_audio: input.hide_subtitles_matching_audio,
    };
    let mut tx = call.state.pool.begin().await?;
    let saved = settings::update(&mut tx, &who.domain, &wanted).await.map_err(domain_error)?;
    tx.commit().await?;
    Ok(settings_json(&saved))
}
