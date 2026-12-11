# Changelog

What changed, newest first. Versions follow the release tags. The alpha series is
summarised rather than listed release by release: there were 36, and most were a single
fix to the camera connection.

## 0.2.0-beta.13 — the same app, rearranged inside

Nothing a photographer does has changed. This build carries the reorganisation from #9,
so it is the one to use to confirm that a real shoot behaves exactly as beta.12 did.

### Changed

- Internal only: the copy queue and its rules are in `transfers.rs`, the connection state
  machine is in `connection.rs`, and the command line is parsed once in `main.rs`. The
  window code shrank by about 250 lines.
- **The app's tests went from 10 to 35**, and none of them needs a camera: the ordering,
  retry, pause, matching and connection rules are now checked with plain inputs.

### Notes

- Behaviour is meant to be identical to beta.12. A burst of shots and an unplug are still
  the things to try, because those are the paths that were moved.

## 0.2.0-beta.12 — the package says which build it is

Three things a photographer will not see, except in the file name.

### Changed

- **The release zip is named after the release, not the base version.** Every beta used
  to publish `tether-app-0.2.0-windows-x86_64.zip`, so two downloads could not be told
  apart without opening them. It is now, for example,
  `tether-app-0.2.0-beta.12-windows-x86_64.zip`. A hand build with no tag keeps the old
  name.

### Fixed

- **Transfers run on one worker thread instead of a new thread per shot.** No difference
  on a single shot; on a burst it avoids creating and destroying a thread for every
  preview and every original.

### Notes

- Internal only: three public items that were never produced were removed from
  `camera-core` (`BackendEvent::Captured` and two `TetherError` variants), and the README
  no longer describes a stub backend that does not exist.

## 0.2.0-beta.11 — the prefix box goes, and the queue keeps moving

### Changed

- **The "File name prefix" box is gone from the Session panel.** It never changed a file
  name: captures are saved under the camera's own name, and the small copy as
  `<number>-small.jpg`. `filename_prefix` in `tether.toml` is ignored from now on; a file
  that still carries it loads unchanged.

### Fixed

- **A post-view notification no longer holds up the events behind it.** The event loop
  returned from the whole function rather than skipping the one notification, so anything
  queued behind a post-view waited for the next frame — on a burst, that could delay a
  download's completion notice.
- **Switching the camera's post-view off no longer does camera work on the drawing
  thread.** It goes on its own thread, like every other call into the camera.
- **A failed request for the camera's own preview logs a clean sentence.** It used to
  print a stray backslash and a run of spaces.

### Notes

- Internal only, no effect on a shoot: the shim's file name has one definition now, shared
  by the loader and the packager, so a rename cannot update one and miss the other.

## 0.2.0-beta.10 — the screen fills with each shot

For a tethered shoot there is usually somebody standing next to the camera, and a picture that
turns up the size of a postage stamp is not what they are waiting for.

### Added

- **Each photograph fills the screen as it arrives.** Escape or `F` comes back to the panels,
  and the next shot fills the screen again; untick **Show each shot full screen** to browse
  without that happening. Remembered in `tether.toml` as `full_screen_on_shutter`.

  It waits for the picture rather than reacting to the shutter itself, so the screen never
  fills with the **previous** photograph while the new one is still crossing the wire. All
  three ways a picture reaches the screen do it: the small copy, the full-size file when it was
  asked for, and the camera's own post-view rendering when it is small enough to be one.

### Fixed

- **The full-screen note is written once, not once per photograph.** Entering full screen went
  through the same path as pressing `F`, which explains how to leave — so a burst would have
  added dozens of identical lines.

### Notes

- **A setting added later defaults the way it is meant to.** Serde's default for a `bool` is
  `false`, so `full_screen_on_shutter` would have been silently switched *off* for anybody
  whose `tether.toml` predates it. There is a test that loads a file written before the setting
  existed and checks both halves of that.

## 0.2.0-beta.9 — the small copy, and the full-size file when you want it

Asked for: small copy mode, with the option to download the big file.

### Changed

- **The app fetches the camera's small copy of each photograph, not the full-size file.** A
  small copy arrives in about a second over Wi-Fi; a 33 MP original takes about twenty, and a
  tethering session is usually about seeing the shot. The small copy is saved in the capture
  folder as `<number>-small.jpg`, which is what the capture list and the buttons point at.
