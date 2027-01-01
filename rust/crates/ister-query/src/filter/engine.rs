//! A [`MediaFilter`] as SQL over the media tables, for the filtered grids (pages of rows) and
//! for filter play queues (chunks of ids, the place of one item).
//!
//! Fields and operators are closed enums and every value is a bound parameter. The per-user
//! fields (rating, play count, watched) find the user through `user_entity.external_id`;
//! library scoping is a plain test on the library column against the allowed set, `None`
//! standing for all libraries.

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ister_db::rows::{Album, Episode, Movie, Person, Show, Track};
use ister_playback::seams::FilterQueries;
use sqlx::PgConnection;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use super::{
    ChunkPage, FilterCondition, FilterField, FilterKind, FilterMatch, FilterOperator, FilterScope, MediaFilter,
    SortingEnum, SortingOrder, supported_fields,
};
use crate::sql::{Binds, Value};
use crate::text::{escape_like, is_blank, trim_ascii_control};
use crate::{Result, invalid};

/// Backstops against degenerate definitions; a hand-built filter stays far under these.
const MAX_CONDITIONS: usize = 64;
const MAX_DEPTH: usize = 4;
const MAX_LIMIT: i32 = 10000;

/// In a music library only the persons who own an album are artists; elsewhere every person
/// of the library is listed. The artist overview without a filter follows the same rule.
const ARTIST_OWNS_ALBUM_IF_MUSIC: &str = "(NOT EXISTS (SELECT 1 FROM library_entity ml WHERE ml.id = x.library_entity_id \
     AND ml.library_type = 'MUSIC') \
     OR EXISTS (SELECT 1 FROM album_entity oa WHERE oa.person_entity_id = x.id))";

/// Which page of a filtered grid is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    page: i64,
    size: i64,
}

impl PageRequest {
    /// Page numbers start at zero; a page holds at least one item.
    pub fn of(page: i32, size: i32) -> Result<Self> {
        if page < 0 {
            return Err(invalid("Page index must not be less than zero"));
        }
        if size < 1 {
            return Err(invalid("Page size must not be less than one"));
        }
        Ok(Self { page: i64::from(page), size: i64::from(size) })
    }

    pub fn page(&self) -> i64 {
        self.page
    }

    pub fn size(&self) -> i64 {
        self.size
    }

    pub fn offset(&self) -> i64 {
        self.page * self.size
    }
}

/// One page of a filtered grid, and how many items the grid has in all.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub content: Vec<T>,
    /// The number of matching items, capped by the filter's own limit.
    pub total: i64,
}

/// A table whose rows a filter of one kind yields.
pub trait FilterRow: for<'r> sqlx::FromRow<'r, PgRow> + Send + Unpin {
    const KIND: FilterKind;
    const TABLE: &'static str;
    const COLUMNS: &'static str;

    fn id(&self) -> Uuid;
}

macro_rules! filter_row {
    ($row:ty, $kind:expr) => {
        impl FilterRow for $row {
            const KIND: FilterKind = $kind;
            const TABLE: &'static str = <$row>::TABLE;
            const COLUMNS: &'static str = <$row>::COLUMNS;

            fn id(&self) -> Uuid {
                self.id
            }
        }
    };
}

filter_row!(Person, FilterKind::Artist);
filter_row!(Album, FilterKind::Album);
filter_row!(Track, FilterKind::Track);
filter_row!(Movie, FilterKind::Movie);
filter_row!(Show, FilterKind::Show);
filter_row!(Episode, FilterKind::Episode);

/// The filter engine. It keeps no state: every call gets the connection it works on.
#[derive(Debug, Clone, Copy, Default)]
pub struct FilterEngine;

impl FilterEngine {
    pub fn new() -> Self {
        Self
    }

    /// Checks a definition without running it: field and kind, operator and value shape fit,
    /// values parse, nesting and size stay within bounds, and a limit only appears on the
    /// outermost group. The error names the first offending condition.
    pub fn validate(&self, kind: FilterKind, filter: &MediaFilter) -> Result<()> {
        check_limit(filter.limit)?;
        // Building the SQL exercises every check; the result is discarded.
        let mut params = Params::new("validation");
        let context = Context { as_of: None, reference: DateTime::UNIX_EPOCH };
        render_group(kind, filter, true, &mut params, &context, 1, &mut 0)?;
        Ok(())
    }

