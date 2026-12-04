# What proves what

This project has spent more time on failures that compiled cleanly than on anything
else. Three so far:

| Failure | What it looked like | What would have caught it |
|---|---|---|
| The shim was missing from the release | A working build, a package with no shim | Somebody looking. Now automated |
| `LoadLibraryExW failed` | The shim was in the package and Windows would not load it | Loading the packaged shim, in CI |
| `No camera found` with `Init` succeeding | The camera files were in `sdk/`, and the SDK expected them beside the program | Running against a camera. Nothing cheaper |
| The packaged app found no SDK at all | A layout change shipped without the loader change that reads it | Running the packaged app, in CI |

Every one of them sat in the gap between **compiles** and **loads on the machine that
matters**. CI proved the first and said nothing about the second.

## The rules

1. **CI loads the artifact it builds.** `release.yml` extracts the zip and runs
   `tether-app.exe --diagnose`, then loads the packaged shim through the loader. A
   release that cannot find or load its own camera files now fails in the pipeline
   instead of on somebody's desk.
2. **Every build can explain itself.** `tether-app --diagnose` prints paths, the search
   it performed, each required file and whether it loads, the ABI version, `Init`, and
   enumeration with the raw reason. When a run fails, the report is the thing to ask
   for — not the friendly message.
3. **Never throw away a reason to make a message friendlier.** Mapping
   `CrError_Adaptor_Create` to an empty list cost us the one detail that separated "not
   plugged in" from "the adaptor would not start". Summarise, never discard.
4. **Prefer the vendor's arrangement to our own tidier one.** Sony's samples put
   `Cr_Core.dll` and `CrAdapter/` beside the executable. We put them in a subfolder
   because it looked better organised, and the only way to find out which the SDK
   expects was to have it fail. Matching their layout removes the question.
5. **A vendor sample that works proves the vendor's layout, not ours.** `connect.exe`
   succeeding told us the driver and camera were fine, and nothing about our package.
6. **Anything no machine has run is unverified, and is written down as such.** "The
   code compiles" is not a status. The list of what has actually been executed is under
   *What has been run against a camera*, and it is short.
7. **Changes that must land together are one change.** The layout moved into a package
   in one commit and the loader learned to read it in another; the release shipped
   between them. Packaging and reading the package belong in the same commit, and the
   smoke test enforces it.

## The class we cannot fix, only survive

The SDK is closed source. When it crashes — and unplugging a camera is the classic
case — there is no patch for it. Worse, our design invited it: on an unplug the app
logged the disconnection and carried on, while the live-view thread kept calling into
a device that was no longer there, sixty times a second.

Two defences, in order of how much they help:

1. **Stop calling it.** The session is marked dead the moment the SDK reports a
   disconnect or a serious error, the live-view thread exits, and every call site
   refuses afterwards. This is cheap and it removes the invitation.
2. **Isolate it.** Run the SDK in a child process, so a crash inside it kills the
   helper rather than the application — which becomes "the camera helper stopped,
   reconnect?" instead of losing the shoot. This is M3, and it is the only defence
   that survives a genuine bug in their code.

The general rule: any dependency that can take the process down should not share a
process with work you care about.

## What has been run against a camera

One camera, on a desk, by hand: a **Sony A7 IV (`ILCE-7M4`), firmware 6.02**, on Windows.
This is the only hardware evidence in the project, and everything below is a record of
something that was watched happening. `--diagnose` prints the machine's details.

### Confirmed by running it

| | Version | What was seen |
|---|---|---|
| USB connection | alpha.32 | The camera is found, the model and firmware are read, and the session reaches ready. **143 ms**, down from 25 s |
| Shutter and download | alpha.32 | The shutter fires, the file downloads with progress, and the shot appears in the app |
| Wireless connection | **alpha.35** | Both camera modes connect and photographs appear. The original takes roughly 20 s over Wi-Fi |
| Starting up, loading the SDK, initialising, enumerating | **beta.2** | The app runs on the photography PC, reports the SDK it found, and reports "No camera found" over Wi-Fi. That last message is itself evidence: everything before the search worked, and the search is what came back empty |
| Windows warning about an unsigned program | beta.2 | Reported, and expected. `docs/windows-warning.md` answers it |
| A settings file placed by `--config-dir` | beta.1 | Run here, not on the photography PC: the folder is created, `tether.toml` is written into it, and the log names the file in use |
| **The preview arriving before the original** | **beta.3** | `preview on screen after …s` in the log, from a real wireless session. The screen-sized copy is fetched and displayed; the original follows |
| Wireless connection, for the second time | beta.3 | Connected over Wi-Fi again, and photographs arrived — after the fingerprint length fix, the firewall being allowed, or both |
| Photographs fetched without listing the whole card | beta.6 | `catalogued 33 photograph(s) already on the card; not fetching them` at connect, then one fetch per shot afterwards |
| Waiting when the camera is in a menu | beta.7 | `the camera is not accepting transfers: it is in a menu, or changing mode`, then quiet, then `asking the camera for transfers again` |
| The camera's own preview being checked before it is fetched | beta.8 | `14,402,601 bytes` offered for a `14,402,601`-byte file, twice for two shots — the post-view image on this body is the JPEG, and the app stopped asking for it |
| **Small-copy mode** | **beta.9** | Reported working over Wi-Fi: the small copy is what arrives, and the full-size file is fetched only when asked for |

### Written but not yet run against a camera

Stated plainly, because "it compiles" is not a status. Each of these is reviewable and
none has been watched working:

