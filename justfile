set shell := ["bash", "-euo", "pipefail", "-c"]

check: fmt clippy test web

fmt:
    cargo fmt --all --check

clippy:
    cargo clippy --workspace --all-targets --locked -- -D warnings

test:
    cargo test --workspace --locked

web:
    cd web && npm ci && npm run check && npm run build
