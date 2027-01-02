//! The accounts of the server's own sign-in, and the devices that are signed in with them.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// A device that did not refresh its login for this long has to sign in again.
pub const SESSION_IDLE_DAYS: i64 = 400;
pub const MIN_PASSWORD_LENGTH: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    /// What was asked cannot be, and the text says why in words for the person who asked.
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Internal(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: Uuid,
    pub username: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub admin: bool,
    #[serde(skip)]
    pub password_hash: String,
}

const COLUMNS: &str = "id, username, name, email, admin, password_hash";

/// What a new account is made from.
#[derive(Debug, Clone, Default)]
pub struct NewAccount {
    pub username: String,
    pub password: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub admin: bool,
}

/// Names are compared without regard to case or the space around them.
pub fn normalize(username: &str) -> String {
    username.trim().to_lowercase()
}

fn check_username(username: &str) -> Result<String, AccountError> {
    let username = normalize(username);
    if username.is_empty() || username.len() > 255 || username.chars().any(char::is_whitespace) {
        return Err(AccountError::Invalid("A user name is 1 to 255 characters without spaces".into()));
    }
    Ok(username)
}

fn check_password(password: &str) -> Result<(), AccountError> {
    if password.chars().count() < MIN_PASSWORD_LENGTH {
        return Err(AccountError::Invalid(format!("A password has at least {MIN_PASSWORD_LENGTH} characters")));
    }
    if password.len() > 1024 {
        return Err(AccountError::Invalid("A password has at most 1024 characters".into()));
    }
    Ok(())
}

fn blank_to_none(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

/// Hashing is made to be slow, so it runs beside the threads that serve requests.
async fn hash(password: String) -> Result<String, AccountError> {
    tokio::task::spawn_blocking(move || {
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt).map_err(|error| AccountError::Internal(format!("no random numbers: {error}")))?;
        let salt = SaltString::from_b64(&STANDARD_NO_PAD.encode(salt))
            .map_err(|error| AccountError::Internal(error.to_string()))?;
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|error| AccountError::Internal(error.to_string()))
    })
    .await
    .map_err(|error| AccountError::Internal(error.to_string()))?
}

async fn matches(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || {
        PasswordHash::new(&hash)
            .is_ok_and(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
    })
    .await
    .unwrap_or(false)
}

pub async fn count(pool: &PgPool) -> Result<i64, AccountError> {
    Ok(sqlx::query_scalar("select count(*) from local_account").fetch_one(pool).await?)
}

pub async fn all(pool: &PgPool) -> Result<Vec<Account>, AccountError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("select {COLUMNS} from local_account order by username")))
        .fetch_all(pool)
        .await?)
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Option<Account>, AccountError> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!("select {COLUMNS} from local_account where id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub async fn create(pool: &PgPool, new: NewAccount) -> Result<Account, AccountError> {
    let username = check_username(&new.username)?;
    check_password(&new.password)?;
    let password_hash = hash(new.password).await?;
    insert(pool, username, password_hash, new.name, new.email, new.admin, false).await?.ok_or_else(|| {
        AccountError::Invalid("That user name is taken".into())
    })
}

/// The first account of a server, its administrator. `None` when the server has an account
/// already: two who set a server up at the same moment do not both become its administrator.
pub async fn create_first(pool: &PgPool, new: NewAccount) -> Result<Option<Account>, AccountError> {
    let username = check_username(&new.username)?;
    check_password(&new.password)?;
    let password_hash = hash(new.password).await?;
    insert(pool, username, password_hash, new.name, new.email, true, true).await
}

async fn insert(
    pool: &PgPool,
    username: String,
    password_hash: String,
    name: Option<String>,
    email: Option<String>,
    admin: bool,
    only_first: bool,
) -> Result<Option<Account>, AccountError> {
    let mut transaction = pool.begin().await?;
    if only_first {
        // Held until the end of the transaction, so the count below is of one at a time.
        sqlx::query("select pg_advisory_xact_lock(7310183549)").execute(&mut *transaction).await?;
        let existing: i64 = sqlx::query_scalar("select count(*) from local_account").fetch_one(&mut *transaction).await?;
        if existing > 0 {
            return Ok(None);
        }
    }
    let account = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "insert into local_account (id, date_created, date_updated, username, name, email, password_hash, admin) \
         values ($1, $2, $2, $3, $4, $5, $6, $7) on conflict (username) do nothing returning {COLUMNS}"
    )))
    .bind(Uuid::new_v4())
    .bind(Utc::now())
    .bind(username)
    .bind(blank_to_none(name))
    .bind(blank_to_none(email))
    .bind(password_hash)
    .bind(admin)
    .fetch_optional(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(account)
}

