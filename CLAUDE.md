# Hive – project rules

## Language

Everything is written in **English** from now on: code, identifiers, comments,
commit messages, branch names, pull requests, issues, issue comments, docs and
UI strings.

Existing German content (e.g. `docs/`, `src/ui_text.rs`, strings in
`crates/typst-gpui/src/preview.rs`, issues #1–#23) stays as it is until it is
touched; when you change a German file or string, translate it to English as
part of that change.

## Workflow: one branch and one pull request per feature

- Never commit directly to `main`.
- Every feature or fix gets its own branch, created from an up-to-date `main`:
  - `feat/<issue-number>-<short-slug>` for features, e.g. `feat/1-undo-redo`
  - `fix/<issue-number>-<short-slug>` for bug fixes
  - `chore/<short-slug>` / `docs/<short-slug>` for everything else
  - `chore/release-vX.Y.Z` for releases, created by
    `packaging/prepare-release.sh` (see `docs/releasing.md`; only the
    owner pushes release tags)
- Keep a branch to one feature; unrelated changes go into their own branch.
- When the work is done, push the branch and open a pull request against
  `main` with `gh pr create`:
  - Title in the style of the commits (`feat: …`, `fix: …`).
  - Description: what changed, why, how it was tested.
  - Reference the issue with `Closes #<number>`.
- Before opening the PR, these must pass (CI runs the same checks on
  Windows, macOS and Linux, see `.github/workflows/ci.yml`; code behind
  `#[cfg(target_os = …)]` for another OS is only checked there):
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - `cargo test --workspace --locked`
- Do not merge pull requests yourself; the owner reviews and merges.

## Commits

- Conventional commit prefixes: `feat:`, `fix:`, `refactor:`, `docs:`,
  `test:`, `chore:`.
- Small, focused commits; the message says why, not only what.
