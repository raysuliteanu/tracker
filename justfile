# List the available development workflows.
default:
    @just --list

# Install the tracker binary in Cargo's binary directory.
install:
    cargo install --path crates/tracker-cli

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo nextest run --workspace --no-tests=pass

# Advisories are checked by `audit`, which CI runs daily, not on pushes.
deny:
    cargo deny check bans licenses sources

audit:
    cargo audit
    cargo deny check advisories

# The CLI without the `sync` feature: lints, tests, leaves the generated JSON
# schema unchanged, and has no sync, crypto or network crates.
without-sync:
    #!/usr/bin/env bash
    set -euo pipefail
    # Building regenerates the schemas; both builds must write the same ones.
    cargo build -p tracker-cli
    mkdir -p target/schemas
    cp docs/json-schema.json docs/export-schema.json target/schemas/
    cargo clippy -p tracker-cli --all-targets --no-default-features -- -D warnings
    cargo nextest run -p tracker-cli --no-default-features --no-tests=pass
    cmp docs/json-schema.json target/schemas/json-schema.json
    cmp docs/export-schema.json target/schemas/export-schema.json
    if cargo tree -p tracker-cli --no-default-features -e normal | grep -E "tracker-(sync|crypto|proto)|ureq|rustls|ring "; then
        echo "the CLI without sync depends on the crates above" >&2
        exit 1
    fi

wasm-check:
    cargo check --target wasm32-unknown-unknown -p tracker-core -p tracker-crypto

# Enforce the crate dependency rules in docs/architecture.md §4.1.
crate-deps:
    scripts/check-crate-deps

# Run the server storage tests against a throwaway Postgres in Docker.
test-postgres:
    #!/usr/bin/env bash
    set -euo pipefail
    container="$(docker run -d --rm -e POSTGRES_PASSWORD=postgres -p 127.0.0.1::5432 postgres:18)"
    trap 'docker stop "$container" >/dev/null' EXIT
    port="$(docker port "$container" 5432/tcp | head -n 1 | cut -d: -f2)"
    until docker exec "$container" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; do sleep 0.2; done
    TRACKER_TEST_POSTGRES_URL="host=127.0.0.1 port=$port user=postgres password=postgres dbname=postgres" \
        cargo nextest run -p tracker-server --no-tests=pass

# Fuzz each target for SECONDS (requires mise's cargo-fuzz and the pinned nightly).
fuzz seconds="30":
    #!/usr/bin/env bash
    set -euo pipefail
    cd fuzz
    # cargo-fuzz defaults to the target it was built for, which is musl for
    # prebuilt Linux binaries; the sanitizers need the toolchain's own host.
    host="$(rustc +nightly-2026-11-15 -vV | sed -n 's/^host: //p')"
    for target in envelope keyring_record phrase; do
        mkdir -p "corpus/$target"
        cargo +nightly-2026-11-15 fuzz run --target "$host" "$target" "corpus/$target" "seeds/$target" -- -max_total_time={{seconds}}
    done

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

ci: fmt-check lint test deny crate-deps wasm-check without-sync
