# Changelog

What changed, newest first. Versions follow the release tags. The alpha series is
summarised rather than listed release by release: there were 36, and most were a single
fix to the camera connection.

## Unreleased — for the next build

- **Buttons to open the folder the photographs are going to.** `Open folder` in the Session
  panel, and `Show last file` in Captures, which opens the folder with that file selected —
  Windows and macOS can do that, Linux opens the folder. They report a failure in the log
  rather than doing nothing, and they work on an empty folder, which is the state a new
  capture folder is in.
- **The card listing is timed and shown every time**, not only when it takes over a second.
  "Would not listing be faster?" is a fair question, and this is the number that answers it.
- **The card is no longer listed twice per photograph.** A timer and the camera's own
  "contents changed" report both called it, and on this camera both fire. The listing is the
  slowest thing the app does over Wi-Fi and it runs on the drawing thread.

- **A card error no longer ends a working connection.** The camera reported
  `0x00008D06` — `CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1`, the SDK failing to
  parse the card's file list — and the app treated it as fatal: the session was declared
  dead, every later call was refused, previews stopped, and it looked as though the app had
  hung. The camera was connected throughout. Errors about the card and about one transfer
  now keep the session alive and say so.
- **The file listing goes back to the whole list**, which is what Sony's sample asks for.
  It had been capped at 32 items to save time over Wi-Fi, and the parse failure above
  appeared in the same release. Correlation is not proof, but the rule here is to copy the
  vendor's call sequence rather than improve on it.
- **`0x00008D06` and `0x00008D07` have names and explanations** rather than being reported
  as codes nobody has written down.
- **The preview timing line no longer prints `0.0s`** when the shutter was fired on the
  camera, where there is no moment to measure from.

## 0.2.0-beta.3 — a failed search says something

Reported as "no camera found" over Wi-Fi, on a build where the same camera had worked
before. The search itself turned out to be byte-identical to the build that worked, so the
release is about making the failure readable, and looking more than once.

- **Camera search can no longer fail silently on its first try.** Discovery runs three
  times instead of once, and each attempt says what happened. Sony's samples ask once for
  three seconds, which is right for a cable and a coin flip over a network.
- **The SDK's own reason is no longer thrown away.** When a search found nothing, the
  shim's explanation — "the transport adaptor would not start", for instance — was sitting
  there unread while the window said only "No camera found". That is the mistake
  `docs/verification.md` warns about, made again.
- **The failure advice knows how you were connecting.** A wireless attempt is now told about
  the firewall, the network and the camera's wireless menu rather than about USB cables.
- **The log names the program's full path and the working directory**, first thing. Windows
  allows a program through the firewall by its full path, so a release unzipped into a new
  folder needs allowing again — and this line is the answer to "allow which file?".
- **The package ships the whole `docs/` folder.** It shipped four files, and the app tells
  people to read `docs/wireless.md` and `docs/windows-warning.md` — neither of which was
  in the zip, so following the advice on screen led to a folder with no such file.

## 0.2.0-beta.2 — a refused connection explains itself

A camera reported `0x00008216` during a wireless connection and the window showed the
number and nothing else. That number is `CrError_Connect_SSH_UserAuthenticationFailed`:
the camera rejected the wireless user name or password.

### Changed

- **A refused connection is explained, not numbered.** The app now names the code and says
  what to check. The whole SSH family was missing from the shim's name table, so a camera
  refusal arrived as bare hex and had to be looked up in Sony's header by hand.
- **The connection stops at the first refusal.** Retrying another connection mode cannot
  fix a rejected password, and it made things worse: the first attempt sat silent for its
  full 25-second timeout, and the second produced `CrError_Generic_InvalidHandle` from a
  transport that had just been released. One attempt, one reason.
- **A refused connection is reported as soon as it happens**, rather than after the
  timeout. The camera says so through a callback while the connection is being made, and
  that is now noticed rather than waited out.
- **The log says whether wireless credentials were sent**, and how long each was — never
  the password itself. An empty settings file and a wrong password produce the same message
  from the camera, and only one of the two is worth retyping.
- **The shim's error names come from the SDK's own constants** rather than hand-written
  hex values, so the compiler checks them. Writing the numbers by hand is how the SSH
  family came to be missing.

### Fixed

- **The app's tests never ran in CI.** Linting and testing covered only `camera-core` and
  `backend-sdk`, and three tests in the app had been failing on Linux since they were
  written: they hard-coded Windows paths, which `Path::file_name` cannot split off Linux.
  Both workflows now cover the whole workspace.

