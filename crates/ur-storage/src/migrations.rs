//! Embedded SQLite WAL configuration and idempotent versioned schema migrations.

use chrono::{SecondsFormat, Utc};
use rusqlite::Connection;
use ur_core::{UrError, UrResult};

/// A single idempotent schema migration.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Ordered list of all schema migrations.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_core_schema",
        sql: r#"
CREATE TABLE IF NOT EXISTS kv_store (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    revision TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS provider_accounts (
    id TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    label TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 100,
    weight INTEGER NOT NULL DEFAULT 1,
    encrypted_api_key TEXT,
    base_url_override TEXT,
    wire_format_override TEXT,
    extra_headers_json TEXT NOT NULL DEFAULT '{}',
    encrypted_oauth_access TEXT,
    encrypted_oauth_refresh TEXT,
    oauth_expires_at TEXT,
    encrypted_cookie TEXT,
    models_json TEXT NOT NULL DEFAULT '[]',
    config_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_provider_accounts_provider_id
    ON provider_accounts(provider_id);
CREATE INDEX IF NOT EXISTS idx_provider_accounts_priority
    ON provider_accounts(enabled, priority, id);

CREATE TABLE IF NOT EXISTS combos (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    strategy TEXT NOT NULL,
    config_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS routing_rules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    priority INTEGER NOT NULL DEFAULT 100,
    rule_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_routing_rules_priority
    ON routing_rules(enabled, priority, id);

CREATE TABLE IF NOT EXISTS profiles (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    agent_kind TEXT,
    profile_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    key_prefix TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    policy_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    total_requests INTEGER NOT NULL DEFAULT 0,
    total_cost_usd REAL NOT NULL DEFAULT 0.0,
    created_at TEXT NOT NULL,
    last_used_at TEXT
);

CREATE TABLE IF NOT EXISTS request_logs (
    id TEXT PRIMARY KEY,
    timestamp TEXT NOT NULL,
    method TEXT NOT NULL DEFAULT 'POST',
    path TEXT NOT NULL DEFAULT '/v1/chat/completions',
    client_format TEXT NOT NULL,
    egress_format TEXT NOT NULL DEFAULT 'openai-chat',
    provider_id TEXT NOT NULL,
    account_id TEXT,
    model TEXT NOT NULL,
    resolved_model TEXT NOT NULL,
    scenario TEXT,
    rule_id TEXT,
    combo_name TEXT,
    status_code INTEGER NOT NULL,
    latency_ms INTEGER NOT NULL,
    ttft_ms INTEGER,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    total_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    streaming INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    request_preview TEXT,
    response_preview TEXT,
    trace_json TEXT,
    api_key_id TEXT
);

CREATE INDEX IF NOT EXISTS idx_request_logs_timestamp
    ON request_logs(timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_request_logs_provider_id
    ON request_logs(provider_id);
CREATE INDEX IF NOT EXISTS idx_request_logs_model
    ON request_logs(model);
CREATE INDEX IF NOT EXISTS idx_request_logs_api_key_id
    ON request_logs(api_key_id);

CREATE TABLE IF NOT EXISTS usage_daily (
    date TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    errors INTEGER NOT NULL DEFAULT 0,
    total_latency_ms INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (date, provider_id, model)
);

CREATE INDEX IF NOT EXISTS idx_usage_daily_date
    ON usage_daily(date DESC);

CREATE TABLE IF NOT EXISTS quota_snapshots (
    account_id TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    used_rpm INTEGER NOT NULL DEFAULT 0,
    limit_rpm INTEGER,
    used_tpm INTEGER NOT NULL DEFAULT 0,
    limit_tpm INTEGER,
    remaining_pct REAL,
    resets_at TEXT,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_quota_snapshots_provider_id
    ON quota_snapshots(provider_id);
"#,
    },
    Migration {
        version: 2,
        name: "context_archive_fts5",
        sql: r#"
CREATE TABLE IF NOT EXISTS context_archive (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_context_archive_session_id
    ON context_archive(session_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_context_archive_created_at
    ON context_archive(created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS context_archive_fts USING fts5(
    session_id,
    provider_id,
    model,
    role,
    content,
    summary,
    created_at,
    content='context_archive',
    content_rowid='id',
    tokenize='porter unicode61'
);

CREATE TRIGGER IF NOT EXISTS context_archive_ai AFTER INSERT ON context_archive BEGIN
    INSERT INTO context_archive_fts(rowid, session_id, provider_id, model, role, content, summary, created_at)
    VALUES (new.id, new.session_id, new.provider_id, new.model, new.role, new.content, new.summary, new.created_at);
END;

CREATE TRIGGER IF NOT EXISTS context_archive_ad AFTER DELETE ON context_archive BEGIN
    INSERT INTO context_archive_fts(context_archive_fts, rowid, session_id, provider_id, model, role, content, summary, created_at)
    VALUES ('delete', old.id, old.session_id, old.provider_id, old.model, old.role, old.content, old.summary, old.created_at);
END;

CREATE TRIGGER IF NOT EXISTS context_archive_au AFTER UPDATE ON context_archive BEGIN
    INSERT INTO context_archive_fts(context_archive_fts, rowid, session_id, provider_id, model, role, content, summary, created_at)
    VALUES ('delete', old.id, old.session_id, old.provider_id, old.model, old.role, old.content, old.summary, old.created_at);
    INSERT INTO context_archive_fts(rowid, session_id, provider_id, model, role, content, summary, created_at)
    VALUES (new.id, new.session_id, new.provider_id, new.model, new.role, new.content, new.summary, new.created_at);
END;
"#,
    },
];

/// Latest schema migration version defined in this crate.
pub const LATEST_SCHEMA_VERSION: i64 = 2;

/// Configure SQLite connection pragmas (WAL mode, 5s busy timeout, foreign keys ON).
pub fn configure_connection(conn: &Connection) -> UrResult<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;\
         PRAGMA synchronous = NORMAL;\
         PRAGMA busy_timeout = 5000;\
         PRAGMA foreign_keys = ON;\
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|e| UrError::storage(format!("failed to configure SQLite pragmas: {e}")))
}

/// Apply all pending schema migrations idempotently inside transactions.
///
/// Returns the highest applied migration version.
pub fn run_migrations(conn: &mut Connection) -> UrResult<i64> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            applied_at TEXT NOT NULL
        );",
    )
    .map_err(|e| UrError::storage(format!("failed to create schema_migrations table: {e}")))?;

    let applied_versions: std::collections::HashSet<i64> = {
        let mut stmt = conn
            .prepare("SELECT version FROM schema_migrations")
            .map_err(|e| UrError::storage(format!("failed to query schema_migrations: {e}")))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|e| UrError::storage(format!("failed to read schema_migrations: {e}")))?;

        let mut set = std::collections::HashSet::new();
        for row in rows {
            set.insert(row.map_err(|e| {
                UrError::storage(format!("failed to decode migration version: {e}"))
            })?);
        }
        set
    };

    let mut latest = applied_versions.iter().copied().max().unwrap_or(0);

    for migration in MIGRATIONS {
        if applied_versions.contains(&migration.version) {
            continue;
        }

        let tx = conn.transaction().map_err(|e| {
            UrError::storage(format!(
                "failed to start migration transaction v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        tx.execute_batch(migration.sql).map_err(|e| {
            UrError::storage(format!(
                "migration v{} ({}) failed: {e}",
                migration.version, migration.name
            ))
        })?;

        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true);
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![migration.version, migration.name, now],
        )
        .map_err(|e| {
            UrError::storage(format!(
                "failed to record migration v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        tx.commit().map_err(|e| {
            UrError::storage(format!(
                "failed to commit migration v{} ({}): {e}",
                migration.version, migration.name
            ))
        })?;

        tracing::debug!(
            version = migration.version,
            name = migration.name,
            "applied SQLite schema migration"
        );
        latest = latest.max(migration.version);
    }

    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_idempotent_and_configure_pragmas() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        configure_connection(&conn).expect("configure pragmas");

        let busy_timeout: i64 = conn
            .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
            .expect("query busy_timeout");
        assert_eq!(busy_timeout, 5000);

        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys;", [], |r| r.get(0))
            .expect("query foreign_keys");
        assert_eq!(fk, 1);

        let v1 = run_migrations(&mut conn).expect("first migration run");
        assert_eq!(v1, LATEST_SCHEMA_VERSION);

        let v2 = run_migrations(&mut conn).expect("second idempotent migration run");
        assert_eq!(v2, LATEST_SCHEMA_VERSION);

        let applied_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .expect("count migrations");
        assert_eq!(applied_count as usize, MIGRATIONS.len());
    }
}
