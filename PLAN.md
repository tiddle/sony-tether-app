# Plan: Sony A7 tether app

**Status:** beta. M0–M2 and M5 are done on real hardware; M3 and M4 are next. Live view
is shelved. See [docs/beta.md](docs/beta.md) for what beta means here and
[docs/verification.md](docs/verification.md) for what has actually been run against a
camera.
**Target body:** A7 IV (`ILCE-7M4`), firmware 6.02.
**First platform:** Windows 10/11 x64, which is where the camera is plugged in.

## 1. What we are building

A desktop app that tethers to a Sony A7 IV over a cable or over Wi-Fi. It fires the shutter and saves every capture into a folder on the computer. A photographer uses it to shoot with the camera on a stand and see each shot on a large screen.

The first version is deliberately small. Exposure control, focus point and hot folders come later. Live view was in scope and is now shelved; see [docs/live-view.md](docs/live-view.md).

## 2. Decisions made

| Decision | Choice | Reason |
|---|---|---|
| Camera control API | Sony Camera Remote SDK | Only supported route to live view and control on this body |
| SDK version | v2.02.00, build `20260610a` | What the compatibility tables and filenames below were taken from |
| Tether machine | A Windows PC, camera plugged in there | That is where the camera lives. The Linux package is used as documentation and headers only |
| Language | Rust | Memory safety, good Windows tooling, single binary |
| UI | `egui` / `eframe` | Pure Rust, no WebView dependency, live-view texture upload is trivial |
| Binding style | A thin C ABI shim, loaded at runtime with `libloading` | The SDK is already flat `extern "C"`; the shim keeps every C++ type on its side, and runtime loading keeps the app startable without the SDK. See [docs/m1-binding.md](docs/m1-binding.md) |
| Concurrency | Threads and `std::sync::mpsc`, no async runtime | Live view is polled and the SDK is synchronous. Tokio would add cost without benefit |
| Live view | A worker thread polling `GetLiveViewImage` | The SDK has no push API for frames, so there is no SDK thread to reason about |
| Windows device driver | Sony's libusbK driver must be installed | The camera does not use the in-box PTP driver on Windows |
| Licence | MIT for our code | Cheap now, reversible while we are the sole author |
| Vendor files in the repo | Never | The licence permits shipping the runtime binaries *inside the application*; it does not permit republishing the SDK, which is what committing headers, samples or libraries would be. See [docs/licence.md](docs/licence.md) |
| First body | A7 IV only | Broad A7 coverage would double the scope for no MVP value |

## 3. Scope of the first usable version

**In:** USB and Wi-Fi connection to the A7 IV; half-press and full release; automatic download of each capture into a chosen folder, as the camera's small copy by default and the full-size file on request; a **Latest shot** view that shows the newest picture and can fill the screen as each shot arrives; the list of captures; connection status; plain-text log recording body model, firmware and SDK version.

**Out for now:** live view (shelved — [docs/live-view.md](docs/live-view.md)); exposure control; autofocus point; hot folder into Lightroom or Capture One; rating and flagging; video; every body except the A7 IV.

Exposure control is deferred on purpose. It is the feature that multiplies per-body testing more than any other, and it is the easiest to add once the transport path is proven.

### Acceptance criteria

1. Live view runs at 15 fps or better at roughly 1024 px wide, with no stutter and no growth in memory.
2. Shutter to file on disk is under 3 seconds for JPEG and under 8 seconds for a 33 MP RAW.
3. The downloaded RAW opens in Lightroom and its byte size matches the file on the card.
4. Unplug and replug recovers without restarting the app, within 5 seconds.
5. Runs on Windows 10 and 11, x64, with no administrator rights.
6. A second SDK-supported body passes the same tests, or that body is documented as unsupported.

## 4. Why the official SDK

Sony publishes no open protocol for full tethered shooting. The alternatives:

