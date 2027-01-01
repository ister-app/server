//! The keyframe grid of a media file, kept in the database, so that the first playback after a
//! restart does not read the timestamp of every video packet again: minutes, for a film on a
//! network mount, during which the player waits for its playlist.
//!
//! It is a cache and behaves like one: a database that cannot be reached, a row that cannot be
//! read or one that belongs to a file since replaced all mean "not stored", and the file is
//! scanned.

use std::num::ParseFloatError;

use ister_db::rows::MediaFileKeyframeGrid;
use sqlx::PgPool;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::ffprobe::VideoTiming;

/// Reads and writes `media_file_keyframe_grid`.
///
/// Both directions take a connection of their own from the pool and never join a transaction of
/// the caller. Callers are often inside a read-only transaction (a pass being started): an
/// upsert there fails, and would take the caller's transaction down with it.
#[derive(Debug, Clone)]
pub struct KeyframeGridStore {
    pool: PgPool,
}

impl KeyframeGridStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The stored scan of the media file, if there is one for a file of this size.
    pub async fn load(&self, media_file_id: Uuid, file_size: i64) -> Option<VideoTiming> {
        match self.read(media_file_id, file_size).await {
            Ok(timing) => timing,
            Err(error) => {
                debug!("Could not read the stored keyframe grid of {media_file_id}: {error}");
                None
            }
        }
    }

    async fn read(&self, media_file_id: Uuid, file_size: i64) -> anyhow::Result<Option<VideoTiming>> {
        let row: Option<MediaFileKeyframeGrid> = sqlx::query_as(ister_db::sql(format!(
            "select {} from {} where media_file_entity_id = $1",
            MediaFileKeyframeGrid::COLUMNS,
            MediaFileKeyframeGrid::TABLE
        )))
        .bind(media_file_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row.filter(|row| row.file_size == file_size) else { return Ok(None) };
        Ok(Some(VideoTiming {
            cut_candidates: decode(Some(&row.cut_candidates))?,
            last_keyframe: row.last_keyframe,
            last_packet_end: row.last_packet_end,
        }))
    }

    /// Stores the scan of a file of this size, over whatever was stored for the media file. A
    /// scan without a grid or without its two ends is not stored, and neither is one of a media
    /// file that is gone by now.
    pub async fn save(&self, media_file_id: Uuid, file_size: i64, timing: &VideoTiming) {
        if timing.cut_candidates.is_empty() || timing.last_keyframe.is_nan() || timing.last_packet_end.is_nan() {
            return; // nothing a later playback could not find out at once
        }
        let stored = sqlx::query(ister_db::sql(format!(
            "insert into {table} \
                 (media_file_entity_id, file_size, cut_candidates, last_keyframe, last_packet_end, date_created) \
             select $1, $2, $3, $4, $5, clock_timestamp() \
             where exists (select 1 from media_file_entity where id = $1) \
             on conflict (media_file_entity_id) do update set \
                 file_size = excluded.file_size, \
                 cut_candidates = excluded.cut_candidates, \
                 last_keyframe = excluded.last_keyframe, \
                 last_packet_end = excluded.last_packet_end, \
                 date_created = excluded.date_created",
            table = MediaFileKeyframeGrid::TABLE
        )))
        .bind(media_file_id)
        .bind(file_size)
        .bind(encode(&timing.cut_candidates))
        .bind(timing.last_keyframe)
        .bind(timing.last_packet_end)
        .execute(&self.pool)
        .await;
        if let Err(error) = stored {
            warn!("Could not store the keyframe grid of {media_file_id}: {error}");
        }
    }
}

/// The times as text, each the shortest decimal that names it: it reads back to the same bits,
/// and the grid must be the same to the last bit on every node.
pub fn encode(times: &[f64]) -> String {
    times.iter().map(|time| shortest_decimal(*time)).collect::<Vec<_>>().join(",")
}

/// The times in a stored grid; none for an absent or blank one.
pub fn decode(encoded: Option<&str>) -> Result<Vec<f64>, ParseFloatError> {
    let Some(encoded) = encoded.filter(|encoded| !encoded.trim().is_empty()) else { return Ok(Vec::new()) };
    // Commas at the end separate nothing; an empty part anywhere else is a damaged row.
    encoded.trim_end_matches(',').split(',').map(|part| part.trim().parse::<f64>()).collect()
}

