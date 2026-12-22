# Contributing

Thanks for your interest in improving Enforce Script LSP! Contributions of all sizes
are welcome: bug reports, documentation fixes, new checks, tests, editor integration
improvements and performance work.

## Reporting issues

Before opening a new issue, please:

1. Search existing issues/discussions to make sure it has not been reported already.
2. Provide a minimal reproduction: a small `.c`/`.layout` snippet (or a link to a
   minimal project), the exact query or editor action, and the expected vs actual
   result.
3. Include environment details that affect indexing: the LSP version/commit (or binary
   `sha256`), how the workspace is opened (root folder, `config.cpp` layout), relevant
   settings (`dependencyRoots`, defines profiles), and whether `dependencyRoots` point
   at vanilla/Expansion scripts.
4. Attach diagnostics/CLI output when possible, e.g.
   `python3 tools/lsp_query.py --root <project> --verbose diagnostics <file>`, and the
   relevant JSONL logs from `/var/logs/enforce-script-lsp/` (or `$ENFORCE_LSP_LOG_DIR`).
   Remove any private paths or data you do not want to share.

Bug reports and feature requests are also tracked in `feedback/` with a short
reproduction and resolution notes; feel free to follow the same format.

## Development setup

Requirements: Rust 1.85+ (the crate uses edition 2024) and Cargo (see `README.md`).

```bash
cargo build --release   # binary: target/release/enforce-script-lsp
cargo test              # unit/integration tests
cargo fmt               # format
cargo clippy            # lints (where available)
```

To try changes without touching an installed server, point the CLI or editor at the
fresh binary:

```bash
export ENF_LSP_BIN="$PWD/target/release/enforce-script-lsp"
python3 tools/lsp_query.py --root examples/tutorial-mod \
  diagnostics examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c
```

`examples/tutorial-mod` (and `examples/tutorial-deps`) is a small self-contained project
with expected diagnostics/navigation results documented in `TUTORIAL.md`.

## Making changes

- Keep changes focused: one logical fix/feature per pull request or commit.
- Add or update tests for behaviour changes (unit tests live next to the code in
  `#[cfg(test)]` modules; `tools/lsp_query.py` is handy for end-to-end checks).
- Keep the documentation in sync with behaviour (`README.md`,
  `docs/research/`, `AGENTS.md` for developer-facing details); the calibration matrix in
  `docs/research/operator-matrix-2026-12-22/` is the reference for operator rules.
- Avoid false positives: type checking and member validation are intentionally
  conservative for unknown/unindexed types, generic template parameters and overloads.
- If you change the persistent cache format, bump `FORMAT_VERSION` in `src/cache.rs`
  and update the cache tests.
- Write clear commit messages explaining *what* changed and *why* (imperative mood is
  fine, e.g. "Fix hover on inferred generic fields"). Mention user-visible behaviour
  changes and any new settings.

## Pull requests

- Describe the problem and the approach; link related issues or `feedback/` reports.
- Mention how you tested the change (`cargo test`, `tools/lsp_query.py`, editor smoke
  checks) and on which platform/editor when relevant.
- Be responsive to review comments; it is fine to ask questions or push back with
  reasoning.
- By contributing, you agree that your contributions are licensed under the project's
  license (see `LICENSE`).

## Code of conduct

Be respectful and constructive. Harassment, personal attacks or discriminatory
language will not be tolerated. Assume good faith and focus discussions on the code and
the user problem.

## Questions

If something in the code or setup is unclear, open a discussion/issue or check
`AGENTS.md`, `IMPLEMENTATION.md`, `TUTORIAL.md` and the notes under `docs/` first.
