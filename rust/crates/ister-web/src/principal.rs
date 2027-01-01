//! Who is asking.

use std::collections::BTreeSet;

pub const USER: &str = "user";
pub const ADMIN: &str = "admin";
pub const NODE: &str = "node";

/// A role of the three the server knows; a token may carry others, which mean nothing here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    User,
    Admin,
    Node,
}

impl Role {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            USER => Some(Self::User),
            ADMIN => Some(Self::Admin),
            NODE => Some(Self::Node),
            _ => None,
        }
    }
}

/// The authenticated caller of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// The `sub` of the login token, which is a user's `external_id`; `node` for another node.
    pub subject: String,
    pub roles: BTreeSet<Role>,
    /// Whether the login itself was presented (a bearer token), as opposed to a stream token.
    /// Some paths take only the login.
    pub bearer: bool,
    /// The `name` and `email` of the login token, for the row of somebody who signs in for the
    /// first time. A stream token has neither.
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Principal {
    pub fn has(&self, role: Role) -> bool {
        self.roles.contains(&role)
    }

    pub fn has_any(&self, roles: &[Role]) -> bool {
        roles.iter().any(|role| self.has(*role))
    }

    pub fn is_node(&self) -> bool {
        self.has(Role::Node)
    }

    pub fn is_admin(&self) -> bool {
        self.has(Role::Admin)
    }
}