| Route | Live view | Shutter | Download | Verdict |
|---|---|---|---|---|
| Sony Camera Remote SDK | Yes | Yes | Yes | Chosen. Supports the A7 IV |
| Legacy Camera Remote API (JSON-RPC) | Yes, low rate | Yes | JPEG only, Wi-Fi only | Not available on this body over USB |
| libgphoto2 / raw PTP | Weak or absent on Sony | Sometimes | Yes | Fallback experiment only |

The SDK supports a narrow window of bodies, roughly 2020 and later. Older A7 bodies need a separate adapter if they are ever in scope.

Sony's own compatibility table for v2.02.00 settles the transport question for this
body. R, C and T are the three capabilities Sony tracks per transport:

| Model | USB | Wired LAN | Wireless |
|---|---|---|---|
| `ILCE-7M4` (A7 IV) | all three | none | all three |

So wireless is genuinely available on this body, on both Windows and Linux x64. It
stays out of the MVP for other reasons: it is slower, the camera's access point
drops when idle, and USB also powers the camera. Wireless is milestone M5, not a
research problem.

The Linux package is not wasted. Its API reference and headers are the same API, and
it settled the model and transport questions above without a Windows machine.

Implementation detail lives in [docs/m1-binding.md](docs/m1-binding.md).

## 5. Architecture

```
 tether-app (egui)                      backend-sdk (Rust)
   status, live view, shutter  ────────►  CameraBackend impl
   capture list, log                      │
        ▲                                 ▼
        │                        native/ C ABI shim (cxx)
   camera-core                     Sony Camera Remote SDK (.dll)
   traits, events, session,                │
   capability matrix                       ▼
                                     USB → A7 IV
```

Crates:

- `crates/camera-core` — the `CameraBackend` trait, event and type definitions, the session folder and filename rules, and the capability matrix. No Sony code.
- `crates/backend-sdk` — the only crate that touches Sony. Owns runtime discovery of the SDK (`loader`), the C++ shim under `native/`, and the translation of SDK callbacks into `BackendEvent`s.
- `apps/tether-app` — the egui window and nothing else.

Rules that keep the layering honest:

1. `camera-core` never imports `backend-sdk`. The app picks a backend at startup.
2. Everything crossing the trait boundary is plain Rust data. All of it is `serde`-serialisable, so moving the SDK into a supervised child process later (if unplug crashes prove it necessary) is a small change.
3. Only `backend-sdk` may contain `unsafe`.

## 6. The capability matrix is data, not code

`crates/camera-core/data/cameras.json` lists what is known per body, per feature, with four states: `verified`, `unverified`, `unsupported`, `out_of_scope`.

Rules:

- `unsupported` and `out_of_scope` disable a control. `unverified` does **not**: it
  means we have not tried it on this body, not that the camera cannot do it. Blocking
  it would leave the app unable to run the testing that turns a row into `verified`.
  The UI shows the state instead of hiding the control.
- Unknown bodies and unknown features default to `unverified`, never to supported.
- A row changes to `verified` only after the acceptance tests pass on that firmware, and the firmware version goes in the row.
- The app logs the connected model and firmware at connect time. That log line is the input to every future matrix row.

## 7. SDK setup, loading and licence rules

**Build time**

1. The repository never contains Sony headers, libraries, samples or documentation.
2. `SONY_SDK_ROOT` is where our C++ shim compiles against Sony's headers. `crates/backend-sdk/build.rs` warns and compiles a stub backend when it is unset. The stub reports "SDK not configured" and never pretends to work.
3. A build without the SDK cannot tether. `cargo xtask release` refuses to package one unless `--allow-stub` is passed, and then the artifact is named `...-stub` and the first line of its `BUILD-INFO.txt` says it cannot tether a camera. Publishing such a build is allowed, for pre-alpha review. Describing it as a working release is the defect.

**Runtime**

