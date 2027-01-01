//! What to transcode ahead of the users: the files they are about to play.

use std::collections::BTreeSet;

use ister_db::rows::User;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::continue_watching;
use crate::enums::MediaType;
use crate::settings::{self, UserSettings};
use crate::users;

/// A media file that should be pre-transcoded but has no analysed streams yet.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnanalyzedMediaFile {
    pub media_file_id: Uuid,
    pub directory_id: Uuid,
    pub path: String,
    pub episode_id: Option<Uuid>,
    pub movie_id: Option<Uuid>,
}

/// A media file to pre-transcode, with the audio languages and video quality the interested
/// users need. Transcoding every audio stream of a file in every bitrate is what made a
/// seven-language episode take days of background passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreTranscodeTarget {
    pub media_file_id: Uuid,
    /// Audio languages worth transcoding, merged across the interested users.
    pub audio_languages: BTreeSet<String>,
    /// Highest video variant to produce; `None` when a user wants them all.
    pub max_video_height: Option<i32>,
    /// Where the interested users left off; `None` when the file will be played from its start.
    /// The part from there on is what they are about to watch, so it is transcoded first.
    pub resume_milliseconds: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreTranscodeCollection {
    /// Files ready for pre-transcoding, one entry per file, in the order they were found.
    pub targets: Vec<PreTranscodeTarget>,
    /// Files that first need (re-)analysis before they can be transcoded.
    pub unanalyzed_files: Vec<UnanalyzedMediaFile>,
}

impl PreTranscodeCollection {
    pub fn media_file_ids(&self) -> Vec<Uuid> {
        self.targets.iter().map(|target| target.media_file_id).collect()
    }
}

/// The wishes of every user interested in one media file.
struct Accumulator {
    media_file_id: Uuid,
    audio_languages: BTreeSet<String>,
    max_video_height: Option<i32>,
    uncapped_video: bool,
    resume_milliseconds: Option<i64>,
}

impl Accumulator {
    fn new(media_file_id: Uuid, settings: &UserSettings, resume: Option<i64>) -> Self {
        let mut accumulator = Self {
            media_file_id,
            audio_languages: BTreeSet::new(),
            max_video_height: None,
            uncapped_video: false,
            resume_milliseconds: resume,
        };
        accumulator.wishes(settings);
        accumulator
    }

    fn add(&mut self, settings: &UserSettings, resume: Option<i64>) {
        // Several users on one file: start at the earliest position any of them needs.
        self.resume_milliseconds = match (self.resume_milliseconds, resume) {
            (Some(known), Some(resume)) => Some(known.min(resume)),
            _ => None,
        };
        self.wishes(settings);
    }

    fn wishes(&mut self, settings: &UserSettings) {
        self.audio_languages.extend(settings.preferred_audio_languages.iter().cloned());
        match settings.max_video_height {
            None => self.uncapped_video = true,
            Some(height) => {
                if self.max_video_height.is_none_or(|known| height > known) {
                    self.max_video_height = Some(height);
                }
            }
        }
    }

    fn into_target(self) -> PreTranscodeTarget {
        PreTranscodeTarget {
            media_file_id: self.media_file_id,
            audio_languages: self.audio_languages,
            max_video_height: if self.uncapped_video { None } else { self.max_video_height },
            resume_milliseconds: self.resume_milliseconds,
        }
    }
}

#[derive(Default)]
struct Collector {
    targets: Vec<Accumulator>,
    unanalyzed: Vec<UnanalyzedMediaFile>,
}

/// Which of the two kinds of video a file belongs to.
#[derive(Clone, Copy)]
enum Owner {
    Episode(Uuid),
    Movie(Uuid),
}

