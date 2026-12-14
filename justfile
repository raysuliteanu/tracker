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
    cargo check --target wasm32-unknown-unknown -p tracker-core

ci: fmt-check lint test deny audit wasm-check