4. The app loads the shim and Sony's libraries from a directory described in `docs/sdk-layout.md`. Search order: `TETHER_SDK_DIR`, then `sdk_dir` from the settings file, then the executable's own folder, then `sdk/` beside the exe, then `sdk/` in the working directory. Nothing from the vendor is statically linked into the exe.
5. A `manifest.json` in that directory lists the files that must be present. Sony's filenames are recorded there in M1, never hard-coded in the source.
6. Settings live in `tether.toml` (`camera_core::config`). `sdk_dir` in that file is how a build which ships *without* Sony's libraries finds them, and it is what makes bundling optional rather than forced. A missing file means defaults; a malformed one is reported rather than ignored.

**Why runtime instead of static linkage**

6. Sony's agreement decides whether their libraries may be shipped with the app or must be installed by the user. Runtime loading means one binary covers every answer: bundles fine, user installs it, or undecided. It also lets a user drop in a newer SDK for newer camera firmware.
7. **The distribution question is open on purpose.** Do not assume bundling is permitted. Read the agreement, and get Sony's developer support to confirm in writing.

**Everything else**

8. On first run the app shows three notices and will not proceed until they are
   accepted: the camera leaves its manufacturer warranty when controlled from a
   computer, the prohibited uses, and that Sony does not make or support this app.
   This is a licence condition, not a courtesy — the agreement requires the first two
   to be explained to end users with their consent obtained. `NOTICES_VERSION` in
   `camera_core::config` re-prompts everyone when the notices change.
9. Do not use "Sony" in the product name. Use "works with" wording in documentation and the binary's description. See `README.md`.
10. The app is MIT. Switching to a proprietary licence is cheap only while we are the sole author: today it is a text edit, after an outside pull request it is a negotiation. Revisit before accepting contributions from others.

Because the MIT licence cannot cover Sony's SDK, the combination is not free software in the strict sense. That is a constraint of the platform, not of this project.

## 8. Continuous integration

`.github/workflows/ci.yml` runs on `windows-latest` on every push and pull request. It checks formatting, lints the two camera-independent crates, runs their tests, and builds the app with `SONY_SDK_ROOT` unset.

That last detail is the point: until now the Windows/MSVC build path had never been exercised. CI closes that gap for free.

CI **cannot** test the camera path. No hosted runner has a camera attached, and Sony's
licence keeps their SDK out of the repository, so a tethering test would need hardware a
pipeline does not have. What CI *can* do is fetch Sony's SDK at release time, build the
shim against it and smoke-test the package, which it does. So:

- `.github/workflows/release.yml` encodes both kinds: a hosted stub build for packaging tests, and an SDK build on a hosted Windows runner that downloads Sony's SDK from Sony and bundles the runtime files. It never stores the SDK in the repository or in a cache.
- A release can equally be built by hand on a machine with the SDK. The packaged artifact does not differ.
- Publishing is opt-in per run: `-f tag=v0.2.0 -f publish=true`. A stub build can only appear as a GitHub pre-release whose title says it cannot tether. A normal release comes only from the SDK build, and both paths run the tests before packaging.
- Bundling is allowed, and the release job passes `--bundle-sdk` unconditionally. The old refusal existed only because the licence was unread; [docs/licence.md](docs/licence.md) settles it. What CI cannot check is that the first-run notices ship with the package, which is why they live in the app rather than in a document.
- Publishing needs `contents: write` in the workflow. Without it the artifact uploads and the release step fails on permissions.
- A green run proves compilation and unit tests, not tethering. Tethering is proved on a desk, with the camera plugged in.
- Automated tethering tests would need a self-hosted runner with the body attached. That was considered and ruled out deliberately; [docs/verification.md](docs/verification.md) records why.

**Runs** (`cargo xtask release`)

- Without `SONY_SDK_ROOT` the tool refuses, so a stub cannot be published by accident.
- `--allow-stub` packages anyway, into an artifact whose name ends in `-stub`.
- `--bundle-sdk <dir>` copies Sony's runtime directory into the package beside the executable. Sony's agreement permits this; see [docs/licence.md](docs/licence.md).
- Every package carries `BUILD-INFO.txt` stating the version, commit, build time, and whether the build can tether.