/// A double the way every node of the cluster writes one: plain (`0.0`, `1234.567891`) from a
/// thousandth up to ten million, with an exponent (`1.0E-6`, `1.5E10`) outside of that, and
/// always with a digit on both sides of the point.
pub(crate) fn shortest_decimal(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let magnitude = value.abs();
    if magnitude == 0.0 || (1e-3..1e7).contains(&magnitude) {
        return format!("{value:?}");
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    if mantissa.contains('.') { format!("{mantissa}E{exponent}") } else { format!("{mantissa}.0E{exponent}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_db::testing::TestDb;

    /// A media file, with the node and the directory its row needs.
    async fn media_file(pool: &PgPool) -> Uuid {
        let node = Uuid::new_v4();
        sqlx::query("insert into node_entity (id, date_created, date_updated, name, url) values ($1, now(), now(), $2, $3)")
            .bind(node)
            .bind("node")
            .bind("http://node:8080")
            .execute(pool)
            .await
            .unwrap();
        let directory = Uuid::new_v4();
        sqlx::query(
            "insert into directory_entity (id, date_created, date_updated, node_entity_id, name, path, directory_type) \
             values ($1, now(), now(), $2, $3, $4, $5)",
        )
        .bind(directory)
        .bind(node)
        .bind("films")
        .bind("/films")
        .bind("LIBRARY")
        .execute(pool)
        .await
        .unwrap();
        let id = Uuid::new_v4();
        sqlx::query(
            "insert into media_file_entity (id, date_created, date_updated, directory_entity_id, path, size, game_entry_file) \
             values ($1, now(), now(), $2, $3, $4, false)",
        )
        .bind(id)
        .bind(directory)
        .bind("/films/film.mkv")
        .bind(42_i64)
        .execute(pool)
        .await
        .unwrap();
        id
    }

    async fn insert_row(pool: &PgPool, id: Uuid, file_size: i64, cuts: &str, last_keyframe: f64, last_packet_end: f64) {
        sqlx::query(
            "insert into media_file_keyframe_grid \
             (media_file_entity_id, file_size, cut_candidates, last_keyframe, last_packet_end, date_created) \
             values ($1, $2, $3, $4, $5, now())",
        )
        .bind(id)
        .bind(file_size)
        .bind(cuts)
        .bind(last_keyframe)
        .bind(last_packet_end)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn stored_row(pool: &PgPool, id: Uuid) -> Option<MediaFileKeyframeGrid> {
        sqlx::query_as(ister_db::sql(format!(
            "select {} from {} where media_file_entity_id = $1",
            MediaFileKeyframeGrid::COLUMNS,
            MediaFileKeyframeGrid::TABLE
        )))
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_stored_scan_comes_back_as_it_went() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        // Times that are not round in binary: the grid must be the same to the last bit, or two
        // nodes would cut the same file in different places.
        let cuts = vec![0.0, 2.002, 4.170833, 1234.567891];
        insert_row(&db.pool, id, 42, &encode(&cuts), 1234.567891, 1240.04).await;

        let timing = KeyframeGridStore::new(db.pool.clone()).load(id, 42).await.unwrap();

        assert_eq!(cuts, timing.cut_candidates);
        assert_eq!(1234.567891, timing.last_keyframe);
        assert_eq!(1240.04, timing.last_packet_end);
        db.close().await;
    }

    #[tokio::test]
    async fn a_scan_of_a_file_that_was_replaced_is_not_used() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        insert_row(&db.pool, id, 42, "0.0,2.0", 2.0, 4.0).await;

        assert!(KeyframeGridStore::new(db.pool.clone()).load(id, 43).await.is_none());
        db.close().await;
    }

    #[tokio::test]
    async fn a_database_that_fails_means_not_stored() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        insert_row(&db.pool, id, 42, "0.0,2.0", 2.0, 4.0).await;
        let store = KeyframeGridStore::new(db.pool.clone());
        db.pool.close().await;

        assert!(store.load(id, 42).await.is_none());
        // Comes back without a panic and without an error to handle.
        store.save(id, 42, &VideoTiming { cut_candidates: vec![0.0, 2.0], last_keyframe: 2.0, last_packet_end: 4.0 }).await;
        db.close().await;
    }

    #[tokio::test]
    async fn a_row_that_cannot_be_read_means_not_stored() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        insert_row(&db.pool, id, 42, "0.0,two,4.0", 4.0, 6.0).await;

        assert!(KeyframeGridStore::new(db.pool.clone()).load(id, 42).await.is_none());
        db.close().await;
    }

    #[tokio::test]
    async fn a_scan_is_stored_with_the_size_of_the_file_it_was_read_from() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        let store = KeyframeGridStore::new(db.pool.clone());

        store.save(id, 42, &VideoTiming { cut_candidates: vec![0.0, 2.5], last_keyframe: 2.5, last_packet_end: 5.0 }).await;

        let row = stored_row(&db.pool, id).await.unwrap();
        assert_eq!((42, "0.0,2.5", 2.5, 5.0), (row.file_size, row.cut_candidates.as_str(), row.last_keyframe, row.last_packet_end));

        // A later scan of the file that took its place replaces the row.
        store.save(id, 43, &VideoTiming { cut_candidates: vec![0.0, 3.0], last_keyframe: 3.0, last_packet_end: 6.0 }).await;
        let row = stored_row(&db.pool, id).await.unwrap();
        assert_eq!((43, "0.0,3.0", 3.0, 6.0), (row.file_size, row.cut_candidates.as_str(), row.last_keyframe, row.last_packet_end));
        assert!(store.load(id, 42).await.is_none());
        assert_eq!(vec![0.0, 3.0], store.load(id, 43).await.unwrap().cut_candidates);
        db.close().await;
    }

    #[tokio::test]
    async fn a_scan_that_found_no_keyframes_is_not_stored() {
        let Some(db) = TestDb::create().await else { return };
        let id = media_file(&db.pool).await;
        let store = KeyframeGridStore::new(db.pool.clone());

        store.save(id, 42, &VideoTiming { cut_candidates: vec![], last_keyframe: f64::NAN, last_packet_end: f64::NAN }).await;
        store.save(id, 42, &VideoTiming { cut_candidates: vec![0.0], last_keyframe: f64::NAN, last_packet_end: 2.0 }).await;
        store.save(id, 42, &VideoTiming { cut_candidates: vec![0.0], last_keyframe: 0.0, last_packet_end: f64::NAN }).await;

        assert!(stored_row(&db.pool, id).await.is_none());
        db.close().await;
    }

    #[tokio::test]
    async fn a_scan_of_a_media_file_that_is_gone_is_not_stored() {
        let Some(db) = TestDb::create().await else { return };
        let gone = Uuid::new_v4();
        let store = KeyframeGridStore::new(db.pool.clone());

        store.save(gone, 42, &VideoTiming { cut_candidates: vec![0.0, 2.0], last_keyframe: 2.0, last_packet_end: 4.0 }).await;

        assert!(stored_row(&db.pool, gone).await.is_none());
        db.close().await;
    }

    #[test]
    fn times_are_written_as_every_node_writes_them() {
        assert_eq!("0.0,2.002,4.170833,1234.567891", encode(&[0.0, 2.002, 4.170833, 1234.567891]));
        assert_eq!("", encode(&[]));
        assert_eq!("0.001", shortest_decimal(0.001));
        assert_eq!("9.99E-4", shortest_decimal(0.000999));
        assert_eq!("1.0E-6", shortest_decimal(0.000001));
        assert_eq!("9999999.0", shortest_decimal(9_999_999.0));
        assert_eq!("1.0E7", shortest_decimal(10_000_000.0));
        assert_eq!("1.2345678E7", shortest_decimal(12_345_678.0));
        assert_eq!("-2.5", shortest_decimal(-2.5));
        assert_eq!("20.0", shortest_decimal(20.0));
        assert_eq!("NaN", shortest_decimal(f64::NAN));
        assert_eq!("Infinity", shortest_decimal(f64::INFINITY));
    }

    #[test]
    fn a_grid_reads_back_to_the_last_bit() {
        let times = [0.0, 1e-6, 0.000999, 2.002, 4.170833, 1234.567891, 7200.041708, 1e7, 123456789.123];
        assert_eq!(times.to_vec(), decode(Some(&encode(&times))).unwrap());
        assert_eq!(Vec::<f64>::new(), decode(None).unwrap());
        assert_eq!(Vec::<f64>::new(), decode(Some("  ")).unwrap());
        assert_eq!(vec![0.0, 2.0], decode(Some("0.0,2.0,")).unwrap());
        assert!(decode(Some("0.0,,2.0")).is_err());
        assert!(decode(Some("0.0,x")).is_err());
    }
}