- **`Also download the full-size file` in the Session panel** turns the original back on, and
  the choice is remembered in `tether.toml` as `fetch_originals`.
- **`Get full-size file` fetches the original for the most recent shot.** The per-shot version
  of the same thing, for the one frame that is worth the wait.

### Fixed

- **A post-view image that is not smaller than the file is no longer fetched.** The camera's
  `OnNotifyPostViewImage` carries a size, and the listing already gave us the file's, so the
  comparison costs nothing and happens before a byte moves. On this body, in JPEG mode, the
  "post-view image" *is* the JPEG — 14,402,601 bytes offered for a 14,402,601-byte file, twice,
  for two different shots. Fetching that as a preview was a twenty-second transfer competing
  with the second-long one it was meant to replace. When it turns out to be the file,
  post-view is switched off at the camera for the rest of the session so it stops preparing
  them.
- **The capture list shows what was actually saved.** In small-copy mode a one-megabyte copy
  was listed as "12.4 MB" — the size of the original nobody had asked for.
- **The camera's own preview is no longer fetched while a transfer is running.** That made it
  the one transfer that ignored the one-at-a-time rule, which is the rule that stops the camera
  refusing things.
- **`Get full-size file` no longer blocks the window while the camera answers.** The note
  beside it said a worker thread would arrive later, and it has.
- **A new connection tries the camera's own preview again**, which is what the log promises
  when it says post-view has been switched off for this session.

## 0.2.0-beta.8 — the camera's own preview, and one transfer at a time

Reported as previews not keeping up with rapid shutter presses. Two answers: ask the camera to
send its own preview instead of asking for one it refuses, and stop putting several transfers
on the wire at once.

### Added

- **The camera now offers its own preview of every shot.** Two `SetDeviceSetting` calls after
  connecting — `EnablePostView` and `PostViewTransferringType` set to the RAM transfer — which
  is exactly what Sony's own RemoteTransfer sample does. The camera then calls
  `OnNotifyPostViewImage` as soon as the shutter closes, and the app collects it with
  `PullPostViewImage`. The receiving half of this has been written and unused since the
  beginning; only the switch was missing. It matters because the other preview route,
  `GetRemoteTransferContentsCompressedDataFile`, is refused with `GetContentsDataDisable`
  every time this body is busy — which is precisely when somebody is shooting quickly.

### Changed

- **One transfer at a time, previews before originals.** Previews and originals have separate
  queues, and an original may not jump ahead of a preview that is waiting. Until now a two-shot
  burst started four transfers at once, and the refusals in the log cluster exactly where
  transfers overlap. **The priority is an order, not a thread priority**: the link is the
  limit, and moving work between threads changes nothing about bandwidth.
- **Starting a transfer no longer happens on the thread that draws the window.** Each call
  into the SDK can block for up to a second while it retries a busy camera, so it runs on a
  worker and reports back. The SDK error code is read in the worker, while it is still the
  last one.
- **Long paths in the side panel are shortened in the middle, and never wrap.** The capture
  folder and the settings file were printed in full, which pushed the `Open folder` button off
  the edge of a narrow panel and wrapped the path onto a second line. Both keep the drive at
  one end and the folder at the other, and the full path is in the tooltip.
- **`Open folder` sits on its own line**, below the folder it opens.

### Fixed

- **"This camera will not produce a small copy" is said once, not once per refusal.** A burst
  produced the same paragraph five times and buried everything around it.
- **A completed transfer releases the next one.** Found while checking this release: nothing
  released the single-transfer slot when a transfer finished, so every completed transfer would
  have waited out the thirty-second watchdog before the next could start.

## 0.2.0-beta.7 — wait when the camera says not now

Reported as errors whenever the camera's mode was changed on the body. The camera had been
saying why all along; the app had not been listening.

### Fixed

- **The app stops asking for transfers while the camera is in a menu or changing mode.**
  `0x00008D03`, `CrError_RemoteTransfer_GetContentsDataDisable`, is the camera saying "not
  now", and it stays that way while its menus are in use. The app retried at once, six times
  per photograph, one at a time, two seconds apart; the queue grew faster than it drained, so
  previews arrived two minutes late and the log filled with failures that were never going to
  succeed. Three refusals in a row now pause transfers for ten seconds and say why.