## 8.5 When a release happens

**Only when asked.** Changes accumulate on `main` between releases; a release is an event
somebody requests, not something merging does. The arithmetic is in
[CONTRIBUTING.md](CONTRIBUTING.md): each release costs a download, a camera, a person at the
camera and a round trip of questions, so three fixes in one release cost a third of three
releases.

That rule exists because it was broken. A week of single-fix releases produced the same
conversation repeatedly — "here is build N, please try it, what does the log say" — when
one build carrying all four fixes would have answered the same questions once.

## 9. Milestones

| | Work | Exit test |
|---|---|---|
| **M0** | ~~Sony developer registration, and confirming the download has Windows x64 libraries~~ | **Done.** Sony's own sample builds and runs |
| **M0.5** | ~~On the Windows PC: install the Sony driver, set the camera to PC Remote, build Sony's `SimpleCli`, watch it talk to the camera~~ | **Done.** Sony's `connect.exe` drives the A7 IV: driver, camera settings, cable and SDK all confirmed on the real machine |
| **M1** | **Done on hardware.** The published zip was run against the camera: the shim loads, the camera is found, the model and firmware are read, and the session reaches ready. Connection time went from 25 s to **143 ms** once null credentials were replaced with empty strings | The property dump matches the camera's menus, live view appears, and the shutter fires |
| **M2** | **Done on hardware.** Connects in `RemoteTransfer` mode, lists the card, fetches new items asynchronously with progress, saves under the camera's own file name, and never overwrites. Verified with the camera: the shutter fires, the file downloads, and the shot appears on screen | A photograph taken with the shutter appears in the download folder, and the Last capture tab shows it |
| **M3** | Unplug and replug, camera sleep and wake, USB error recovery, settings persistence, log file. **In-process mitigations are in:** the session is marked dead the moment the SDK reports a disconnect or a serious error, the live-view thread stops instead of polling a device that has gone, and every call into the SDK is refused afterwards. **The structural fix is process isolation** — the SDK is closed source, so a crash inside it cannot be fixed, only survived: run it in a child process so its death becomes "the camera helper stopped, reconnect?" rather than losing the application | Acceptance criteria 4–5, and unplugging the camera does not end the program |
| **M4** | **Onboarding is the feature.** The photography PC never builds anything: CI ships a zip (done). What remains is the driver install, an in-app checklist that ticks off the camera settings, and a **Get camera support** button that fetches Sony's SDK for a user who has none | A photographer who has never opened a terminal goes from download to first tethered frame without help |
| **M5** | **Done on hardware.** Both wireless modes connect, shoot and download. Getting there took three faults in one path, all found by reading rather than running: the fingerprint was passed with a length of zero, a failed fingerprint fetch was silent, and live-view calls were being made before the connection. The camera-side steps for both modes are in [docs/wireless.md](docs/wireless.md). Connecting by address (`CreateCameraObjectInfoEthernetConnection`) waits until discovery proves unreliable | The shutter and the download work over Wi-Fi, and the photographer-facing steps match what the camera menus actually say |
| **M6** | **Camera-side look controls.** Drive the camera's exposure compensation, white balance and Creative Look while tethered, so it renders a better file in the first place. Also: sidecar XMP and a hot folder, so files and adjustments arrive where the photographer already works | The camera produces the file the photographer wants, and it appears in their editor without a second step. See [docs/adjustments.md](docs/adjustments.md) |
| **M7** | **Preview adjustments.** Non-destructive sliders — exposure, contrast, highlights and shadows, white balance, saturation, curve, sharpening, noise reduction, crop — applied to a rendered image, for choosing and showing rather than for delivery. Adjustments live in XMP; the capture is never modified | A keeper can be judged and shown on a large screen, and the same edits open in Lightroom. Scope and the RAW question: [docs/adjustments.md](docs/adjustments.md) |