    /// One page of the ids the filter yields, in the given order (by name, ascending, when none
    /// is given). The filter's own limit caps the total: with limit 25 the grid ends after 25
    /// items even when more match.
    pub async fn page_ids(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: Option<SortingEnum>,
        sorting_order: Option<SortingOrder>,
        scope: &FilterScope,
        page: PageRequest,
    ) -> Result<Page<Uuid>> {
        check_limit(filter.limit)?;
        if sees_no_library(scope) {
            return Ok(Page { content: Vec::new(), total: 0 });
        }
        let mut params = Params::new(&scope.external_id);
        let from_where = build_from_where(kind, filter, scope, None, &mut params)?;

        let count = format!("SELECT COUNT(*){from_where}");
        let mut total: i64 = sqlx::query_scalar_with(ister_db::sql(count), params.binds.arguments()?)
            .fetch_one(&mut *conn)
            .await?;
        if let Some(limit) = filter.limit {
            total = total.min(i64::from(limit));
        }
        let offset = page.offset();
        if offset >= total {
            return Ok(Page { content: Vec::new(), total });
        }
        let fetch = page.size().min(total - offset);
        let select = format!(
            "SELECT x.id{from_where} ORDER BY {} LIMIT {fetch} OFFSET {offset}",
            order_expression(kind, sorting, sorting_order)
        );
        let content: Vec<Uuid> =
            sqlx::query_scalar_with(ister_db::sql(select), params.binds.arguments()?).fetch_all(conn).await?;
        Ok(Page { content, total })
    }

    /// One page of the rows the filter yields; see [`Self::page_ids`]. The kind follows from
    /// the row type.
    pub async fn page<T: FilterRow>(
        &self,
        conn: &mut PgConnection,
        filter: &MediaFilter,
        sorting: Option<SortingEnum>,
        sorting_order: Option<SortingOrder>,
        scope: &FilterScope,
        page: PageRequest,
    ) -> Result<Page<T>> {
        let ids = self.page_ids(&mut *conn, T::KIND, filter, sorting, sorting_order, scope, page).await?;
        Ok(Page { content: self.load_in_order(conn, &ids.content).await?, total: ids.total })
    }

    /// The rows with these ids, in the order of the ids; an id without a row is left out.
    pub async fn load_in_order<T: FilterRow>(&self, conn: &mut PgConnection, ids: &[Uuid]) -> Result<Vec<T>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let select = format!("SELECT {} FROM {} WHERE id = ANY($1)", T::COLUMNS, T::TABLE);
        let rows: Vec<T> = sqlx::query_as(ister_db::sql(select)).bind(ids).fetch_all(conn).await?;
        let mut by_id: HashMap<Uuid, T> = rows.into_iter().map(|row| (row.id(), row)).collect();
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// A chunk of matching ids for a filter play queue. With a shuffle seed the order is the
    /// stable seeded permutation, otherwise the given sort. The filter's own limit bounds the
    /// source: past it the chunk comes back short or empty, which is what marks the queue
    /// exhausted.
    pub async fn chunk_ids(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: Option<SortingEnum>,
        sorting_order: Option<SortingOrder>,
        scope: &FilterScope,
        chunk: &ChunkPage,
    ) -> Result<Vec<Uuid>> {
        if sees_no_library(scope) {
            return Ok(Vec::new());
        }
        let mut effective_limit = i64::from(chunk.limit);
        if let Some(limit) = filter.limit {
            effective_limit = effective_limit.min(i64::from(limit) - i64::from(chunk.offset));
            if effective_limit <= 0 {
                return Ok(Vec::new());
            }
        }
        let mut params = Params::new(&scope.external_id);
        let mut select = format!("SELECT x.id{}", build_from_where(kind, filter, scope, chunk.as_of, &mut params)?);
        if let Some(exclude_id) = chunk.exclude_id {
            select.push_str(&format!(" AND x.id <> {}", params.add(Value::Uuid(exclude_id))));
        }
        match &chunk.shuffle_seed {
            Some(seed) => {
                select.push_str(&format!(" ORDER BY md5(x.id::text || {}), x.id", params.add(Value::Text(seed.clone()))));
            }
            None => select.push_str(&format!(" ORDER BY {}", order_expression(kind, sorting, sorting_order))),
        }
        select.push_str(&format!(" LIMIT {effective_limit} OFFSET {}", chunk.offset));
        Ok(sqlx::query_scalar_with(ister_db::sql(select), params.binds.arguments()?).fetch_all(conn).await?)
    }