/// The account of this name when the password is its password.
pub async fn authenticate(pool: &PgPool, username: &str, password: &str) -> Result<Option<Account>, AccountError> {
    let account: Option<Account> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("select {COLUMNS} from local_account where username = $1")))
            .bind(normalize(username))
            .fetch_optional(pool)
            .await?;
    match account {
        Some(account) if matches(password.to_string(), account.password_hash.clone()).await => Ok(Some(account)),
        Some(_) => Ok(None),
        None => {
            // As much work as for a name that exists, so the answer does not tell which it was.
            let _ = hash(password.to_string()).await;
            Ok(None)
        }
    }
}

/// A new password signs every device of the account out: whoever knew the old one is gone.
pub async fn set_password(pool: &PgPool, id: Uuid, password: &str) -> Result<bool, AccountError> {
    check_password(password)?;
    let password_hash = hash(password.to_string()).await?;
    let mut transaction = pool.begin().await?;
    let changed = sqlx::query("update local_account set password_hash = $2, date_updated = $3 where id = $1")
        .bind(id)
        .bind(password_hash)
        .bind(Utc::now())
        .execute(&mut *transaction)
        .await?
        .rows_affected();
    sqlx::query("delete from local_session where local_account_id = $1").bind(id).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(changed > 0)
}

/// Removes an account and signs its devices out. The last administrator stays: a server
/// nobody administers cannot be put right from the inside.
pub async fn delete(pool: &PgPool, id: Uuid) -> Result<bool, AccountError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("select pg_advisory_xact_lock(7310183549)").execute(&mut *transaction).await?;
    let Some(admin): Option<bool> =
        sqlx::query_scalar("select admin from local_account where id = $1").bind(id).fetch_optional(&mut *transaction).await?
    else {
        return Ok(false);
    };
    if admin {
        let others: i64 = sqlx::query_scalar("select count(*) from local_account where admin and id <> $1")
            .bind(id)
            .fetch_one(&mut *transaction)
            .await?;
        if others == 0 {
            return Err(AccountError::Invalid("The last administrator cannot be removed".into()));
        }
    }
    sqlx::query("delete from local_account where id = $1").bind(id).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(true)
}

/// A secret nobody can guess, in characters that go anywhere.
pub fn random_token() -> Result<String, AccountError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| AccountError::Internal(format!("no random numbers: {error}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Signs a device in: answers the refresh token it is to keep.
pub async fn open_session(pool: &PgPool, account: Uuid) -> Result<String, AccountError> {
    let token = random_token()?;
    let now = Utc::now();
    sqlx::query(
        "insert into local_session (id, date_created, local_account_id, token_hash, last_used_at, expires_at) \
         values ($1, $2, $3, $4, $2, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(account)
    .bind(token_hash(&token))
    .bind(now + Duration::days(SESSION_IDLE_DAYS))
    .execute(pool)
    .await?;
    // Nobody else tidies up: sessions that ran out go when somebody signs in.
    sqlx::query("delete from local_session where expires_at < $1").bind(now).execute(pool).await?;
    Ok(token)
}

/// The account a refresh token belongs to, and its session lives on from now.
pub async fn use_session(pool: &PgPool, token: &str) -> Result<Option<Account>, AccountError> {
    let now: DateTime<Utc> = Utc::now();
    let account: Option<Uuid> = sqlx::query_scalar(
        "update local_session set last_used_at = $2, expires_at = $3 \
         where token_hash = $1 and expires_at > $2 returning local_account_id",
    )
    .bind(token_hash(token))
    .bind(now)
    .bind(now + Duration::days(SESSION_IDLE_DAYS))
    .fetch_optional(pool)
    .await?;
    match account {
        Some(id) => find(pool, id).await,
        None => Ok(None),
    }
}

pub async fn close_session(pool: &PgPool, token: &str) -> Result<(), AccountError> {
    sqlx::query("delete from local_session where token_hash = $1").bind(token_hash(token)).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_passwords_are_checked() {
        assert_eq!(check_username("  Gerda ").unwrap(), "gerda");
        assert!(check_username("").is_err());
        assert!(check_username("two words").is_err());
        assert!(check_password("1234567").is_err());
        assert!(check_password("12345678").is_ok());
    }

    #[tokio::test]
    async fn a_password_matches_its_hash_only() {
        let stored = hash("correct horse".into()).await.unwrap();
        assert!(stored.starts_with("$argon2id$"));
        assert!(matches("correct horse".into(), stored.clone()).await);
        assert!(!matches("wrong horse".into(), stored).await);
        assert!(!matches("anything".into(), "not a hash".into()).await);
    }
}