M0 to M2 and M5 are done on hardware. M3 and M4 are next; the entries below say what was
actually run against a camera and what was only written, because the difference matters
more than the tick marks.

### Live view: two attempts, then shelve

Live view has consumed five releases without producing a picture, while the same camera
streams happily for Sony's own sample. Sony's per-model API table confirms the body
supports it in both modes we tried, so the fault is ours — and it has resisted four
different theories. That is the definition of a rabbit hole.

**The rule from here:** two more attempts, each with a stated hypothesis and a test that
can fail, then live view is shelved and the work moves to what the app can already do.

1. **Does the camera deliver a frame when we ignore the size it reports?** Their sample
   gives up when the reported buffer is zero, so nobody has tried asking anyway.
   `tether-app.exe --live-view-test` runs it in one command and reports every value it
   produced.
2. **Is it our build or our process?** Vendor their `_getLiveView` function verbatim into
   a standalone binary that our CMake builds. If a copy of their code, built by our
   build, produces a picture, the difference is our process state — the callback object,
   or a call we make before live view. If it fails, the difference is the build.

**Shelved, as of alpha.31.** Nothing polls the camera for live view any more; the app
says so in the log and in the side panel. The call sequence is kept in
`backend-sdk::spawn_live_view`, unused and marked as shelved, because a future attempt
should not have to write it again. `docs/verification.md` records what was tried.

**And the fallback is stronger than it sounds**, because "preview" in a tethering
workflow usually means *"show me the shot I just took"*, not continuous video. That is
the post-view image — `OnNotifyPostViewImage` plus `PullPostViewImage` — a different
mechanism from the live-view stream, already wired, and it does not depend on any of the
calls that are failing. So the shelved plan still delivers:

| | |
|---|---|
| Image capture preview | The shot just taken appears, and **only** the shot just taken: the camera's post-view if it arrives, otherwise the file once it has downloaded. Nothing is loaded at startup, and the folder is not scanned, because a preview of last week's photograph is worse than no preview |
| Download and review | Files land in the session folder, with the full list and the preview |
| Wireless | Fully supported on this body; the API work is written up in [docs/m1-binding.md](docs/m1-binding.md), so it is writing code rather than research |

Priorities after the two attempts: **M3** (unplug handling, and the SDK in its own
process), **M4** (onboarding — the driver, the checklist, one installer), **M6/M7**
(camera-side look controls and preview adjustments), **M5** (wireless).

## 10. Risks

| Risk | Effect | Mitigation |
|---|---|---|
| The Windows device driver is missing or wrong | The camera is invisible to the SDK, with a confusing error | Proved in M0.5 using Sony's own sample. Onboarding documents the driver install |
| DLL search path is wrong, so `Cr_Core.dll` cannot find its `CrAdapter/` siblings | "Module not found" for a dependency, which reads like our bug | Add both directories to the search path before loading. Called out in docs/sdk-layout.md |
| Firmware 6.02 is newer than the SDK's tested versions | Unpredictable SDK behaviour | Check the SDK release notes first and update the SDK before debugging |
| The SDK crashes the process on abrupt unplug | Lost session, angry user | Reconnect logic in M3. Keep the process split option open via serialisable boundary types |
| C runtime mismatch between our build and the SDK DLLs | Silent crashes on Windows | Build with the same `/MD` runtime; test on a clean machine in M4 |
| Live-view decode is CPU heavy | Stutter, dropped frames | Decode off the UI thread, drop late frames instead of queueing them |
| USB power while in PC Remote mode | Battery drains during a shoot | Test a powered hub or PD cable in M1, document what works |

## 11. Deliberately deferred

- Exposure control, focus point, bracketing, timelapse.
- RAW preview in the Last capture tab. Sony ARW carries a JPEG preview inside the file;
  extracting it is a small job, but it waits until the download path works.
