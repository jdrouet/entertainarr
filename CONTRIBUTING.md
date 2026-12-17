# Contributing to entertainarr

## Outside contributors

- Open an issue, or pick an accepted one, before you start. Link it in the PR (`Closes #<n>` or `Part of #<n>`). A PR with no linked issue is closed with a pointer to this file.
- Commit subjects and the PR title use conventional commits: `type(scope): description`. Allowed types are feat, fix, docs, chore, refactor, test, ci, build, perf, style and revert. A `!` before the colon marks a breaking change. CI checks the title and every non-merge commit in the PR, and names any subject that fails. To check locally, pipe `git log --no-merges --format=%s upstream/main..HEAD` into `scripts/check-commits.sh`, where `upstream` is this repository.
- Sign every commit, with GPG or SSH ([how to sign commits](https://docs.github.com/en/authentication/managing-commit-signature-verification/signing-commits)). `main` accepts only signed commits.
- Keep PRs small (see Small PRs below), and run `just check` before you push. It is the CI gate.
- `main` only changes through pull requests that pass the `check` job.

The glossary is in `CONTEXT.md` and the decisions are in `docs/adr/`. Use the glossary's terms in code, issues and PRs.

## Architecture

Hexagonal, enforced by crates (ADR-0002):

- `crates/core` holds the domain, the use cases and the port traits. It has no I/O, no async runtime and no adapter dependency. The clock and randomness are passed in from outside.
- Adapter crates (`sqlite`, `http`, and the ones to come) implement ports and depend on `core`, never on each other.
- The binary (`crates/entertainarr`) only reads configuration, builds adapters and wires them in. Entry points (binary, route handlers) call use cases. They contain no policy, and they never call adapter methods beyond construction.

## Small PRs

- A story ships as a series of small PRs, normally one per plan task. Each PR is green and safe to merge on its own, and leaves `main` working.
- Aim for under about 400 changed lines per PR, not counting lockfiles and generated files. Split anything bigger.
- Every PR except the story's last says `Part of #<n>`. The last says `Closes #<n>`.
- Open each PR against `main` once the previous one has merged. Do not stack PRs.

## Tests

- Every behaviour change comes with a test that fails before the change. The PR shows that red run.
- Use cases are tested in `core` with in-memory fakes of their ports. Adapters are tested against the real thing: SQLite in a temporary file, HTTP routes through the router. Each user-facing flow keeps an end-to-end check in `scripts/e2e.sh` (HTTP level) and a Playwright test (browser level). Playwright always runs in its Docker image, never on the host.
- Tests name the behaviour they check (`wrong_password_creates_no_session`), not the function they call.
- Bug fixes start with a test that reproduces the bug.

Run the browser suite with `just e2e-web`. It needs Docker and Node. It builds the app, starts it on a temporary configuration and database, and runs `web/e2e/` in the `mcr.microsoft.com/playwright` image. The image tag matches the installed `@playwright/test` version. The report is in `web/playwright-report/`. CI uploads it, with traces, when the check fails. `just check` includes the suite.

## Coverage

CI fails when the line coverage of the Rust workspace is below the minimum. The minimum is `coverage_min` in the `justfile`, and starts at 80%. The CI job summary shows the total and each crate's line coverage. Web (Svelte) code is not measured yet. Do not exclude code from the measurement to pass the check.

The minimum only goes up. At each sprint review, the PM reads the coverage on `main`. If it is at least 5 points above the minimum, the PM files a chore to raise the minimum to that coverage rounded down to the nearest whole 5. The minimum never goes down without a recorded user decision.

To run the check locally, install the tool once with `cargo install cargo-llvm-cov --locked`, then run `just coverage`. The `llvm-tools-preview` component it needs comes with the toolchain from `rust-toolchain.toml`. To try another minimum without editing the file, run `just coverage_min=85 coverage`.

## Idiomatic Rust

- No `unwrap`, `expect`, `panic!` or `todo!` outside tests and provably unreachable cases. Return errors instead.
- Each crate defines typed errors (`thiserror` in libraries). `anyhow`-style catch-all errors are only allowed in the binary.
- Prefer newtypes for identifiers and validated values (`Username`, `TmdbId`) over bare `String` or `i64`.
- Borrow rather than clone. Take `&str` or `impl AsRef<…>` at boundaries, and return owned values.
- An `#[allow(…)]` is not acceptable. Use `#[expect(…, reason = "…")]`, and only when the lint is wrong for that line.
- Every crate opts in to the workspace lints with `[lints] workspace = true`.

## Web (Svelte)

- TypeScript in strict mode. ESLint and Prettier must pass with no warnings.

## Gate

`just check` is the gate, and CI runs the same command with `RUSTFLAGS=-Dwarnings`, followed by `just coverage`. Judge it by its exit status, never by the last lines of its output.

## Git

- Commit subjects and PR titles use conventional commits (`type(scope): …`).
- PRs merge with a merge commit, never a squash or rebase.
- No AI attribution in commits, PRs or comments.
