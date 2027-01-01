//! The photo lists: every one is a single statement whose WHERE clause is put together from a
//! [`PhotoFilter`]. The timeline is served as month buckets (a count per month, so a client can
//! lay out the whole scrollbar up front) plus the photos of one month at a time.
//!
//! Access is part of the SQL: a statement can only return what the scope lets the caller see.
//! The text is assembled from the constant fragments in this module only; every value that
//! comes from a caller is a bound parameter.

use std::collections::HashSet;

use chrono::{Months, NaiveDate, NaiveTime};
use ister_db::rows::PhotoAsset;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{PhotoFilter, PhotoScope};
use crate::sql::{Binds, Value};
use crate::text::{escape_like, is_blank};
use crate::{Result, invalid};

/// One month of the timeline, as `yyyy-MM`, and how many photos it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    pub month: String,
    pub count: i64,
}

/// A folder that directly holds photos, with its count and newest photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCount {
    pub directory_id: Uuid,
    pub folder: String,
    pub count: i64,
    pub newest_asset_id: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceCount {
    pub place_id: Uuid,
    pub count: i64,
    pub newest_asset_id: Option<Uuid>,
}

/// A map marker: `count` photos around this point, one of them as the picture to show.
#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    pub latitude: f64,
    pub longitude: f64,
    pub count: i64,
    pub sample_asset_id: Option<Uuid>,
}

/// Who a list is for.
///
/// `user_id` is the user the scope and the favourite filter are evaluated for; only an album
/// listing can do without. `allowed_library_ids` are the libraries that user may see, `None`
/// standing for all of them; it only matters for roots shared with everybody.
#[derive(Debug, Clone, Copy)]
pub struct Audience<'a> {
    pub user_id: Option<Uuid>,
    pub allowed_library_ids: Option<&'a HashSet<Uuid>>,
}

const FROM: &str = "FROM photo_asset_entity a JOIN photo_root_entity r ON r.id = a.photo_root_entity_id WHERE ";

const NEWEST_OF_GROUP: &str = "(array_agg(a.id ORDER BY a.taken_at DESC, a.id DESC))[1]";

/// The month buckets of a filter, newest first.
pub async fn buckets(conn: &mut PgConnection, filter: &PhotoFilter, audience: Audience<'_>) -> Result<Vec<Bucket>> {
    let clause = Where::of(filter, audience)?;
    let select = format!(
        "SELECT to_char(a.taken_at, 'YYYY-MM') AS month, count(*) {FROM}{} GROUP BY 1 ORDER BY 1 DESC",
        clause.sql
    );
    let rows: Vec<(String, i64)> =
        sqlx::query_as_with(ister_db::sql(select), clause.binds.arguments()?).fetch_all(conn).await?;
    Ok(rows.into_iter().map(|(month, count)| Bucket { month, count }).collect())
}

/// The photos of one month (`yyyy-MM`), newest first.
pub async fn month(
    conn: &mut PgConnection,
    filter: &PhotoFilter,
    month: &str,
    audience: Audience<'_>,
) -> Result<Vec<PhotoAsset>> {
    let start = first_of_month(month)?.and_time(NaiveTime::MIN);
    let end = start.checked_add_months(Months::new(1)).ok_or_else(|| invalid("A month is written as 2024-05"))?;
    let mut clause = Where::of(filter, audience)?;
    let from = clause.binds.add(Value::Local(start));
    let to = clause.binds.add(Value::Local(end));
    clause.and(&format!("a.taken_at >= {from} AND a.taken_at < {to}"));
    list(conn, clause, None).await
}

/// The newest photos of a filter, for a "recent photos" shelf; at least one is asked for.
pub async fn newest(
    conn: &mut PgConnection,
    filter: &PhotoFilter,
    limit: i32,
    audience: Audience<'_>,
) -> Result<Vec<PhotoAsset>> {
    list(conn, Where::of(filter, audience)?, Some(limit.max(1))).await
}

/// Every photo of a filter, newest first.
pub async fn all(conn: &mut PgConnection, filter: &PhotoFilter, audience: Audience<'_>) -> Result<Vec<PhotoAsset>> {
    list(conn, Where::of(filter, audience)?, None).await
}

pub async fn count(conn: &mut PgConnection, filter: &PhotoFilter, audience: Audience<'_>) -> Result<i64> {
    let clause = Where::of(filter, audience)?;
    let select = format!("SELECT count(*) {FROM}{}", clause.sql);
    Ok(sqlx::query_scalar_with(ister_db::sql(select), clause.binds.arguments()?).fetch_one(conn).await?)
}

/// Every folder that directly holds photos of the filter, by folder name.
pub async fn folders(conn: &mut PgConnection, filter: &PhotoFilter, audience: Audience<'_>) -> Result<Vec<FolderCount>> {
    let clause = Where::of(filter, audience)?;
    let select = format!(
        "SELECT a.directory_entity_id, a.folder, count(*), {NEWEST_OF_GROUP} {FROM}{} \
         GROUP BY a.directory_entity_id, a.folder ORDER BY a.folder",
        clause.sql
    );
    let rows: Vec<(Uuid, String, i64, Option<Uuid>)> =
        sqlx::query_as_with(ister_db::sql(select), clause.binds.arguments()?).fetch_all(conn).await?;
    Ok(rows
        .into_iter()
        .map(|(directory_id, folder, count, newest_asset_id)| FolderCount { directory_id, folder, count, newest_asset_id })
        .collect())
}