    /// The place of one item in the filter's ordered result, or `None` when the item does not
    /// match the filter or falls past its limit. The ranking happens inside PostgreSQL and only
    /// the one row number comes back, so a queue can start at a chosen item without the ids
    /// before it being read.
    ///
    /// `as_of` is the freeze point the queue's chunks use, so that the place and the chunks
    /// agree on the play-derived fields; `None` evaluates them as they are now.
    pub async fn index_of(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: Option<SortingEnum>,
        sorting_order: Option<SortingOrder>,
        scope: &FilterScope,
        as_of: Option<DateTime<Utc>>,
        item_id: Uuid,
    ) -> Result<Option<i32>> {
        if sees_no_library(scope) {
            return Ok(None);
        }
        let mut params = Params::new(&scope.external_id);
        let from_where = build_from_where(kind, filter, scope, as_of, &mut params)?;
        let select = format!(
            "SELECT t.rn FROM (SELECT x.id AS mid, row_number() OVER (ORDER BY {}) AS rn{from_where}) t WHERE t.mid = {}",
            order_expression(kind, sorting, sorting_order),
            params.add(Value::Uuid(item_id))
        );
        let row_number: Option<i64> =
            sqlx::query_scalar_with(ister_db::sql(select), params.binds.arguments()?).fetch_optional(conn).await?;
        // row_number() starts at one.
        let Some(index) = row_number.map(|number| number - 1) else { return Ok(None) };
        if filter.limit.is_some_and(|limit| index >= i64::from(limit)) {
            return Ok(None);
        }
        Ok(i32::try_from(index).ok())
    }
}

#[async_trait]
impl FilterQueries for FilterEngine {
    fn validate(&self, kind: FilterKind, filter: &MediaFilter) -> ister_playback::Result<()> {
        Ok(FilterEngine::validate(self, kind, filter)?)
    }

    async fn chunk_ids(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        page: &ChunkPage,
    ) -> ister_playback::Result<Vec<Uuid>> {
        Ok(FilterEngine::chunk_ids(self, conn, kind, filter, Some(sorting), Some(sorting_order), scope, page).await?)
    }

    async fn index_of(
        &self,
        conn: &mut PgConnection,
        kind: FilterKind,
        filter: &MediaFilter,
        sorting: SortingEnum,
        sorting_order: SortingOrder,
        scope: &FilterScope,
        as_of: DateTime<Utc>,
        item_id: Uuid,
    ) -> ister_playback::Result<Option<i32>> {
        let sorting = (Some(sorting), Some(sorting_order));
        Ok(FilterEngine::index_of(self, conn, kind, filter, sorting.0, sorting.1, scope, Some(as_of), item_id).await?)
    }
}

// ---------------------------------------------------------------------------------------------
// SQL assembly
// ---------------------------------------------------------------------------------------------

/// The values of the statement being built. The calling user is one parameter however many
/// conditions ask for it.
struct Params {
    binds: Binds,
    external_id: String,
    user: Option<String>,
}

impl Params {
    fn new(external_id: &str) -> Self {
        Self { binds: Binds::default(), external_id: external_id.to_string(), user: None }
    }

    fn add(&mut self, value: Value) -> String {
        self.binds.add(value)
    }

    fn user(&mut self) -> String {
        if let Some(placeholder) = &self.user {
            return placeholder.clone();
        }
        let placeholder = self.binds.add(Value::Text(self.external_id.clone()));
        self.user = Some(placeholder.clone());
        placeholder
    }
}

/// `as_of` `None` is the live state (a grid); `reference` is what "the last N days" counts
/// back from.
struct Context {
    as_of: Option<DateTime<Utc>>,
    reference: DateTime<Utc>,
}

/// A condition whose field and operator are known and fit the kind and each other.
struct Condition<'a> {
    field: FilterField,
    operator: FilterOperator,
    /// Empty for an operator that takes no value.
    value: &'a str,
}

fn sees_no_library(scope: &FilterScope) -> bool {
    scope.allowed_library_ids.as_ref().is_some_and(|ids| ids.is_empty())
}

fn check_limit(limit: Option<i32>) -> Result<()> {
    match limit {
        Some(limit) if !(1..=MAX_LIMIT).contains(&limit) => {
            Err(invalid(format!("Filter limit must be between 1 and {MAX_LIMIT}")))
        }
        _ => Ok(()),
    }
}

