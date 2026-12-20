# Ultimate Router — Developer & Packaging Makefile
# Run `make` or `make help` to list all available targets.

.DEFAULT_GOAL := help

CARGO          ?= cargo
PYTHON         ?= python3
NODE           ?= node
CATALOG_PATH   ?= crates/ur-providers/data/providers_catalog.json
CONSOLE_PATH   ?= crates/ur-gateway/assets/console.html
MACOS_DIST_DIR ?= dist
MACOS_ICON     ?= docs/assets/logo-mark.png

.PHONY: help build release desktop desktop-demo serve \
        fmt fmt-check clippy test verify-assets check \
        macos-app clean

define _UR_VERIFY_CATALOG_PY
import json
import sys
from pathlib import Path

catalog_path = Path(sys.argv[1])
with catalog_path.open("r", encoding="utf-8") as f:
    data = json.load(f)

if not isinstance(data, list):
    sys.exit(f"Expected JSON array in {catalog_path}, got {type(data).__name__}")

seen = set()
duplicates = []
for idx, entry in enumerate(data):
    if not isinstance(entry, dict):
        sys.exit(f"Entry #{idx} is not a JSON object")
    pid = entry.get("id")
    name = entry.get("name")
    if not isinstance(pid, str) or not pid.strip():
        sys.exit(f"Entry #{idx} has missing or invalid 'id'")
    if not isinstance(name, str) or not name.strip():
        sys.exit(f"Entry '{pid}' has missing or invalid 'name'")
    if pid in seen:
        duplicates.append(pid)
    seen.add(pid)

if duplicates:
    sys.exit(f"Duplicate provider IDs found ({len(duplicates)}): {duplicates[:10]}")

if len(seen) < 570:
    sys.exit(f"Expected at least 570 unique providers, found {len(seen)}")

print(f"OK: {catalog_path} — {len(seen)} unique providers (>= 570), 0 duplicate IDs.")
endef
export _UR_VERIFY_CATALOG_PY

define _UR_VERIFY_CONSOLE_PY
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

html_path = Path(sys.argv[1])
node_bin = sys.argv[2]
html = html_path.read_text(encoding="utf-8")

matches = list(
    re.finditer(r"<script\b([^>]*)>(.*?)</script>", html, re.DOTALL | re.IGNORECASE)
)
inline_scripts = [
    (m.group(1), m.group(2))
    for m in matches
    if not re.search(r'\bsrc\s*=', m.group(1), re.IGNORECASE)
]

if not inline_scripts:
    sys.exit(f"No inline <script> blocks found in {html_path}")

for idx, (attrs, body) in enumerate(inline_scripts):
    is_module = bool(re.search(r'\btype\s*=\s*["\']?module\b', attrs, re.IGNORECASE))
    ext = ".mjs" if is_module else ".js"
    with tempfile.NamedTemporaryFile(
        "w", suffix=ext, delete=False, encoding="utf-8"
    ) as tf:
        tf.write(body)
        temp_path = tf.name
    try:
        proc = subprocess.run(
            [node_bin, "--check", temp_path],
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            print(f"FAIL: script[{idx}] ({ext}) failed {node_bin} --check:", file=sys.stderr)
            print(proc.stderr, file=sys.stderr)
            sys.exit(proc.returncode)
        print(f"OK: {html_path} script[{idx}] ({ext}, {len(body)} bytes) passed {node_bin} --check.")
    finally:
        os.unlink(temp_path)
endef
export _UR_VERIFY_CONSOLE_PY

##@ Build & Run

build: ## Build all workspace crates (debug)
	$(CARGO) build --workspace

release: ## Build all workspace crates (release)
	$(CARGO) build --release --workspace

desktop: ## Launch native GPU Desktop Studio (ur-desktop)
	$(CARGO) run -p ur-desktop

desktop-demo: ## Launch Desktop Studio in deterministic overview scene
	$(CARGO) run -p ur-desktop -- --scene overview

serve: ## Start the Ultimate Router gateway server in the foreground
	$(CARGO) run -p ur-cli -- serve

##@ Quality & Verification

fmt: ## Format all Rust code with rustfmt
	$(CARGO) fmt --all

fmt-check: ## Check Rust formatting without modifying files
	$(CARGO) fmt --all -- --check

clippy: ## Run Clippy lints across all workspace targets (-D warnings)
	$(CARGO) clippy --workspace --all-targets -- -D warnings

test: ## Run full workspace test suite (-D warnings)
	RUSTFLAGS="-D warnings" $(CARGO) test --workspace

verify-assets: ## Validate providers_catalog.json and console.html inline JS
	@$(PYTHON) -c "$$_UR_VERIFY_CATALOG_PY" "$(CATALOG_PATH)"
	@$(PYTHON) -c "$$_UR_VERIFY_CONSOLE_PY" "$(CONSOLE_PATH)" "$(NODE)"

check: fmt-check clippy test verify-assets ## Run all checks (fmt-check, clippy, test, verify-assets)

##@ Packaging & Cleanup

macos-app: ## Build release ur-desktop and package Ultimate Router.app
	$(CARGO) build --release -p ur-desktop
	./scripts/package-macos-app.sh \
		--binary target/release/ur-desktop \
		--output-dir "$(MACOS_DIST_DIR)" \
		--icon "$(MACOS_ICON)"

clean: ## Remove Cargo build artifacts
	$(CARGO) clean

help: ## Show this help message
	@printf "Ultimate Router — Makefile targets\n\nUsage: make <target>\n"
	@awk '/^##@ / { printf "\n%s\n", substr($$0, 5); next } \
	      /^[a-zA-Z0-9_-]+:.*## / { \
		target = $$0; sub(/:.*/, "", target); \
		desc = $$0; sub(/^.*## /, "", desc); \
		printf "  %-16s %s\n", target, desc; \
	}' $(MAKEFILE_LIST)
	@printf "\n"
