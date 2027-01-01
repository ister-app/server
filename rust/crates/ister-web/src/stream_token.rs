//! Authentication by a token in the URL (`?token=`) or the `IsterStreamToken` cookie.
//!
//! A player cannot put a header on the requests its media stack makes, so playlists and
//! segments carry a short-lived token; the epub reader and browser-loaded subresources use the
//! cookie. Which token is good for which paths is fixed here: these are route prefixes, and
//! making them configurable would only let a deployment break its own authentication.

use sqlx::PgPool;
use uuid::Uuid;

use crate::{Principal, Role};

pub const STREAM_TOKEN_COOKIE: &str = "IsterStreamToken";

const USER_PATHS: &[&str] =
    &["/hls/", "/images/", "/epub/", "/comic/", "/game/", "/photo/", "/reading-progress", "/book-progress"];
/// A device's camera-roll backup: its own long-lived token, good for these paths and no others
/// (a leaked backup token cannot read a single photo, and a stream token cannot upload).
const BACKUP_PATHS: &[&str] = &["/photo-upload/"];
/// Node to node: a helper reads media files and extracted subtitles from the owner with a
/// download token, and pushes HLS artefacts and cache files back with an upload token.
const DOWNLOAD_PATHS: &[&str] = &["/mediaFile/", "/mediaFileStream/"];
const UPLOAD_PATHS: &[&str] = &["/transcode/upload/", "/cache/upload/"];

fn matches_any(path: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| path.starts_with(prefix))
}

/// Whether a token is looked at on this path at all.
pub fn applies_to(path: &str) -> bool {
    matches_any(path, USER_PATHS)
        || matches_any(path, BACKUP_PATHS)
        || matches_any(path, DOWNLOAD_PATHS)
        || matches_any(path, UPLOAD_PATHS)
}

/// A valid token as far as authentication needs it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TokenFacts {
    /// The `external_id` of the user the token belongs to; a node token has none.
    pub user_external_id: Option<String>,
    pub download: bool,
    pub upload: bool,
    pub backup: bool,
}

/// The token's facts when it exists and has not expired.
pub async fn lookup(pool: &PgPool, token: &str) -> sqlx::Result<Option<TokenFacts>> {
    let Ok(token) = Uuid::parse_str(token) else { return Ok(None) };
    sqlx::query_as(
        "select u.external_id as user_external_id, t.download, t.upload, t.backup
         from stream_token_entity t left join user_entity u on u.id = t.user_entity_id
         where t.token = $1 and t.expires_at > now()",
    )
    .bind(token)
    .fetch_optional(pool)
    .await
}

/// Who the token makes its bearer on this path, if anybody.
pub fn principal_for(facts: &TokenFacts, path: &str) -> Option<Principal> {
    let user = |external_id: &String| Principal {
        subject: external_id.clone(),
        roles: [Role::User].into(),
        bearer: false,
        name: None,
        email: None,
    };
    let node = || Principal { subject: "node".into(), roles: [Role::Node].into(), bearer: false, name: None, email: None };
    if facts.backup {
        return match &facts.user_external_id {
            Some(id) if matches_any(path, BACKUP_PATHS) => Some(user(id)),
            _ => None,
        };
    }
    if let Some(id) = &facts.user_external_id
        && matches_any(path, USER_PATHS)
    {
        return Some(user(id));
    }
    if matches_any(path, DOWNLOAD_PATHS) && facts.download {
        return Some(node());
    }
    if matches_any(path, UPLOAD_PATHS) && facts.upload {
        return Some(node());
    }
    None
}

/// The token of a request: the `token` query parameter, else the cookie.
pub fn extract(query: Option<&str>, cookie_header: Option<&str>) -> Option<String> {
    let from_query = query.and_then(|query| {
        query.split('&').find_map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name == "token" && !value.trim().is_empty()).then(|| percent_decode(value))
        })
    });
    from_query.or_else(|| {
        cookie_header?.split(';').find_map(|cookie| {
            let (name, value) = cookie.trim().split_once('=')?;
            (name == STREAM_TOKEN_COOKIE && !value.trim().is_empty()).then(|| value.to_string())
        })
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if bytes.len() >= i + 3 && text.is_char_boundary(i + 1) && text.is_char_boundary(i + 3) => {
                match u8::from_str_radix(&text[i + 1..i + 3], 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(user: bool, download: bool, upload: bool, backup: bool) -> TokenFacts {
        TokenFacts { user_external_id: user.then(|| "ext-1".to_string()), download, upload, backup }
    }

    #[test]
    fn a_user_token_is_a_user_on_the_stream_paths_only() {
        let token = facts(true, false, false, false);
        for path in ["/hls/1/master.m3u8", "/images/1/download", "/epub/1/resource/a", "/reading-progress"] {
            let principal = principal_for(&token, path).unwrap_or_else(|| panic!("{path}"));
            assert_eq!(principal.subject, "ext-1");
            assert!(principal.has(Role::User) && !principal.bearer);
        }
        assert_eq!(principal_for(&token, "/photo-upload/start"), None);
        assert_eq!(principal_for(&token, "/mediaFile/1/download"), None);
        assert_eq!(principal_for(&token, "/library-upload/sessions"), None);
    }

    #[test]
    fn a_backup_token_uploads_photos_and_reads_nothing() {
        let token = facts(true, false, false, true);
        assert!(principal_for(&token, "/photo-upload/start").is_some());
        assert_eq!(principal_for(&token, "/photo/1"), None);
        assert_eq!(principal_for(&token, "/hls/1/master.m3u8"), None);
    }

    #[test]
    fn node_tokens_read_or_write_never_both() {
        let download = facts(false, true, false, false);
        let upload = facts(false, false, true, false);
        assert!(principal_for(&download, "/mediaFile/1/download").unwrap().is_node());
        assert!(principal_for(&download, "/mediaFileStream/1/download").unwrap().is_node());
        assert_eq!(principal_for(&download, "/transcode/upload/1/a.ts"), None);
        assert!(principal_for(&upload, "/cache/upload/a.srt").unwrap().is_node());
        assert_eq!(principal_for(&upload, "/mediaFile/1/download"), None);
        assert_eq!(principal_for(&download, "/hls/1/master.m3u8"), None);
    }

    #[test]
    fn the_token_comes_from_the_query_or_else_the_cookie() {
        assert_eq!(extract(Some("a=1&token=abc"), None).as_deref(), Some("abc"));
        assert_eq!(extract(Some("token=q"), Some("IsterStreamToken=c")).as_deref(), Some("q"));
        assert_eq!(extract(Some("token="), Some("x=1; IsterStreamToken=c")).as_deref(), Some("c"));
        assert_eq!(extract(None, Some("other=1")), None);
        assert_eq!(extract(Some("token=a%2Db"), None).as_deref(), Some("a-b"));
    }

    #[test]
    fn only_token_paths_are_looked_at() {
        assert!(applies_to("/hls/1/a.ts"));
        assert!(applies_to("/photo-upload/x"));
        assert!(!applies_to("/graphql"));
        assert!(!applies_to("/movies"));
    }
}
