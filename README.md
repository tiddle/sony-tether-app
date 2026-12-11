# Sony tether app

A desktop app that tethers a Sony A7 camera — over a USB cable or over Wi-Fi — releases the
shutter from the computer, and saves every photograph straight to a folder as it is taken.

**Status: beta.** Verified on a Sony A7 IV with firmware 6.02, over both a cable and
Wi-Fi. See [docs/verification.md](docs/verification.md) for what was tested on real
hardware and what was not.

| Works | Does not work |
|---|---|
| Connect over USB or Wi-Fi | **Live view.** Shelved; see below |
| Fire the shutter from the app | Burst or bracketed capture from the app |
| Every new shot fetched automatically — **the small copy by default**, the full-size file if you ask for it | Deleting or rating on the camera |
| The shot on screen in about a second, from a copy the camera renders for a screen | |
| **Full-screen view of each shot as it arrives**, for whoever is watching — Escape comes back | |
| The log written beside the app, so a failure can be reported | |

**Live view is shelved, not solved.** Five releases and four theories produced no picture,
while Sony's own `getLiveViewAndOSD.exe` streams from the same camera on the same machine.
The fault is ours, but it is a rabbit hole, and the app is useful without it. The code and
the notes are kept in [docs/live-view.md](docs/live-view.md).

![The app as it stands](docs/screenshot.png)

The window above is version 0.2.0 on a development machine that has no Sony SDK, which is
why the red line is there: the app says what it cannot find rather than failing silently.
A packaged release carries Sony's libraries, and that line does not appear. The side panel
holds the folder, the wireless credentials and the capture list; the log is the same text
that is written to `log.txt` beside the executable.

## Target