| | Why it is expected to work | What would prove it |
|---|---|---|
| Disconnect on its own thread | The hang was the drawing thread doing the teardown; the teardown is now elsewhere | Disconnecting over Wi-Fi without the window freezing |
| Keeping the session through a card error | The camera was connected; only the listing failed | A shot after `0x00008D06` still arriving, instead of previews stopping |
| The lock-free callback path | The deadlock was two locks and one thread; one of them is gone | A manual shutter press over Wi-Fi, with no freeze and no lost shot |
| Retrying a photograph the camera was not ready to send | `GetContentsDataDisable` means "not now", and the app now asks again | A shot appearing a few seconds late instead of never |
| The whole file listing, unchanged from Sony's sample | It is the vendor's own call, and the only change was reverted on suspicion | A card listing with no `ContentsInfoParseFailed` |
| Searching for a camera three times instead of once | Network discovery is lossy, and one three-second window is a coin flip | A Wi-Fi connection succeeding, with three attempts or fewer in the log |
| Advice that matches the transport | Unknown until it fails, which is the point: the message is the diagnostic | A wireless failure that talks about the firewall rather than the cable |

The first two were prompted by reports from the camera, and the reports were against the
release before them. So they are **answers that have not been tested**, and the honest
thing is to say so rather than to call them fixed.

## Transfers are disabled while the camera is in a menu

Reported as errors whenever the camera's mode was changed on the body. The log shows why, and
the camera said so all along:

| Code | Name | Meaning |
|---|---|---|
| `0x00008D03` | `CrError_RemoteTransfer_GetContentsDataDisable` | "not now" — transfers are off while the menus are in use |
| `0x00020011` | `CrNotify_Captured_Event` | a photograph was taken — a notification, logged as a warning |
| `0x00020035` | `CrWarning_DisplayListChanged_Video_EIGainDisplayList` | the camera's menu changed |

All three were confirmed by compiling against Sony's headers rather than by reading the
numbers, which had been wrong twice before.

What the app did about it was wrong in a way that made everything worse: it retried at once,
six times per photograph, one at a time, two seconds apart. The camera refuses for as long as
the menus are being used, so the queue grew faster than it drained, previews arrived two
minutes late, and the log — thousands of lines of it — buried the reason under its own noise.

Three refusals in a row now pause transfers for ten seconds, and the log says which menu
state the camera is in rather than printing a code.

## A deadlock that read as a crash

Reported as the app crashing when a photograph was taken on the camera over Wi-Fi. Nothing
crashed: the app deadlocked.

Every entry point into the shim holds `g_mutex` for the duration of its call into Sony's
SDK. Several hold it for seconds, retrying a camera that is busy writing a file — which is
the state a manual shutter press puts it in. The SDK delivers its notifications from inside
those calls, and the callback took the same lock to read two pointers.

Callback thread waits for a lock held by a thread that cannot release it until the SDK
returns. The SDK waits for the callback. The window stops repainting, Windows offers to
close it, and the log simply stops.

Fixed by reading those two pointers as atomics and routing everything through one
lock-free helper. Guarded by a test that reads the C++ and fails if a lock reappears in the
callback path, proved by reintroducing the lock and watching the test fail.

**The general lesson, which this file exists for:** a lock held across a call into
third-party code is a lock held across code that may call back into us. The connect path
already knew this — there is a comment there about releasing the mutex before waiting — and
the pull path did not.

## A camera-side parse failure, and what was done about it

`0x00008D06`, `CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1`: the SDK could not
parse the file list the camera sent. It arrives through `OnError`, asynchronously, so the
call that asked for the list may have returned success.

Three things happened in response, none of which is proof of a cure:

1. **The listing went back to the whole list.** It had been capped at 32 items in the same
   release, to save time over Wi-Fi. The change is reverted because the rule here is to copy
   the vendor's call sequence, and this was our improvement on it.
2. **A card error no longer ends the session.** That was the part that made it look like a
   hang, and it was wrong regardless of the cause.
3. **It is named and explained** rather than reported as an unknown code.

If it happens again with the listing back to standard, it is the camera and the SDK
disagreeing rather than anything here, and the next step is to ask Sony with the log.

## What is still not covered

**The camera itself, automatically.** No hosted runner has one, so every camera-facing path
is proven on a desk, by hand. That is why M3's process isolation is the answer to a crash
inside the SDK rather than a test that would catch it.

A self-hosted runner was considered and **ruled out, deliberately**. It would have
tested the real hardware on every push, but it means running code from a public
repository on a personal machine, and that trade is not wanted here. The decision is
recorded so it does not have to be re-argued.

What that costs, stated plainly: every camera-facing change is proven by a person with
a camera, so a mistake costs a release and a test run rather than four minutes of
pipeline. The discipline that follows from it:

1. **Batch camera-facing changes.** One release with three fixes beats three releases
   with one each, because each release costs a download and a test.
2. **Every release has to be worth testing**, which in practice means it carries its
   own explanation: timings in the log, a live-view status line, a property dump, a
   `crash.txt` for panics, and `--diagnose` for everything else.
3. **Ask for the specific line, not the whole log.** "The Live view line" is a
   question somebody can answer in ten seconds; "send me the log" is not.
4. **Never spend a release on a guess.** If a cause can be read out of the code, the
   headers, or the API reference, read it first — the deadlock, the wide-string bug and
   the callback lifetime bug were all found that way, not by running anything.

## Asking for help with a failure

If the app will not work, the useful thing to send is:

```
tether-app.exe --diagnose
```

It writes `diagnose.txt` beside the executable and prints the same text. It is
designed to keep working when nothing else does: it does not need the window, a
camera, or a working SDK.
