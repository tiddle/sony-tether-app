# Sony tether app 0.2.0-beta.12

Tether a Sony A7 IV over a USB cable or over Wi-Fi: fire the shutter from the computer,
fetch each shot as it is taken, and fill the screen with it for whoever is watching.

**Beta.** Verified on a Sony A7 IV, firmware 6.02, over both a cable and Wi-Fi. Live view
is shelved and the app says so. See `docs/beta.md` for what beta means here.

## What changed since beta.11

- **The zip is named after the release.** `tether-app-0.2.0-beta.12-windows-x86_64.zip`
  instead of the same `0.2.0` name every beta used, so two downloads can be told apart
  without opening them.
- **Transfers run on one worker thread instead of a new thread per shot.** No difference
  on a single shot; on a burst it avoids creating and destroying a thread for every
  preview and original.
- Internal only: unused API was removed from `camera-core`, and the README no longer
  describes a stub backend that does not exist.

Nothing a photographer does has changed.

## What has not been tested

The transfer-worker change is camera-facing and has not been run against a camera since
it landed. It compiles, passes the tests, and is reviewable, but no machine has exercised
it. A burst is the thing to try. `docs/verification.md` lists what has and has not been
run on hardware.

## Installing

1. Download `tether-app-0.2.0-beta.12-windows-x86_64.zip` from this release.
2. Unzip it somewhere permanent and keep the folder together. Sony's libraries are loaded
   from beside `tether-app.exe`, so the files must stay together.
3. Run `tether-app.exe`. **Windows will warn you the first time**, because the app is not
   code signed. `docs/windows-warning.md` explains it and how to check the download first.
   The SHA256 of the zip is in the checksums section below.
4. The first launch shows three notices, which are a condition of Sony's licence. Accept
   them once.
5. Install the camera driver once, and set the two camera menu options. See
   `docs/windows-setup.md`.

The zip already contains Sony's runtime libraries. Nothing is built on the photography PC.
