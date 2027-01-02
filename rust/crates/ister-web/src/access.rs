//! What a path asks of its caller, before any handler runs.

use axum::http::Method;

use crate::{Principal, Role};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// Anybody, signed in or not.
    Public,
    /// One of these roles.
    AnyOf(&'static [Role]),
}

/// Paths anybody may ask for. GraphQL is among them because its operations carry their own
/// rules, and the websocket authenticates in its first message.
///
/// `/idp/` is the server's own sign-in, which is where somebody becomes known; `/setup` makes
/// the first account and has rules of its own. Both exist only on a server that has them on.
///
/// `/agent/` is for the computers that joined the cluster to transcode: they present the token
/// they were given, which is no login, and their paths check it themselves.
const PUBLIC_PREFIXES: &[&str] = &["/v3/api-docs/", "/swagger-ui/", "/graphiql/", "/actuator/", "/idp/", "/agent/"];
const PUBLIC_EXACT: &[&str] = &[
    "/graphiql",
    "/graphql",
    "/.well-known/ister",
    "/setup",
    // The clock probe of listen-along sync: free of authentication, so that the round trip it
    // measures is as light as possible.
    "/time",
];

/// Between nodes only.
const NODE_PREFIXES: &[&str] = &["/mediaFile/", "/mediaFileStream/", "/cache/upload/", "/transcode/upload/"];

const NODE: &[Role] = &[Role::Node];
const NODE_OR_PERSON: &[Role] = &[Role::Node, Role::User, Role::Admin];
/// Not merely "signed in": the realm may hold people who are no user of Ister.
const ANYONE_KNOWN: &[Role] = &[Role::User, Role::Admin, Role::Node];

/// `path` is the path inside the server's context path.
pub fn requirement(method: &Method, path: &str) -> Requirement {
    if PUBLIC_EXACT.contains(&path) || PUBLIC_PREFIXES.iter().any(|prefix| path.starts_with(prefix)) {
        return Requirement::Public;
    }
    // A user may ask whether a media file is still there; whether that file is theirs to ask
    // about is decided afterwards.
    if method == Method::HEAD && path.starts_with("/mediaFile/") {
        return Requirement::AnyOf(NODE_OR_PERSON);
    }
    if NODE_PREFIXES.iter().any(|prefix| path.starts_with(prefix)) {
        return Requirement::AnyOf(NODE);
    }
    Requirement::AnyOf(ANYONE_KNOWN)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allowed,
    /// Nobody is signed in: 401.
    Unauthenticated,
    /// Signed in, but not as somebody who may: 403.
    Forbidden,
}

pub fn judge(requirement: Requirement, principal: Option<&Principal>) -> Verdict {
    match (requirement, principal) {
        (Requirement::Public, _) => Verdict::Allowed,
        (Requirement::AnyOf(_), None) => Verdict::Unauthenticated,
        (Requirement::AnyOf(roles), Some(principal)) if principal.has_any(roles) => Verdict::Allowed,
        (Requirement::AnyOf(_), Some(_)) => Verdict::Forbidden,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal(roles: &[Role]) -> Principal {
        Principal { subject: "s".into(), roles: roles.iter().copied().collect(), bearer: true, name: None, email: None }
    }

    #[test]
    fn public_paths_need_nobody() {
        for path in [
            "/graphql",
            "/graphiql",
            "/time",
            "/.well-known/ister",
            "/actuator/health",
            "/swagger-ui/index.html",
            "/idp/token",
            "/setup",
        ] {
            assert_eq!(requirement(&Method::GET, path), Requirement::Public, "{path}");
        }
        assert_ne!(requirement(&Method::GET, "/graphqlx"), Requirement::Public);
        assert_ne!(requirement(&Method::GET, "/timetable"), Requirement::Public);
    }

    #[test]
    fn node_paths_are_for_nodes_except_the_existence_check_of_a_media_file() {
        let node = principal(&[Role::Node]);
        let user = principal(&[Role::User]);
        for path in ["/mediaFile/1/download", "/mediaFileStream/1/download", "/cache/upload/a.srt", "/transcode/upload/1/x.ts"] {
            let needed = requirement(&Method::GET, path);
            assert_eq!(judge(needed, Some(&node)), Verdict::Allowed, "{path}");
            assert_eq!(judge(needed, Some(&user)), Verdict::Forbidden, "{path}");
            assert_eq!(judge(needed, None), Verdict::Unauthenticated, "{path}");
        }
        let head = requirement(&Method::HEAD, "/mediaFile/1");
        assert_eq!(judge(head, Some(&user)), Verdict::Allowed);
        assert_eq!(judge(requirement(&Method::HEAD, "/mediaFileStream/1/download"), Some(&user)), Verdict::Forbidden);
    }

    #[test]
    fn everything_else_needs_somebody_the_server_knows() {
        let needed = requirement(&Method::GET, "/movies");
        assert_eq!(judge(needed, None), Verdict::Unauthenticated);
        assert_eq!(judge(needed, Some(&principal(&[]))), Verdict::Forbidden);
        assert_eq!(judge(needed, Some(&principal(&[Role::Admin]))), Verdict::Allowed);
        assert_eq!(judge(needed, Some(&principal(&[Role::Node]))), Verdict::Allowed);
    }
}
