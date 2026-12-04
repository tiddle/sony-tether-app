# Contributing

## Licence of your contribution

This project is MIT licensed. By opening a pull request you confirm two things:

1. You wrote the code, or you have the right to submit it.
2. You grant the project owner a perpetual, worldwide, royalty-free right to use, modify, and relicense your contribution, including under a different licence.

That second point is what keeps the option of a paid build open later. It is a short summary, not a formal Contributor Licence Agreement. If this project grows beyond a handful of contributors, replace this section with a real CLA.

## Hard rule: no vendor files

Never commit Sony headers, libraries, samples or documentation. The build reads `SONY_SDK_ROOT` from the environment. A pull request that adds vendor binaries or headers is rejected without review, because it would put the project in breach of Sony's licence.

## Before you open a pull request

```sh
cargo test
cargo check --workspace --all-targets
```

Both should be clean. If your change touches a camera path, say in the pull request which body and firmware you tested on. That is the only way a capability matrix row moves from `unverified` to `verified`.

## Code rules

- Nothing outside `crates/backend-sdk` may contain `unsafe`.
- Everything that crosses the `CameraBackend` trait must be plain, serialisable data.
- Unknown camera behaviour is `unverified`, never assumed to work.
- A disabled control in the UI must say why it is disabled.
- **Lint for the platform you ship, not the platform you are on.** CI lints and tests on
  Windows, so a warning that only exists in a `cfg(windows)` branch fails the build — and
  running the lint locally on Linux says everything is fine. Before pushing anything with
  platform-conditional code:

  ```sh
  cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
  cargo check --workspace --target x86_64-pc-windows-msvc
  ```

  This is not hypothetical: a parameter used only on Linux was an error on Windows, passed
  every local check, and turned CI red on the commit that was meant to be the release.

## Releasing: only when asked, and then several things at once

**Do not publish a release unless the owner asks for one.** Build the code, run the tests,
open a pull request — none of that needs a release.

Releases are deliberately batched. The reason is arithmetic: every release costs a
download, a camera, a person at the camera, and a round trip of "what did the log say".
Three fixes in one release cost one of those; three releases cost three. So changes
accumulate on `main` until they are worth testing together, and a release is an event
somebody asks for rather than a side effect of merging.

### A release is a commit and a workflow run

**1. Promote the changelog, and write the release notes.** Branch from an up-to-date
`main` and make two edits in one commit: give the new changelog notes a heading that
matches the tag, and fill in `RELEASE-NOTES.md` (see *The release notes* below). Merge it
through a pull request.

```sh
git checkout main && git pull
git checkout -b release/0.2.0-beta.11
# CHANGELOG.md:      wrap the new notes under:  ## 0.2.0-beta.11 — <one line>
# RELEASE-NOTES.md:  what changed, what is untested, how to install, the Windows warning
git add CHANGELOG.md RELEASE-NOTES.md
git commit -m "Promote the changelog to 0.2.0-beta.11"
git push -u origin release/0.2.0-beta.11
gh pr create --base main --title "Release 0.2.0-beta.11"
```

Merge it once CI is green. That merge commit is what the release will point at.

**2. Cut it from `main`.**

```sh
gh workflow run release.yml --ref main \
  -f build=sdk -f tag=v0.2.0-beta.11 -f publish=true
gh run watch
```

`--ref main` is not optional. The workflow creates the tag at the commit it ran on, so
running it from a stale branch tags the wrong code.

The workflow fetches Sony's SDK, builds the shim against it, packages the runtime files
with the app, smoke-tests the zip it built, and publishes it with `checksums.txt`.

`-f build=stub` makes the interface-only pre-release instead. It cannot tether, and its
name says so.

### Versioning

`[workspace.package] version` stays at the base (`0.2.0`) through the pre-release series;
the **tag** carries the suffix (`v0.2.0-beta.11`). The workflow stamps the tag into the
binary as `TETHER_BUILD_TAG`, so the window title and `--version` name the exact build.
Raise the workspace version to `0.2.0` in the same commit that ends the series.

### Test it before it is public

- CI proves the package loads and finds its own camera files. It cannot prove tethering:
  no runner has a camera.
- `-f publish=false` uploads a workflow artifact and creates no release. Dispatch that
  first, test it on the camera, and only then dispatch again with `publish=true`.
- If a published build turns out to be wrong, delete the release and its tag, fix the
  code, and cut a new tag. Never reuse a tag.

### The release notes

The notes come from `RELEASE-NOTES.md`, filled in by the release pull request. Write what
the person downloading the zip needs: what changed, what is not tested yet, and how to
install. A release whose notes are a generated commit list tells them nothing.

The publish step appends a `### Checksums` section with the SHA256 of every zip, because
that cannot be written before the build exists. The `notes` input of the workflow names
the file and defaults to `RELEASE-NOTES.md`; the step refuses to publish if the file is
missing or empty, so a release without notes fails rather than shipping a stub.

**One release, one user-facing story.** If the notes need three headings called "also fixed
this", the changes were not related enough to ship together.

**Mention the Windows warning.** Every release triggers SmartScreen, because the app is
unsigned. A release whose notes do not say so gets its first reply as "is this a virus?".
Point at [docs/windows-warning.md](docs/windows-warning.md); the SHA256 it should carry is
in the checksums section the publish step appends.

## Reporting a tethering bug

Include the app's log line for the connected body: model, firmware, and SDK version. Without those three, a tethering bug is not reproducible.