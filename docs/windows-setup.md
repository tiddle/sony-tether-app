# Getting connected on Windows

Two things, once each, then you can shoot tethered.

You do **not** need to install any developer tools. If a page tells you to
install Visual Studio, CMake or Rust, you are on the wrong page — that is for
people building the app from source.

## 1. Install the camera driver (once)

Windows does not recognise the camera on its own. Sony supplies a driver for it.

1. Get the driver folder from Sony's Camera Remote SDK download, file `Driver.zip`.
   Extract it. You want `srcameradriver.inf` — ignore
   `srcameradriver_dscrx0m2.inf`, that is for a different camera.
2. Right-click **Start**, choose **Terminal (Admin)**.
3. Run this, replacing the path with where you extracted it:

   ```powershell
   pnputil /add-driver "C:\path\to\Driver\srcameradriver.inf" /install
   ```

   Or, if you prefer clicking: right-click `srcameradriver.inf` and choose
   **Install**, then approve the prompt.

This is the step the app will do for you in a later version. Until then it is
manual, and there is no way around it.

## 2. Tell the camera to expect a computer

On the A7 IV:

1. **Setup → USB → USB Connection Mode** → **Remote Shooting**.
   This stops the camera asking what it is plugged into every time.
2. **Network → Cnct./Remote Sht. → Remote Shoot Function → Remote Shooting** → **On**.
   It is ready when this reads **On**.

Use a USB cable that carries data. Many cables in a drawer are charge-only.

## 3. Plug in and connect

Start the app, plug the camera into the computer, and press **Connect**. The
status line turns from `disconnected` to the camera name.

## If the app stops answering

A camera that has been through a crash, or through a lot of connecting and
disconnecting, can leave its driver in a state where the camera support hangs instead
of answering. The symptom is an app that never finishes connecting, or a diagnostic
that stops part-way.

1. Switch the camera **off and on**.
2. Unplug the USB cable and plug it back in. A different port is worth trying, on the
   machine itself rather than through a hub.
3. If it still hangs, restart Windows. A wedged USB driver survives everything except
   that.

## If it does not work

| What you see | What to do |
|---|---|
| `No camera found` | Check the cable, then the two camera settings above, then the driver. In that order, because that is the order of likelihood |
| The camera asks a mode question every time you plug in | Setting 1 above did not stick. Set it again |
| Device Manager shows the camera as an unknown device | The driver is not installed. Repeat step 1 |
| It connects, then drops after a few minutes | The camera is sleeping. Raise the auto-power-off time in `Setup → Power Setting` |
| Live view is black but the shutter works | The camera is in a mode that does not stream preview. Switch to a stills mode |
| Everything stops after a long session | Plug the camera into a powered USB port. Tethering draws more power than a battery likes |

## What the app will do about this eventually

Every step on this page is a candidate for automation, and M4 in
[PLAN.md](../PLAN.md) is where that happens: a single installer that handles the
driver, and an in-app checklist that shows these steps with a tick next to the
ones already done. Nothing here should still be manual in the first release.