- **The app no longer keeps asking for a small copy after deciding the camera will not make
  one.** "This camera will not produce a small copy" was followed by five more attempts per
  photograph, because the attempt was queued before the decision was taken.
- **Reconnecting starts a new session, as the log promises.** "Asking again next time the app
  connects" was printed and never honoured — the flag was set the first time the camera
  refused and never cleared, so one bad session meant no previews for the rest of the run.
- **The preview timing is no longer measured from a stale shutter press.** A photograph taken
  on the camera was reported as arriving "after 114.5s", timed from the last press in the app.
- **A wireless connection is no longer described as a cable.** This camera reports its
  connection as `IP`; the check looked for "ethernet", "wifi" and "wi-fi", so every wireless
  session was logged as `over Usb` and given cable advice.

### Changed

- **The camera's chatter no longer buries the lines that matter.** A property change — a dial
  turned, a menu opened — produced two log lines, several times a second. They are counted and
  mentioned at most once every two seconds.
- **Codes that are notifications are no longer called warnings.** `0x00020011` is
  `CrNotify_Captured_Event`: the camera saying it has taken a photograph. It was logged as
  `camera warning 0x00020011`.

## 0.2.0-beta.6 — only the photographs you take

Reported as the app downloading the whole card, which is the opposite of what it is for.

### Fixed

- **The app fetched the whole card instead of only the new photographs.** It decided "new"
  by what it had not seen before, and marked itself baselined after the **first listing,
  whatever that listing said** — including an empty one, which is easy to get while the
  camera is still waking up after connecting. The next listing then looked like a card full
  of new photographs, and the app fetched every one. The decision is now the one the app
  always meant: **taken after connecting**. The camera's capture time is read from its
  contents list and the newest one seen becomes a mark, so only photographs with a later
  time are fetched. An empty first listing establishes nothing, and a camera that reports no
  times keeps the older rule, which is never applied before a listing that had content in it.
- **The app stops asking for a small copy of a photograph when the camera will not make
  one.** `0x00008D03` on every shot is not a busy camera; it is a body that does not do
  this. After three refusals the app says so once and stops asking, instead of six attempts
  per photograph for the rest of the session. The camera's own preview still arrives when it
  offers one.
- **What is catalogued rather than fetched is now said out loud** —
  `catalogued 412 photograph(s) already on the card; not fetching them` — so a session that
  is deliberately quiet cannot be mistaken for one that is stuck.

### Added

- **Content transfers are logged by name.** Sony's `OnNotifyContentsTransfer` reports start,
  completion, cancellation on the camera and several failure states through one callback. The
  app printed its numeric code; it now says which state it is.

### Investigated and rejected

- **Fetching photographs by content handle, without listing the card.** It looked like the
  answer: the camera's notification carries a handle and a file name, and
  `GetContentsDetailInfo` plus `PullContentsFile` take the handle. It was built, and it was
  wrong — that callback is the transfer *lifecycle* of another API family, and its completion
  state carries a file name, so treating it as "new content" starts a transfer whose
  completion arrives the same way. Fetch the same photograph for ever, once per shot, over
  Wi-Fi. It also would not have avoided the listing: the handle is supposed to come from
  `GetContentsHandleList`, which is itself a listing. Reverted whole, and the full reasoning
  is in [docs/m1-binding.md](docs/m1-binding.md) so it is not attempted a third time.

## 0.2.0-beta.5 — a deadlock, and a preview that does not give up

Reported as the app crashing when the shutter is pressed on the camera itself over Wi-Fi.
Nothing crashed: it deadlocked, and the log stops exactly where it stopped moving.

### Fixed

- **A deadlock that looked like a crash.** Every call into the shim holds its lock for the
  duration of the call into Sony's SDK, and several of those calls hold it for seconds while
  retrying a camera that is busy writing a file — which is the state a manual shutter press
  creates. The SDK delivers its notifications from inside those calls, and the callback took
  the same lock. So the callback waited for a lock held by a thread that could not release it
  until the SDK returned, while the SDK waited for the callback: the window stops repainting,
  Windows offers to close it, and it reads as a crash. The callback path is now lock-free,
  and a test reads the C++ and fails if a lock reappears there.