- Camera: Sony A7 IV (`ILCE-7M4`), firmware 6.02.
- Platform: Windows 10/11, x64.
- Camera control: [Sony Camera Remote SDK](https://developer.sony.com/develop/cameras/), which you must obtain yourself.

## Before it can talk to a camera

Two things are outside this repository.

1. **Sony's SDK.** Register as a Sony developer, accept their licence, and download the Camera Remote SDK. You need the Windows x64 build.
2. **A camera in the right mode.** Set the A7 IV's USB connection mode to **Remote
   Shooting** (`Setup → USB → USB Connection Mode`). Do not use USB Streaming. The app
   prints these steps in the log when it cannot find a camera, and
   [docs/windows-setup.md](docs/windows-setup.md) has them with the driver install.

Then point the build at the SDK:

```powershell
setx SONY_SDK_ROOT "C:\path\to\extracted\CrSDK"
```

At runtime the app looks for a directory holding `manifest.json` and the shim. The first
of these that exists wins:

1. `TETHER_SDK_DIR`, if set.
2. `sdk_dir` in `tether.toml`. A relative path here is relative to the executable.
3. The executable's own folder, if it holds a `manifest.json`. This is what a package
   built with Sony's libraries looks like.
4. `sdk/` beside the executable.
5. `sdk/` in the working directory, for development.

See [docs/sdk-layout.md](docs/sdk-layout.md).

Without that variable the app still builds, because the shim is loaded at runtime rather than linked. It starts and says which SDK directory it looked in and what it found. It cannot tether, and a package with no shim is refused at packaging time rather than shipped by accident.

## Build

Install Rust with [rustup](https://rustup.rs), using the MSVC toolchain and the Visual Studio C++ build tools:

```powershell
rustup default stable-msvc
cargo build --release
cargo test
cargo run -p tether-app
```

The binary is `target\release\tether-app.exe`.

## Building the SDK shim

The app talks to the camera through a small C++ shim, loaded at runtime. Building
it needs Sony's SDK:

```powershell
$env:SONY_SDK_ROOT = "C:\path\to\sdk"   # contains include/CRSDK and lib
cargo xtask shim
```

The app itself never needs the SDK to *build*: without it, it still starts and says
what is missing. See [docs/m1-binding.md](docs/m1-binding.md).

## Release build

```powershell
cargo xtask release
```

This builds in release mode and writes a zip to `dist/`, prints its SHA-256, and adds a `BUILD-INFO.txt` stating whether the build can tether, plus a `START-HERE.txt` with the three steps for whoever is handed the zip.

| What you want | Command |
|---|---|
| A build that can drive a camera | `cargo xtask shim` first, then `cargo xtask release` |
| The same, with Sony's libraries inside the zip | add `--bundle-sdk <sdk dir>` |
| A packaging test with no SDK | `cargo xtask release --allow-stub` |

What decides whether a package can tether is **the shim**, not the SDK at build
time: the app builds without the SDK because the shim is loaded at runtime. Build
the shim with `cargo xtask shim`, and `release` finds it in `target/shim`.

Without a shim the tool refuses to package, so a build that cannot tether cannot be
published by accident. `--allow-stub` overrides that, and the artifact is then
named `...-stub` with the warning in its `BUILD-INFO.txt`.

Sony's licence **permits** shipping their runtime libraries inside your application,
with conditions. [docs/licence.md](docs/licence.md) records what they are; the two
that matter in code are the first-run notices the app shows before it can be used,
and never bundling their headers, samples or documentation.

A package built without `--bundle-sdk` works too, and asks the user for `sdk_dir` in
`tether.toml` instead. See [docs/sdk-layout.md](docs/sdk-layout.md).

The CI release job therefore passes `--bundle-sdk` unconditionally, on a public
repository as much as a private one: the grant covers an artifact anyone may
download. Only the runtime files go in. The headers, samples and documentation that
Sony's agreement forbids redistributing are never copied.

## Publishing a release

Releases are cut by hand from `main`, and only when asked. The full process — promoting
the changelog, the dry run, versioning and the release notes — is in
[CONTRIBUTING.md](CONTRIBUTING.md#releasing-only-when-asked-and-then-several-things-at-once).
In short:

```powershell
gh workflow run release.yml --ref main -f build=sdk -f tag=v0.2.0-beta.11 -f publish=true
```

`build=sdk` publishes a working release with Sony's runtime files bundled, built by a
hosted Windows runner that downloads the SDK from Sony. The SDK is never committed.
`build=stub` publishes a pre-release that cannot tether. Both run the tests first, so a
red build cannot reach the release page.

## Installing it on the computer that takes the photographs

**Nothing is built on that machine.** No Rust, no CMake, no Visual Studio, no Sony
SDK. It downloads one zip and runs it.

1. Download `tether-app-<version>-windows-x86_64.zip` from
   [Releases](https://github.com/tiddle/sony-tether-app/releases).
2. Unzip it somewhere permanent and keep the folder together. Sony's libraries are
   loaded from beside `tether-app.exe`, so the files must stay in the same folder.
3. Run `tether-app.exe`. **Windows will warn you the first time** — the app is not code
   signed, so SmartScreen has nothing to vouch for it. See
   [docs/windows-warning.md](docs/windows-warning.md) for what that means, how to check the
   download's checksum before running it, and the signing options.
   `START-HERE.txt` in the folder repeats these steps.
4. The first launch shows three notices, which are a condition of Sony's licence.
   Accept them once.
5. Install the camera driver once — [docs/windows-setup.md](docs/windows-setup.md),
   two camera menu settings and one command.

The zip already contains Sony's runtime libraries, so there is nothing else to
fetch. Building is for development, and happens either in CI
(`.github/workflows/release.yml`) or on a machine that has the toolchain.

## Settings

The app keeps its settings in `tether.toml`. You can say where that file lives:

| Where | When it is used |
|---|---|
| `--config <file>` | Use exactly this file |
| `--config-dir <folder>` | Keep settings in this folder, as `tether.toml` |
| `TETHER_CONFIG`, then `TETHER_CONFIG_DIR` | The same two things for scripts |
| Beside the executable | If present. This is what a portable install looks like |
| `%APPDATA%\tether-app\tether.toml` | Default on Windows |
| `~/.config/tether-app/tether.toml` | Default elsewhere |

The first one named wins, and the settings file in use is printed in the log at
startup. To keep a whole install — app, settings and photographs — on one drive:

```
tether-app.exe --config-dir D:\Tether
```

That creates `D:\Tether\tether.toml` if it is not there yet, so you have a file to
edit. `tether-app --help` lists the options.

```toml
# where Sony's Camera Remote SDK files live
sdk_dir = "C:\\CrSDK\\SimpleCli\\external\\crsdk"

# where captures are saved
download_dir = "D:\\Photos\\2026-11-30-wedding"

# whether the log panel starts visible
show_log = true
```

`sdk_dir` is the important one. **It is how a build that ships without Sony's
libraries finds them**, which is why bundling them is optional rather than required.

`download_dir` is where photographs go. Leave it out and they land in a `captures`
folder beside the app. A relative path is taken as relative to the executable, not to
wherever you happened to start the app — so an install on a memory stick behaves the
same from Explorer, from a shortcut, and from a terminal.

Files keep the names the camera gave them, so a photograph on disk can be matched to
the one on the card. The small copy is saved as `<number>-small.jpg`; a collision adds
`-1`, `-2`, and so on rather than overwriting.

Change the folder in the Session panel and press **Save settings**. The folder is
created when the app starts, so a path that cannot be used says so at once rather than
at the moment of a shot.

The environment variables `TETHER_SDK_DIR` and `TETHER_CONFIG` still work, and still
win over the file, because scripting and CI need them.

## Layout

| Path | What it is |
|---|---|
| `apps/tether-app` | The egui window, its modules, and the command line |
| `apps/tether-app/src/transfers.rs` | The copy queue, its one worker, and the retry/pause/matching rules. No window, so tested without one |
| `apps/tether-app/src/connection.rs` | The connection state machine. No window, so tested without one |
| `apps/tether-app/src/review.rs` | The Last capture tab: decode one file, keep it in a texture |
| `crates/camera-core` | Backend trait, event types, session and filename rules, capability matrix. No vendor code |
| `crates/backend-sdk` | The only crate that touches Sony's SDK. C++ shim lives in `native/` |
| `crates/camera-core/data/cameras.json` | The capability matrix: what is known per body, per feature |
| `docs/sdk-layout.md` | How the app finds Sony's SDK at runtime, and why |
| `docs/m1-binding.md` | The SDK binding: the C ABI, call sequences, Windows traps |
| `docs/windows-setup.md` | The photographer-facing setup page. No build tools mentioned, on purpose |
| `docs/wireless.md` | The camera-side steps for both wireless modes, and what to check when it does not work |
| `docs/adjustments.md` | Photo adjustments: what is asked for, what it costs, and why raw development is declined |
| `docs/verification.md` | What proves what, and the rules that came out of three broken releases |
| `crates/backend-sdk/native/` | The C++ shim: the only code that touches Sony's headers |

Read [PLAN.md](PLAN.md) for scope, acceptance criteria, milestones and risks.

## Continuous integration

`.github/workflows/ci.yml` builds and tests the Windows path on every push, with the Sony SDK deliberately absent. It proves compilation and unit tests on MSVC. It cannot prove tethering: that needs a camera on a desk. The release workflow fetches Sony's SDK, builds the shim against it and smoke-tests the package it built, but no machine in CI has a camera attached.

## Licence

MIT for this project's code. Sony's SDK is not covered by it and is never committed here. See [CONTRIBUTING.md](CONTRIBUTING.md).

This project is not affiliated with Sony. "Sony" and "Alpha" are trademarks of Sony Group Corporation.