## 0.2.0-beta.1 — first beta

The first release to be called beta, because the whole path a photographer uses now works
on real hardware: connect, fire the shutter, see the shot, get the file.

### Added

- **Wi-Fi connection.** Both camera modes are supported: the camera as the access point,
  and the camera joining your network. `docs/wireless.md` gives the camera steps.
- **Preview before the original.** The app asks the camera for a screen-sized copy of the
  shot and shows that as soon as it arrives, then replaces it with the original file when
  the original has finished. On Wi-Fi the original takes about twenty seconds; the picture
  no longer has to wait for it. **Not yet run against a camera** — see
  `docs/verification.md`.
- **Full-screen view of the latest shot**, with `F` to enter and `Escape` or `F` to leave.
- **Settings can be placed where you want them**: `--config <file>`, `--config-dir
  <folder>`, `TETHER_CONFIG_DIR`, and `--help` to list them. Naming an empty folder writes
  a settings file into it.
- **`--diagnose`**, which reports the machine, the SDK and the settings it found, and
  writes `diagnose.txt` beside the app.
- **`--version`** and **`--help`**.
- The log is written to `log.txt` beside the app as well as shown on screen, so a failure
  can be reported after the window has gone.
- First-run notices, as Sony's licence requires, shown once per notices version.

### Changed

- **A failed fingerprint fetch is now reported.** It was silent, and it is the difference
  between Wi-Fi working and a connection that never becomes ready.
- **The contents listing is capped at 32 items** rather than asking for every item on the
  card once per shot. Over Wi-Fi that listing cost seconds each time.
- **A relative `download_dir` is relative to the executable**, not to wherever the app was
  started. A portable install now behaves the same from Explorer, from a shortcut and from
  a terminal.
- **The capture folder is created at startup**, so a path that cannot be used says so at
  once rather than at the moment of a shot.
- **The status line names the real transport.** It said "connected over USB" on a Wi-Fi
  connection for several releases, because the label was written by hand.
- **Disconnecting no longer blocks the drawing thread.** It did, for seconds, over Wi-Fi,
  which is what made the window look hung. The teardown now runs on a thread of its own,
  and the callback objects the SDK still holds are kept alive rather than freed underneath
  it — a use-after-free that could end the process with no location to report.
- `--live-view-test` uses the credentials from the settings, so it can test over Wi-Fi.

### Fixed

In order of how much pain they caused, all in the Wi-Fi connection path:

- The fingerprint was passed to `Connect` with a length of **zero** — a real fingerprint,
  announced as empty, on exactly the connection that needs one.
- The fingerprint fetch was **silent when it failed**.
- Live-view calls were being made **before** the camera was connected, which the SDK
  refuses with `0x00008402`.
- Callbacks were **freed while the SDK still held them**, which is a call into freed memory
  and the shape of a crash that reports no location.

### Not in this release

- **Live view.** Shelved, not solved. See `docs/live-view.md` for the evidence and the two
  experiments that remain.
- Camera-side look controls and preview adjustments: milestones M6 and M7 in `PLAN.md`.
- The SDK is not fetched for you. You need a zip built with Sony's libraries, or you must
  supply them. See `docs/windows-setup.md`.

## 0.1.0-alpha.1 … alpha.36 — the alpha series

Where the app went from an empty window to a working tether, in the order the problems
appeared. Each entry is a thing that was wrong and how it was found.

- **The workspace.** Rust, `egui`, a C ABI shim over Sony's SDK loaded at runtime with
  `libloading`, so the app starts and explains itself without the SDK present. CI builds
  and publishes a Windows zip, because the photography machine has no toolchain.
- **M1: the connection.** The camera was found and the session reached ready. The
  connection took **25 seconds**; the cause was null credentials. Sony passes `""`.
  Fixed, and now **143 ms**.
- **M2: shutter, download, preview.** The shutter fires, the file downloads with progress,
  and the shot appears. Sony's `RemoteTransfer` mode is used first because it can read the
  card.
- **Live view.** Five releases, four theories, no picture, while Sony's own sample streams
  from the same camera. Shelved in alpha.31. `docs/live-view.md` keeps the record.
- **The recurring bug shape.** Nearly every fault found by reading rather than running was
  the same: a call that exists, used wrongly — the wrong argument, the wrong place, or the
  wrong build flag. Copying the vendor's build and call sequence, not just their API
  surface, is what fixed most of them.
- **Wireless.** Credentials passed through `Connect`; the fingerprint fetched when the
  camera reports SSH support. Working as of alpha.35.