/// The places the photos of a filter were taken at, the one with the most photos first.
pub async fn places(conn: &mut PgConnection, filter: &PhotoFilter, audience: Audience<'_>) -> Result<Vec<PlaceCount>> {
    let mut clause = Where::of(filter, audience)?;
    clause.and("a.photo_place_entity_id IS NOT NULL");
    let select = format!(
        "SELECT a.photo_place_entity_id, count(*), {NEWEST_OF_GROUP} {FROM}{} \
         GROUP BY a.photo_place_entity_id ORDER BY 2 DESC",
        clause.sql
    );
    let rows: Vec<(Uuid, i64, Option<Uuid>)> =
        sqlx::query_as_with(ister_db::sql(select), clause.binds.arguments()?).fetch_all(conn).await?;
    Ok(rows.into_iter().map(|(place_id, count, newest_asset_id)| PlaceCount { place_id, count, newest_asset_id }).collect())
}

/// The side of a grid cell, in degrees, at a map zoom level.
pub fn cluster_cell(zoom: i32) -> f64 {
    360.0 / 2f64.powi(zoom.clamp(0, 22)) / 4.0
}

/// Photos with coordinates, grouped on a grid whose cells shrink as the map zooms in, so that a
/// large library is a few hundred markers instead of a point per photo. At most 2000 markers,
/// the fullest first.
pub async fn clusters(
    conn: &mut PgConnection,
    filter: &PhotoFilter,
    zoom: i32,
    audience: Audience<'_>,
) -> Result<Vec<Cluster>> {
    let mut clause = Where::of(filter, audience)?;
    clause.and("a.latitude IS NOT NULL AND a.longitude IS NOT NULL");
    let cell = clause.binds.add(Value::Double(cluster_cell(zoom)));
    let select = format!(
        "SELECT avg(a.latitude), avg(a.longitude), count(*), {NEWEST_OF_GROUP} {FROM}{} \
         GROUP BY floor(a.latitude / {cell}), floor(a.longitude / {cell}) ORDER BY 3 DESC LIMIT 2000",
        clause.sql
    );
    let rows: Vec<(f64, f64, i64, Option<Uuid>)> =
        sqlx::query_as_with(ister_db::sql(select), clause.binds.arguments()?).fetch_all(conn).await?;
    Ok(rows
        .into_iter()
        .map(|(latitude, longitude, count, sample_asset_id)| Cluster { latitude, longitude, count, sample_asset_id })
        .collect())
}

async fn list(conn: &mut PgConnection, clause: Where, limit: Option<i32>) -> Result<Vec<PhotoAsset>> {
    let columns = PhotoAsset::COLUMNS.split(", ").map(|column| format!("a.{column}")).collect::<Vec<_>>().join(", ");
    let mut select = format!("SELECT {columns} {FROM}{} ORDER BY a.taken_at DESC, a.id DESC", clause.sql);
    if let Some(limit) = limit.filter(|limit| *limit > 0 && *limit < i32::MAX) {
        select.push_str(&format!(" LIMIT {limit}"));
    }
    Ok(sqlx::query_as_with(ister_db::sql(select), clause.binds.arguments()?).fetch_all(conn).await?)
}

