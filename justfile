# List the available development workflows.
default:
    @just --list

# Install the tracker binary in Cargo's binary directory.
install:
    cargo install --path crates/tracker-cli

# Install the installed tracker's shell completions (zsh, bash or fish), into DIR if given.
completions shell dir="":
    #!/usr/bin/env bash
    set -euo pipefail
    shell="{{shell}}"
    command -v tracker >/dev/null || { echo "tracker is not on PATH; run just install first" >&2; exit 1; }
    dir="{{dir}}"
    case "$shell" in
        zsh)
            if [[ -z "$dir" ]]; then
                for candidate in "$HOME/.zsh/completions" "$HOME/.zfunc"; do
                    if [[ -d "$candidate" ]]; then dir="$candidate"; break; fi
                done
            fi
            [[ -n "$dir" ]] || { echo "no zsh completions directory found; give one on your fpath: just completions zsh <dir>" >&2; exit 1; }
            file="$dir/_tracker" ;;
        bash) file="${dir:-${XDG_DATA_HOME:-$HOME/.local/share}/bash-completion/completions}/tracker" ;;
        fish) file="${dir:-${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions}/tracker.fish" ;;
        *) echo "unknown shell $shell; use zsh, bash or fish" >&2; exit 1 ;;
    esac
    mkdir -p "$(dirname "$file")"
    tracker completions "$shell" > "$file.tmp"
    mv "$file.tmp" "$file"
    echo "wrote $file for $(tracker version)"
    if [[ "$shell" == zsh ]]; then
        echo "start a new shell, or run: rm -f ~/.zcompdump* && exec zsh"
    fi

# Test the Neovim plugin in headless Neovim against a fresh debug build.
nvim-test:
    cargo build -p tracker-cli
    TRACKER_BIN="$PWD/target/debug/tracker" nvim --headless -u NONE -l editors/nvim/tests/run.lua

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

# Checks lints and tests, that the JSON schemas are unchanged, and that no
# sync, crypto, network or TUI crates are linked.
# Build the CLI with no optional features: no `sync`, no `tui`.
without-features:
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
    if cargo tree -p tracker-cli --no-default-features -e normal | grep -E "tracker-(sync|crypto|proto|tui)|ureq|rustls|ring |ratatui|crossterm"; then
        echo "the CLI without optional features depends on the crates above" >&2
        exit 1
    fi

# The API docs build without warnings (broken links, bare URLs).
# `just doc open` also opens them in the browser.
doc open="":
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{open}}" in
        "") flag=() ;;
        open) flag=(--open) ;;
        *) echo "usage: just doc [open]" >&2; exit 2 ;;
    esac
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps ${flag[@]+"${flag[@]}"}

wasm-check:
    cargo check --target wasm32-unknown-unknown -p tracker-core -p tracker-crypto --features tracker-crypto/sharing

# Enforce the crate dependency rules in docs/architecture.md §4.1.
crate-deps:
    scripts/check-crate-deps

# Check the GitHub Actions workflows (.github/actionlint.yaml; mise install provides actionlint).
actionlint:
    actionlint .github/workflows/*.yml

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
    # Every [[bin]] in fuzz/Cargo.toml, so a new target cannot be left out.
    # Assigned first, so that set -e stops on a failure.
    targets="$(cargo +nightly-2026-11-15 fuzz list)"
    # A crash stops only its own target, so it cannot hide one in another.
    failed=()
    for target in $targets; do
        mkdir -p "corpus/$target"
        cargo +nightly-2026-11-15 fuzz run --target "$host" "$target" "corpus/$target" "seeds/$target" -- -max_total_time={{seconds}} \
            || failed+=("$target")
    done
    if (( ${#failed[@]} > 0 )); then
        echo "fuzz targets that failed: ${failed[*]}; inputs are in fuzz/artifacts" >&2
        exit 1
    fi

# Back up the log, then empty the store; the next command creates a new Inbox.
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

# Summarize daily dogfood activity and open bugs from the local operation log.
dogfood-status:
    python3 scripts/dogfood-status.py --start 2026-12-13 --days 7

# Run tracker sync now on both devices first.
# Compare this device's state with HOST's over ssh, to check sync converged (TRK-56).
sync-compare host:
    #!/usr/bin/env bash
    set -euo pipefail
    dir="$(mktemp -d)"
    trap 'rm -rf "$dir"' EXIT
    tracker export --format state > "$dir/here.json"
    # A non-interactive ssh shell may not have cargo's bin directory on PATH.
    ssh "{{host}}" 'PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH" tracker export --format state' > "$dir/there.json"
    python3 scripts/compare-state.py "$dir/here.json" "$dir/there.json" --labels "$(hostname -s)" "{{host}}"

# Compare the state of two stores, given as TRACKER_HOME directories, such as
# a store and a new store that its state export was imported into (TRK-348).
# Owners and assignees that are each store's own person count as the same.
# Only exports: a store of this tracker's schema is not changed, and a
# directory without a store is refused, not given a new one.
compare-stores old new tracker="tracker":
    #!/usr/bin/env bash
    set -euo pipefail
    for home in "{{old}}" "{{new}}"; do
        if [[ ! -f "$home/tracker.sqlite3" ]]; then
            echo "no Tracker store in $home" >&2
            exit 2
        fi
    done
    dir="$(mktemp -d)"
    trap 'rm -f "$dir/old.json" "$dir/new.json"; rmdir "$dir"' EXIT
    TRACKER_HOME="{{old}}" "{{tracker}}" export --format state > "$dir/old.json"
    TRACKER_HOME="{{new}}" "{{tracker}}" export --format state > "$dir/new.json"
    python3 scripts/compare-state.py "$dir/old.json" "$dir/new.json" --labels "{{old}}" "{{new}}"

# Run the M0 latency check on the host using a synthetic dataset.
test-scale:
    cargo test --release --locked -p tracker-cli --test scale -- --ignored --nocapture

# Run M0 latency and M1 historical replay in an isolated Linux container.
docker-test:
    docker build -f Dockerfile.test -t tracker-test:local .
    docker run --rm --network none -e TRACKER_SCALE_TASKS tracker-test:local

# Run the system tests: the real CLI and relay syncing in Docker (tests/system).
# Not part of `ci`. Name scenarios to run only those; --list shows them, and
# --keep leaves the last stack up for debugging.
system-test *args:
    python3 tests/system/run.py {{args}}

# Run line-coverage check manually (requires cargo-llvm-cov >= 0.9.3 and llvm-tools).
coverage:
    cargo llvm-cov --locked --fail-under-lines 90

ci: fmt-check lint test deny crate-deps doc wasm-check without-features actionlint

# Check that the commits in RANGE are conventional commits of a type the changelog knows (cliff-lint.toml).
commit-lint range="origin/main..HEAD":
    git-cliff --config cliff-lint.toml --output /dev/null {{range}}
