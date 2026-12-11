# Sony tether app 0.2.0-beta.13

Tether a Sony A7 IV over a USB cable or over Wi-Fi: fire the shutter from the computer,
fetch each shot as it is taken, and fill the screen with it for whoever is watching.

**Beta.** Verified on a Sony A7 IV, firmware 6.02, over both a cable and Wi-Fi. Live view
is shelved and the app says so. See `docs/beta.md` for what beta means here.

## What changed since beta.12

Nothing a photographer does. This build carries an internal reorganisation: the copy queue,
the connection state machine and the command line each moved into their own module, and the
app's tests went from 10 to 35.

That is why this release exists: it is the build to use to confirm that a real shoot
behaves exactly as beta.12 did. The paths that moved are the ones to try.

## What has not been tested

The reorganisation is meant to change no behaviour, but a refactor that claims to be
invisible is exactly the kind that is not. A burst of shots and an unplug are the things to
try. `docs/verification.md` lists what has and has not been run on hardware.

## Installing

1. Download `tether-app-0.2.0-beta.13-windows-x86_64.zip` from this release.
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