- Hot folder and Lightroom or Capture One integration — now part of M6.
- Photo adjustments. Planned as M6 and M7 rather than deferred; the scope, the RAW
  wall and the order worth building are in [docs/adjustments.md](docs/adjustments.md).
- **RAW development is not deferred, it is declined.** Demosaicing, colour matrices and
  tone curves are a multi-year project that would be worse than what photographers
  already own. The app adjusts a rendered image and hands the RAW to their editor.
- Wireless, even though this body supports it. Milestone M5, after USB is solid.
  The camera-side steps and the API shape are already recorded in
  [docs/m1-binding.md](docs/m1-binding.md), so starting it later means writing code,
  not research.
- Any body except the A7 IV.
- Persistent settings beyond the download folder.
- i18n, theming, plugin API.

Adding any of these before M4 ships is a scope change, not a detail.

## 12. What proves what

The failure mode of this project is not a wrong idea, it is a **clean compile**. Three
releases in a row shipped something that built and could not run, and CI said nothing
about it because CI tests compilation.

The rules that came out of it, and the reasoning, are in
[docs/verification.md](docs/verification.md). In short:

1. CI loads the artifact it builds: `release.yml` now runs the packaged
   `tether-app.exe --diagnose` and loads the packaged shim through the loader.
2. Every build can explain itself. `tether-app --diagnose` is the first thing to ask
   for when something fails.
3. Never discard a raw reason to make a message friendlier.
4. Match the vendor's arrangement rather than inventing a tidier one.
5. Anything no machine has run is unverified, and is written down as such.
6. Changes that must land together are one commit.

The remaining gap is the camera. Closing it automatically would need a self-hosted runner
with the camera attached; that was considered and ruled out deliberately, so camera paths
are proven by hand and labelled unproven.

## 13. Two audiences, two kinds of documentation

A recurring risk on this project is writing for the wrong reader. Keep them
apart:

| Reader | They need | Where it lives |
|---|---|---|
| A photographer | Two camera settings and a driver. No terminals, no build tools, no licence PDFs | `docs/windows-setup.md` |
| A developer | Headers, ABI, call sequences, packaging rules | `docs/m1-binding.md`, `docs/sdk-layout.md`, `crates/backend-sdk/native/README.md` |

If a photographer-facing page needs to mention Visual Studio, CMake or Rust, the
page is wrong and so is the packaging.
## 14. Release checklist

What a release needs, in order. Items marked **blocked** cannot be done yet.

| | Item | State |
|---|---|---|
| 1 | Version bumped in `Cargo.toml` | Manual, one line |
| 2 | Shim built against the SDK | **Done in CI.** A hosted Windows runner fetches Sony's SDK, builds the shim with MSVC and packages it. Verified: 10.8 MiB zip with the exe, the shim and Sony's runtime DLLs |
| 3 | Package built: `cargo xtask release` | Works. Refuses to package without a shim unless `--allow-stub` |
| 4 | Sony's libraries: bundled or user-supplied | **Answered.** The licence permits bundling the runtime binaries inside the application. [docs/licence.md](docs/licence.md) records the conditions |
| 5 | Code signing certificate | Not started. Without it Windows shows a SmartScreen warning on first run, which for a photographer-facing tool is close to a failure |
| 6 | First-run notices | **Done.** A modal shows the three notices and blocks use until accepted |
| 7 | Tag and publish as a GitHub Release | Works. `gh workflow run release.yml -f build=sdk -f tag=vX.Y.Z -f publish=true` builds on a hosted runner and publishes the zip with checksums |
| 8 | Download works, so the release is worth making | **Done.** The app connects, shoots, fetches the small copy automatically and the full-size file on request |

Honest summary: the *mechanics* of publishing are done and tested, and a photographer
can get their photographs out of the camera. What remains is code signing, so Windows
stops warning on first run, and the M3/M4 work above.
