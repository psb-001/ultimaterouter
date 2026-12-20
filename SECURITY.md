# Security Policy

Ultimate Router handles high-value AI provider credentials, OAuth tokens, local coding-agent configurations, and live inference payloads. Security and local-first privacy are foundational architectural guarantees, not afterthoughts.

## Supported Versions

Security fixes and advisories are actively maintained for the current `1.x` release line:

| Version | Supported |
| :--- | :---: |
| `1.x` | Yes |
| `< 1.0.0` | No |

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues, pull requests, or discussions.**

Instead, report vulnerabilities privately through **GitHub Security Advisories**:

- **[Submit a Private Security Advisory](https://github.com/psb-001/ultimaterouter/security/advisories/new)**

### What to Include

To help us reproduce, triage, and remediate the issue quickly, please include:

- **Affected component / crate** (e.g., `ur-storage`, `ur-gateway`, `ur-translators`, `ur-routing`, `ur-agents`, `ur-cli`, `ur-desktop`, or `/ui`)
- **Affected version** (`ur --version` or commit SHA) and platform/OS
- **Clear reproduction steps** or a minimal proof-of-concept (with any personal API keys redacted)
- **Impact assessment** (what an attacker can read, modify, bypass, or execute)
- **Suggested remediation** (optional, if you already have a fix in mind)

### Disclosure & Response Timeline

- **Acknowledgment**: Within **48 hours** of receiving your advisory.
- **Initial Triage**: Within **5 business days**, including severity classification and confirmation of whether the issue is reproducible.
- **Remediation & Coordinated Disclosure**: We work privately with the reporter on a fix, release a patched version, and publish a GitHub Security Advisory crediting the reporter (unless anonymity is requested).

---

## Local-First Security Architecture

Ultimate Router is designed from the ground up to keep secrets, session context, and routing control on your own machine:

### 1. Loopback-Only Default Binding (`127.0.0.1`)

- By default, `ur-gateway` binds exclusively to `127.0.0.1:3456` (`ur_core::DEFAULT_HOST` / `DEFAULT_PORT`), preventing accidental LAN or WAN exposure.
- The active daemon service lease (`~/.ultimate-router/service.json`) is written atomically with owner-only `0600` permissions on Unix.
- When `server.api_key` or client `api_keys` are configured, gateway inference requests are authenticated using **constant-time comparison** (`constant_time_eq`) against `server.api_key` or **SHA-256 hex digests** (`api_keys.key_hash`) — plaintext client API keys are never persisted in SQLite. Scoped client keys can enforce per-key `allowed_models`, `allowed_providers`, `rpm_limit`, and `daily_budget_usd`.

### 2. AES-256-GCM Credential Encryption at Rest

- All provider credentials stored in `~/.ultimate-router/ultimate-router.db` (`api_key`, `oauth_access_token`, `oauth_refresh_token`, `cookie`, and secrets embedded in `kv_store.config_json`) are encrypted at rest by `ur_storage::SecretCipher` (`crates/ur-storage/src/crypto.rs`).
- **Ciphertext envelope**: `enc:v1:<base64(nonce_12B || ciphertext || gcm_tag_16B)>`, using authenticated **AES-256-GCM** with a cryptographically random 96-bit nonce per encryption call. Tampered ciphertexts or mismatched keys fail authentication immediately.
- **Master key protection**: `~/.ultimate-router/.master.key` (256-bit key) is created atomically via `OpenOptions::create_new(true)` + `sync_all()` with `0600` Unix permissions to prevent world-readable windows or concurrent creation races.

### 3. Atomic `.ur.bak`-Backed Agent Configuration Patching

- Every coding-agent auto-patcher in `ur-agents` (`crates/ur-agents/src/patcher.rs`) supports `--dry-run` previews and creates an adjacent `.ur.bak` backup (e.g., `settings.json.ur.bak`) before modifying an existing config file.
- File writes use an atomic temp-file-and-rename sequence (`atomic_write`) so crashes or interrupted runs never leave truncated or corrupted JSON/TOML/YAML agent configurations. Original configs can be restored cleanly at any time via `restore_agent_backup`.

### 4. Reversible PII Redaction Vault & Fail-Closed Guardrails

- **PII Redaction Vault (`ur_translators::PiiVault`)**: Opt-in per-request protection (`resilience.pii_redaction_enabled = true`) scrubs API keys/secrets (`<PII_SECRET_N>`), email addresses (`<PII_EMAIL_N>`), validated US SSNs (`<PII_SSN_N>`), Luhn-validated credit card numbers (`<PII_CC_N>`), and RFC 1918 private IPv4 addresses (`<PII_IP_N>`) before payloads leave the gateway.
  - Sensitive mappings live strictly in an ephemeral, per-request in-memory vault and are never written to disk or shared across requests; unknown or forged `<PII_...>` tokens fail closed and are never resolved outside the originating session.
  - Streaming responses use a lookahead-buffered detokenizer (`detokenize_stream_chunk`) that safely reconstructs tokens split across arbitrary SSE/NDJSON chunk boundaries.
- **Fail-Closed Rule Sandboxing & ReDoS Protection**: Declarative `Router.rules[]` expression scripts run inside a pure-Rust, zero-`unsafe` evaluator bounded at 4,096 characters, 512 tokens, AST depth 32, and 512 evaluation steps, failing closed on any syntax error or resource-budget exhaustion. Regex matchers cap compiled NFA size at 1 MiB (`MAX_REGEX_SIZE_LIMIT`) to mitigate ReDoS.

### 5. Pervasive Secret Redaction in Logs, Status, API, MCP & CLI

- Management REST endpoints (`/api/v1/*`), MCP resources (`ur://config`), config exports, and CLI commands (`ur status`, `ur providers`, etc.) pass secrets through `redact_secret` / `redact_config_secrets` (e.g., `sk-ant-...9a3f` or `****`).
- `SecretCipher`'s `Debug` implementation renders `[REDACTED]`, preventing accidental key material exposure in panic messages or trace logs.

---

## Operator Hardening Recommendations

If you deploy Ultimate Router outside a single-user workstation:

1. **Always set `server.api_key` or issue scoped client keys (`ur keys create`)** before binding `server.host` to a non-loopback interface (`0.0.0.0` or a LAN IP), and place TLS termination (e.g., Caddy, nginx, or Tailscale) in front of the gateway.
2. **Protect `~/.ultimate-router/.master.key` and `ultimate-router.db`** with strict filesystem permissions and exclude them from cloud sync folders or unencrypted backups.
3. **Audit external JS hooks**: `CUSTOM_ROUTER_PATH` executes a local Node.js script (with a 1,500 ms timeout) when explicitly configured. Only point `CUSTOM_ROUTER_PATH` at trusted, owner-writable scripts.
4. **Enable `pii_redaction_enabled`** when routing proprietary codebases or sensitive logs to third-party hosted LLM providers.
