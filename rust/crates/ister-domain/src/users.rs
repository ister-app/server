//! Who is calling, and the row that stands for them.

use chrono::Utc;
use ister_db::rows::User;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::{DomainError, Result};

/// The authenticated caller of a request, as the HTTP layer established it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The subject of the token: `user_entity.external_id`.
    pub external_id: String,
    /// The claims of the login token. `None` for a request that authenticated with a stream
    /// token: that one carries no roles and no profile.
    pub jwt: Option<JwtClaims>,
    /// Whether the caller holds the `admin` role. Never set for a stream token.
    pub admin_role: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JwtClaims {
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Caller {
    pub fn jwt(external_id: impl Into<String>, claims: JwtClaims, admin_role: bool) -> Self {
        Self { external_id: external_id.into(), jwt: Some(claims), admin_role }
    }

    pub fn stream_token(external_id: impl Into<String>) -> Self {
        Self { external_id: external_id.into(), jwt: None, admin_role: false }
    }
}

pub async fn find_by_external_id(conn: &mut PgConnection, external_id: &str) -> sqlx::Result<Option<User>> {
    sqlx::query_as(ister_db::sql(format!("select {} from user_entity where external_id = $1", User::COLUMNS)))
        .bind(external_id)
        .fetch_optional(conn)
        .await
}

pub async fn find(conn: &mut PgConnection, id: Uuid) -> sqlx::Result<Option<User>> {
    sqlx::query_as(ister_db::sql(format!("select {} from user_entity where id = $1", User::COLUMNS)))
        .bind(id)
        .fetch_optional(conn)
        .await
}

pub async fn all(conn: &mut PgConnection) -> sqlx::Result<Vec<User>> {
    sqlx::query_as(ister_db::sql(format!("select {} from user_entity", User::COLUMNS))).fetch_all(conn).await
}

/// The caller's row, made on their first request. A login keeps the stored admin flag in step
/// with the role in the token; a stream token carries no roles and leaves the snapshot alone.
pub async fn get_or_create(conn: &mut PgConnection, caller: &Caller) -> Result<User> {
    if let Some(mut user) = find_by_external_id(conn, &caller.external_id).await? {
        if caller.jwt.is_some() && user.admin != caller.admin_role {
            user = sqlx::query_as(ister_db::sql(format!(
                "update user_entity set admin = $2, date_updated = $3 where id = $1 returning {}",
                User::COLUMNS
            )))
            .bind(user.id)
            .bind(caller.admin_role)
            .bind(Utc::now())
            .fetch_one(conn)
            .await?;
        }
        return Ok(user);
    }
    let Some(claims) = &caller.jwt else {
        return Err(DomainError::State(format!(
            "No user {} yet, and a stream token cannot create one",
            caller.external_id
        )));
    };
    let now = Utc::now();
    Ok(sqlx::query_as(ister_db::sql(format!(
        "insert into user_entity (id, date_created, date_updated, external_id, name, email, admin)
         values ($1, $2, $2, $3, $4, $5, $6) returning {}",
        User::COLUMNS
    )))
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(&caller.external_id)
    .bind(&claims.name)
    .bind(&claims.email)
    .bind(caller.admin_role)
    .fetch_one(conn)
    .await?)
}