fn build_from_where(
    kind: FilterKind,
    filter: &MediaFilter,
    scope: &FilterScope,
    as_of: Option<DateTime<Utc>>,
    params: &mut Params,
) -> Result<String> {
    let context = Context { as_of, reference: as_of.unwrap_or_else(Utc::now) };
    let mut sql = format!(" FROM {} WHERE ", from_clause(kind));
    match &scope.allowed_library_ids {
        Some(ids) => {
            let placeholder = params.add(Value::Uuids(ids.iter().copied().collect()));
            sql.push_str(&format!("{} = ANY({placeholder})", library_column(kind)));
        }
        None => sql.push_str("TRUE"),
    }
    if let Some(library_id) = scope.library_id {
        sql.push_str(&format!(" AND {} = {}", library_column(kind), params.add(Value::Uuid(library_id))));
    }
    if kind == FilterKind::Artist {
        sql.push_str(" AND ");
        sql.push_str(ARTIST_OWNS_ALBUM_IF_MUSIC);
    }
    sql.push_str(" AND ");
    sql.push_str(&render_group(kind, filter, true, params, &context, 1, &mut 0)?);
    Ok(sql)
}

fn render_group(
    kind: FilterKind,
    group: &MediaFilter,
    top_level: bool,
    params: &mut Params,
    context: &Context,
    depth: usize,
    condition_count: &mut usize,
) -> Result<String> {
    if depth > MAX_DEPTH {
        return Err(invalid(format!("Filter groups nest deeper than {MAX_DEPTH} levels")));
    }
    if !top_level && group.limit.is_some() {
        return Err(invalid("A limit is only allowed on the top-level filter group"));
    }
    let Some(mode) = group.match_.as_deref().and_then(|name| name.parse::<FilterMatch>().ok()) else {
        return Err(invalid("A filter group needs a match mode (ALL or ANY)"));
    };
    let mut parts = Vec::new();
    for condition in group.conditions.as_deref().unwrap_or_default() {
        *condition_count += 1;
        if *condition_count > MAX_CONDITIONS {
            return Err(invalid(format!("Filter has more than {MAX_CONDITIONS} conditions")));
        }
        parts.push(render_condition(kind, condition, params, context)?);
    }
    for sub in group.groups.as_deref().unwrap_or_default() {
        parts.push(render_group(kind, sub, false, params, context, depth + 1, condition_count)?);
    }
    if parts.is_empty() {
        return Ok("TRUE".to_string());
    }
    Ok(format!("({})", parts.join(if mode == FilterMatch::All { " AND " } else { " OR " })))
}

fn render_condition(
    kind: FilterKind,
    condition: &FilterCondition,
    params: &mut Params,
    context: &Context,
) -> Result<String> {
    let (Some(field), Some(operator)) = (condition.field.as_deref(), condition.operator.as_deref()) else {
        return Err(invalid("A filter condition needs a field and an operator"));
    };
    let field: FilterField = field.parse().map_err(|()| invalid(format!("Unknown filter field {field}")))?;
    let operator: FilterOperator =
        operator.parse().map_err(|()| invalid(format!("Unknown filter operator {operator}")))?;
    if !supported_fields(kind).contains(&field) {
        return Err(invalid(format!("Field {field} does not apply to {kind}")));
    }
    if !operator.applies_to(field.value_type()) {
        return Err(invalid(format!("Operator {operator} does not apply to {field}")));
    }
    if operator.needs_value() && condition.value.as_deref().is_none_or(is_blank) {
        return Err(invalid(format!("Operator {operator} on {field} needs a value")));
    }
    let c = Condition { field, operator, value: condition.value.as_deref().unwrap_or_default() };
    match field {
        FilterField::Title => match kind {
            FilterKind::Movie | FilterKind::Show | FilterKind::Album | FilterKind::Artist => {
                string_predicate("x.name", &c, params)
            }
            FilterKind::Track => metadata_string_predicate("m.track_entity_id = x.id", "m.title", &c, params),
            FilterKind::Episode => metadata_string_predicate("m.episode_entity_id = x.id", "m.title", &c, params),
        },
        FilterField::ArtistName => {
            let join = if kind == FilterKind::Track {
                "(p.id = x.person_entity_id OR p.id = a.person_entity_id)"
            } else {
                "p.id = x.person_entity_id"
            };
            person_name_predicate(join, &c, params)
        }
        FilterField::AlbumName => string_predicate("a.name", &c, params),
        FilterField::ReleaseYear => {
            let column = match kind {
                FilterKind::Track => "a.release_year",
                FilterKind::Episode => "s.release_year",
                _ => "x.release_year",
            };
            number_predicate(column, &c, params)
        }
        FilterField::BirthYear => number_predicate("x.birth_year", &c, params),
        FilterField::Genre => metadata_string_predicate(genre_join(kind), "m.genre", &c, params),
        FilterField::Rating => rating_predicate(rating_column(kind)?, &c, params),
        FilterField::PlayCount => play_count_predicate(&c, params, context),
        FilterField::LastPlayedAt => last_played_predicate(&c, params, context),
        FilterField::Duration => duration_predicate(duration_column(kind)?, &c, params),
        FilterField::Watched => watched_predicate(watched_column(kind)?, &c, params),
        FilterField::DateAdded => date_predicate("x.date_created", &c, params, context),
    }
}

