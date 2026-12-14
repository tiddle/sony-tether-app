# M3: survive an unplug, with the SDK in its own process

Status: **planned, not built.** The in-process defences are in; this is the design for the
structural one. It exists so the work can be argued about before it is written, and so the
next person does not start from an empty page.

## The problem

Acceptance criterion 4 says the app recovers from an unplug and replug without restarting,
within five seconds. Today it mostly does, because of three in-process defences:

1. The session is marked dead the moment the SDK reports a disconnect or a serious error,
   and every later call into the SDK is refused (`SESSION_ALIVE` in
   `crates/backend-sdk/src/lib.rs`).
2. The live-view thread checks that flag and stops rather than polling a device that has
   gone.
3. Errors are sorted into "this operation failed" and "the session is over"
   (`error_ends_the_session`), so a card parse failure no longer ends a working session.

Those cover a camera that goes away politely. They cannot cover the SDK **crashing**: a
segfault or `abort` inside `Cr_Core.dll` or the shim takes the whole process with it, and no
amount of Rust can catch it. That is why the camera-facing fixes cost a release each: they
are proven on a desk because a crash cannot be tested for in CI.

The structural answer is to stop sharing a process with Sony's code.

## The shape

```
┌──────────────────────────────┐   length-prefixed frames   ┌──────────────────────────────┐
│ tether-app (the window)      │  ────────────────────────►  │ tether-camera-helper         │
│   TetherApp, eframe          │        over stdin/stdout    │   backend-sdk                │
│   HelperBackend              │  ◄────────────────────────  │   ffi.rs → shim → Cr_Core   │
└──────────────────────────────┘          events             └──────────────────────────────┘
        the crash lives here                                    the crash dies here
```

The parent never loads Sony's code. It spawns the helper, talks to it, and if the helper
dies the parent reports "the camera helper stopped" and offers to reconnect. The shoot
survives a crash in code we cannot fix.

Two things this deliberately keeps: the helper is our own binary, and it writes files
straight to the capture folder, so large transfers do not cross the pipe.

## Components

| Piece | What it is | Where |
|---|---|---|
| Protocol | The messages and their framing, no SDK, no window | new `crates/camera-ipc` |
| Helper | The process that owns the SDK; runs the command loop | new `apps/camera-helper` (a bin crate) |
| Helper backend | `CameraBackend` over the protocol, plus process supervision | new `crates/backend-helper` |
| SDK backend | Today's `SdkBackend` and `ffi`, unchanged in spirit | `crates/backend-sdk` (inside the helper) |
| Packager | Copies the helper beside the app and checksums it | `xtask` |

The app should end up depending on `backend-helper` and **not** on `backend-sdk`, so it
cannot load the shim even by accident. That is a larger change than it sounds. This is
every call the app makes into `backend-sdk` today, and where each has to go:

| Call site | What it is | Where it goes |
|---|---|---|
| `pull_preview`, `pull_content`, `fetch_post_view`, `last_sdk_error` | the transfer path | `PullPreview`, `PullContent`, `FetchPostView` commands |
| `set_post_view` | preview switching | `SetPostView` command |
| `remember_download_dir`, `remember_credentials` | process globals | `SetSaveInfo`, `SetCredentials` commands |
| `SdkBackend` | the in-process backend | `backend-helper` |
| `shutdown` | release the camera on exit | stop the helper |
| `version()` | a build tag | a tiny shared place, with no SDK |
| `sdk_status()` | SDK directory discovery | a shared `loader`, or the helper reports it |
| `diagnose::report()` | `--diagnose`; loads the shim | ask the helper, or say it runs in-process |
| `live_view_probe_report()` | `--live-view-test`; loads the shim | the helper, or an in-process exception like `--diagnose` |

The last two load the shim today, so they decide whether the app can drop `backend-sdk`
entirely or keeps it for the diagnostic commands only. `sdk_status()` only reads the
directory and the manifest; it never loads Sony's code, but it still pulls the crate in.

## The protocol

Framing: a 4-byte little-endian length, a 1-byte kind, then the payload. Structured
messages start as JSON (`serde`), because a human can read a broken one. Image bytes get
their own kind rather than being base64 inside JSON: start simple, measure, and only add a
compact codec if the previews or progress events cost too much.

Commands, parent → helper. Each carries a `request` id when it expects a reply:

| Command | Reply |
|---|---|
| `Hello { protocol }` | `Ready { protocol, shim_abi, version }` |
| `SetSaveInfo { dir }` | `Ok` |
| `SetCredentials { user, password }` | `Ok` |
| `Connect` | streams `Log`, then `Connected(info)` or `Error` |
| `Disconnect` | `Disconnected` |
| `Shutter { state }` | `Ok` or `Error` |
| `ListContents` | `Contents(Vec<CapturedImage>)` or `Error` |
| `PullPreview { image, dest }` | `PullStarted` or `PullFailed { message, code }` |
| `PullContent { image, dest }` | `PullStarted` or `PullFailed { message, code }` |
| `FetchPostView { size }` | `PostViewImage(bytes)` or `Error` |
| `SetPostView { enable }` | `Ok` or `Error` |
| `Properties` | `PropertiesJson(String)` or `Error` |
| `Shutdown` | exits |

Events, helper → parent, unsolicited, are today's `BackendEvent` plus the request replies:
`Log`, `Connected`, `Disconnected { reason }`, `ContentsChanged`, `DownloadProgress`,
`DownloadFinished`, `PostView`, `PostViewImage`, `PropertyChanged`, `Error`. Live view's
`Frame` is left out; it is shelved.

Two constraints make it work:

- **Long calls run on the helper's own threads**, as they do in the app today. The command
  loop must keep reading, so `Disconnect` and `Shutdown` are deliverable while `Connect` is
  waiting or a transfer is running.
- **The helper still serialises into the SDK** with the same single mutex the shim already
  holds. The protocol does not make Sony's library thread-safe.
- **One writer.** Events come from SDK callback threads and several can fire at once, so
  the helper serialises frame writes with a single lock, or the pipe interleaves them.

## Lifecycle

1. **Spawn on the first `Connect`.** Not at startup: an app that is only being looked at
   should not carry a second process. The cost is that the first Connect pays for the spawn
   and the SDK load; measure it, and start earlier if it breaks the five seconds.
2. **Handshake.** The helper loads the shim, reports its ABI, and answers `Ready`. A
   mismatch is a sentence, not a crash.
3. **Connect.** The parent sends `SetSaveInfo`, `SetCredentials`, then `Connect`. The helper
   does what `connect_blocking` does today and streams `Log` events while it does.
4. **Disconnect.** `Disconnect`, teardown on the helper's thread, `Disconnected` when the
   camera has really let go.
5. **Exit.** The parent closes the pipe and waits briefly. On Windows a Job Object ties the
   helper's life to the parent's, so closing the window cannot leave an orphan holding the
   camera. The helper also exits on its own if the pipe closes, which covers the parent
   being killed.

## Failure and recovery

| What happens | What the parent sees | What the app does |
|---|---|---|
| The camera is unplugged politely | `Disconnected` from the helper | Existing path: say so, offer Connect |
| Sony's code crashes on unplug | The helper's pipe closes | `Disconnected { helper_stopped }`, respawn on Connect |
| The helper hangs | A command timeout, then no heartbeat | Kill it, report, respawn on Connect |
| The camera sleeps | `Disconnected` or a serious error | Say so; raise the auto power-off advice |
| A transfer fails | `PullFailed { code }` | Existing retry/pause rules, unchanged |
| The helper dies mid-transfer | Pipe closes | The transfer worker's next command fails; the slot is cleared |

The five-second criterion is really two numbers: detecting the disconnect, and getting back
to `Connected`. Detection is immediate (pipe close). Reconnect is spawn + load + init + enum
+ connect; the recorded `RemoteTransfer` connect was 143 ms *after* the SDK was up, so the
spawn and load are the unknowns. Phase 0 measures this before anything else is committed to.

**Detecting a hang is not the same as detecting a crash.** A pipe close is immediate. A
helper stuck inside an SDK call is not, and a `Connect` or a transfer is legitimately slow,
so one timeout cannot cover both. The parent needs a liveness signal that a slow-but-healthy
call does not trip — a `Ping`/`Pong` on the command loop with long budgets for connect and
transfers, or a separate tick thread that stops when the SDK lock is held too long. Decide
this before phase 4.

## Packaging and CI

- Ship `tether-camera-helper.exe` beside `tether-app.exe`. `xtask` copies it, includes it in
  `SHA256SUMS.txt`, and names it in `START-HERE.txt`/`BUILD-INFO.txt`.
- The SDK manifest (`manifest.json`) is unchanged: it lists the shim and Sony's files, not
  our helper.
- Give the helper a `--selftest`: load the shim, report the ABI, exit. The release smoke
  test runs that, the packaged app's `--diagnose`, and the packaged shim load it already
  runs.
