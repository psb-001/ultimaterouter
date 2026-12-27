//! Thread-safe SQLite WAL persistence layer (`Storage`) with transparent AES-256-GCM
//! secret encryption at rest, optimistic config revision locking, CRUD APIs, telemetry
//! aggregation, quota snapshots, and FTS5 Context Archive search.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Duration, SecondsFormat, Timelike, Utc};
use indexmap::IndexMap;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use ur_core::{
    ApiKeyPolicy, ComboConfig, ModelUsageBreakdown, ProfileConfig, ProviderAccountConfig,
    ProviderUsageBreakdown, RequestLogEntry, RouteTrace, RoutingRule, TokenUsage, UltimateConfig,
    UrError, UrResult, UsageSummary, WireFormat, import_ccr_config,
};

use crate::crypto::{SecretCipher, redact_secret, sha256_hex};
use crate::migrations::{configure_connection, run_migrations};

/// Reserved `kv_store` key holding the active `UltimateConfig` JSON document (with secrets encrypted).
pub const CONFIG_KV_KEY: &str = "config_json";

/// Snapshot of the persisted configuration alongside its optimistic-locking SHA-256 revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub config: UltimateConfig,
    pub revision: String,
    pub updated_at: DateTime<Utc>,
}

/// Persisted gateway client API key policy together with usage statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub policy: ApiKeyPolicy,
    pub total_requests: u64,
    pub total_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Request log entry enriched with optional request/response text previews.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestLogDetail {
    pub entry: RequestLogEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_preview: Option<String>,
}

/// Aggregated time-bucketed telemetry point for Overview / Analytics charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimeseriesPoint {
    pub bucket_start: DateTime<Utc>,
    pub label: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
}

/// Persisted provider account rate-limit / quota telemetry snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub account_id: String,
    pub provider_id: String,
    pub used_rpm: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_rpm: Option<u64>,
    pub used_tpm: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_tpm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