fn from_clause(kind: FilterKind) -> &'static str {
    match kind {
        FilterKind::Track => "track_entity x JOIN album_entity a ON x.album_entity_id = a.id",
        FilterKind::Album => "album_entity x",
        FilterKind::Artist => "person_entity x",
        FilterKind::Movie => "movie_entity x",
        FilterKind::Show => "show_entity x",
        FilterKind::Episode => "episode_entity x JOIN show_entity s ON x.show_entity_id = s.id",
    }
}

fn library_column(kind: FilterKind) -> &'static str {
    match kind {
        FilterKind::Track => "a.library_entity_id",
        FilterKind::Episode => "s.library_entity_id",
        _ => "x.library_entity_id",
    }
}

fn genre_join(kind: FilterKind) -> &'static str {
    match kind {
        // A track's genre usually lives on its album's metadata; match both.
        FilterKind::Track => "(m.track_entity_id = x.id OR m.album_entity_id = x.album_entity_id)",
        FilterKind::Album => "m.album_entity_id = x.id",
        FilterKind::Artist => "m.person_entity_id = x.id",
        FilterKind::Movie => "m.movie_entity_id = x.id",
        FilterKind::Show => "m.show_entity_id = x.id",
        // Same for episodes: the genre is a property of the show.
        FilterKind::Episode => "(m.episode_entity_id = x.id OR m.show_entity_id = x.show_entity_id)",
    }
}

fn rating_column(kind: FilterKind) -> Result<&'static str> {
    match kind {
        FilterKind::Track => Ok("r.track_entity_id"),
        FilterKind::Album => Ok("r.album_entity_id"),
        FilterKind::Movie => Ok("r.movie_entity_id"),
        FilterKind::Show => Ok("r.show_entity_id"),
        FilterKind::Episode => Ok("r.episode_entity_id"),
        FilterKind::Artist => Err(invalid("Artists have no rating")),
    }
}

fn duration_column(kind: FilterKind) -> Result<&'static str> {
    match kind {
        FilterKind::Track => Ok("mf.track_entity_id"),
        FilterKind::Movie => Ok("mf.movie_entity_id"),
        FilterKind::Episode => Ok("mf.episode_entity_id"),
        _ => Err(invalid(format!("Kind {kind} has no media file duration"))),
    }
}

fn watched_column(kind: FilterKind) -> Result<&'static str> {
    match kind {
        FilterKind::Movie => Ok("ws.movie_entity_id"),
        FilterKind::Episode => Ok("ws.episode_entity_id"),
        _ => Err(invalid(format!("Kind {kind} has no watched flag"))),
    }
}

// ---------------------------------------------------------------------------------------------
// Per-shape predicates
// ---------------------------------------------------------------------------------------------

fn not_here(c: &Condition) -> crate::Error {
    invalid(format!("Operator {} does not apply here", c.operator))
}

fn text(c: &Condition) -> Value {
    Value::Text(c.value.to_string())
}

fn like_pattern(c: &Condition) -> Value {
    Value::Text(format!("%{}%", escape_like(c.value)))
}

fn string_predicate(column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    Ok(match c.operator {
        FilterOperator::Equals => format!("LOWER({column}) = LOWER({})", params.add(text(c))),
        FilterOperator::NotEquals => format!("LOWER({column}) <> LOWER({})", params.add(text(c))),
        FilterOperator::Contains => format!("{column} ILIKE {}", params.add(like_pattern(c))),
        FilterOperator::NotContains => format!("{column} NOT ILIKE {}", params.add(like_pattern(c))),
        FilterOperator::IsSet => format!("{column} IS NOT NULL"),
        FilterOperator::IsNotSet => format!("{column} IS NULL"),
        _ => return Err(not_here(c)),
    })
}