- CI still cannot load Sony's library. The protocol, spawning and supervision are tested
  against a **fake helper** (a tiny binary that can echo, misbehave, or exit), so the
  crash-survival path is exercised on every push.

## What M3 does not do

- It does not fix a bug inside Sony's code. It survives it.
- It does not add the crash *reporting* of a released build; the helper's stderr still goes
  to the log, and a crash there is reported as "stopped", not diagnosed.
- It does not change download, preview or naming behaviour.
- Settings persistence and `log.txt` are already done; they are not part of this.

## Risks

| Risk | Effect | Mitigation |
|---|---|---|
| Spawn + SDK load is slow | Reconnect misses five seconds | Measure in phase 0; spawn earlier or keep the helper warm |
| The helper grows a console window on Windows | Looks broken, and a stray window to close | GUI subsystem or `CREATE_NO_WINDOW`; the existing detach logic moves with it |
| Two binaries to sign | SmartScreen treats both as unknown | Same certificate, both signed; the release checklist covers it |
| Debugging is harder across a process boundary | Slower diagnosis | A `TETHER_IN_PROCESS=1` escape hatch during development, and both sides logged |
| The parent is killed and leaves the helper | The camera stays claimed | Job Object on Windows; the helper exits when the pipe closes |
| Duplicated SDK discovery | Parent and helper disagree on the folder | The parent discovers with the existing `loader` and passes the directory |
| Preview JPEGs over the pipe | Visible latency on a slow machine | Measure; the image is one frame per shot, not a stream |

## Phases

0. **Protocol and a fake helper** (no Sony code). Frames, request ids, a fake helper that
   echoes and one that crashes. A `HelperBackend` that spawns it. Prove: kill the child, the
   parent reports `Disconnected`, and a new `Connect` respawns. This is the part CI can test.
1. **Move the SDK into the helper.** A `camera-helper` binary that runs today's
   `connect_blocking`/`SdkBackend` loop over the protocol. No UI change yet.
2. **The parent speaks the protocol.** `HelperBackend` replaces `SdkBackend`; the app picks
   it at startup. `TETHER_IN_PROCESS=1` keeps the old path for comparison.
3. **Transfers through the helper.** `PullPreview`, `PullContent`, `FetchPostView`,
   `SetPostView` become commands; the transfer worker talks to `HelperBackend`. One transfer
   at a time is unchanged.
4. **Supervision and reconnect.** Process watcher, command timeouts, `helper_stopped`,
   respawn, and the measurement of unplug → `Connected`.
5. **Package, CI, docs.** Helper in the zip, checksums, smoke test, release notes, and this
   file updated from "planned" to what was actually built.
6. **Hardware.** Unplug and replug, sleep and wake, kill the helper by hand, a burst of
   shots. Record it in `docs/verification.md`.

## Exit tests

- Pull the cable mid-session: the window stays open, says the camera has gone, and Connect
  recovers within five seconds.
- Kill `tether-camera-helper.exe` by hand: the window stays open and says the helper
  stopped; Connect starts a new one.
- Let the camera sleep, then wake it: reconnect works.
- A burst of shots is no slower and loses none.
- `--diagnose` reports the helper's view of the SDK.
- The packaged zip contains the helper, its checksum is in `SHA256SUMS.txt`, and the smoke
  test passes.

## Decisions

Settled before any code was written. The first five were the author's leans, confirmed;
the last two were the owner's call.

1. **A separate binary**, `tether-camera-helper.exe`. It cannot open a window by accident,
   it is easy to checksum and sign, and the app cannot call into the SDK at all. The cost is
   one more file to ship.
2. **Spawn on the first `Connect`.** No idle second process. If phase 0 measures the spawn
   and SDK load as too slow for the five seconds, revisit.
3. **Keep the in-process path during development** behind `TETHER_IN_PROCESS=1`, and delete
   it once the helper is proven.
4. **JSON frames to start.** A broken frame is readable by eye; switch only if measured as a
   problem.
5. **`--diagnose` and `--live-view-test` start the helper**, so they describe the whole
   system rather than just the parent.
6. **SDK discovery moves to a shared crate.** `loader` and `sdk_status` are SDK-free in fact
   but live in `backend-sdk`; moving them is what lets the app drop the crate entirely. The
   parent discovers the directory and passes it to the helper.
7. **`Ping`/`Pong`.** The parent pings the command loop, and long commands get their own
   budgets so a slow connect or transfer is not mistaken for a hang. A helper that stops
   answering is killed and reported.
