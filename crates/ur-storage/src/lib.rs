//! Embedded SQLite WAL persistence layer for **Ultimate Router** (`ur-storage`).
//!
//! Provides AES-256-GCM encryption at rest (`SecretCipher`), idempotent versioned schema
//! migrations, thread-safe `Storage` with optimistic config revision locking, entity CRUD,
//! atomic request telemetry & daily aggregation, quota snapshots, and SQLite FTS5 Context Archive.

pub mod crypto;
pub mod migrations;
pub mod store;

pub use crypto::{
    ENC_V1_PREFIX, MASTER_KEY_FILENAME, SecretCipher, master_key_path, redact_secret, sha256_hex,
};
pub use migrations::{
    LATEST_SCHEMA_VERSION, MIGRATIONS, Migration, configure_connection, run_migrations,
};
pub use store::{
    ApiKeyRecord, CONFIG_KV_KEY, ConfigSnapshot, ContextArchiveHit, QuotaSnapshot,
    RequestLogDetail, Storage, TimeseriesPoint, redact_config_secrets, redact_provider_account,
};