/// String match against metadata rows. Positive operators want "some row matches", negative
/// ones "no row matches": a NOT inside the EXISTS would wrongly pass items whose rows in
/// another language differ.
fn metadata_string_predicate(join: &str, column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    let inner = match c.operator {
        FilterOperator::Equals | FilterOperator::NotEquals => {
            format!("LOWER({column}) = LOWER({})", params.add(text(c)))
        }
        FilterOperator::Contains | FilterOperator::NotContains => {
            format!("{column} ILIKE {}", params.add(like_pattern(c)))
        }
        FilterOperator::IsSet | FilterOperator::IsNotSet => format!("{column} IS NOT NULL"),
        _ => return Err(not_here(c)),
    };
    let negated =
        matches!(c.operator, FilterOperator::NotEquals | FilterOperator::NotContains | FilterOperator::IsNotSet);
    let exists = format!("EXISTS (SELECT 1 FROM metadata_entity m WHERE {join} AND {inner})");
    Ok(if negated { format!("NOT {exists}") } else { exists })
}

fn person_name_predicate(join: &str, c: &Condition, params: &mut Params) -> Result<String> {
    let inner = match c.operator {
        FilterOperator::Equals | FilterOperator::NotEquals => format!("LOWER(p.name) = LOWER({})", params.add(text(c))),
        FilterOperator::Contains | FilterOperator::NotContains => {
            format!("p.name ILIKE {}", params.add(like_pattern(c)))
        }
        _ => return Err(not_here(c)),
    };
    let negated = matches!(c.operator, FilterOperator::NotEquals | FilterOperator::NotContains);
    let exists = format!("EXISTS (SELECT 1 FROM person_entity p WHERE {join} AND {inner})");
    Ok(if negated { format!("NOT {exists}") } else { exists })
}

/// `=`, `<>`, `<` or `>` for the four operators that compare a number.
fn comparison(c: &Condition) -> Option<&'static str> {
    match c.operator {
        FilterOperator::Equals => Some("="),
        FilterOperator::NotEquals => Some("<>"),
        FilterOperator::LessThan => Some("<"),
        FilterOperator::GreaterThan => Some(">"),
        _ => None,
    }
}

fn number_predicate(column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    if let Some(sign) = comparison(c) {
        return Ok(format!("{column} {sign} {}", params.add(Value::Long(parse_number(c)?))));
    }
    match c.operator {
        FilterOperator::IsSet => Ok(format!("{column} IS NOT NULL")),
        FilterOperator::IsNotSet => Ok(format!("{column} IS NULL")),
        _ => Err(not_here(c)),
    }
}

fn rating_predicate(fk_column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    let base = format!(
        "SELECT 1 FROM rating_entity r JOIN user_entity u ON u.id = r.user_entity_id \
         AND u.external_id = {} WHERE {fk_column} = x.id",
        params.user()
    );
    if let Some(sign) = comparison(c) {
        return Ok(format!("EXISTS ({base} AND r.value {sign} {})", params.add(Value::Long(parse_number(c)?))));
    }
    match c.operator {
        FilterOperator::IsSet => Ok(format!("EXISTS ({base})")),
        FilterOperator::IsNotSet => Ok(format!("NOT EXISTS ({base})")),
        _ => Err(not_here(c)),
    }
}

/// Play statistics exist for tracks only; a play is one watch-status row.
fn play_stats_from_where(context: &Context, params: &mut Params) -> String {
    let mut sql = format!(
        "FROM watch_status_entity ws JOIN user_entity u ON u.id = ws.user_entity_id \
         AND u.external_id = {} WHERE ws.track_entity_id = x.id",
        params.user()
    );
    if let Some(as_of) = context.as_of {
        // Frozen for queue paging: plays recorded after the queue was made do not shift the set.
        sql.push_str(&format!(" AND ws.date_created <= {}", params.add(Value::Instant(as_of))));
    }
    sql
}

fn play_count_predicate(c: &Condition, params: &mut Params, context: &Context) -> Result<String> {
    let count = format!("(SELECT COUNT(*) {})", play_stats_from_where(context, params));
    if let Some(sign) = comparison(c) {
        return Ok(format!("{count} {sign} {}", params.add(Value::Long(parse_number(c)?))));
    }
    match c.operator {
        FilterOperator::IsSet => Ok(format!("{count} > 0")),
        FilterOperator::IsNotSet => Ok(format!("{count} = 0")),
        _ => Err(not_here(c)),
    }
}

