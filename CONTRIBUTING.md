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

When one is asked for:

```
gh workflow run release.yml -f build=sdk -f tag=v0.2.0-beta.3 -f publish=true
```

Then write the release notes properly rather than leaving the generated commit list: what
changed, what is not tested yet, how to install, and the checksum of the zip. A release
whose notes are a list of commit subjects tells the person downloading it nothing.

**One release, one user-facing story.** If the notes need three headings called "also fixed
this", the changes were not related enough to ship together.

**Mention the Windows warning.** Every release triggers SmartScreen, because the app is
unsigned. A release whose notes do not say so gets its first reply as "is this a virus?".
Point at [docs/windows-warning.md](docs/windows-warning.md) and give the SHA256 of the zip,
which the publish step already writes to `checksums.txt`.

## Reporting a tethering bug

Include the app's log line for the connected body: model, firmware, and SDK version. Without those three, a tethering bug is not reproducible.