- **The preview is asked for again when the camera was not ready to send it.** Only the file
  itself was retried, so a refused preview meant the app never showed the small copy at all —
  the photograph appeared twenty seconds later as the full file, and nothing said the preview
  had been refused. Both are retried now, separately, so asking again for one cannot start a
  second transfer of the other, and a retried file reuses the path already chosen rather than
  leaving `DSC07426-1.ARW` beside the original.
- **A photograph the camera would not hand over yet is no longer lost.** `0x00008D03`,
  `CrError_RemoteTransfer_GetContentsDataDisable`, means "not now". The listing marks an item
  as seen the moment it appears, so a failed fetch used to be the end of it — never fetched,
  never mentioned again. Failed items now wait in a queue and are asked for again, up to six
  times, one at a time, two seconds apart, with a line in the log each time.

### Changed

- **The view says whether it is showing the preview or the file.** The two look identical at
  this size and nothing distinguished them, so "why am I looking at the full image rather
  than the preview?" was a question the app prompted rather than answered.
- **The shim's own retry is shorter.** It holds the lock, so each attempt blocks the window.
  Patience now lives in the app's queue, where it costs nothing.

## 0.2.0-beta.4 — the folder, and a card error that no longer stops everything

Reported: previews arrive, then the camera reports `0x00008D06` and everything stops.

### Fixed

- **A card error no longer ends a working connection.** `0x00008D06` is
  `CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1` — the SDK could not parse the
  card's file list — and the app treated every camera error as fatal. The session was
  declared dead, every later call was refused, previews stopped, and it looked as though the
  app had hung. **The camera was connected the whole time.** Errors about the card, and
  about one operation, now keep the session and say so. Errors about the connection, memory,
  initialisation, the transport adaptor, the device, or our own misuse of the API still end
  it, because those mean the session is not worth continuing with.
- **The preview timing line no longer prints an impossible `0.0s`.** That is what it said
  when the shutter was fired on the camera rather than from the app, where there is no
  moment to measure from, and it now says exactly that.
- **Three packaging faults**, found by running the packaging end to end for the first time:
  the manifest asked the file collector to strip a prefix it had already stripped, which
  failed the build outright; the verification script was copied with its source path, so it
  landed in a `packaging/` folder inside the zip; and nothing checked that the files a
  package is not a package without were present, which is how the first two went unnoticed.

### Changed

- **The card listing goes back to the whole list**, which is what Sony's own sample asks
  for. It had been capped at 32 items to save time over Wi-Fi, and the parse failure above
  appeared in the same release. That is correlation, not proof — but the rule in
  `docs/verification.md` is to copy the vendor's call sequence rather than improve on it,
  and their API notes give `maxNums` no ordering guarantee, so a cap risks returning the
  oldest items rather than the newest.
- **The card is no longer listed twice per photograph.** A timer and the camera's own
  "contents changed" report both called it, and on this body both fire. The listing is the
  slowest thing the app does over Wi-Fi and it runs on the drawing thread.
- **The listing is timed and printed every time**, not only when it takes over a second,
  which hid the ordinary case. `listed 12 item(s) in 340 ms` is the line that answers
  whether listing is worth optimising.

### Added

- **Buttons to open the folder the photographs are going to.** `Open folder` in the Session
  panel, and `Show last file` in Captures, which opens the folder with that file selected —
  Windows and macOS can do that, Linux opens the folder. Both work on an empty folder, which
  is the state a new capture folder is in, and both report failure rather than doing nothing.
- **`SHA256SUMS.txt` and `verify-package.ps1`**, which check every file in the package
  against a hash taken when it was built, and only then clear the Windows warning. There is
  no free code-signing certificate that fits a package carrying Sony's runtime — SignPath
  Foundation's terms exclude proprietary components, and Certum's open-source certificate is
  €25–69 — so this is the honest alternative: do the checking, and say what the warning
  means. `docs/windows-warning.md` has the detail.
- **Names and explanations for `0x00008D03` to `0x00008D07`**, which were arriving as codes
  nobody had written down.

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
