# The beta

## What beta means here

The whole path a photographer uses works on real hardware, on one camera: connect, fire the
shutter, see the shot, get the file, over a cable or over Wi-Fi.

Beta does **not** mean:

- It has been tried on cameras other than the A7 IV. The capability matrix in
  `crates/camera-core/data/cameras.json` lists what is claimed per model, and the A7 IV is
  the only row with real testing behind it.
- It has been tried on more than one Windows machine. One, the computer the camera is
  attached to; `--diagnose` prints its version if you need to know it.
- Nothing crashes. The SDK is closed source, so a crash inside it cannot be fixed, only
  survived — see milestone M3 in `PLAN.md`.
- Live view works. It is shelved, and `docs/live-view.md` explains why.

Several things in this release have **not** been run against a camera yet, and
`docs/verification.md` lists them under *Written but not yet run against a camera*: the
threaded disconnect, keeping the session through a card error, the lock-free callback
path, retrying a transfer the camera refused, and the three-attempt camera search. All
are written and reviewable; none has been seen working. Treat a report about any of them
as the first real evidence.

What *has* been confirmed on real hardware is the whole path a photographer uses —
connect, shoot, fetch, show — over a cable and over Wi-Fi, including small-copy mode and
the camera's own preview. `docs/verification.md` has the dated list.

## Before you report a problem

Two things, in this order:

1. **`log.txt`, beside `tether-app.exe`.** Every line the app shows is also written there,
   so it survives a crash. The last line names the step that failed.
2. **The faulting module**, if the app disappeared rather than closing. Event Viewer →
   Windows Logs → Application → the Error at that time. It says which module died:
   - `tether-app.exe` — our bug, and we can fix it.
   - `Cr_Core.dll`, `Cr_PTP_IP.dll` — Sony's, inside code we cannot see. Nothing in our
     process can catch it, which is the argument for M3's process isolation.

The distinction decides what happens next, so it is worth the two minutes.

`tether-app.exe --diagnose` prints everything else: the Windows version, whether the SDK
was found and which version, the settings in use, and where captures go. It writes
`diagnose.txt` beside the app.

## Known limitations

| | |
|---|---|
| **Live view** | Shelved. The app says so rather than pretending |
| **One camera at a time** | Multi-camera is not attempted |
| **The SDK is not fetched** | Use a zip built with Sony's libraries, or supply your own. `docs/windows-setup.md` |
| **Wireless is slow** | About twenty seconds for a large file. The preview arrives in about one; the rest is the medium |
| **No editing or rating** | The app writes files and shows the latest. Library management is somebody else's job |
| **Wireless credentials are stored in plain text** | `tether.toml` is readable by anything running as you. The camera protocol leaves no other choice |
| **Windows warns you before it runs** | The app is not code signed, so SmartScreen has nothing to vouch for it. Expected, and `docs/windows-warning.md` explains it, how to verify the download, and what signing would cost |

## What a report should contain

Plain answers to these are enough. There is no template.

1. What you did, in order.
2. What you expected to happen.
3. What happened instead.
4. Whether the cable or Wi-Fi was in use.
5. `log.txt`, or the last few lines of it.

If the app closed by itself, add the faulting module from Event Viewer.

## What is being worked on next

In the order they are planned. `PLAN.md` has the full milestone list.

| | |
|---|---|
| **M3** | Survive the camera being unplugged, and move the SDK into its own process so a crash inside it does not take the app with it |
| **M4** | Onboarding: the driver install, a checklist of camera settings, and a **Get camera support** button that fetches Sony's SDK for somebody who has none |
| **M6** | Camera-side look controls: exposure compensation, white balance, Creative Look |
| **M7** | Preview adjustments, non-destructive, written to XMP |
