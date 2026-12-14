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

ci: fmt-check lint test deny audit
