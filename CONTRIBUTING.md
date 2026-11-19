# Contributing to yqlc

## Before you start

- `docs/SPEC.md` is the source of truth for the language. A syntax change updates the spec first.
- `docs/ARCHITECTURE.md` describes the code layout, the tests and the core language rules.
- Open an issue before a large change, so the design can be agreed first.

## Checks

Every pull request must pass the same checks as CI:

```sh
cargo test --locked --no-fail-fast
cargo clippy --locked --all-targets -- -D warnings
cargo run --quiet -- fmt --check examples docs
cd editors/vscode && npm ci && npm test   # when the editor files change
```

- Behavior changes update `docs/BOOK.md`; its `yql` blocks are compiled by `tests/book.rs`.
- A new error code needs an explanation in `src/explain.rs`.
- A bug fix adds a test to `tests/regressions.rs`.
- Run `cargo run -- fmt examples docs` after editing examples or docs.

## License of contributions

yqlc is licensed under the Business Source License 1.1 (`LICENSE`).
By submitting a contribution, you confirm that you have the right to submit it, and you agree that
the Licensor (Yazdan Samari) may distribute it under the project's license, its Change License,
and any other license, including commercial licenses.