fn last_played_predicate(c: &Condition, params: &mut Params, context: &Context) -> Result<String> {
    let stats = play_stats_from_where(context, params);
    Ok(match c.operator {
        // MAX over no rows is NULL, so a track that was never played fails BEFORE and AFTER, on
        // purpose: "last played before X" asks about a play that happened.
        FilterOperator::Before => {
            format!("(SELECT MAX(ws.date_updated) {stats}) < {}", params.add(Value::Instant(parse_instant(c)?)))
        }
        FilterOperator::After => {
            format!("(SELECT MAX(ws.date_updated) {stats}) > {}", params.add(Value::Instant(parse_instant(c)?)))
        }
        FilterOperator::InLastDays => {
            format!("(SELECT MAX(ws.date_updated) {stats}) >= {}", params.add(Value::Instant(days_cutoff(c, context)?)))
        }
        FilterOperator::IsSet => format!("EXISTS (SELECT 1 {stats})"),
        FilterOperator::IsNotSet => format!("NOT EXISTS (SELECT 1 {stats})"),
        _ => return Err(not_here(c)),
    })
}

fn duration_predicate(fk_column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    let base = format!("SELECT 1 FROM media_file_entity mf WHERE {fk_column} = x.id");
    if let Some(sign) = comparison(c) {
        let number = params.add(Value::Long(parse_number(c)?));
        return Ok(format!("EXISTS ({base} AND mf.duration_in_milliseconds {sign} {number})"));
    }
    match c.operator {
        FilterOperator::IsSet => Ok(format!("EXISTS ({base} AND mf.duration_in_milliseconds IS NOT NULL)")),
        FilterOperator::IsNotSet => Ok(format!("NOT EXISTS ({base} AND mf.duration_in_milliseconds IS NOT NULL)")),
        _ => Err(not_here(c)),
    }
}

/// Watched is "some watch-status row says watched". The flag changes in place, so it cannot be
/// frozen at a moment: a queue chunk sees the live state.
fn watched_predicate(fk_column: &str, c: &Condition, params: &mut Params) -> Result<String> {
    let exists = format!(
        "EXISTS (SELECT 1 FROM watch_status_entity ws JOIN user_entity u \
         ON u.id = ws.user_entity_id AND u.external_id = {} \
         WHERE {fk_column} = x.id AND ws.watched)",
        params.user()
    );
    Ok(if parse_boolean(c)? { exists } else { format!("NOT {exists}") })
}

fn date_predicate(column: &str, c: &Condition, params: &mut Params, context: &Context) -> Result<String> {
    Ok(match c.operator {
        FilterOperator::Before => format!("{column} < {}", params.add(Value::Instant(parse_instant(c)?))),
        FilterOperator::After => format!("{column} > {}", params.add(Value::Instant(parse_instant(c)?))),
        FilterOperator::InLastDays => format!("{column} >= {}", params.add(Value::Instant(days_cutoff(c, context)?))),
        FilterOperator::IsSet => format!("{column} IS NOT NULL"),
        FilterOperator::IsNotSet => format!("{column} IS NULL"),
        _ => return Err(not_here(c)),
    })
}

// ---------------------------------------------------------------------------------------------
// Values and ordering
// ---------------------------------------------------------------------------------------------

fn parse_number(c: &Condition) -> Result<i64> {
    trim_ascii_control(c.value)
        .parse()
        .map_err(|_| invalid(format!("Value for {} is not a number: {}", c.field, c.value)))
}

fn parse_boolean(c: &Condition) -> Result<bool> {
    let value = trim_ascii_control(c.value);
    if value.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if value.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(invalid(format!("Value for {} is not true/false: {}", c.field, c.value)))
    }
}

/// A date (`YYYY-MM-DD`, taken as midnight UTC) or a full ISO-8601 instant.
fn parse_instant(c: &Condition) -> Result<DateTime<Utc>> {
    let value = trim_ascii_control(c.value);
    let separator = value.as_bytes().get(10).copied();
    if matches!(separator, Some(b'T' | b't'))
        && let Ok(instant) = DateTime::parse_from_rfc3339(value)
    {
        return Ok(instant.with_timezone(&Utc));
    }
    parse_local_date(value)
        .map(|date| date.and_time(NaiveTime::MIN).and_utc())
        .ok_or_else(|| invalid(format!("Value for {} is not a date: {}", c.field, c.value)))
}

