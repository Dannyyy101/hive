# Releasing Hive

A release is a pull request that bumps the version, followed by a tag that
the owner pushes. GitHub Actions builds everything else and leaves a draft
release to check and publish.

```
packaging/prepare-release.sh X.Y.Z  →  PR "chore: release vX.Y.Z"  →  merge
                                                                        │
                   git tag -a vX.Y.Z && git push origin vX.Y.Z  ◀───────┘
                                        │
                                        ▼
   release.yml: verify → notices → build (Windows, macOS, Linux) → draft release
                                        │
                        owner checks the draft and clicks "Publish"
```

## Versions

- [Semantic Versioning](https://semver.org/). While Hive is `0.x`:
  `0.MINOR.0` for releases with new features, `0.MINOR.PATCH` for releases
  with only fixes.
- The version lives in one place: `version` under `[package]` in the root
  `Cargo.toml`. `markdown-gpui` and `typst-gpui` aren't published and keep
  their own versions.
- Tags are annotated, named `vX.Y.Z`, and point at a commit on `main`.

## 1. Prepare the release PR

Needs [git-cliff](https://git-cliff.org/) (`cargo install git-cliff` or
`brew install git-cliff`).

```sh
packaging/prepare-release.sh 0.2.0
```

The script:

- creates `chore/release-v0.2.0` from the latest `origin/main`,
- sets the version in `Cargo.toml` and updates only Hive's own entries in
  `Cargo.lock`. Don't run a plain `cargo update` here: it would undo the
  libc pin explained in `Cargo.toml`.
- adds a `## [0.2.0]` section at the top of `CHANGELOG.md`, built from the
  `feat:`, `fix:` and `perf:` pull request titles since the last tag.
  `chore:`, `refactor:`, `test:` and `docs:` are left out (`cliff.toml`).

Then:

1. Edit the new changelog section by hand: merge related entries, reword
   titles for users, move anything breaking to the top. That section is the
   text of the GitHub Release.
2. Commit it as `chore: release v0.2.0`, push the branch and open the PR.
   CI runs as usual, and the Release workflow does a dry run because
   `Cargo.toml` changed.

## 2. Tag

Once the PR is merged:

```sh
git switch main && git pull
git tag -a v0.2.0 -m "Hive 0.2.0"
git push origin v0.2.0
```

Only the owner tags, just as only the owner merges.

## 3. What the workflow does

`.github/workflows/release.yml` runs on the tag:

1. **verify** checks that the tag matches the `Cargo.toml` version, that
   the commit is on `main`, and that `CHANGELOG.md` has a section for the
   version. It then waits for CI on that commit and stops if CI failed.
2. **notices** collects the license texts of every bundled crate, font and
   icon set (`packaging/notices.py`, `cargo-about` with
   `packaging/about.toml`).
3. **build** runs `cargo build --release --locked` on each platform and packs
   the result with `packaging/package.sh`:

   | Archive | Contents |
   | --- | --- |
   | `hive-vX.Y.Z-windows-x86_64.zip` | `hive.exe` |
   | `hive-vX.Y.Z-macos-universal.zip` | `Hive.app` (Apple Silicon and Intel, ad hoc signed) |
   | `hive-vX.Y.Z-linux-x86_64.tar.gz` | `hive` |

   Every archive also contains `LICENSE` and `licenses/`.
4. **publish** creates a **draft** release for the tag. It contains the
   archives, a `SHA256SUMS` file, and the changelog section as notes.

The build is cold on a tag (the cache from pull requests isn't visible
there), so expect it to take about 30 minutes.

## 4. Publish

Open the draft under *Releases* and check it:

- the notes read well, and
- at least one archive starts: download it, unpack it and run it with a
  folder (`hive path/to/folder`, or `open Hive.app --args path/to/folder`).

Then click **Publish release**.

## When something goes wrong

- **The workflow fails before publishing.** Delete the tag
  (`git push origin :refs/tags/vX.Y.Z && git tag -d vX.Y.Z`), fix the
  problem in a normal PR, then tag the new commit on `main`.
- **The draft is wrong.** Delete the draft and the tag, then go on as above.
- **The release is already published.** Never move or reuse a published tag;
  people may have downloaded it. Release a new patch version instead.

## Dry runs

Pull requests that touch `release.yml`, `.github/actions/`, `packaging/`,
`cliff.toml`, `Cargo.toml` or `Cargo.lock` run the workflow without
`publish`. You can also start it by hand under *Actions → Release → Run
workflow*. The archives show up as artifacts of the run.

## Not done yet

- Code signing and notarization (Apple Developer ID, Windows Authenticode),
  so the builds open without a security warning.
- Installers (MSI/winget, DMG, Homebrew, AppImage/Flatpak) and auto-update.