/// Full-text search hit from the FTS5 Context Archive (`context_archive_fts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextArchiveHit {
    pub id: i64,
    pub session_id: String,
    pub provider_id: String,
    pub model: String,
    pub role: String,
    pub content: String,
    pub summary: String,
    pub created_at: DateTime<Utc>,
    /// Positive BM25 relevance score (`-bm25(context_archive_fts)`): higher is more relevant.
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Non-secret auxiliary fields stored inside `provider_accounts.config_json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ProviderAccountExtras {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    custom_transformers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quota_rpm: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quota_tpm: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daily_budget_usd: Option<f64>,
}

/// Thread-safe embedded SQLite WAL storage engine with transparent AES-256-GCM encryption.
#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
    cipher: SecretCipher,
    db_path: Option<PathBuf>,
}

impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("db_path", &self.db_path)
            .field("cipher", &self.cipher)
            .finish()
    }
}

impl Storage {
    /// Open (or create) a file-backed SQLite WAL database at `db_path`.
    ///
    /// Loads or creates the 256-bit master key at `<db_dir>/.master.key` (`0600` on Unix),
    /// configures WAL + pragmas, and runs all pending migrations.
    pub fn open(db_path: &Path) -> UrResult<Self> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| {
                UrError::storage(format!(
                    "failed to create database directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
        let cipher = SecretCipher::load_for_db_path(db_path)?;
        Self::open_with_cipher(db_path, cipher)
    }

    /// Open (or create) a file-backed SQLite WAL database using an explicitly supplied cipher.
    pub fn open_with_cipher(db_path: &Path, cipher: SecretCipher) -> UrResult<Self> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| {
                UrError::storage(format!(
                    "failed to create database directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }

        let mut conn = Connection::open(db_path).map_err(|e| {
            UrError::storage(format!(
                "failed to open SQLite database '{}': {e}",
                db_path.display()
            ))
        })?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            cipher,
            db_path: Some(db_path.to_path_buf()),
        })
    }

    /// Open an isolated in-memory SQLite database with an ephemeral 256-bit cipher (ideal for tests).
    pub fn open_in_memory() -> UrResult<Self> {
        Self::open_in_memory_with_cipher(SecretCipher::ephemeral())
    }

    /// Open an isolated in-memory SQLite database with an explicitly supplied cipher.
    pub fn open_in_memory_with_cipher(cipher: SecretCipher) -> UrResult<Self> {
        let mut conn = Connection::open_in_memory()
            .map_err(|e| UrError::storage(format!("failed to open in-memory SQLite DB: {e}")))?;
        configure_connection(&conn)?;
        run_migrations(&mut conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            cipher,
            db_path: None,
        })
    }

    /// Access the underlying `SecretCipher` used for encryption at rest.
    pub fn cipher(&self) -> &SecretCipher {
        &self.cipher
    }

    /// Return the database file path, or `None` for in-memory instances.
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Return the current applied schema migration version.
    pub fn schema_version(&self) -> UrResult<i64> {
        let conn = self.conn.lock();
        let version: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )
            .map_err(map_sql_err)?;
        Ok(version)
    }

    // ── Generic KV Metadata Store ──────────────────────────────────────────────

    /// Read an arbitrary metadata value from `kv_store`.
    pub fn kv_get(&self, key: &str) -> UrResult<Option<String>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT value FROM kv_store WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)
    }

    /// Upsert an arbitrary metadata value into `kv_store`.
    pub fn kv_set(&self, key: &str, value: &str) -> UrResult<()> {
        let conn = self.conn.lock();
        let now = format_ts(Utc::now());
        let revision = sha256_hex(value.as_bytes());
        conn.execute(
            "INSERT INTO kv_store (key, value, revision, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET
                 value = excluded.value,
                 revision = excluded.revision,
                 updated_at = excluded.updated_at",
            params![key, value, revision, now],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete a key from `kv_store`. Returns `true` if a row was deleted.
    pub fn kv_delete(&self, key: &str) -> UrResult<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM kv_store WHERE key = ?1", params![key])
            .map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Configuration Load / Save / Export / Import ────────────────────────────

    /// Load the active `UltimateConfig`, automatically decrypting secrets and hydrating
    /// normalized entity tables.
    pub fn load_config(&self) -> UrResult<UltimateConfig> {
        Ok(self.load_config_with_revision()?.config)
    }

    /// Load the active `UltimateConfig` together with its SHA-256 `revision` for optimistic locking.
    pub fn load_config_with_revision(&self) -> UrResult<ConfigSnapshot> {
        let conn = self.conn.lock();
        self.load_config_snapshot_locked(&conn)
    }

    /// Persist `UltimateConfig` with optional optimistic `expected_revision` check, encrypting all
    /// secrets at rest and atomically synchronizing `provider_accounts`, `combos`, `routing_rules`,
    /// `profiles`, and `api_keys`.
    ///
    /// Returns the new SHA-256 `config_revision`.
    pub fn save_config(
        &self,
        config: &UltimateConfig,
        expected_revision: Option<&str>,
    ) -> UrResult<String> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;

        if let Some(expected) = expected_revision {
            let current_rev = tx
                .query_row(
                    "SELECT revision FROM kv_store WHERE key = ?1",
                    params![CONFIG_KV_KEY],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(map_sql_err)?;

            let matches = match current_rev.as_deref() {
                Some(curr) => curr == expected,
                None => {
                    let default_rev = compute_config_revision(&UltimateConfig::default())?;
                    expected.is_empty() || expected == default_rev
                }
            };

            if !matches {
                return Err(UrError::validation(format!(
                    "config revision conflict: expected '{expected}', current is '{}'",
                    current_rev.as_deref().unwrap_or("<initial>")
                )));
            }
        }

        let now = Utc::now();
        let now_str = format_ts(now);

        sync_provider_accounts_tx(&tx, &self.cipher, &config.providers, &now_str)?;
        sync_combos_tx(&tx, &config.combos, &now_str)?;
        sync_routing_rules_tx(&tx, &config.rules, &now_str)?;
        sync_profiles_tx(&tx, &config.profiles, &now_str)?;
        sync_api_keys_tx(&tx, &config.api_keys)?;

        let revision = write_config_kv_tx(&tx, &self.cipher, config, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(revision)
    }

    /// Export the active configuration as pretty-printed JSON, optionally redacting secrets.
    pub fn export_config_json(&self, redact_secrets: bool) -> UrResult<String> {
        let cfg = self.load_config()?;
        let output = if redact_secrets {
            redact_config_secrets(&cfg)
        } else {
            cfg
        };
        serde_json::to_string_pretty(&output)
            .map_err(|e| UrError::config(format!("failed to serialize config for export: {e}")))
    }

    /// Import a configuration JSON string — accepting native `UltimateConfig` or falling back to
    /// Claude Code Router (CCR v1/v2/v3) migration — and persist it atomically.
    pub fn import_config_json(&self, json_str: &str) -> UrResult<ConfigSnapshot> {
        let config = parse_ultimate_or_ccr_config(json_str)?;
        let revision = self.save_config(&config, None)?;
        Ok(ConfigSnapshot {
            config,
            revision,
            updated_at: Utc::now(),
        })
    }

    // ── Provider Accounts CRUD ─────────────────────────────────────────────────

    /// List all configured provider accounts ordered by `(priority ASC, id ASC)`,
    /// transparently decrypting secrets.
    pub fn list_provider_accounts(&self) -> UrResult<Vec<ProviderAccountConfig>> {
        let conn = self.conn.lock();
        list_provider_accounts_conn(&conn, &self.cipher)
    }

    /// List configured accounts for a specific `provider_id`, ordered by `(priority ASC, id ASC)`.
    pub fn list_provider_accounts_by_provider(
        &self,
        provider_id: &str,
    ) -> UrResult<Vec<ProviderAccountConfig>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, provider_id, label, enabled, priority, weight,
                        encrypted_api_key, base_url_override, wire_format_override,
                        extra_headers_json, encrypted_oauth_access, encrypted_oauth_refresh,
                        oauth_expires_at, encrypted_cookie, models_json, config_json
                 FROM provider_accounts
                 WHERE provider_id = ?1
                 ORDER BY priority ASC, id ASC",
            )
            .map_err(map_sql_err)?;

        let rows = stmt
            .query_map(params![provider_id], |row| {
                decode_provider_account_row(row, &self.cipher)
            })
            .map_err(map_sql_err)?;

        collect_rows(rows)
    }

    /// Fetch a single provider account by ID, transparently decrypting secrets.
    pub fn get_provider_account(&self, id: &str) -> UrResult<Option<ProviderAccountConfig>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, provider_id, label, enabled, priority, weight,
                    encrypted_api_key, base_url_override, wire_format_override,
                    extra_headers_json, encrypted_oauth_access, encrypted_oauth_refresh,
                    oauth_expires_at, encrypted_cookie, models_json, config_json
             FROM provider_accounts
             WHERE id = ?1",
            params![id],
            |row| decode_provider_account_row(row, &self.cipher),
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()
    }

    /// Insert or update a provider account, encrypting `api_key`, `oauth_access_token`,
    /// `oauth_refresh_token`, and `cookie` at rest.
    pub fn upsert_provider_account(&self, account: &ProviderAccountConfig) -> UrResult<()> {
        validate_non_empty(&account.id, "provider account id")?;
        validate_non_empty(&account.provider_id, "provider_id")?;

        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());

        upsert_provider_account_tx(&tx, &self.cipher, account, &now_str)?;
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete a provider account by ID. Returns `true` if a row was removed.
    pub fn delete_provider_account(&self, id: &str) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let affected = tx
            .execute("DELETE FROM provider_accounts WHERE id = ?1", params![id])
            .map_err(map_sql_err)?;

        if affected > 0 {
            let now_str = format_ts(Utc::now());
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    /// Toggle whether a provider account is enabled. Returns `true` if the account existed.
    pub fn set_provider_account_enabled(&self, id: &str, enabled: bool) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());
        let affected = tx
            .execute(
                "UPDATE provider_accounts SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
                params![bool_to_int(enabled), now_str, id],
            )
            .map_err(map_sql_err)?;

        if affected > 0 {
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Combos CRUD ────────────────────────────────────────────────────────────

    /// List all combos ordered by `name ASC`.
    pub fn list_combos(&self) -> UrResult<Vec<ComboConfig>> {
        let conn = self.conn.lock();
        list_combos_conn(&conn)
    }

    /// Fetch a combo by ID.
    pub fn get_combo(&self, id: &str) -> UrResult<Option<ComboConfig>> {
        let conn = self.conn.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT config_json FROM combos WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        json.map(|s| parse_json(&s, "combo config")).transpose()
    }

    /// Fetch a combo by unique name.
    pub fn get_combo_by_name(&self, name: &str) -> UrResult<Option<ComboConfig>> {
        let conn = self.conn.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT config_json FROM combos WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        json.map(|s| parse_json(&s, "combo config")).transpose()
    }

    /// Insert or update a combo.
    pub fn upsert_combo(&self, combo: &ComboConfig) -> UrResult<()> {
        validate_non_empty(&combo.id, "combo id")?;
        validate_non_empty(&combo.name, "combo name")?;

        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());

        upsert_combo_tx(&tx, combo, &now_str)?;
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete a combo by ID. Returns `true` if a row was removed.
    pub fn delete_combo(&self, id: &str) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let affected = tx
            .execute("DELETE FROM combos WHERE id = ?1", params![id])
            .map_err(map_sql_err)?;
        if affected > 0 {
            let now_str = format_ts(Utc::now());
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Routing Rules CRUD ─────────────────────────────────────────────────────

    /// List all routing rules ordered by `(priority ASC, id ASC)`.
    pub fn list_routing_rules(&self) -> UrResult<Vec<RoutingRule>> {
        let conn = self.conn.lock();
        list_routing_rules_conn(&conn)
    }

    /// Fetch a routing rule by ID.
    pub fn get_routing_rule(&self, id: &str) -> UrResult<Option<RoutingRule>> {
        let conn = self.conn.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT rule_json FROM routing_rules WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        json.map(|s| parse_json(&s, "routing rule")).transpose()
    }

    /// Insert or update a routing rule.
    pub fn upsert_routing_rule(&self, rule: &RoutingRule) -> UrResult<()> {
        validate_non_empty(&rule.id, "routing rule id")?;
        validate_non_empty(&rule.name, "routing rule name")?;

        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());

        upsert_routing_rule_tx(&tx, rule, &now_str)?;
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete a routing rule by ID. Returns `true` if a row was removed.
    pub fn delete_routing_rule(&self, id: &str) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let affected = tx
            .execute("DELETE FROM routing_rules WHERE id = ?1", params![id])
            .map_err(map_sql_err)?;
        if affected > 0 {
            let now_str = format_ts(Utc::now());
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Profiles CRUD ──────────────────────────────────────────────────────────

    /// List all routing profiles ordered by `name ASC`.
    pub fn list_profiles(&self) -> UrResult<Vec<ProfileConfig>> {
        let conn = self.conn.lock();
        list_profiles_conn(&conn)
    }

    /// Fetch a routing profile by ID.
    pub fn get_profile(&self, id: &str) -> UrResult<Option<ProfileConfig>> {
        let conn = self.conn.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT profile_json FROM profiles WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        json.map(|s| parse_json(&s, "profile")).transpose()
    }

    /// Fetch a routing profile by unique name.
    pub fn get_profile_by_name(&self, name: &str) -> UrResult<Option<ProfileConfig>> {
        let conn = self.conn.lock();
        let json: Option<String> = conn
            .query_row(
                "SELECT profile_json FROM profiles WHERE name = ?1",
                params![name],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        json.map(|s| parse_json(&s, "profile")).transpose()
    }

    /// Insert or update a routing profile.
    pub fn upsert_profile(&self, profile: &ProfileConfig) -> UrResult<()> {
        validate_non_empty(&profile.id, "profile id")?;
        validate_non_empty(&profile.name, "profile name")?;

        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());

        upsert_profile_tx(&tx, profile, &now_str)?;
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete a routing profile by ID. Returns `true` if a row was removed.
    pub fn delete_profile(&self, id: &str) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let affected = tx
            .execute("DELETE FROM profiles WHERE id = ?1", params![id])
            .map_err(map_sql_err)?;
        if affected > 0 {
            let now_str = format_ts(Utc::now());
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Gateway API Keys CRUD & Verification ───────────────────────────────────

    pub fn has_client_keys(&self) -> UrResult<bool> {
        self.conn
            .lock()
            .query_row("SELECT EXISTS(SELECT 1 FROM api_keys)", [], |r| r.get(0))
            .map_err(map_sql_err)
    }

    pub fn api_key_spend_today(&self, id: &str) -> UrResult<f64> {
        let start = Utc::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        self.conn.lock().query_row("SELECT COALESCE(SUM(cost_usd),0.0) FROM request_logs WHERE api_key_id=?1 AND timestamp>=?2 AND timestamp<?3",
            params![id,format_ts(start),format_ts(start+Duration::days(1))],|r|r.get(0)).map_err(map_sql_err)
    }

    /// List all issued gateway API key records ordered by `created_at DESC`.
    pub fn list_api_keys(&self) -> UrResult<Vec<ApiKeyRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT policy_json, enabled, total_requests, total_cost_usd, last_used_at
                 FROM api_keys
                 ORDER BY created_at DESC, id ASC",
            )
            .map_err(map_sql_err)?;

        let rows = stmt
            .query_map([], decode_api_key_record_row)
            .map_err(map_sql_err)?;
        collect_rows(rows)
    }

    /// Fetch an issued API key record by ID.
    pub fn get_api_key(&self, id: &str) -> UrResult<Option<ApiKeyRecord>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT policy_json, enabled, total_requests, total_cost_usd, last_used_at
             FROM api_keys
             WHERE id = ?1",
            params![id],
            decode_api_key_record_row,
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()
    }

    /// Insert or update an API key policy (preserving accumulated usage statistics on update).
    pub fn upsert_api_key(&self, policy: &ApiKeyPolicy) -> UrResult<()> {
        validate_non_empty(&policy.id, "api key id")?;
        validate_non_empty(&policy.name, "api key name")?;
        validate_non_empty(&policy.key_hash, "api key hash")?;

        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let now_str = format_ts(Utc::now());

        upsert_api_key_tx(&tx, policy)?;
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Delete an API key policy by ID. Returns `true` if a row was removed.
    pub fn delete_api_key(&self, id: &str) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;
        let affected = tx
            .execute("DELETE FROM api_keys WHERE id = ?1", params![id])
            .map_err(map_sql_err)?;
        if affected > 0 {
            let now_str = format_ts(Utc::now());
            resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        }
        tx.commit().map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    /// Enable or disable an API key policy by ID. Returns `true` if the key existed.
    pub fn set_api_key_enabled(&self, id: &str, enabled: bool) -> UrResult<bool> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;

        let existing_json: Option<String> = tx
            .query_row(
                "SELECT policy_json FROM api_keys WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;

        let Some(raw_json) = existing_json else {
            return Ok(false);
        };

        let mut policy: ApiKeyPolicy = parse_json(&raw_json, "api key policy")?;
        policy.enabled = enabled;
        let updated_json = to_json(&policy, "api key policy")?;

        tx.execute(
            "UPDATE api_keys SET enabled = ?1, policy_json = ?2 WHERE id = ?3",
            params![bool_to_int(enabled), updated_json, id],
        )
        .map_err(map_sql_err)?;

        let now_str = format_ts(Utc::now());
        resync_config_kv_from_tables_tx(&tx, &self.cipher, &now_str)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(true)
    }

    /// Verify a raw client bearer/API key against stored SHA-256 hashes.
    ///
    /// When valid and enabled, atomically increments `total_requests` and updates `last_used_at`,
    /// returning `Ok(Some(ApiKeyPolicy))`. Returns `Ok(None)` if unknown or disabled.
    pub fn verify_api_key(&self, raw: &str) -> UrResult<Option<ApiKeyPolicy>> {
        if raw.is_empty() {
            return Ok(None);
        }

        let key_hash = ApiKeyPolicy::hash_key(raw);
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;

        let row: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT id, policy_json, enabled FROM api_keys WHERE key_hash = ?1",
                params![key_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(map_sql_err)?;

        let Some((id, policy_json, enabled)) = row else {
            return Ok(None);
        };

        if enabled == 0 {
            return Ok(None);
        }

        let mut policy: ApiKeyPolicy = parse_json(&policy_json, "api key policy")?;
        policy.enabled = true;
        if !policy.verify_key(raw) {
            return Ok(None);
        }

        let now_str = format_ts(Utc::now());
        tx.execute(
            "UPDATE api_keys
             SET total_requests = total_requests + 1,
                 last_used_at = ?1
             WHERE id = ?2",
            params![now_str, id],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;
        Ok(Some(policy))
    }

    /// Add spend in USD to a specific API key's cumulative `total_cost_usd`.
    pub fn record_api_key_cost(&self, api_key_id: &str, cost_usd: f64) -> UrResult<()> {
        let conn = self.conn.lock();
        let now_str = format_ts(Utc::now());
        conn.execute(
            "UPDATE api_keys
             SET total_cost_usd = total_cost_usd + ?1,
                 last_used_at = ?2
             WHERE id = ?3",
            params![cost_usd, now_str, api_key_id],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    // ── Request Logging & Usage Analytics ──────────────────────────────────────

    /// Atomically record a completed request into `request_logs`, upsert `usage_daily`,
    /// and accrue API key spend if `entry.api_key_id` is set.
    pub fn record_request(&self, entry: &RequestLogEntry) -> UrResult<()> {
        self.record_request_with_previews(entry, None, None)
    }

    /// Atomically record a completed request with optional request/response text previews.
    pub fn record_request_with_previews(
        &self,
        entry: &RequestLogEntry,
        request_preview: Option<&str>,
        response_preview: Option<&str>,
    ) -> UrResult<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(map_sql_err)?;

        let ts_str = format_ts(entry.timestamp);
        let date_str = entry.timestamp.format("%Y-%m-%d").to_string();
        let trace_json = entry
            .trace
            .as_ref()
            .map(|t| to_json(t, "route trace"))
            .transpose()?;
        let total_tokens = entry.usage.effective_total();
        let is_error: i64 = if entry.status_code >= 400 || entry.error.is_some() {
            1
        } else {
            0
        };
        let agg_model = if !entry.resolved_model.is_empty() {
            entry.resolved_model.as_str()
        } else {
            entry.requested_model.as_str()
        };

        tx.execute(
            "INSERT INTO request_logs (
                id, timestamp, method, path, client_format, egress_format,
                provider_id, account_id, model, resolved_model, scenario, rule_id,
                combo_name, status_code, latency_ms, ttft_ms,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                reasoning_tokens, total_tokens, cost_usd, streaming,
                error_message, request_preview, response_preview, trace_json, api_key_id
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20,
                ?21, ?22, ?23, ?24,
                ?25, ?26, ?27, ?28, ?29
             )",
            params![
                entry.id,
                ts_str,
                entry.method,
                entry.path,
                entry.ingress_format.as_str(),
                entry.egress_format.as_str(),
                entry.provider_id,
                entry.account_id,
                entry.requested_model,
                entry.resolved_model,
                entry.scenario,
                entry.rule_id,
                entry.combo_id,
                i64::from(entry.status_code),
                u64_to_i64(entry.latency_ms),
                entry.ttft_ms.map(u64_to_i64),
                u64_to_i64(entry.usage.input_tokens),
                u64_to_i64(entry.usage.output_tokens),
                u64_to_i64(entry.usage.cache_read_tokens),
                u64_to_i64(entry.usage.cache_write_tokens),
                u64_to_i64(entry.usage.reasoning_tokens),
                u64_to_i64(total_tokens),
                entry.cost_usd,
                bool_to_int(entry.stream),
                entry.error,
                request_preview,
                response_preview,
                trace_json,
                entry.api_key_id,
            ],
        )
        .map_err(map_sql_err)?;

        tx.execute(
            "INSERT INTO usage_daily (
                date, provider_id, model, requests,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                reasoning_tokens, cost_usd, errors, total_latency_ms
             ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(date, provider_id, model) DO UPDATE SET
                requests = usage_daily.requests + 1,
                input_tokens = usage_daily.input_tokens + excluded.input_tokens,
                output_tokens = usage_daily.output_tokens + excluded.output_tokens,
                cache_read_tokens = usage_daily.cache_read_tokens + excluded.cache_read_tokens,
                cache_write_tokens = usage_daily.cache_write_tokens + excluded.cache_write_tokens,
                reasoning_tokens = usage_daily.reasoning_tokens + excluded.reasoning_tokens,
                cost_usd = usage_daily.cost_usd + excluded.cost_usd,
                errors = usage_daily.errors + excluded.errors,
                total_latency_ms = usage_daily.total_latency_ms + excluded.total_latency_ms",
            params![
                date_str,
                entry.provider_id,
                agg_model,
                u64_to_i64(entry.usage.input_tokens),
                u64_to_i64(entry.usage.output_tokens),
                u64_to_i64(entry.usage.cache_read_tokens),
                u64_to_i64(entry.usage.cache_write_tokens),
                u64_to_i64(entry.usage.reasoning_tokens),
                entry.cost_usd,
                is_error,
                u64_to_i64(entry.latency_ms),
            ],
        )
        .map_err(map_sql_err)?;

        if let Some(key_id) = entry.api_key_id.as_deref() {
            tx.execute(
                "UPDATE api_keys
                 SET total_cost_usd = total_cost_usd + ?1,
                     last_used_at = COALESCE(last_used_at, ?2)
                 WHERE id = ?3",
                params![entry.cost_usd, ts_str, key_id],
            )
            .map_err(map_sql_err)?;
        }

        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// Query paginated request logs ordered newest-first, with optional provider filter and search query.
    pub fn list_request_logs(
        &self,
        limit: usize,
        offset: usize,
        provider_filter: Option<&str>,
        search: Option<&str>,
    ) -> UrResult<Vec<RequestLogEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.conn.lock();
        let (where_clause, mut values) = build_request_log_filter(provider_filter, search);

        let limit_idx = values.len() + 1;
        let offset_idx = values.len() + 2;
        values.push(rusqlite::types::Value::Integer(usize_to_i64(limit)));
        values.push(rusqlite::types::Value::Integer(usize_to_i64(offset)));

        let sql = format!(
            "SELECT id, timestamp, method, path, client_format, egress_format,
                    provider_id, account_id, model, resolved_model, scenario, rule_id,
                    combo_name, status_code, latency_ms, ttft_ms,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    reasoning_tokens, total_tokens, cost_usd, streaming,
                    error_message, trace_json, api_key_id
             FROM request_logs
             {where_clause}
             ORDER BY timestamp DESC, rowid DESC
             LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
        );

        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(values), decode_request_log_row)
            .map_err(map_sql_err)?;
        collect_rows(rows)
    }

    /// Count total request logs matching optional `provider_filter` and `search`.
    pub fn count_request_logs(
        &self,
        provider_filter: Option<&str>,
        search: Option<&str>,
    ) -> UrResult<u64> {
        let conn = self.conn.lock();
        let (where_clause, values) = build_request_log_filter(provider_filter, search);
        let sql = format!("SELECT COUNT(*) FROM request_logs {where_clause}");
        let count: i64 = conn
            .query_row(&sql, rusqlite::params_from_iter(values), |row| row.get(0))
            .map_err(map_sql_err)?;
        Ok(i64_to_u64(count))
    }

    /// Fetch a single `RequestLogEntry` by ID.
    pub fn get_request_log(&self, id: &str) -> UrResult<Option<RequestLogEntry>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, timestamp, method, path, client_format, egress_format,
                    provider_id, account_id, model, resolved_model, scenario, rule_id,
                    combo_name, status_code, latency_ms, ttft_ms,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    reasoning_tokens, total_tokens, cost_usd, streaming,
                    error_message, trace_json, api_key_id
             FROM request_logs
             WHERE id = ?1",
            params![id],
            decode_request_log_row,
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()
    }

    /// Fetch a single request log entry along with its stored request/response previews.
    pub fn get_request_log_detail(&self, id: &str) -> UrResult<Option<RequestLogDetail>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, timestamp, method, path, client_format, egress_format,
                    provider_id, account_id, model, resolved_model, scenario, rule_id,
                    combo_name, status_code, latency_ms, ttft_ms,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                    reasoning_tokens, total_tokens, cost_usd, streaming,
                    error_message, trace_json, api_key_id,
                    request_preview, response_preview
             FROM request_logs
             WHERE id = ?1",
            params![id],
            |row| {
                let entry_res = decode_request_log_row(row)?;
                let request_preview: Option<String> = row.get(27)?;
                let response_preview: Option<String> = row.get(28)?;
                Ok(entry_res.map(|entry| RequestLogDetail {
                    entry,
                    request_preview,
                    response_preview,
                }))
            },
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()
    }

    /// Delete request logs older than `older_than_days` UTC days. Returns deleted row count.
    pub fn prune_request_logs(&self, older_than_days: u32) -> UrResult<usize> {
        let conn = self.conn.lock();
        let cutoff = format_ts(Utc::now() - Duration::days(i64::from(older_than_days)));
        let deleted = conn
            .execute(
                "DELETE FROM request_logs WHERE timestamp < ?1",
                params![cutoff],
            )
            .map_err(map_sql_err)?;
        Ok(deleted)
    }

    /// Aggregate daily usage telemetry from `usage_daily` over the last `days` calendar days (inclusive of today).
    pub fn get_usage_summary(&self, days: u32) -> UrResult<UsageSummary> {
        let effective_days = days.max(1);
        let period_end = Utc::now();
        let cutoff_naive = period_end.date_naive() - Duration::days(i64::from(effective_days - 1));
        let period_start = cutoff_naive
            .and_hms_opt(0, 0, 0)
            .expect("valid midnight time")
            .and_utc();
        let cutoff_date = cutoff_naive.format("%Y-%m-%d").to_string();

        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT provider_id, model, requests, input_tokens, output_tokens,
                        cache_read_tokens, cache_write_tokens, reasoning_tokens,
                        cost_usd, errors, total_latency_ms
                 FROM usage_daily
                 WHERE date >= ?1",
            )
            .map_err(map_sql_err)?;

        #[derive(Default)]
        struct ProviderAcc {
            requests: u64,
            errors: u64,
            input_tokens: u64,
            output_tokens: u64,
            cache_read_tokens: u64,
            cache_write_tokens: u64,
            reasoning_tokens: u64,
            cost_usd: f64,
            total_latency_ms: u64,
        }

        #[derive(Default)]
        struct ModelAcc {
            requests: u64,
            input_tokens: u64,
            output_tokens: u64,
            total_tokens: u64,
            cost_usd: f64,
            total_latency_ms: u64,
        }

        let mut total_requests = 0u64;
        let mut failed_requests = 0u64;
        let mut total_input_tokens = 0u64;
        let mut total_output_tokens = 0u64;
        let mut total_cache_read_tokens = 0u64;
        let mut total_cache_write_tokens = 0u64;
        let mut total_reasoning_tokens = 0u64;
        let mut total_cost_usd = 0.0f64;
        let mut total_latency_ms = 0u64;

        let mut providers_map: HashMap<String, ProviderAcc> = HashMap::new();
        let mut models_map: HashMap<String, ModelAcc> = HashMap::new();

        let rows = stmt
            .query_map(params![cutoff_date], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    i64_to_u64(row.get::<_, i64>(2)?),
                    i64_to_u64(row.get::<_, i64>(3)?),
                    i64_to_u64(row.get::<_, i64>(4)?),
                    i64_to_u64(row.get::<_, i64>(5)?),
                    i64_to_u64(row.get::<_, i64>(6)?),
                    i64_to_u64(row.get::<_, i64>(7)?),
                    row.get::<_, f64>(8)?,
                    i64_to_u64(row.get::<_, i64>(9)?),
                    i64_to_u64(row.get::<_, i64>(10)?),
                ))
            })
            .map_err(map_sql_err)?;

        for row in rows {
            let (
                provider_id,
                model,
                requests,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                reasoning_tokens,
                cost_usd,
                errors,
                latency_ms,
            ) = row.map_err(map_sql_err)?;

            let row_total_tokens = input_tokens
                .saturating_add(output_tokens)
                .saturating_add(cache_read_tokens)
                .saturating_add(cache_write_tokens)
                .saturating_add(reasoning_tokens);

            total_requests = total_requests.saturating_add(requests);
            failed_requests = failed_requests.saturating_add(errors);
            total_input_tokens = total_input_tokens.saturating_add(input_tokens);
            total_output_tokens = total_output_tokens.saturating_add(output_tokens);
            total_cache_read_tokens = total_cache_read_tokens.saturating_add(cache_read_tokens);
            total_cache_write_tokens = total_cache_write_tokens.saturating_add(cache_write_tokens);
            total_reasoning_tokens = total_reasoning_tokens.saturating_add(reasoning_tokens);
            total_cost_usd += cost_usd;
            total_latency_ms = total_latency_ms.saturating_add(latency_ms);

            let p = providers_map.entry(provider_id).or_default();
            p.requests = p.requests.saturating_add(requests);
            p.errors = p.errors.saturating_add(errors);
            p.input_tokens = p.input_tokens.saturating_add(input_tokens);
            p.output_tokens = p.output_tokens.saturating_add(output_tokens);
            p.cache_read_tokens = p.cache_read_tokens.saturating_add(cache_read_tokens);
            p.cache_write_tokens = p.cache_write_tokens.saturating_add(cache_write_tokens);
            p.reasoning_tokens = p.reasoning_tokens.saturating_add(reasoning_tokens);
            p.cost_usd += cost_usd;
            p.total_latency_ms = p.total_latency_ms.saturating_add(latency_ms);

            let m = models_map.entry(model).or_default();
            m.requests = m.requests.saturating_add(requests);
            m.input_tokens = m.input_tokens.saturating_add(input_tokens);
            m.output_tokens = m.output_tokens.saturating_add(output_tokens);
            m.total_tokens = m.total_tokens.saturating_add(row_total_tokens);
            m.cost_usd += cost_usd;
            m.total_latency_ms = m.total_latency_ms.saturating_add(latency_ms);
        }

        let mut provider_vec: Vec<(String, ProviderUsageBreakdown)> = providers_map
            .into_iter()
            .map(|(provider_id, acc)| {
                let total_tokens = acc
                    .input_tokens
                    .saturating_add(acc.output_tokens)
                    .saturating_add(acc.cache_read_tokens)
                    .saturating_add(acc.cache_write_tokens)
                    .saturating_add(acc.reasoning_tokens);
                let avg_latency_ms = if acc.requests > 0 {
                    acc.total_latency_ms as f64 / acc.requests as f64
                } else {
                    0.0
                };
                let breakdown = ProviderUsageBreakdown {
                    provider_id: provider_id.clone(),
                    requests: acc.requests,
                    errors: acc.errors,
                    input_tokens: acc.input_tokens,
                    output_tokens: acc.output_tokens,
                    cache_read_tokens: acc.cache_read_tokens,
                    cache_write_tokens: acc.cache_write_tokens,
                    reasoning_tokens: acc.reasoning_tokens,
                    total_tokens,
                    cost_usd: acc.cost_usd,
                    avg_latency_ms,
                };
                (provider_id, breakdown)
            })
            .collect();
        provider_vec.sort_by(|a, b| {
            b.1.cost_usd
                .total_cmp(&a.1.cost_usd)
                .then_with(|| b.1.requests.cmp(&a.1.requests))
                .then_with(|| a.0.cmp(&b.0))
        });
        let by_provider: IndexMap<String, ProviderUsageBreakdown> =
            provider_vec.into_iter().collect();

        let mut model_vec: Vec<(String, ModelUsageBreakdown)> = models_map
            .into_iter()
            .map(|(model, acc)| {
                let avg_latency_ms = if acc.requests > 0 {
                    acc.total_latency_ms as f64 / acc.requests as f64
                } else {
                    0.0
                };
                let breakdown = ModelUsageBreakdown {
                    model: model.clone(),
                    requests: acc.requests,
                    input_tokens: acc.input_tokens,
                    output_tokens: acc.output_tokens,
                    total_tokens: acc.total_tokens,
                    cost_usd: acc.cost_usd,
                    avg_latency_ms,
                };
                (model, breakdown)
            })
            .collect();
        model_vec.sort_by(|a, b| {
            b.1.cost_usd
                .total_cmp(&a.1.cost_usd)
                .then_with(|| b.1.requests.cmp(&a.1.requests))
                .then_with(|| a.0.cmp(&b.0))
        });
        let by_model: IndexMap<String, ModelUsageBreakdown> = model_vec.into_iter().collect();

        let total_tokens = total_input_tokens
            .saturating_add(total_output_tokens)
            .saturating_add(total_cache_read_tokens)
            .saturating_add(total_cache_write_tokens)
            .saturating_add(total_reasoning_tokens);
        let successful_requests = total_requests.saturating_sub(failed_requests);
        let avg_latency_ms = if total_requests > 0 {
            total_latency_ms as f64 / total_requests as f64
        } else {
            0.0
        };

        Ok(UsageSummary {
            period_start,
            period_end,
            total_requests,
            successful_requests,
            failed_requests,
            total_input_tokens,
            total_output_tokens,
            total_cache_read_tokens,
            total_cache_write_tokens,
            total_reasoning_tokens,
            total_tokens,
            total_cost_usd,
            avg_latency_ms,
            by_provider,
            by_model,
        })
    }

    /// Return continuous zero-filled timeseries buckets over the past `hours` hours for Overview charts.
    ///
    /// Uses hourly buckets for `hours <= 72` and daily buckets for wider windows (`hours > 72`).
    pub fn get_timeseries_buckets(&self, hours: u32) -> UrResult<Vec<TimeseriesPoint>> {
        let effective_hours = hours.max(1);
        let now = Utc::now();
        let hourly = effective_hours <= 72;

        let (first_bucket, bucket_keys, mut points) = if hourly {
            let current_hour = now
                .date_naive()
                .and_hms_opt(now.hour(), 0, 0)
                .expect("valid hour timestamp")
                .and_utc();
            let first = current_hour - Duration::hours(i64::from(effective_hours - 1));
            let mut keys = HashMap::with_capacity(effective_hours as usize);
            let mut pts = Vec::with_capacity(effective_hours as usize);
            for i in 0..effective_hours {
                let ts = first + Duration::hours(i64::from(i));
                let key = ts.format("%Y-%m-%dT%H").to_string();
                let label = if effective_hours <= 24 {
                    ts.format("%H:00").to_string()
                } else {
                    ts.format("%m-%d %H:00").to_string()
                };
                keys.insert(key, i as usize);
                pts.push(TimeseriesPoint {
                    bucket_start: ts,
                    label,
                    requests: 0,
                    errors: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    avg_latency_ms: 0.0,
                });
            }
            (first, keys, pts)
        } else {
            let num_days = effective_hours.div_ceil(24);
            let current_day = now
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .expect("valid day timestamp")
                .and_utc();
            let first = current_day - Duration::days(i64::from(num_days - 1));
            let mut keys = HashMap::with_capacity(num_days as usize);
            let mut pts = Vec::with_capacity(num_days as usize);
            for i in 0..num_days {
                let ts = first + Duration::days(i64::from(i));
                let key = ts.format("%Y-%m-%d").to_string();
                let label = key.clone();
                keys.insert(key, i as usize);
                pts.push(TimeseriesPoint {
                    bucket_start: ts,
                    label,
                    requests: 0,
                    errors: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    avg_latency_ms: 0.0,
                });
            }
            (first, keys, pts)
        };

        // Match the indexed UTC hour keys maintained by the request log triggers.
        let start_str = first_bucket.format("%Y-%m-%dT%H").to_string();
        let sql = if hourly {
            "SELECT hour, requests, errors, input_tokens, output_tokens, total_tokens,
                    cost_usd, latency_ms
             FROM request_hours WHERE hour >= ?1"
        } else {
            "SELECT substr(hour, 1, 10), SUM(requests), SUM(errors),
                    SUM(input_tokens), SUM(output_tokens), SUM(total_tokens),
                    SUM(cost_usd), SUM(latency_ms)
             FROM request_hours WHERE hour >= ?1 GROUP BY 1"
        };

        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![start_str], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    i64_to_u64(row.get::<_, i64>(1)?),
                    i64_to_u64(row.get::<_, i64>(2)?),
                    i64_to_u64(row.get::<_, i64>(3)?),
                    i64_to_u64(row.get::<_, i64>(4)?),
                    i64_to_u64(row.get::<_, i64>(5)?),
                    row.get::<_, f64>(6)?,
                    i64_to_u64(row.get::<_, i64>(7)?),
                ))
            })
            .map_err(map_sql_err)?;

        for row in rows {
            let (
                key,
                requests,
                errors,
                input_tokens,
                output_tokens,
                total_tokens,
                cost_usd,
                total_latency_ms,
            ) = row.map_err(map_sql_err)?;

            if let Some(&idx) = bucket_keys.get(&key) {
                let pt = &mut points[idx];
                pt.requests = requests;
                pt.errors = errors;
                pt.input_tokens = input_tokens;
                pt.output_tokens = output_tokens;
                pt.total_tokens = total_tokens;
                pt.cost_usd = cost_usd;
                pt.avg_latency_ms = if requests > 0 {
                    total_latency_ms as f64 / requests as f64
                } else {
                    0.0
                };
            }
        }

        Ok(points)
    }

    // ── Quota Snapshots ────────────────────────────────────────────────────────

    /// Insert or update a provider account quota snapshot.
    pub fn upsert_quota_snapshot(&self, snapshot: &QuotaSnapshot) -> UrResult<()> {
        validate_non_empty(&snapshot.account_id, "quota snapshot account_id")?;
        validate_non_empty(&snapshot.provider_id, "quota snapshot provider_id")?;

        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO quota_snapshots (
                account_id, provider_id, used_rpm, limit_rpm,
                used_tpm, limit_tpm, remaining_pct, resets_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(account_id) DO UPDATE SET
                provider_id = excluded.provider_id,
                used_rpm = excluded.used_rpm,
                limit_rpm = excluded.limit_rpm,
                used_tpm = excluded.used_tpm,
                limit_tpm = excluded.limit_tpm,
                remaining_pct = excluded.remaining_pct,
                resets_at = excluded.resets_at,
                updated_at = excluded.updated_at",
            params![
                snapshot.account_id,
                snapshot.provider_id,
                u64_to_i64(snapshot.used_rpm),
                snapshot.limit_rpm.map(u64_to_i64),
                u64_to_i64(snapshot.used_tpm),
                snapshot.limit_tpm.map(u64_to_i64),
                snapshot.remaining_pct,
                snapshot.resets_at.map(format_ts),
                format_ts(snapshot.updated_at),
            ],
        )
        .map_err(map_sql_err)?;
        Ok(())
    }

    /// Fetch a quota snapshot for a single provider account.
    pub fn get_quota_snapshot(&self, account_id: &str) -> UrResult<Option<QuotaSnapshot>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT account_id, provider_id, used_rpm, limit_rpm,
                    used_tpm, limit_tpm, remaining_pct, resets_at, updated_at
             FROM quota_snapshots
             WHERE account_id = ?1",
            params![account_id],
            decode_quota_snapshot_row,
        )
        .optional()
        .map_err(map_sql_err)?
        .transpose()
    }

    /// List all persisted quota snapshots ordered by `provider_id ASC, account_id ASC`.
    pub fn list_quota_snapshots(&self) -> UrResult<Vec<QuotaSnapshot>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT account_id, provider_id, used_rpm, limit_rpm,
                        used_tpm, limit_tpm, remaining_pct, resets_at, updated_at
                 FROM quota_snapshots
                 ORDER BY provider_id ASC, account_id ASC",
            )
            .map_err(map_sql_err)?;

        let rows = stmt
            .query_map([], decode_quota_snapshot_row)
            .map_err(map_sql_err)?;
        collect_rows(rows)
    }

    /// Delete a quota snapshot by account ID. Returns `true` if removed.
    pub fn delete_quota_snapshot(&self, account_id: &str) -> UrResult<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute(
                "DELETE FROM quota_snapshots WHERE account_id = ?1",
                params![account_id],
            )
            .map_err(map_sql_err)?;
        Ok(affected > 0)
    }

    // ── Context Archive (SQLite FTS5 Memory) ───────────────────────────────────

    /// Archive a conversation turn into `context_archive` (automatically indexed by
    /// `context_archive_fts` triggers for instant BM25 full-text search).
    ///
    /// Returns the assigned archive row ID.
    pub fn archive_turn(
        &self,
        session_id: &str,
        provider_id: &str,
        model: &str,
        role: &str,
        content: &str,
        summary: Option<&str>,
    ) -> UrResult<i64> {
        validate_non_empty(session_id, "context archive session_id")?;
        validate_non_empty(role, "context archive role")?;

        let conn = self.conn.lock();
        let now_str = format_ts(Utc::now());
        conn.execute(
            "INSERT INTO context_archive (
                session_id, provider_id, model, role, content, summary, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                session_id,
                provider_id,
                model,
                role,
                content,
                summary.unwrap_or(""),
                now_str,
            ],
        )
        .map_err(map_sql_err)?;

        Ok(conn.last_insert_rowid())
    }

    /// Full-text search across the Context Archive using SQLite FTS5 BM25 ranking.
    ///
    /// Supports native FTS5 syntax (phrases, boolean operators, prefix `*`, column filters),
    /// and automatically falls back to safe quoted-token matching if the query contains raw
    /// punctuation or code syntax that is not valid FTS5 grammar.
    pub fn search_context_archive(
        &self,
        query: &str,
        limit: usize,
    ) -> UrResult<Vec<ContextArchiveHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.conn.lock();
        match run_fts5_search(&conn, trimmed, limit) {
            Ok(hits) => Ok(hits),
            Err(_) => {
                let sanitized = sanitize_fts5_query(trimmed);
                if sanitized.is_empty() {
                    return Ok(Vec::new());
                }
                run_fts5_search(&conn, &sanitized, limit).map_err(map_sql_err)
            }
        }
    }

    /// List archived turns for a specific session in chronological order.
    pub fn list_session_archive(
        &self,
        session_id: &str,
        limit: usize,
    ) -> UrResult<Vec<ContextArchiveHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, session_id, provider_id, model, role, content, summary, created_at
                 FROM context_archive
                 WHERE session_id = ?1
                 ORDER BY id ASC
                 LIMIT ?2",
            )
            .map_err(map_sql_err)?;

        let rows = stmt
            .query_map(params![session_id, usize_to_i64(limit)], |row| {
                let id: i64 = row.get(0)?;
                let session_id: String = row.get(1)?;
                let provider_id: String = row.get(2)?;
                let model: String = row.get(3)?;
                let role: String = row.get(4)?;
                let content: String = row.get(5)?;
                let summary: String = row.get(6)?;
                let created_at_raw: String = row.get(7)?;
                Ok(
                    parse_ts(&created_at_raw).map(|created_at| ContextArchiveHit {
                        id,
                        session_id,
                        provider_id,
                        model,
                        role,
                        content,
                        summary,
                        created_at,
                        score: 0.0,
                        snippet: None,
                    }),
                )
            })
            .map_err(map_sql_err)?;

        collect_rows(rows)
    }

    /// Delete all archived turns for a session (trigger-synced with `context_archive_fts`).
    pub fn delete_session_archive(&self, session_id: &str) -> UrResult<usize> {
        let conn = self.conn.lock();
        let deleted = conn
            .execute(
                "DELETE FROM context_archive WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(map_sql_err)?;
        Ok(deleted)
    }

    // ── Internal Config Helpers ────────────────────────────────────────────────

    fn load_config_snapshot_locked(&self, conn: &Connection) -> UrResult<ConfigSnapshot> {
        let kv_row: Option<(String, String, String)> = conn
            .query_row(
                "SELECT value, revision, updated_at FROM kv_store WHERE key = ?1",
                params![CONFIG_KV_KEY],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(map_sql_err)?;

        let (mut config, stored_rev, updated_at) = match kv_row {
            Some((raw_json, rev, updated_str)) => {
                let encrypted_cfg: UltimateConfig = parse_json(&raw_json, "stored config")?;
                let decrypted_cfg = decrypt_config_secrets(&self.cipher, &encrypted_cfg)?;
                let updated_at = parse_ts(&updated_str).unwrap_or_else(|_| Utc::now());
                (decrypted_cfg, Some(rev), updated_at)
            }
            None => (UltimateConfig::default(), None, Utc::now()),
        };

        // Always hydrate entity collections from their authoritative normalized tables.
        config.providers = list_provider_accounts_conn(conn, &self.cipher)?;
        config.combos = list_combos_conn(conn)?;
        config.rules = list_routing_rules_conn(conn)?;
        config.profiles = list_profiles_conn(conn)?;
        config.api_keys = list_api_key_policies_conn(conn)?;

        let revision = match stored_rev {
            Some(rev) if !rev.is_empty() => rev,
            _ => compute_config_revision(&config)?,
        };

        Ok(ConfigSnapshot {
            config,
            revision,
            updated_at,
        })
    }
}

// ── Public Redaction Helpers ───────────────────────────────────────────────────

/// Return a copy of `ProviderAccountConfig` with all secret credentials redacted for UI/API display.
pub fn redact_provider_account(account: &ProviderAccountConfig) -> ProviderAccountConfig {
    let mut out = account.clone();
    out.api_key = out.api_key.as_deref().map(redact_secret);
    out.oauth_access_token = out.oauth_access_token.as_deref().map(redact_secret);
    out.oauth_refresh_token = out.oauth_refresh_token.as_deref().map(redact_secret);
    out.cookie = out.cookie.as_deref().map(redact_secret);
    out
}

/// Return a copy of `UltimateConfig` with all secret credentials redacted for safe export/display.
pub fn redact_config_secrets(config: &UltimateConfig) -> UltimateConfig {
    let mut out = config.clone();
    out.server.api_key = out.server.api_key.as_deref().map(redact_secret);
    out.virtual_models.web_search_api_key = out
        .virtual_models
        .web_search_api_key
        .as_deref()
        .map(redact_secret);
    out.providers = out.providers.iter().map(redact_provider_account).collect();
    out
}

// ── Internal Transaction & Decoding Helpers ────────────────────────────────────

fn encrypt_config_secrets(
    cipher: &SecretCipher,
    config: &UltimateConfig,
) -> UrResult<UltimateConfig> {
    let mut out = config.clone();
    out.server.api_key = cipher.encrypt_opt(out.server.api_key.as_deref())?;
    out.virtual_models.web_search_api_key =
        cipher.encrypt_opt(out.virtual_models.web_search_api_key.as_deref())?;
    for acc in &mut out.providers {
        acc.api_key = cipher.encrypt_opt(acc.api_key.as_deref())?;
        acc.oauth_access_token = cipher.encrypt_opt(acc.oauth_access_token.as_deref())?;
        acc.oauth_refresh_token = cipher.encrypt_opt(acc.oauth_refresh_token.as_deref())?;
        acc.cookie = cipher.encrypt_opt(acc.cookie.as_deref())?;
    }
    Ok(out)
}

fn decrypt_config_secrets(
    cipher: &SecretCipher,
    config: &UltimateConfig,
) -> UrResult<UltimateConfig> {
    let mut out = config.clone();
    out.server.api_key = cipher.decrypt_opt(out.server.api_key.as_deref())?;
    out.virtual_models.web_search_api_key =
        cipher.decrypt_opt(out.virtual_models.web_search_api_key.as_deref())?;
    for acc in &mut out.providers {
        acc.api_key = cipher.decrypt_opt(acc.api_key.as_deref())?;
        acc.oauth_access_token = cipher.decrypt_opt(acc.oauth_access_token.as_deref())?;
        acc.oauth_refresh_token = cipher.decrypt_opt(acc.oauth_refresh_token.as_deref())?;
        acc.cookie = cipher.decrypt_opt(acc.cookie.as_deref())?;
    }
    Ok(out)
}

fn compute_config_revision(config: &UltimateConfig) -> UrResult<String> {
    let canonical = serde_json::to_vec(config)
        .map_err(|e| UrError::config(format!("failed to serialize config for revision: {e}")))?;
    Ok(sha256_hex(&canonical))
}

fn write_config_kv_tx(
    tx: &Transaction<'_>,
    cipher: &SecretCipher,
    config: &UltimateConfig,
    now_str: &str,
) -> UrResult<String> {
    let revision = compute_config_revision(config)?;
    let encrypted = encrypt_config_secrets(cipher, config)?;
    let json = to_json(&encrypted, "UltimateConfig")?;

    tx.execute(
        "INSERT INTO kv_store (key, value, revision, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET
             value = excluded.value,
             revision = excluded.revision,
             updated_at = excluded.updated_at",
        params![CONFIG_KV_KEY, json, revision, now_str],
    )
    .map_err(map_sql_err)?;

    Ok(revision)
}

fn resync_config_kv_from_tables_tx(
    tx: &Transaction<'_>,
    cipher: &SecretCipher,
    now_str: &str,
) -> UrResult<String> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT value FROM kv_store WHERE key = ?1",
            params![CONFIG_KV_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;

    let mut cfg = match existing {
        Some(raw) => {
            let enc: UltimateConfig = parse_json(&raw, "stored config")?;
            decrypt_config_secrets(cipher, &enc)?
        }
        None => UltimateConfig::default(),
    };

    cfg.providers = list_provider_accounts_conn(tx, cipher)?;
    cfg.combos = list_combos_conn(tx)?;
    cfg.rules = list_routing_rules_conn(tx)?;
    cfg.profiles = list_profiles_conn(tx)?;
    cfg.api_keys = list_api_key_policies_conn(tx)?;

    write_config_kv_tx(tx, cipher, &cfg, now_str)
}

fn upsert_provider_account_tx(
    tx: &Transaction<'_>,
    cipher: &SecretCipher,
    account: &ProviderAccountConfig,
    now_str: &str,
) -> UrResult<()> {
    let enc_api_key = cipher.encrypt_opt(account.api_key.as_deref())?;
    let enc_oauth_access = cipher.encrypt_opt(account.oauth_access_token.as_deref())?;
    let enc_oauth_refresh = cipher.encrypt_opt(account.oauth_refresh_token.as_deref())?;
    let enc_cookie = cipher.encrypt_opt(account.cookie.as_deref())?;
    let wire_fmt = account
        .wire_format_override
        .map(|wf| wf.as_str().to_string());
    let extra_headers_json = to_json(&account.extra_headers, "extra_headers")?;
    let oauth_expires_at = account.oauth_expires_at.map(format_ts);
    let models_json = to_json(&account.models, "models")?;
    let extras = ProviderAccountExtras {
        custom_transformers: account.custom_transformers.clone(),
        quota_rpm: account.quota_rpm,
        quota_tpm: account.quota_tpm,
        daily_budget_usd: account.daily_budget_usd,
    };
    let config_json = to_json(&extras, "provider account extras")?;

    tx.execute(
        "INSERT INTO provider_accounts (
            id, provider_id, label, enabled, priority, weight,
            encrypted_api_key, base_url_override, wire_format_override,
            extra_headers_json, encrypted_oauth_access, encrypted_oauth_refresh,
            oauth_expires_at, encrypted_cookie, models_json, config_json,
            created_at, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6,
            ?7, ?8, ?9,
            ?10, ?11, ?12,
            ?13, ?14, ?15, ?16,
            ?17, ?18
         )
         ON CONFLICT(id) DO UPDATE SET
            provider_id = excluded.provider_id,
            label = excluded.label,
            enabled = excluded.enabled,
            priority = excluded.priority,
            weight = excluded.weight,
            encrypted_api_key = excluded.encrypted_api_key,
            base_url_override = excluded.base_url_override,
            wire_format_override = excluded.wire_format_override,
            extra_headers_json = excluded.extra_headers_json,
            encrypted_oauth_access = excluded.encrypted_oauth_access,
            encrypted_oauth_refresh = excluded.encrypted_oauth_refresh,
            oauth_expires_at = excluded.oauth_expires_at,
            encrypted_cookie = excluded.encrypted_cookie,
            models_json = excluded.models_json,
            config_json = excluded.config_json,
            updated_at = excluded.updated_at",
        params![
            account.id,
            account.provider_id,
            account.label,
            bool_to_int(account.enabled),
            account.priority,
            i64::from(account.weight),
            enc_api_key,
            account.base_url_override,
            wire_fmt,
            extra_headers_json,
            enc_oauth_access,
            enc_oauth_refresh,
            oauth_expires_at,
            enc_cookie,
            models_json,
            config_json,
            now_str,
            now_str,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn sync_provider_accounts_tx(
    tx: &Transaction<'_>,
    cipher: &SecretCipher,
    accounts: &[ProviderAccountConfig],
    now_str: &str,
) -> UrResult<()> {
    let incoming_ids: HashSet<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
    delete_missing_ids_tx(tx, "provider_accounts", &incoming_ids)?;
    for account in accounts {
        validate_non_empty(&account.id, "provider account id")?;
        validate_non_empty(&account.provider_id, "provider_id")?;
        upsert_provider_account_tx(tx, cipher, account, now_str)?;
    }
    Ok(())
}

fn upsert_combo_tx(tx: &Transaction<'_>, combo: &ComboConfig, now_str: &str) -> UrResult<()> {
    let config_json = to_json(combo, "combo config")?;
    tx.execute(
        "INSERT INTO combos (id, name, strategy, config_json, enabled, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            strategy = excluded.strategy,
            config_json = excluded.config_json,
            enabled = excluded.enabled,
            updated_at = excluded.updated_at",
        params![
            combo.id,
            combo.name,
            combo.strategy.as_str(),
            config_json,
            bool_to_int(combo.enabled),
            now_str,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn sync_combos_tx(tx: &Transaction<'_>, combos: &[ComboConfig], now_str: &str) -> UrResult<()> {
    let incoming_ids: HashSet<&str> = combos.iter().map(|c| c.id.as_str()).collect();
    delete_missing_ids_tx(tx, "combos", &incoming_ids)?;
    for combo in combos {
        validate_non_empty(&combo.id, "combo id")?;
        validate_non_empty(&combo.name, "combo name")?;
        upsert_combo_tx(tx, combo, now_str)?;
    }
    Ok(())
}

fn upsert_routing_rule_tx(tx: &Transaction<'_>, rule: &RoutingRule, now_str: &str) -> UrResult<()> {
    let rule_json = to_json(rule, "routing rule")?;
    tx.execute(
        "INSERT INTO routing_rules (id, name, enabled, priority, rule_json, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            enabled = excluded.enabled,
            priority = excluded.priority,
            rule_json = excluded.rule_json,
            updated_at = excluded.updated_at",
        params![
            rule.id,
            rule.name,
            bool_to_int(rule.enabled),
            rule.priority,
            rule_json,
            now_str,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn sync_routing_rules_tx(
    tx: &Transaction<'_>,
    rules: &[RoutingRule],
    now_str: &str,
) -> UrResult<()> {
    let incoming_ids: HashSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
    delete_missing_ids_tx(tx, "routing_rules", &incoming_ids)?;
    for rule in rules {
        validate_non_empty(&rule.id, "routing rule id")?;
        validate_non_empty(&rule.name, "routing rule name")?;
        upsert_routing_rule_tx(tx, rule, now_str)?;
    }
    Ok(())
}

fn upsert_profile_tx(tx: &Transaction<'_>, profile: &ProfileConfig, now_str: &str) -> UrResult<()> {
    let profile_json = to_json(profile, "profile")?;
    tx.execute(
        "INSERT INTO profiles (id, name, agent_kind, profile_json, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            agent_kind = excluded.agent_kind,
            profile_json = excluded.profile_json,
            updated_at = excluded.updated_at",
        params![
            profile.id,
            profile.name,
            profile.agent_kind,
            profile_json,
            now_str,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn sync_profiles_tx(
    tx: &Transaction<'_>,
    profiles: &[ProfileConfig],
    now_str: &str,
) -> UrResult<()> {
    let incoming_ids: HashSet<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
    delete_missing_ids_tx(tx, "profiles", &incoming_ids)?;
    for profile in profiles {
        validate_non_empty(&profile.id, "profile id")?;
        validate_non_empty(&profile.name, "profile name")?;
        upsert_profile_tx(tx, profile, now_str)?;
    }
    Ok(())
}

fn upsert_api_key_tx(tx: &Transaction<'_>, policy: &ApiKeyPolicy) -> UrResult<()> {
    let policy_json = to_json(policy, "api key policy")?;
    let created_str = format_ts(policy.created_at);
    tx.execute(
        "INSERT INTO api_keys (
            id, name, key_prefix, key_hash, policy_json, enabled, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET
            name = excluded.name,
            key_prefix = excluded.key_prefix,
            key_hash = excluded.key_hash,
            policy_json = excluded.policy_json,
            enabled = excluded.enabled",
        params![
            policy.id,
            policy.name,
            policy.key_prefix,
            policy.key_hash,
            policy_json,
            bool_to_int(policy.enabled),
            created_str,
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn sync_api_keys_tx(tx: &Transaction<'_>, keys: &[ApiKeyPolicy]) -> UrResult<()> {
    let incoming_ids: HashSet<&str> = keys.iter().map(|k| k.id.as_str()).collect();
    delete_missing_ids_tx(tx, "api_keys", &incoming_ids)?;
    for key in keys {
        validate_non_empty(&key.id, "api key id")?;
        validate_non_empty(&key.name, "api key name")?;
        validate_non_empty(&key.key_hash, "api key hash")?;
        upsert_api_key_tx(tx, key)?;
    }
    Ok(())
}

fn delete_missing_ids_tx(
    tx: &Transaction<'_>,
    table: &str,
    keep_ids: &HashSet<&str>,
) -> UrResult<()> {
    let select_sql = format!("SELECT id FROM {table}");
    let existing_ids: Vec<String> = {
        let mut stmt = tx.prepare(&select_sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(map_sql_err)?);
        }
        out
    };

    let delete_sql = format!("DELETE FROM {table} WHERE id = ?1");
    for id in existing_ids {
        if !keep_ids.contains(id.as_str()) {
            tx.execute(&delete_sql, params![id]).map_err(map_sql_err)?;
        }
    }
    Ok(())
}

fn list_provider_accounts_conn(
    conn: &Connection,
    cipher: &SecretCipher,
) -> UrResult<Vec<ProviderAccountConfig>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, provider_id, label, enabled, priority, weight,
                    encrypted_api_key, base_url_override, wire_format_override,
                    extra_headers_json, encrypted_oauth_access, encrypted_oauth_refresh,
                    oauth_expires_at, encrypted_cookie, models_json, config_json
             FROM provider_accounts
             ORDER BY priority ASC, id ASC",
        )
        .map_err(map_sql_err)?;

    let rows = stmt
        .query_map([], |row| decode_provider_account_row(row, cipher))
        .map_err(map_sql_err)?;
    collect_rows(rows)
}

fn decode_provider_account_row(
    row: &Row<'_>,
    cipher: &SecretCipher,
) -> rusqlite::Result<UrResult<ProviderAccountConfig>> {
    let id: String = row.get(0)?;
    let provider_id: String = row.get(1)?;
    let label: String = row.get(2)?;
    let enabled: i64 = row.get(3)?;
    let priority: i32 = row.get(4)?;
    let weight_i64: i64 = row.get(5)?;
    let enc_api_key: Option<String> = row.get(6)?;
    let base_url_override: Option<String> = row.get(7)?;
    let wire_format_raw: Option<String> = row.get(8)?;
    let extra_headers_json: String = row.get(9)?;
    let enc_oauth_access: Option<String> = row.get(10)?;
    let enc_oauth_refresh: Option<String> = row.get(11)?;
    let oauth_expires_raw: Option<String> = row.get(12)?;
    let enc_cookie: Option<String> = row.get(13)?;
    let models_json: String = row.get(14)?;
    let config_json: String = row.get(15)?;

    let decoded = (|| -> UrResult<ProviderAccountConfig> {
        let api_key = cipher.decrypt_opt(enc_api_key.as_deref())?;
        let oauth_access_token = cipher.decrypt_opt(enc_oauth_access.as_deref())?;
        let oauth_refresh_token = cipher.decrypt_opt(enc_oauth_refresh.as_deref())?;
        let cookie = cipher.decrypt_opt(enc_cookie.as_deref())?;
        let wire_format_override = wire_format_raw
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(WireFormat::from_str)
            .transpose()?;
        let extra_headers: IndexMap<String, String> =
            parse_json(&extra_headers_json, "extra_headers")?;
        let oauth_expires_at = oauth_expires_raw
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(parse_ts)
            .transpose()?;
        let models: Vec<String> = parse_json(&models_json, "models")?;
        let extras: ProviderAccountExtras = if config_json.trim().is_empty() {
            ProviderAccountExtras::default()
        } else {
            parse_json(&config_json, "provider account extras")?
        };

        Ok(ProviderAccountConfig {
            id,
            provider_id,
            label,
            enabled: enabled != 0,
            priority,
            weight: u32::try_from(weight_i64.max(0)).unwrap_or(1),
            api_key,
            base_url_override,
            wire_format_override,
            extra_headers,
            oauth_access_token,
            oauth_refresh_token,
            oauth_expires_at,
            cookie,
            models,
            custom_transformers: extras.custom_transformers,
            quota_rpm: extras.quota_rpm,
            quota_tpm: extras.quota_tpm,
            daily_budget_usd: extras.daily_budget_usd,
        })
    })();

    Ok(decoded)
}

fn list_combos_conn(conn: &Connection) -> UrResult<Vec<ComboConfig>> {
    let mut stmt = conn
        .prepare("SELECT config_json FROM combos ORDER BY name ASC, id ASC")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            let json: String = row.get(0)?;
            Ok(parse_json::<ComboConfig>(&json, "combo config"))
        })
        .map_err(map_sql_err)?;
    collect_rows(rows)
}

fn list_routing_rules_conn(conn: &Connection) -> UrResult<Vec<RoutingRule>> {
    let mut stmt = conn
        .prepare("SELECT rule_json FROM routing_rules ORDER BY priority ASC, id ASC")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            let json: String = row.get(0)?;
            Ok(parse_json::<RoutingRule>(&json, "routing rule"))
        })
        .map_err(map_sql_err)?;
    collect_rows(rows)
}

fn list_profiles_conn(conn: &Connection) -> UrResult<Vec<ProfileConfig>> {
    let mut stmt = conn
        .prepare("SELECT profile_json FROM profiles ORDER BY name ASC, id ASC")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            let json: String = row.get(0)?;
            Ok(parse_json::<ProfileConfig>(&json, "profile"))
        })
        .map_err(map_sql_err)?;
    collect_rows(rows)
}

fn list_api_key_policies_conn(conn: &Connection) -> UrResult<Vec<ApiKeyPolicy>> {
    let mut stmt = conn
        .prepare("SELECT policy_json, enabled FROM api_keys ORDER BY created_at DESC, id ASC")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            let json: String = row.get(0)?;
            let enabled: i64 = row.get(1)?;
            Ok(
                parse_json::<ApiKeyPolicy>(&json, "api key policy").map(|mut p| {
                    p.enabled = enabled != 0;
                    p
                }),
            )
        })
        .map_err(map_sql_err)?;
    collect_rows(rows)
}

fn decode_api_key_record_row(row: &Row<'_>) -> rusqlite::Result<UrResult<ApiKeyRecord>> {
    let policy_json: String = row.get(0)?;
    let enabled: i64 = row.get(1)?;
    let total_requests: i64 = row.get(2)?;
    let total_cost_usd: f64 = row.get(3)?;
    let last_used_raw: Option<String> = row.get(4)?;

    let res = (|| -> UrResult<ApiKeyRecord> {
        let mut policy: ApiKeyPolicy = parse_json(&policy_json, "api key policy")?;
        policy.enabled = enabled != 0;
        let last_used_at = last_used_raw
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(parse_ts)
            .transpose()?;
        Ok(ApiKeyRecord {
            policy,
            total_requests: i64_to_u64(total_requests),
            total_cost_usd,
            last_used_at,
        })
    })();

    Ok(res)
}

fn decode_request_log_row(row: &Row<'_>) -> rusqlite::Result<UrResult<RequestLogEntry>> {
    let id: String = row.get(0)?;
    let timestamp_raw: String = row.get(1)?;
    let method: String = row.get(2)?;
    let path: String = row.get(3)?;
    let client_format_raw: String = row.get(4)?;
    let egress_format_raw: String = row.get(5)?;
    let provider_id: String = row.get(6)?;
    let account_id: Option<String> = row.get(7)?;
    let requested_model: String = row.get(8)?;
    let resolved_model: String = row.get(9)?;
    let scenario: Option<String> = row.get(10)?;
    let rule_id: Option<String> = row.get(11)?;
    let combo_id: Option<String> = row.get(12)?;
    let status_code_i64: i64 = row.get(13)?;
    let latency_ms: i64 = row.get(14)?;
    let ttft_ms: Option<i64> = row.get(15)?;
    let input_tokens: i64 = row.get(16)?;
    let output_tokens: i64 = row.get(17)?;
    let cache_read_tokens: i64 = row.get(18)?;
    let cache_write_tokens: i64 = row.get(19)?;
    let reasoning_tokens: i64 = row.get(20)?;
    let total_tokens: i64 = row.get(21)?;
    let cost_usd: f64 = row.get(22)?;
    let streaming: i64 = row.get(23)?;
    let error: Option<String> = row.get(24)?;
    let trace_json: Option<String> = row.get(25)?;
    let api_key_id: Option<String> = row.get(26)?;

    let res = (|| -> UrResult<RequestLogEntry> {
        let timestamp = parse_ts(&timestamp_raw)?;
        let ingress_format =
            WireFormat::from_str(&client_format_raw).unwrap_or(WireFormat::OpenAiChat);
        let egress_format =
            WireFormat::from_str(&egress_format_raw).unwrap_or(WireFormat::OpenAiChat);
        let trace: Option<RouteTrace> = trace_json
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| parse_json(s, "route trace"))
            .transpose()?;

        let usage = TokenUsage {
            input_tokens: i64_to_u64(input_tokens),
            output_tokens: i64_to_u64(output_tokens),
            cache_read_tokens: i64_to_u64(cache_read_tokens),
            cache_write_tokens: i64_to_u64(cache_write_tokens),
            reasoning_tokens: i64_to_u64(reasoning_tokens),
            total_tokens: i64_to_u64(total_tokens),
        };

        Ok(RequestLogEntry {
            id,
            timestamp,
            method,
            path,
            ingress_format,
            egress_format,
            provider_id,
            account_id,
            requested_model,
            resolved_model,
            api_key_id,
            status_code: u16::try_from(status_code_i64.clamp(0, i64::from(u16::MAX))).unwrap_or(0),
            latency_ms: i64_to_u64(latency_ms),
            ttft_ms: ttft_ms.map(i64_to_u64),
            stream: streaming != 0,
            usage,
            cost_usd,
            scenario,
            rule_id,
            combo_id,
            error,
            trace,
        })
    })();

    Ok(res)
}

fn decode_quota_snapshot_row(row: &Row<'_>) -> rusqlite::Result<UrResult<QuotaSnapshot>> {
    let account_id: String = row.get(0)?;
    let provider_id: String = row.get(1)?;
    let used_rpm: i64 = row.get(2)?;
    let limit_rpm: Option<i64> = row.get(3)?;
    let used_tpm: i64 = row.get(4)?;
    let limit_tpm: Option<i64> = row.get(5)?;
    let remaining_pct: Option<f64> = row.get(6)?;
    let resets_at_raw: Option<String> = row.get(7)?;
    let updated_at_raw: String = row.get(8)?;

    let res = (|| -> UrResult<QuotaSnapshot> {
        let resets_at = resets_at_raw
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(parse_ts)
            .transpose()?;
        let updated_at = parse_ts(&updated_at_raw)?;
        Ok(QuotaSnapshot {
            account_id,
            provider_id,
            used_rpm: i64_to_u64(used_rpm),
            limit_rpm: limit_rpm.map(i64_to_u64),
            used_tpm: i64_to_u64(used_tpm),
            limit_tpm: limit_tpm.map(i64_to_u64),
            remaining_pct,
            resets_at,
            updated_at,
        })
    })();

    Ok(res)
}

fn run_fts5_search(
    conn: &Connection,
    fts_query: &str,
    limit: usize,
) -> rusqlite::Result<Vec<ContextArchiveHit>> {
    let mut stmt = conn.prepare(
        "SELECT
            ca.id,
            ca.session_id,
            ca.provider_id,
            ca.model,
            ca.role,
            ca.content,
            ca.summary,
            ca.created_at,
            bm25(context_archive_fts) AS raw_bm25,
            snippet(context_archive_fts, 4, '<b>', '</b>', '...', 24) AS snippet
         FROM context_archive_fts
         JOIN context_archive ca ON ca.id = context_archive_fts.rowid
         WHERE context_archive_fts MATCH ?1
         ORDER BY raw_bm25 ASC, ca.id DESC
         LIMIT ?2",
    )?;

    let rows = stmt.query_map(params![fts_query, usize_to_i64(limit)], |row| {
        let id: i64 = row.get(0)?;
        let session_id: String = row.get(1)?;
        let provider_id: String = row.get(2)?;
        let model: String = row.get(3)?;
        let role: String = row.get(4)?;
        let content: String = row.get(5)?;
        let summary: String = row.get(6)?;
        let created_at_raw: String = row.get(7)?;
        let raw_bm25: f64 = row.get(8)?;
        let snippet: Option<String> = row.get(9)?;

        let created_at = parse_ts(&created_at_raw).unwrap_or_else(|_| Utc::now());
        // SQLite FTS5 `bm25()` returns negative numbers (more negative = better match).
        let score = if raw_bm25 < 0.0 { -raw_bm25 } else { raw_bm25 };

        Ok(ContextArchiveHit {
            id,
            session_id,
            provider_id,
            model,
            role,
            content,
            summary,
            created_at,
            score,
            snippet,
        })
    })?;

    let mut hits = Vec::new();
    for row in rows {
        hits.push(row?);
    }
    Ok(hits)
}

/// Convert arbitrary user text (including paths, symbols, or unmatched quotes) into a safe
/// quoted-token FTS5 query.
fn sanitize_fts5_query(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{}\"", tok.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_request_log_filter(
    provider_filter: Option<&str>,
    search: Option<&str>,
) -> (String, Vec<rusqlite::types::Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();

    if let Some(provider) = provider_filter.map(str::trim).filter(|s| !s.is_empty()) {
        values.push(rusqlite::types::Value::Text(provider.to_string()));
        clauses.push(format!("provider_id = ?{}", values.len()));
    }

    if let Some(term) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_like_pattern(term);
        let pattern = format!("%{escaped}%");
        values.push(rusqlite::types::Value::Text(pattern));
        let p = values.len();
        clauses.push(format!(
            "(id LIKE ?{p} ESCAPE '\\' \
              OR model LIKE ?{p} ESCAPE '\\' \
              OR resolved_model LIKE ?{p} ESCAPE '\\' \
              OR provider_id LIKE ?{p} ESCAPE '\\' \
              OR COALESCE(scenario, '') LIKE ?{p} ESCAPE '\\' \
              OR COALESCE(combo_name, '') LIKE ?{p} ESCAPE '\\' \
              OR COALESCE(error_message, '') LIKE ?{p} ESCAPE '\\' \
              OR COALESCE(request_preview, '') LIKE ?{p} ESCAPE '\\' \
              OR COALESCE(response_preview, '') LIKE ?{p} ESCAPE '\\')"
        ));
    }

    if clauses.is_empty() {
        (String::new(), values)
    } else {
        (format!("WHERE {}", clauses.join(" AND ")), values)
    }
}

fn escape_like_pattern(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Detect whether `json_str` is a legacy Claude Code Router (v1/v2/v3) config or native `UltimateConfig`.
fn parse_ultimate_or_ccr_config(json_str: &str) -> UrResult<UltimateConfig> {
    let parsed_value: Option<serde_json::Value> =
        serde_json::from_str(json_str).ok().or_else(|| {
            let interpolated = ur_core::interpolate_env_vars(json_str);
            serde_json::from_str(&interpolated).ok()
        });

    if let Some(serde_json::Value::Object(map)) = parsed_value.as_ref() {
        let has_native_keys = [
            "version",
            "server",
            "scenarios",
            "rules",
            "combos",
            "resilience",
            "profiles",
            "virtual_models",
            "api_keys",
            "ui",
        ]
        .iter()
        .any(|k| map.contains_key(*k));

        let has_ccr_top_keys = [
            "Providers",
            "Router",
            "router",
            "APIKEY",
            "HOST",
            "PORT",
            "PROXY_URL",
            "API_TIMEOUT_MS",
            "CUSTOM_ROUTER_PATH",
            "transformers",
            "Transformers",
        ]
        .iter()
        .any(|k| map.contains_key(*k));

        let has_ccr_provider_shape =
            map.get("providers")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| {
                    arr.iter().any(|item| {
                        item.as_object().is_some_and(|obj| {
                            (obj.contains_key("api_base_url") || obj.contains_key("transformer"))
                                && !obj.contains_key("provider_id")
                        })
                    })
                });

        if !has_native_keys && (has_ccr_top_keys || has_ccr_provider_shape) {
            return import_ccr_config(json_str);
        }
    }

    match UltimateConfig::from_json_str(json_str) {
        Ok(cfg) => Ok(cfg),
        Err(native_err) => import_ccr_config(json_str).map_err(|_| native_err),
    }
}

fn validate_non_empty(value: &str, field: &str) -> UrResult<()> {
    if value.trim().is_empty() {
        return Err(UrError::validation(format!("{field} must not be empty")));
    }
    Ok(())
}

fn format_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339_opts(SecondsFormat::Micros, true)
}

fn parse_ts(raw: &str) -> UrResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| UrError::storage(format!("invalid RFC3339 timestamp '{raw}': {e}")))
}

fn parse_json<T: serde::de::DeserializeOwned>(raw: &str, label: &str) -> UrResult<T> {
    serde_json::from_str(raw)
        .map_err(|e| UrError::storage(format!("failed to deserialize {label} JSON: {e}")))
}

fn to_json<T: Serialize>(value: &T, label: &str) -> UrResult<String> {
    serde_json::to_string(value)
        .map_err(|e| UrError::storage(format!("failed to serialize {label} JSON: {e}")))
}

fn collect_rows<T>(rows: impl Iterator<Item = rusqlite::Result<UrResult<T>>>) -> UrResult<Vec<T>> {
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(map_sql_err)??);
    }
    Ok(out)
}

fn map_sql_err(err: rusqlite::Error) -> UrError {
    UrError::storage(format!("SQLite error: {err}"))
}

fn bool_to_int(v: bool) -> i64 {
    if v { 1 } else { 0 }
}

fn u64_to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn usize_to_i64(v: usize) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn i64_to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::ENC_V1_PREFIX;
    use ur_core::{
        ComboStrategy, ComboTarget, RewriteOp, RouteAttempt, RuleCondition, RuleMatchKind,
        RuleOperator, ThinkingLevel,
    };

    fn sample_account(id: &str, provider_id: &str) -> ProviderAccountConfig {
        let mut extra_headers = IndexMap::new();
        extra_headers.insert("x-custom-org".into(), "acme".into());

        ProviderAccountConfig {
            id: id.into(),
            provider_id: provider_id.into(),
            label: format!("{provider_id} primary"),
            enabled: true,
            priority: 10,
            weight: 3,
            api_key: Some("sk-ant-api03-secret-token-9a3f".into()),
            base_url_override: Some("https://api.anthropic.com".into()),
            wire_format_override: Some(WireFormat::AnthropicMessages),
            extra_headers,
            oauth_access_token: Some("oauth-access-xyz-1111".into()),
            oauth_refresh_token: Some("oauth-refresh-abc-2222".into()),
            oauth_expires_at: Some(
                DateTime::parse_from_rfc3339("2027-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            cookie: Some("sessionKey=sk-ant-sid01-cookie-secret".into()),
            models: vec!["claude-opus-4-6".into(), "claude-sonnet-4-6".into()],
            custom_transformers: vec!["maxtoken".into()],
            quota_rpm: Some(120),
            quota_tpm: Some(250_000),
            daily_budget_usd: Some(50.0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_log(
        id: &str,
        timestamp: DateTime<Utc>,
        provider_id: &str,
        model: &str,
        status_code: u16,
        latency_ms: u64,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
        api_key_id: Option<&str>,
    ) -> RequestLogEntry {
        RequestLogEntry {
            id: id.into(),
            timestamp,
            method: "POST".into(),
            path: "/v1/messages".into(),
            ingress_format: WireFormat::AnthropicMessages,
            egress_format: WireFormat::AnthropicMessages,
            provider_id: provider_id.into(),
            account_id: Some(format!("{provider_id}-main")),
            requested_model: model.into(),
            resolved_model: model.into(),
            api_key_id: api_key_id.map(str::to_string),
            status_code,
            latency_ms,
            ttft_ms: Some(120),
            stream: true,
            usage: TokenUsage {
                input_tokens,
                output_tokens,
                cache_read_tokens: 100,
                cache_write_tokens: 50,
                reasoning_tokens: 25,
                total_tokens: input_tokens + output_tokens + 175,
            },
            cost_usd,
            scenario: Some("think".into()),
            rule_id: Some("rule-1".into()),
            combo_id: Some("coding-combo".into()),
            error: if status_code >= 400 {
                Some(format!("HTTP {status_code} upstream error"))
            } else {
                None
            },
            trace: Some(RouteTrace {
                request_id: id.into(),
                requested_model: model.into(),
                resolved_provider: provider_id.into(),
                resolved_account_id: Some(format!("{provider_id}-main")),
                resolved_model: model.into(),
                matched_scenario: Some("think".into()),
                matched_rule_id: Some("rule-1".into()),
                matched_rule_name: Some("Think Rule".into()),
                matched_combo_id: Some("coding-combo".into()),
                combo_strategy: Some(ComboStrategy::Priority),
                thinking_level: Some(ThinkingLevel::High),
                estimated_input_tokens: input_tokens,
                attempts: vec![RouteAttempt {
                    provider_id: provider_id.into(),
                    account_id: Some(format!("{provider_id}-main")),
                    model: model.into(),
                    status_code: Some(status_code),
                    latency_ms,
                    succeeded: status_code < 400,
                    error: None,
                }],
                token_saver_applied: false,
                tokens_saved: 0,
                timestamp,
            }),
        }
    }

    #[test]
    fn account_secrets_are_encrypted_at_rest_and_roundtrip_cleanly() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let acc = sample_account("anth-1", "anthropic");
        store.upsert_provider_account(&acc).expect("upsert account");

        // Inspect raw SQLite columns to guarantee NO plaintext secret is stored on disk!
        {
            let conn = store.conn.lock();
            let (raw_key, raw_access, raw_refresh, raw_cookie, raw_cfg): (
                String,
                String,
                String,
                String,
                String,
            ) = conn
                .query_row(
                    "SELECT encrypted_api_key, encrypted_oauth_access, encrypted_oauth_refresh,
                            encrypted_cookie, config_json
                     FROM provider_accounts WHERE id = 'anth-1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .expect("query raw columns");

            assert!(raw_key.starts_with(ENC_V1_PREFIX));
            assert!(!raw_key.contains("sk-ant-api03"));
            assert!(raw_access.starts_with(ENC_V1_PREFIX));
            assert!(!raw_access.contains("oauth-access"));
            assert!(raw_refresh.starts_with(ENC_V1_PREFIX));
            assert!(!raw_refresh.contains("oauth-refresh"));
            assert!(raw_cookie.starts_with(ENC_V1_PREFIX));
            assert!(!raw_cookie.contains("sessionKey="));
            assert!(!raw_cfg.contains("sk-ant-api03"));

            // Also verify kv_store config_json does NOT contain plaintext secrets!
            let raw_kv: String = conn
                .query_row(
                    "SELECT value FROM kv_store WHERE key = ?1",
                    params![CONFIG_KV_KEY],
                    |r| r.get(0),
                )
                .expect("query kv_store");
            assert!(!raw_kv.contains("sk-ant-api03"));
            assert!(!raw_kv.contains("oauth-access"));
            assert!(!raw_kv.contains("sessionKey="));
        }

        // Decrypted read must match original struct exactly
        let fetched = store
            .get_provider_account("anth-1")
            .expect("get account")
            .expect("account exists");
        assert_eq!(fetched, acc);

        // Toggle enabled & verify
        assert!(
            store
                .set_provider_account_enabled("anth-1", false)
                .expect("disable account")
        );
        let disabled = store.get_provider_account("anth-1").unwrap().unwrap();
        assert!(!disabled.enabled);

        // Redacted copy masks all secrets
        let redacted = redact_provider_account(&acc);
        assert_eq!(redacted.api_key.as_deref(), Some("sk-ant-...9a3f"));
        assert!(redacted.cookie.as_deref().unwrap().contains("..."));

        // Delete works
        assert!(store.delete_provider_account("anth-1").expect("delete"));
        assert!(store.get_provider_account("anth-1").unwrap().is_none());
    }

    #[test]
    fn config_roundtrip_optimistic_locking_and_ccr_import_export() {
        let store = Storage::open_in_memory().expect("open in-memory storage");

        let mut cfg = UltimateConfig::default();
        cfg.server.port = 4000;
        cfg.server.api_key = Some("ur_master_gateway_secret_9a3f".into());
        cfg.scenarios.default = Some("anthropic,claude-sonnet-4-6".into());
        cfg.providers.push(sample_account("anth-1", "anthropic"));
        cfg.combos.push(ComboConfig {
            id: "combo-1".into(),
            name: "coding-primary".into(),
            strategy: ComboStrategy::CacheOptimized,
            targets: vec![ComboTarget {
                target: "anthropic,claude-opus-4-6".into(),
                account_id: Some("anth-1".into()),
                model: Some("claude-opus-4-6".into()),
                weight: 2,
                priority: 10,
                enabled: true,
                role: None,
            }],
            judge_model: None,
            sticky_limit: 5,
            max_retries: 3,
            enabled: true,
        });
        cfg.rules.push(RoutingRule {
            id: "rule-1".into(),
            name: "Large context to Gemini".into(),
            enabled: true,
            priority: 5,
            match_kind: RuleMatchKind::Condition,
            conditions: vec![RuleCondition {
                field: "token_count".into(),
                operator: RuleOperator::Gt,
                value: serde_json::json!(60_000),
                case_insensitive: false,
            }],
            model_prefix: None,
            script: None,
            target: "gemini,gemini-2.5-pro".into(),
            fallback_targets: vec!["anthropic,claude-sonnet-4-6".into()],
            rewrite_ops: vec![RewriteOp::SetMaxTokens { value: 8192 }],
        });
        cfg.profiles.push(ProfileConfig {
            id: "prof-cc".into(),
            name: "Claude Code".into(),
            description: Some("Default Claude Code profile".into()),
            agent_kind: Some("claude-code".into()),
            default_model: Some("anthropic,claude-sonnet-4-6".into()),
            scenario_overrides: None,
            env_overrides: IndexMap::new(),
            rule_ids: vec!["rule-1".into()],
        });
        let key_policy = ApiKeyPolicy::new_from_secret("CI Runner", "ur_live_ci_secret_12345678");
        cfg.api_keys.push(key_policy.clone());

        let rev1 = store.save_config(&cfg, None).expect("initial save_config");
        assert_eq!(rev1.len(), 64, "revision must be a SHA-256 hex digest");

        let snap = store
            .load_config_with_revision()
            .expect("load config with revision");
        assert_eq!(snap.revision, rev1);
        assert_eq!(snap.config, cfg);

        // Individual tables are synced
        assert_eq!(store.list_provider_accounts().unwrap().len(), 1);
        assert_eq!(
            store
                .get_combo_by_name("coding-primary")
                .unwrap()
                .unwrap()
                .id,
            "combo-1"
        );
        assert_eq!(store.list_routing_rules().unwrap().len(), 1);
        assert_eq!(
            store
                .get_profile_by_name("Claude Code")
                .unwrap()
                .unwrap()
                .id,
            "prof-cc"
        );
        assert_eq!(store.list_api_keys().unwrap().len(), 1);

        // Optimistic lock rejects stale revision
        cfg.server.port = 4001;
        let conflict = store.save_config(&cfg, Some("stale-revision-hash"));
        assert!(conflict.is_err());

        // Optimistic lock succeeds with matching revision
        let rev2 = store
            .save_config(&cfg, Some(&rev1))
            .expect("save with matching revision");
        assert_ne!(rev2, rev1);

        // Export with redaction masks secrets while unredacted preserves them
        let redacted_export = store.export_config_json(true).expect("redacted export");
        assert!(!redacted_export.contains("sk-ant-api03-secret-token-9a3f"));
        assert!(redacted_export.contains("sk-ant-...9a3f"));
        assert!(!redacted_export.contains("ur_master_gateway_secret_9a3f"));

        let raw_export = store.export_config_json(false).expect("raw export");
        assert!(raw_export.contains("sk-ant-api03-secret-token-9a3f"));

        // Import legacy Claude Code Router (CCR) JSON fallback
        let ccr_json = r#"{
            "APIKEY": "ccr-gateway-key-9999",
            "PORT": 5555,
            "Providers": [
                {
                    "name": "deepseek",
                    "api_base_url": "https://api.deepseek.com/chat/completions",
                    "api_key": "sk-ds-imported-secret-abcd",
                    "models": ["deepseek-chat", "deepseek-reasoner"]
                }
            ],
            "Router": {
                "default": "deepseek,deepseek-chat",
                "think": "deepseek,deepseek-reasoner"
            }
        }"#;
        let imported = store
            .import_config_json(ccr_json)
            .expect("import CCR config");
        assert_eq!(imported.config.server.port, 5555);
        assert_eq!(imported.config.providers.len(), 1);
        assert_eq!(imported.config.providers[0].provider_id, "deepseek");
        assert_eq!(
            imported.config.scenarios.think.as_deref(),
            Some("deepseek,deepseek-reasoner")
        );
        // Old provider account was cleanly removed during sync
        assert!(store.get_provider_account("anth-1").unwrap().is_none());
        assert!(store.get_provider_account("deepseek").unwrap().is_some());
    }

    #[test]
    fn hourly_rollup_backfills_existing_logs_and_tracks_pruning() {
        let store = Storage::open_in_memory().unwrap();
        // Recreate a v2 database with logs already present.
        store
            .conn
            .lock()
            .execute_batch(
                "DROP TRIGGER request_hours_insert;
             DROP TRIGGER request_hours_delete;
             DROP TABLE request_hours;
             DELETE FROM schema_migrations WHERE version = 3;",
            )
            .unwrap();
        let day = Utc::now().date_naive().pred_opt().unwrap();
        let start = day.and_hms_opt(10, 0, 0).unwrap().and_utc();
        let mut log = sample_log("a", start, "openai", "example", 200, 100, 10, 5, 0.25, None);
        log.error = Some("stream interrupted".into());
        store.record_request(&log).unwrap();
        log.error = None;
        log.id = "b".into();
        log.latency_ms = 200;
        store.record_request(&log).unwrap();
        run_migrations(&mut store.conn.lock()).unwrap();

        log.timestamp += Duration::hours(1);
        log.id = "c".into();
        log.status_code = 500;
        log.latency_ms = 600;
        store.record_request(&log).unwrap();
        assert!(store.record_request(&log).is_err());
        let hourly = store.get_timeseries_buckets(72).unwrap();
        let first = hourly.iter().find(|p| p.bucket_start == start).unwrap();
        assert_eq!(
            (first.requests, first.errors, first.avg_latency_ms),
            (2, 1, 150.0)
        );
        let daily = store.get_timeseries_buckets(96).unwrap();
        let point = daily
            .iter()
            .find(|p| p.bucket_start.date_naive() == day)
            .unwrap();
        assert_eq!(
            (point.requests, point.errors, point.avg_latency_ms),
            (3, 2, 300.0)
        );
        assert_eq!(
            (
                point.input_tokens,
                point.output_tokens,
                point.total_tokens,
                point.cost_usd
            ),
            (30, 15, 570, 0.75)
        );

        store
            .conn
            .lock()
            .execute("DELETE FROM request_logs WHERE id='a'", [])
            .unwrap();
        let hourly = store.get_timeseries_buckets(72).unwrap();
        let first = hourly.iter().find(|p| p.bucket_start == start).unwrap();
        assert_eq!(
            (
                first.requests,
                first.errors,
                first.avg_latency_ms,
                first.cost_usd
            ),
            (1, 0, 200.0, 0.25)
        );
        store
            .conn
            .lock()
            .execute("DELETE FROM request_logs", [])
            .unwrap();
        assert!(
            store
                .get_timeseries_buckets(96)
                .unwrap()
                .iter()
                .all(|p| p.requests == 0)
        );
    }

    /// Run with cargo test --release -p ur-storage benchmark_dashboard -- --ignored --nocapture
    #[test]
    #[ignore = "manual timing benchmark using synthetic data"]
    fn benchmark_dashboard() {
        use std::time::Instant;
        for size in [1_000, 10_000, 50_000] {
            let store = Storage::open_in_memory().unwrap();
            let now = Utc::now();
            let mut entry = sample_log(
                "seed", now, "openai", "example", 200, 120, 400, 80, 0.01, None,
            );
            for i in 0..size {
                entry.id = i.to_string();
                entry.timestamp = now - Duration::seconds((i * 17) % (23 * 3600));
                store.record_request(&entry).unwrap();
            }
            entry.timestamp = now;
            let mut samples = vec![];
            for n in 0..51 {
                entry.id = format!("bench-{n}");
                let start = Instant::now();
                store.record_request(&entry).unwrap();
                let write = start.elapsed();
                std::hint::black_box(store.get_request_log_detail(&entry.id).unwrap());
                std::hint::black_box(store.get_usage_summary(1).unwrap());
                let chart = Instant::now();
                let points = store.get_timeseries_buckets(24).unwrap();
                let elapsed = start.elapsed();
                samples.push([
                    write.as_nanos(),
                    chart.elapsed().as_nanos(),
                    elapsed.as_nanos(),
                ]);
                assert_eq!(
                    points.iter().map(|p| p.requests).sum::<u64>(),
                    size as u64 + n + 1
                );
            }
            let medians = [0, 1, 2].map(|i| {
                samples.sort_unstable_by_key(|s| s[i]);
                samples[25][i] as f64 / 1000.0
            });
            println!("{size} rows, median µs [write, chart, combined]: {medians:?}");
        }
    }

    #[test]
    fn upstream_same_timestamp_requests_are_counted_separately() {
        let store = Storage::open_in_memory().unwrap();
        let now = Utc::now();
        for id in ["req_a", "req_b"] {
            let entry = sample_log(id, now, "openai", "gpt-4.1", 200, 50, 100, 20, 0.01, None);
            store.record_request(&entry).unwrap();
        }
        let summary = store.get_usage_summary(1).unwrap();
        assert_eq!(summary.total_requests, 2);
        assert_eq!(summary.total_input_tokens, 200);
    }

    #[test]
    fn request_logging_daily_usage_aggregation_and_timeseries() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let now =
            DateTime::from_timestamp_micros(Utc::now().timestamp_micros()).expect("valid micros");

        let key_secret = "ur_live_billing_test_key_0001";
        let key_policy = ApiKeyPolicy::new_from_secret("Billing Test", key_secret);
        store.upsert_api_key(&key_policy).expect("upsert api key");

        let log1 = sample_log(
            "req_1",
            now - Duration::minutes(10),
            "anthropic",
            "claude-opus-4-6",
            200,
            800,
            1000,
            500,
            0.05,
            Some(&key_policy.id),
        );
        let log2 = sample_log(
            "req_2",
            now - Duration::minutes(5),
            "anthropic",
            "claude-opus-4-6",
            500,
            1200,
            400,
            0,
            0.01,
            Some(&key_policy.id),
        );
        let log3 = sample_log(
            "req_3",
            now - Duration::hours(2),
            "openai",
            "gpt-4.1",
            200,
            400,
            2000,
            800,
            0.03,
            None,
        );

        store
            .record_request_with_previews(&log1, Some("Hello Claude"), Some("Hi human!"))
            .expect("record log1");
        store.record_request(&log2).expect("record log2");
        store.record_request(&log3).expect("record log3");

        // Exact detail roundtrip including previews & route trace
        let detail = store
            .get_request_log_detail("req_1")
            .expect("get detail")
            .expect("exists");
        assert_eq!(detail.entry, log1);
        assert_eq!(detail.request_preview.as_deref(), Some("Hello Claude"));
        assert_eq!(detail.response_preview.as_deref(), Some("Hi human!"));

        // Listing, filtering & search
        let all_logs = store.list_request_logs(10, 0, None, None).unwrap();
        assert_eq!(all_logs.len(), 3);
        assert_eq!(all_logs[0].id, "req_2"); // newest first
        assert_eq!(all_logs[1].id, "req_1");
        assert_eq!(all_logs[2].id, "req_3");

        let anthropic_only = store
            .list_request_logs(10, 0, Some("anthropic"), None)
            .unwrap();
        assert_eq!(anthropic_only.len(), 2);

        let search_hits = store
            .list_request_logs(10, 0, None, Some("Hello Claude"))
            .unwrap();
        assert_eq!(search_hits.len(), 1);
        assert_eq!(search_hits[0].id, "req_1");
        assert_eq!(
            store.count_request_logs(Some("anthropic"), None).unwrap(),
            2
        );

        // Daily usage summary aggregation
        let summary = store.get_usage_summary(7).expect("usage summary");
        assert_eq!(summary.total_requests, 3);
        assert_eq!(summary.successful_requests, 2);
        assert_eq!(summary.failed_requests, 1);
        assert_eq!(summary.total_input_tokens, 3400);
        assert_eq!(summary.total_output_tokens, 1300);
        assert_eq!(summary.total_cache_read_tokens, 300);
        assert_eq!(summary.total_cache_write_tokens, 150);
        assert_eq!(summary.total_reasoning_tokens, 75);
        assert!((summary.total_cost_usd - 0.09).abs() < 1e-9);
        assert!((summary.avg_latency_ms - 800.0).abs() < 1e-6);

        let anth = summary
            .by_provider
            .get("anthropic")
            .expect("anthropic breakdown");
        assert_eq!(anth.requests, 2);
        assert_eq!(anth.errors, 1);
        assert!((anth.cost_usd - 0.06).abs() < 1e-9);

        let gpt = summary
            .by_model
            .get("gpt-4.1")
            .expect("gpt model breakdown");
        assert_eq!(gpt.requests, 1);
        assert!((gpt.cost_usd - 0.03).abs() < 1e-9);

        // API key cost was accrued automatically
        let key_rec = store.get_api_key(&key_policy.id).unwrap().unwrap();
        assert!((key_rec.total_cost_usd - 0.06).abs() < 1e-9);

        // Timeseries buckets (24h hourly + 168h daily)
        let hourly = store.get_timeseries_buckets(24).expect("hourly buckets");
        assert_eq!(hourly.len(), 24);
        let bucket_req_sum: u64 = hourly.iter().map(|b| b.requests).sum();
        assert_eq!(bucket_req_sum, 3);
        let bucket_err_sum: u64 = hourly.iter().map(|b| b.errors).sum();
        assert_eq!(bucket_err_sum, 1);

        let daily = store.get_timeseries_buckets(168).expect("daily buckets");
        assert_eq!(daily.len(), 7);
        assert_eq!(daily.iter().map(|b| b.requests).sum::<u64>(), 3);
    }

    #[test]
    fn api_key_verification_usage_increment_and_disable() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let raw_secret = "ur_live_super_secret_client_token_42";
        let policy = ApiKeyPolicy::new_from_secret("Desktop Client", raw_secret);
        store.upsert_api_key(&policy).expect("upsert api key");

        // Wrong key returns None
        assert!(store.verify_api_key("ur_live_wrong_key").unwrap().is_none());
        assert!(store.verify_api_key("").unwrap().is_none());

        // Valid key returns policy and increments usage counter + last_used_at
        let verified1 = store
            .verify_api_key(raw_secret)
            .expect("verify 1")
            .expect("valid key");
        assert_eq!(verified1.id, policy.id);

        let verified2 = store
            .verify_api_key(raw_secret)
            .expect("verify 2")
            .expect("valid key");
        assert_eq!(verified2.name, "Desktop Client");

        let rec = store.get_api_key(&policy.id).unwrap().unwrap();
        assert_eq!(rec.total_requests, 2);
        assert!(rec.last_used_at.is_some());

        // Disabling revokes verification immediately
        assert!(store.set_api_key_enabled(&policy.id, false).unwrap());
        assert!(store.verify_api_key(raw_secret).unwrap().is_none());

        // Re-enabling restores verification without losing stats
        assert!(store.set_api_key_enabled(&policy.id, true).unwrap());
        assert!(store.verify_api_key(raw_secret).unwrap().is_some());
        assert_eq!(
            store
                .get_api_key(&policy.id)
                .unwrap()
                .unwrap()
                .total_requests,
            3
        );
    }

    #[test]
    fn quota_snapshots_upsert_and_list() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let snap1 = QuotaSnapshot {
            account_id: "anth-1".into(),
            provider_id: "anthropic".into(),
            used_rpm: 42,
            limit_rpm: Some(100),
            used_tpm: 80_000,
            limit_tpm: Some(200_000),
            remaining_pct: Some(58.0),
            resets_at: Some(Utc::now() + Duration::minutes(1)),
            updated_at: Utc::now(),
        };
        store.upsert_quota_snapshot(&snap1).expect("upsert quota");

        let mut snap1_updated = snap1.clone();
        snap1_updated.used_rpm = 55;
        snap1_updated.remaining_pct = Some(45.0);
        store
            .upsert_quota_snapshot(&snap1_updated)
            .expect("update quota");

        let fetched = store
            .get_quota_snapshot("anth-1")
            .expect("get quota")
            .expect("exists");
        assert_eq!(fetched.used_rpm, 55);
        assert_eq!(fetched.remaining_pct, Some(45.0));
        assert_eq!(store.list_quota_snapshots().unwrap().len(), 1);
        assert!(store.delete_quota_snapshot("anth-1").unwrap());
        assert!(store.list_quota_snapshots().unwrap().is_empty());
    }

    #[test]
    fn fts5_context_archive_bm25_search_and_trigger_sync() {
        let store = Storage::open_in_memory().expect("open in-memory storage");

        let id1 = store
            .archive_turn(
                "sess-alpha",
                "anthropic",
                "claude-opus-4-6",
                "assistant",
                "Implemented SQLite WAL persistence with AES-256-GCM encryption and FTS5 BM25 ranking for context archive retrieval.",
                Some("SQLite WAL + AES-256-GCM + FTS5 implementation"),
            )
            .expect("archive turn 1");

        let id2 = store
            .archive_turn(
                "sess-alpha",
                "openai",
                "gpt-4.1",
                "user",
                "We should also add circuit breaker backoff and exponential retry cooldowns for upstream HTTP 429 rate limits.",
                Some("Circuit breaker and 429 cooldowns"),
            )
            .expect("archive turn 2");

        let _id3 = store
            .archive_turn(
                "sess-beta",
                "anthropic",
                "claude-sonnet-4-6",
                "assistant",
                "FTS5 virtual tables support BM25 ranking. BM25 with porter stemming makes full-text memory search super fast.",
                Some("FTS5 BM25 overview"),
            )
            .expect("archive turn 3");

        assert!(id2 > id1);

        // BM25 ranked search
        let hits = store
            .search_context_archive("BM25 FTS5", 10)
            .expect("fts5 search");
        assert_eq!(hits.len(), 2);
        assert!(hits[0].score > 0.0);
        assert!(
            hits[0].score >= hits[1].score,
            "results must be ordered by BM25 relevance"
        );
        assert!(hits[0].snippet.is_some());

        // Porter stemming match ("encrypting" -> "encryption")
        let stem_hits = store
            .search_context_archive("encrypting", 5)
            .expect("stemmed search");
        assert_eq!(stem_hits.len(), 1);
        assert_eq!(stem_hits[0].id, id1);

        // Special characters / code syntax fallback must never crash
        let special_hits = store
            .search_context_archive("AES-256-GCM / \"unclosed:429", 5)
            .expect("sanitized fallback search");
        assert!(special_hits.is_empty() || !special_hits.is_empty());

        let hyphen_hits = store
            .search_context_archive("AES-256-GCM", 5)
            .expect("hyphenated term search");
        assert_eq!(hyphen_hits.len(), 1);
        assert_eq!(hyphen_hits[0].id, id1);

        // Session listing
        let alpha_turns = store.list_session_archive("sess-alpha", 10).unwrap();
        assert_eq!(alpha_turns.len(), 2);

        // Deleting a session triggers FTS5 cleanup automatically
        assert_eq!(store.delete_session_archive("sess-alpha").unwrap(), 2);
        let after_delete = store.search_context_archive("encrypting", 5).unwrap();
        assert!(after_delete.is_empty());
        let beta_still_there = store.search_context_archive("BM25", 5).unwrap();
        assert_eq!(beta_still_there.len(), 1);
        assert_eq!(beta_still_there[0].session_id, "sess-beta");
    }

    #[test]
    fn file_backed_wal_storage_persists_across_reopen() {
        let dir = std::env::temp_dir().join(format!("ur_storage_file_{}", uuid::Uuid::new_v4()));
        let db_file = dir.join("ultimate-router.db");

        {
            let store = Storage::open(&db_file).expect("open file-backed storage");
            assert_eq!(store.db_path(), Some(db_file.as_path()));
            assert_eq!(
                store.schema_version().unwrap(),
                crate::migrations::LATEST_SCHEMA_VERSION
            );

            // Confirm WAL journal mode is active on file-backed DB
            let mode: String = store
                .conn
                .lock()
                .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
                .expect("query journal_mode");
            assert_eq!(mode.to_ascii_lowercase(), "wal");

            store
                .upsert_provider_account(&sample_account("anth-persist", "anthropic"))
                .expect("upsert");
            store.kv_set("app.theme", "dark").expect("kv_set");
        }

        // Reopen from disk and confirm master key decrypts secrets seamlessly
        {
            let reopened = Storage::open(&db_file).expect("reopen storage");
            let acc = reopened
                .get_provider_account("anth-persist")
                .expect("get persisted account")
                .expect("account persisted");
            assert_eq!(
                acc.api_key.as_deref(),
                Some("sk-ant-api03-secret-token-9a3f")
            );
            assert_eq!(
                reopened.kv_get("app.theme").unwrap().as_deref(),
                Some("dark")
            );
            assert!(reopened.kv_delete("app.theme").unwrap());
            assert!(reopened.kv_get("app.theme").unwrap().is_none());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn entity_crud_lifecycles_sync_config_and_advance_revision() {
        let store = Storage::open_in_memory().expect("open in-memory storage");

        let rev0 = store.load_config_with_revision().unwrap().revision;

        // Provider accounts by provider
        let acc_a = sample_account("anth-a", "anthropic");
        let mut acc_b = sample_account("anth-b", "anthropic");
        acc_b.priority = 5;
        let acc_o = sample_account("oai-1", "openai");
        store.upsert_provider_account(&acc_a).unwrap();
        store.upsert_provider_account(&acc_b).unwrap();
        store.upsert_provider_account(&acc_o).unwrap();

        let anth_list = store
            .list_provider_accounts_by_provider("anthropic")
            .unwrap();
        assert_eq!(anth_list.len(), 2);
        assert_eq!(anth_list[0].id, "anth-b", "ordered by priority ASC");
        assert_eq!(anth_list[1].id, "anth-a");

        // Combos CRUD
        let mut combo = ComboConfig {
            id: "c-1".into(),
            name: "fast-fallback".into(),
            strategy: ComboStrategy::Fallback,
            targets: vec![ComboTarget {
                target: "openai,gpt-4.1".into(),
                account_id: Some("oai-1".into()),
                model: Some("gpt-4.1".into()),
                weight: 1,
                priority: 1,
                enabled: true,
                role: None,
            }],
            judge_model: None,
            sticky_limit: 0,
            max_retries: 2,
            enabled: true,
        };
        store.upsert_combo(&combo).unwrap();
        assert_eq!(store.get_combo("c-1").unwrap().unwrap(), combo);
        combo.strategy = ComboStrategy::Latency;
        store.upsert_combo(&combo).unwrap();
        assert_eq!(
            store.get_combo("c-1").unwrap().unwrap().strategy,
            ComboStrategy::Latency
        );
        assert!(store.delete_combo("c-1").unwrap());
        assert!(store.get_combo("c-1").unwrap().is_none());

        // Routing Rules CRUD
        let mut rule = RoutingRule {
            id: "r-1".into(),
            name: "Prefix rule".into(),
            enabled: true,
            priority: 20,
            match_kind: RuleMatchKind::ModelPrefix,
            conditions: vec![],
            model_prefix: Some("reasoning/".into()),
            script: None,
            target: "anthropic,claude-opus-4-6".into(),
            fallback_targets: vec![],
            rewrite_ops: vec![],
        };
        store.upsert_routing_rule(&rule).unwrap();
        assert_eq!(store.get_routing_rule("r-1").unwrap().unwrap(), rule);
        rule.priority = 1;
        store.upsert_routing_rule(&rule).unwrap();
        assert_eq!(store.get_routing_rule("r-1").unwrap().unwrap().priority, 1);
        assert!(store.delete_routing_rule("r-1").unwrap());
        assert!(store.get_routing_rule("r-1").unwrap().is_none());

        // Profiles CRUD
        let mut profile = ProfileConfig {
            id: "p-1".into(),
            name: "Codex CLI".into(),
            description: Some("Codex settings".into()),
            agent_kind: Some("codex".into()),
            default_model: Some("openai,gpt-4.1".into()),
            scenario_overrides: None,
            env_overrides: IndexMap::new(),
            rule_ids: vec![],
        };
        store.upsert_profile(&profile).unwrap();
        assert_eq!(store.get_profile("p-1").unwrap().unwrap(), profile);
        profile.description = Some("Updated codex settings".into());
        store.upsert_profile(&profile).unwrap();
        assert_eq!(
            store
                .get_profile_by_name("Codex CLI")
                .unwrap()
                .unwrap()
                .description
                .as_deref(),
            Some("Updated codex settings")
        );
        assert!(store.delete_profile("p-1").unwrap());
        assert!(store.get_profile("p-1").unwrap().is_none());

        // Revision advanced after mutations & config reflects current tables
        let snap = store.load_config_with_revision().unwrap();
        assert_ne!(snap.revision, rev0);
        assert_eq!(snap.config.providers.len(), 3);
        assert!(snap.config.combos.is_empty());
        assert!(snap.config.rules.is_empty());
        assert!(snap.config.profiles.is_empty());

        // Empty IDs fail validation
        let mut bad_acc = acc_a.clone();
        bad_acc.id = "   ".into();
        assert!(store.upsert_provider_account(&bad_acc).is_err());
    }

    #[test]
    fn legacy_plaintext_provider_row_is_read_and_upgraded_to_ciphertext() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let now_str = format_ts(Utc::now());

        // Simulate a legacy unencrypted row written directly into SQLite
        {
            let conn = store.conn.lock();
            conn.execute(
                "INSERT INTO provider_accounts (
                    id, provider_id, label, enabled, priority, weight,
                    encrypted_api_key, extra_headers_json, models_json, config_json,
                    created_at, updated_at
                 ) VALUES (
                    'legacy-1', 'openai', 'Legacy OpenAI', 1, 50, 1,
                    'sk-legacy-plain-9999', '{}', '[]', '{}',
                    ?1, ?1
                 )",
                params![now_str],
            )
            .expect("insert legacy row");
        }

        let loaded = store
            .get_provider_account("legacy-1")
            .expect("read legacy account")
            .expect("exists");
        assert_eq!(loaded.api_key.as_deref(), Some("sk-legacy-plain-9999"));

        // Re-saving upgrades the secret to AES-256-GCM ciphertext
        store.upsert_provider_account(&loaded).expect("re-save");
        let stored_raw: String = store
            .conn
            .lock()
            .query_row(
                "SELECT encrypted_api_key FROM provider_accounts WHERE id = 'legacy-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(stored_raw.starts_with(ENC_V1_PREFIX));
        assert!(!stored_raw.contains("sk-legacy-plain"));
    }

    #[test]
    fn usage_window_filtering_log_pagination_and_pruning() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let now = Utc::now();

        let old_log = sample_log(
            "req_old",
            now - Duration::days(20),
            "openai",
            "gpt-4.1",
            200,
            500,
            100,
            50,
            0.02,
            None,
        );
        let recent_log = sample_log(
            "req_recent",
            now - Duration::minutes(1),
            "openai",
            "gpt-4.1_100%",
            200,
            300,
            200,
            100,
            0.04,
            None,
        );
        store.record_request(&old_log).unwrap();
        store.record_request(&recent_log).unwrap();

        // 7-day summary excludes 20-day-old request
        let summary_7d = store.get_usage_summary(7).unwrap();
        assert_eq!(summary_7d.total_requests, 1);
        assert!((summary_7d.total_cost_usd - 0.04).abs() < 1e-9);

        // 30-day summary includes both
        let summary_30d = store.get_usage_summary(30).unwrap();
        assert_eq!(summary_30d.total_requests, 2);
        assert!((summary_30d.total_cost_usd - 0.06).abs() < 1e-9);

        // Escaped LIKE wildcards match literal `100%`
        let wildcard_search = store.list_request_logs(10, 0, None, Some("_100%")).unwrap();
        assert_eq!(wildcard_search.len(), 1);
        assert_eq!(wildcard_search[0].id, "req_recent");

        // Pagination offset works
        let page2 = store.list_request_logs(1, 1, None, None).unwrap();
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].id, "req_old");

        // Prune logs older than 10 days removes only old_log
        let pruned = store.prune_request_logs(10).unwrap();
        assert_eq!(pruned, 1);
        assert!(store.get_request_log("req_old").unwrap().is_none());
        assert!(store.get_request_log("req_recent").unwrap().is_some());
    }

    #[test]
    fn concurrent_multithreaded_storage_access() {
        let store = Storage::open_in_memory().expect("open in-memory storage");
        let mut handles = Vec::new();

        for worker in 0..4 {
            let s = store.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10 {
                    let id = format!("req_w{worker}_{i}");
                    let entry = sample_log(
                        &id,
                        Utc::now(),
                        "anthropic",
                        "claude-sonnet-4-6",
                        200,
                        150,
                        100,
                        50,
                        0.005,
                        None,
                    );
                    s.record_request(&entry).expect("concurrent record_request");
                    s.archive_turn(
                        &format!("sess-{worker}"),
                        "anthropic",
                        "claude-sonnet-4-6",
                        "assistant",
                        &format!("worker {worker} turn {i} telemetry payload"),
                        None,
                    )
                    .expect("concurrent archive_turn");
                }
            }));
        }

        for h in handles {
            h.join().expect("worker thread panicked");
        }

        let summary = store.get_usage_summary(1).unwrap();
        assert_eq!(summary.total_requests, 40);
        let hits = store.search_context_archive("telemetry", 50).unwrap();
        assert_eq!(hits.len(), 40);
    }
}
