set shell := ["bash", "-euo", "pipefail", "-c"]

# Minimum Rust line coverage, in percent. It only goes up.
coverage_min := "80"

check: fmt clippy doc test commits web e2e e2e-web

commits:
    scripts/check-commits-test.sh

fmt:
    cargo fmt --all --check

clippy:
    cargo clippy --workspace --all-targets --locked -- -D warnings

doc:
    RUSTDOCFLAGS=-Dwarnings cargo doc --workspace --no-deps --locked

test:
    cargo test --workspace --locked

coverage:
    cargo llvm-cov --workspace --locked --no-report
    cargo llvm-cov report --json --summary-only --output-path target/coverage.json
    scripts/coverage-summary.sh target/coverage.json {{coverage_min}}
    cargo llvm-cov report --fail-under-lines {{coverage_min}} >/dev/null || { echo "error: Rust line coverage is below {{coverage_min}}%" >&2; exit 1; }

web:
    cd web && npm ci && npm run check && npm run lint && npm run build

e2e: web
    cargo build --locked -p entertainarr
    scripts/e2e.sh

e2e-web: web
    cargo build --locked -p entertainarr
    scripts/e2e-web.sh
