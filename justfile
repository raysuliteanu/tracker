# Install the tracker binary in Cargo's binary directory.
install:
    cargo install --path crates/tracker-cli

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo nextest run --workspace --no-tests=pass

deny:
    cargo deny check

audit:
    cargo audit

wasm-check:
    cargo check --target wasm32-unknown-unknown -p tracker-core -p tracker-crypto

# Enforce the crate dependency rules in docs/architecture.md §4.1.
crate-deps:
    scripts/check-crate-deps

# Back up the log, then start dogfood with an empty Inbox and texeron project.
dogfood-reset:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "${TRACKER_HOME:-}" != "" ]]; then
        home="$TRACKER_HOME"
    elif [[ "$(uname -s)" == "Darwin" ]]; then
        home="$HOME/Library/Application Support/tracker"
    else
        home="${XDG_DATA_HOME:-$HOME/.local/share}/tracker"
    fi
    backup_dir="$(mktemp -d "${TMPDIR:-/tmp}/tracker-before-reset.XXXXXX")"
    backup="$backup_dir/log.json"
    tracker export --format log > "$backup"
    echo "backup: $backup"
    rm -f "$home/tracker.sqlite3" "$home/tracker.sqlite3-wal" "$home/tracker.sqlite3-shm"
    tracker project add texeron
    tracker config set default_project texeron

# Summarize daily dogfood activity and open bugs from the local operation log.
dogfood-status:
    python3 scripts/dogfood-status.py --project texeron --start 2026-12-13 --days 7

# Run the M0 latency check on the host using a synthetic dataset.
test-scale:
    cargo test --release --locked -p tracker-cli --test scale -- --ignored --nocapture

# Run M0 latency and M1 historical replay in an isolated Linux container.
docker-test:
    docker build -f Dockerfile.test -t tracker-test:local .
    docker run --rm --network none -e TRACKER_SCALE_TASKS tracker-test:local

# Run line-coverage check manually (requires cargo-llvm-cov >= 0.9.3 and llvm-tools).
coverage:
    cargo llvm-cov --locked --fail-under-lines 90

ci: fmt-check lint test deny audit crate-deps wasm-check
