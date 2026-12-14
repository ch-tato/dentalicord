//! Login, second factor, lockout, sessions and roles (D-036, D-004).

pub mod login;
pub mod password;
pub mod session;
pub mod totp;
pub mod users;

use time::Duration;

use crate::i18n::Locale;

/// Wrong passwords or 2FA codes in a row before the account locks.
pub const LOCK_AFTER: i32 = 5;
pub const LOCK_FOR: Duration = Duration::minutes(15);
pub const SESSION_IDLE: Duration = Duration::minutes(15);
pub const SESSION_ABSOLUTE: Duration = Duration::hours(12);

/// Mirrors the `user_role` enum in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "user_role", rename_all = "lowercase")]
pub enum Role {
    Admin,
    Assistant,
}

impl Role {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(Role::Admin),
            "assistant" => Some(Role::Assistant),
            _ => None,
        }
    }

    /// Fluent message id of the role's name.
    pub fn message_id(self) -> &'static str {
        match self {
            Role::Admin => "role-admin",
            Role::Assistant => "role-assistant",
        }
    }
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub must_change_password: bool,
    pub totp_enabled: bool,
    pub locale: Locale,
    pub is_active: bool,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

/// Request details recorded with audit entries and sessions.
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

impl ClientInfo {
    /// Copies the client details onto an audit entry.
    pub fn stamp(&self, mut e: crate::audit::AuditEntry) -> crate::audit::AuditEntry {
        e.ip.clone_from(&self.ip);
        e.user_agent.clone_from(&self.user_agent);
        e
    }
}