fn first_of_month(month: &str) -> Result<NaiveDate> {
    let bytes = month.as_bytes();
    let shaped = bytes.len() == 7
        && bytes.iter().enumerate().all(|(index, byte)| if index == 4 { *byte == b'-' } else { byte.is_ascii_digit() });
    shaped
        .then(|| NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").ok())
        .flatten()
        .ok_or_else(|| invalid("A month is written as 2024-05"))
}

/// The WHERE clause of a list and its values.
struct Where {
    sql: String,
    binds: Binds,
}

impl Where {
    fn and(&mut self, clause: &str) {
        self.sql.push_str(" AND ");
        self.sql.push_str(clause);
    }

    fn of(filter: &PhotoFilter, audience: Audience<'_>) -> Result<Self> {
        let mut binds = Binds::default();
        let sql = match filter.scope {
            PhotoScope::Mine => format!("r.owner_user_entity_id = {}", binds.add(user(audience)?)),
            PhotoScope::Shared => shared(audience, &mut binds),
            // Without an album there is nothing to list.
            PhotoScope::Album => match filter.album_id {
                Some(album_id) => format!(
                    "EXISTS (SELECT 1 FROM photo_album_asset_entity sel \
                     WHERE sel.photo_asset_entity_id = a.id AND sel.photo_album_entity_id = {})",
                    binds.add(Value::Uuid(album_id))
                ),
                None => "FALSE".to_string(),
            },
            PhotoScope::All => {
                let user = binds.add(user(audience)?);
                let shared = shared(audience, &mut binds);
                format!(
                    "(r.owner_user_entity_id = {user} OR {shared} OR \
                     EXISTS (SELECT 1 FROM photo_album_asset_entity aa \
                     JOIN photo_album_entity al ON al.id = aa.photo_album_entity_id \
                     LEFT JOIN photo_album_member_entity m \
                     ON m.photo_album_entity_id = al.id AND m.user_entity_id = {user} \
                     WHERE aa.photo_asset_entity_id = a.id AND (al.owner_user_entity_id = {user} OR m.id IS NOT NULL)))"
                )
            }
            PhotoScope::Trash => {
                let user = binds.add(user(audience)?);
                format!("(a.trashed_by_user_entity_id = {user} OR r.owner_user_entity_id = {user})")
            }
        };
        let mut clause = Self { sql, binds };
        clause.and(if filter.scope == PhotoScope::Trash {
            "a.trashed_at IS NOT NULL AND a.purge_requested = FALSE"
        } else {
            "a.trashed_at IS NULL"
        });
        clause.and("a.live_parent_id IS NULL");
        clause.narrow(filter, audience)?;
        Ok(clause)
    }

    fn narrow(&mut self, filter: &PhotoFilter, audience: Audience<'_>) -> Result<()> {
        if let Some(folder) = &filter.folder {
            let folder = self.binds.add(Value::Text(folder.clone()));
            self.and(&format!("a.folder = {folder}"));
        }
        if let Some(directory_id) = filter.directory_id {
            let directory = self.binds.add(Value::Uuid(directory_id));
            self.and(&format!("a.directory_entity_id = {directory}"));
        }
        if filter.favorite == Some(true) {
            let user = self.binds.add(user(audience)?);
            self.and(&format!(
                "EXISTS (SELECT 1 FROM photo_favorite_entity f WHERE f.photo_asset_entity_id = a.id \
                 AND f.user_entity_id = {user})"
            ));
        }
        if let Some(kind) = filter.kind {
            let kind = self.binds.add(Value::Text(kind.name().to_string()));
            self.and(&format!("a.kind = {kind}"));
        }
        if let Some(place_id) = filter.place_id {
            let place = self.binds.add(Value::Uuid(place_id));
            self.and(&format!("a.photo_place_entity_id = {place}"));
        }
        if let Some(from) = filter.from {
            let from = self.binds.add(Value::Local(from));
            self.and(&format!("a.taken_at >= {from}"));
        }
        if let Some(to) = filter.to {
            let to = self.binds.add(Value::Local(to));
            self.and(&format!("a.taken_at < {to}"));
        }
        if let Some(file_name) = filter.file_name.as_deref().filter(|name| !is_blank(name)) {
            let pattern = self.binds.add(Value::Text(format!("%{}%", escape_like(&file_name.to_lowercase()))));
            self.and(&format!("lower(a.file_name) LIKE {pattern} ESCAPE '\\'"));
        }
        if let Some((south, west, north, east)) = filter.bounds() {
            let south = self.binds.add(Value::Double(south));
            let north = self.binds.add(Value::Double(north));
            self.and(&format!("a.latitude BETWEEN {south} AND {north}"));
            let (west_side, east_side) = (self.binds.add(Value::Double(west)), self.binds.add(Value::Double(east)));
            // A view across the antimeridian has its west side east of its east side.
            self.and(&if west <= east {
                format!("a.longitude BETWEEN {west_side} AND {east_side}")
            } else {
                format!("(a.longitude >= {west_side} OR a.longitude <= {east_side})")
            });
        }
        Ok(())
    }
}

/// Only an album listing can do without a user; every other scope and the favourite filter
/// name one.
fn user(audience: Audience<'_>) -> Result<Value> {
    audience.user_id.map(Value::Uuid).ok_or_else(|| invalid("this photo filter needs the user it is evaluated for"))
}

/// In a root that is shared with everybody, in a library the user may see.
fn shared(audience: Audience<'_>, binds: &mut Binds) -> String {
    let library = match audience.allowed_library_ids {
        None => "TRUE".to_string(),
        Some(ids) if ids.is_empty() => "FALSE".to_string(),
        Some(ids) => format!(
            "EXISTS (SELECT 1 FROM directory_entity d WHERE d.id = a.directory_entity_id \
             AND d.library_entity_id = ANY({}))",
            binds.add(Value::Uuids(ids.iter().copied().collect()))
        ),
    };
    format!("(r.visible_to_all AND {library})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_month_is_four_digits_a_dash_and_two() {
        assert_eq!(first_of_month("2024-05").unwrap().to_string(), "2024-05-01");
        for wrong in ["2024-5", "2024-13", "24-05", "2024-05-01", "may 2024", ""] {
            assert_eq!(first_of_month(wrong).unwrap_err().to_string(), "A month is written as 2024-05");
        }
    }

    #[test]
    fn the_grid_halves_with_every_zoom_level() {
        assert_eq!(cluster_cell(0), 90.0);
        assert_eq!(cluster_cell(1), 45.0);
        assert_eq!(cluster_cell(-3), 90.0);
        assert_eq!(cluster_cell(40), cluster_cell(22));
    }
}