impl Collector {
    /// The files that point at the episode or movie and live in the given directory.
    async fn add_media_files(
        &mut self,
        conn: &mut PgConnection,
        owner: Owner,
        settings: &UserSettings,
        resume: Option<i64>,
        disk_name: &str,
    ) -> sqlx::Result<()> {
        let (column, id) = match owner {
            Owner::Episode(id) => ("episode_entity_id", id),
            Owner::Movie(id) => ("movie_entity_id", id),
        };
        let files: Vec<(Uuid, Uuid, String, bool)> = sqlx::query_as(ister_db::sql(format!(
            "select m.id, m.directory_entity_id, m.path,
                    exists (select 1 from media_file_stream_entity s where s.media_file_entity_id = m.id)
             from media_file_entity m join directory_entity d on d.id = m.directory_entity_id
             where m.{column} = $1 and d.name = $2
             order by m.id"
        )))
        .bind(id)
        .bind(disk_name)
        .fetch_all(conn)
        .await?;
        for (media_file_id, directory_id, path, analysed) in files {
            if !analysed {
                let file = UnanalyzedMediaFile {
                    media_file_id,
                    directory_id,
                    path,
                    episode_id: if let Owner::Episode(id) = owner { Some(id) } else { None },
                    movie_id: if let Owner::Movie(id) = owner { Some(id) } else { None },
                };
                if !self.unanalyzed.contains(&file) {
                    self.unanalyzed.push(file);
                }
            } else if let Some(known) = self.targets.iter_mut().find(|target| target.media_file_id == media_file_id) {
                known.add(settings, resume);
            } else {
                self.targets.push(Accumulator::new(media_file_id, settings, resume));
            }
        }
        Ok(())
    }
}

/// Where the user's latest, unfinished viewing of the item stands; `None` when there is none.
async fn resume_position(
    conn: &mut PgConnection,
    user: &User,
    column: &'static str,
    id: Uuid,
) -> sqlx::Result<Option<i64>> {
    let latest: Option<(bool, Option<i64>)> = sqlx::query_as(ister_db::sql(format!(
        "select watched, progress_in_milliseconds from watch_status_entity
         where user_entity_id = $1 and {column} = $2
         order by date_updated desc limit 1"
    )))
    .bind(user.id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(latest.and_then(|(watched, progress)| progress.filter(|progress| !watched && *progress > 0)))
}

/// Collects the media files to pre-transcode for the given directory, across all users.
///
/// The work list is the users' continue-watching entries: exactly what they are about to play,
/// the episode or movie they left unfinished, or the next episode of a show they finished one
/// of. For an episode the one after it is kept warm too, so that autoplay does not stall at the
/// end. Each file carries the audio languages and video quality of the users that pulled it in.
/// Files without analysed streams cannot be transcoded and come back separately, so the caller
/// can have them analysed.
pub async fn collect_media_files_to_pre_transcode(
    conn: &mut PgConnection,
    disk_name: &str,
    default_languages: &[String],
    history_days: i64,
) -> sqlx::Result<PreTranscodeCollection> {
    let mut collector = Collector::default();
    for user in users::all(conn).await? {
        let settings = settings::for_user(conn, user.id, default_languages).await?;
        for entry in continue_watching::entries_for(conn, user.id, history_days).await? {
            match MediaType::parse(&entry.entry_type) {
                Some(MediaType::Episode) => {
                    let Some(episode_id) = entry.episode_entity_id else { continue };
                    let resume = resume_position(conn, &user, "episode_entity_id", episode_id).await?;
                    collector.add_media_files(conn, Owner::Episode(episode_id), &settings, resume, disk_name).await?;
                    // The episode after it, whether the user has seen it or not.
                    let next: Option<Uuid> = sqlx::query_scalar(
                        "select e.id from episode_entity e
                         join season_entity s on e.season_entity_id = s.id
                         join episode_entity cur on cur.id = $1
                         join season_entity cs on cs.id = cur.season_entity_id
                         where e.show_entity_id = cur.show_entity_id
                           and (s.number, e.number) > (cs.number, cur.number)
                         order by s.number, e.number, e.id
                         limit 1",
                    )
                    .bind(episode_id)
                    .fetch_optional(&mut *conn)
                    .await?;
                    if let Some(next) = next {
                        collector.add_media_files(conn, Owner::Episode(next), &settings, None, disk_name).await?;
                    }
                }
                Some(MediaType::Movie) => {
                    let Some(movie_id) = entry.movie_entity_id else { continue };
                    let resume = resume_position(conn, &user, "movie_entity_id", movie_id).await?;
                    collector.add_media_files(conn, Owner::Movie(movie_id), &settings, resume, disk_name).await?;
                }
                // Chapters, books and podcasts stream as audio; they need no video passes.
                _ => tracing::trace!("Not pre-transcoding {} entry {}", entry.entry_type, entry.id),
            }
        }
    }
    let collection = PreTranscodeCollection {
        targets: collector.targets.into_iter().map(Accumulator::into_target).collect(),
        unanalyzed_files: collector.unanalyzed,
    };
    tracing::debug!(
        "Collected {} media files ({} unanalyzed) to pre-transcode for disk: {disk_name}",
        collection.targets.len(),
        collection.unanalyzed_files.len()
    );
    Ok(collection)
}
