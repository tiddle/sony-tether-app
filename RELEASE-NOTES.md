# Sony tether app 0.2.0-beta.11

Tether a Sony A7 IV over a USB cable or over Wi-Fi: fire the shutter from the computer,
fetch each shot as it is taken, and fill the screen with it for whoever is watching.

**Beta.** Verified on a Sony A7 IV, firmware 6.02, over both a cable and Wi-Fi. Live view
is shelved and the app says so. See `docs/beta.md` for what beta means here.

## What changed since beta.10

- **The "File name prefix" box is gone from the Session panel.** It never changed a file
  name: captures are saved under the camera's own name, and the small copy as
  `<number>-small.jpg`. `filename_prefix` in `tether.toml` is ignored from now on, and a
  file that still carries it loads unchanged.
- **A post-view notification no longer holds up the events behind it.** It could delay
  the notice that a download had finished by a frame; it no longer does.
- **Switching the camera's post-view off no longer does camera work on the drawing
  thread**, which is where a stall would have shown.
- **A failed request for the camera's own preview logs a clean sentence** instead of a
  stray backslash.

Nothing else in the photographer's path changed.

## What has not been tested

The two behaviour fixes above are camera-facing and have not been run against a camera
yet. They compile, pass the tests, and are reviewable, but no machine has exercised them.
Treat a report about either as the first real evidence. `docs/verification.md` lists
exactly what has and has not been run on hardware.

## Installing

1. Download `tether-app-0.2.0-beta.11-windows-x86_64.zip` from this release.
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