fn parse_local_date(value: &str) -> Option<NaiveDate> {
    let bytes = value.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if !shaped {
        return None;
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn days_cutoff(c: &Condition, context: &Context) -> Result<DateTime<Utc>> {
    let days = parse_number(c)?;
    if days < 0 {
        return Err(invalid(format!("Days for {} cannot be negative", c.field)));
    }
    Duration::try_days(days)
        .and_then(|span| context.reference.checked_sub_signed(span))
        .ok_or_else(|| invalid(format!("Days for {} reach back too far", c.field)))
}

fn order_expression(kind: FilterKind, sorting: Option<SortingEnum>, sorting_order: Option<SortingOrder>) -> String {
    let direction = if sorting_order == Some(SortingOrder::Descending) { "DESC" } else { "ASC" };
    let key = match sorting.unwrap_or(SortingEnum::Name) {
        SortingEnum::Name => match kind {
            FilterKind::Track => "(SELECT MIN(m.title) FROM metadata_entity m WHERE m.track_entity_id = x.id)",
            FilterKind::Episode => "(SELECT MIN(m.title) FROM metadata_entity m WHERE m.episode_entity_id = x.id)",
            _ => "x.name",
        },
        SortingEnum::ReleaseYear => match kind {
            FilterKind::Track => "a.release_year",
            FilterKind::Episode => "s.release_year",
            FilterKind::Artist => "x.birth_year",
            _ => "x.release_year",
        },
        SortingEnum::DateCreated => "x.date_created",
    };
    format!("{key} {direction} NULLS LAST, x.id")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(field: FilterField, operator: FilterOperator, value: &'static str) -> Condition<'static> {
        Condition { field, operator, value }
    }

    #[test]
    fn a_date_is_midnight_utc_and_an_instant_is_itself() {
        let date = condition(FilterField::DateAdded, FilterOperator::Before, " 2024-01-01 ");
        assert_eq!(parse_instant(&date).unwrap().to_rfc3339(), "2024-01-01T00:00:00+00:00");
        let instant = condition(FilterField::DateAdded, FilterOperator::Before, "2024-01-01T10:15:30.5+02:00");
        assert_eq!(parse_instant(&instant).unwrap().to_rfc3339(), "2024-01-01T08:15:30.500+00:00");
        for wrong in ["2024-1-1", "2024-01-01 10:15:30Z", "2024-02-30", "yesterday"] {
            let wrong = condition(FilterField::DateAdded, FilterOperator::Before, wrong);
            let error = parse_instant(&wrong).unwrap_err();
            assert_eq!(error.to_string(), format!("Value for DATE_ADDED is not a date: {}", wrong.value));
        }
    }

    #[test]
    fn the_days_count_back_from_the_reference() {
        let reference = DateTime::parse_from_rfc3339("2024-03-10T12:00:00Z").unwrap().with_timezone(&Utc);
        let context = Context { as_of: None, reference };
        let three = condition(FilterField::DateAdded, FilterOperator::InLastDays, "3");
        assert_eq!(days_cutoff(&three, &context).unwrap().to_rfc3339(), "2024-03-07T12:00:00+00:00");
        let negative = condition(FilterField::DateAdded, FilterOperator::InLastDays, "-1");
        assert_eq!(days_cutoff(&negative, &context).unwrap_err().to_string(), "Days for DATE_ADDED cannot be negative");
        let endless = condition(FilterField::DateAdded, FilterOperator::InLastDays, "9223372036854775807");
        assert!(days_cutoff(&endless, &context).is_err());
    }

    #[test]
    fn numbers_and_booleans_are_read_trimmed() {
        let number = condition(FilterField::Rating, FilterOperator::Equals, " 8 ");
        assert_eq!(parse_number(&number).unwrap(), 8);
        let word = condition(FilterField::Rating, FilterOperator::Equals, "high");
        assert_eq!(parse_number(&word).unwrap_err().to_string(), "Value for RATING is not a number: high");
        let yes = condition(FilterField::Watched, FilterOperator::Equals, " TRUE");
        assert!(parse_boolean(&yes).unwrap());
        let maybe = condition(FilterField::Watched, FilterOperator::Equals, "maybe");
        assert_eq!(parse_boolean(&maybe).unwrap_err().to_string(), "Value for WATCHED is not true/false: maybe");
    }

    #[test]
    fn the_order_defaults_to_the_name_ascending() {
        assert_eq!(order_expression(FilterKind::Movie, None, None), "x.name ASC NULLS LAST, x.id");
        assert_eq!(
            order_expression(FilterKind::Artist, Some(SortingEnum::ReleaseYear), Some(SortingOrder::Descending)),
            "x.birth_year DESC NULLS LAST, x.id"
        );
    }

    #[test]
    fn a_page_starts_at_zero_and_holds_something() {
        assert_eq!(PageRequest::of(2, 10).unwrap().offset(), 20);
        assert!(PageRequest::of(-1, 10).is_err());
        assert!(PageRequest::of(0, 0).is_err());
    }
}
