# Wireless

The app talks to the camera over Wi-Fi as well as a cable. Sony's own compatibility
table lists the A7 IV as supporting USB and wireless, and not wired LAN.

**This is worth reading before trying it:** wireless is slower than a cable, it drops
when the camera sleeps, and Sony's documentation describes it as "intended for indoor
use such as video content production and tethered shooting". Use it when a cable is
impractical, not as a default.

Live view is shelved in this build, so wireless gives you the shutter, the download and
the preview of the shot just taken.

## Pick one of two camera modes

### A. The camera is the access point (Wi-Fi Direct)

1. On the camera: **Network → Cnct./Remote Sht. → Remote Shoot Function → Wi-Fi Direct
   Info**. It shows an SSID and a password.
2. On the computer: join that network.
3. In the app: press **Connect**.

Reconnects by itself? **No.** After the camera is switched off you have to do step 1
again. Sony says so plainly, and it is the main reason to prefer the other mode.

### B. The camera joins your network (Access Point)

1. On the camera: **Network → Wi-Fi → Access Point Set**, and join your network.
2. Check the address it was given: **Network → Wi-Fi → Display Wi-Fi Info**.
3. Camera: **Network → Cnct./Remote Sht. → Remote Shoot Function → Remote Shooting**
   = **On**.
4. In the app, open the **Wireless** panel in the sidebar and enter the user name and
   password from **Network → Network Option → Access Authen. Settings**. The defaults
   work; change them on the camera if you want different ones.

Reconnects by itself? **Yes.**

This mode has SSH access authentication on by default, which is why the app needs those
credentials. They are kept in `tether.toml` as plain text, because the camera protocol
has no other way to carry them — so treat that file as a secret. Leave both fields empty
for a USB cable; the app passes them only when the camera asks for them.

## What to expect after a shot

Two things arrive, in this order:

1. **A preview.** The camera renders a screen-sized copy, and the app asks for that first
   precisely because the original is slow over Wi-Fi. It is saved in a `.previews` folder
   beside the captures, and shown as soon as it lands.
2. **The original**, some seconds later — about twenty over Wi-Fi for a large file. It
   replaces the preview in the view.

The log records how long the preview took, so the wait is visible rather than
mysterious. That number is worth reading the first time: this ordering is new, and how
much it saves on your network is a question only your camera can answer.

Expect the original to be noticeably slower than over a cable. That is the medium, not a
bug, and it is why the preview goes first.

## Disconnecting

Disconnecting over Wi-Fi takes a few seconds while the camera lets go, and the window
keeps working while it happens — the status line says `disconnecting` until it is over.
Nothing needs clicking; wait for `disconnected` before connecting again.

## The firewall, in detail

This is the first thing to check, and it is worth explaining why it catches people.

Windows allows a program through the firewall **by its full path**. A release unzipped into
a new folder — `tether-app-0.2.0-beta.2\` rather than `tether-app-0.2.0-beta.1\` — is a
*different program* as far as Windows is concerned, and needs allowing again. If the prompt
appeared behind the window, or was dismissed, the app cannot be found over the network.

The log's first line names the exact file to allow:

```
program: C:\Users\you\Downloads\tether-app-0.2.0-beta.2\tether-app.exe
```

Windows Defender Firewall → **Allow an app through firewall** → **Change settings** →
**Allow another app…** → paste that path. Inbound, on the network profile you are actually
using.

## Before blaming the app

Sony lists these, in their order:

| | |
|---|---|
| **Windows firewall** | Allow the app incoming connections. This is the most common cause |
| **Airplane mode** | `Network → Network Option → Airplane Mode` → Off |
| **VPN** | Turn it off. A VPN on the computer stops the camera being found |
| **Distance and band** | Within 5 m, Bluetooth off, and 5 GHz if the camera offers it |

## If the camera refuses the credentials

The app says **"the camera rejected the wireless user name or password"** and the log has
`0x00008216`, which is Sony's `CrError_Connect_SSH_UserAuthenticationFailed`.

The values in the app do not match the values on the camera. Check them in this order:

1. **The camera:** `Network → Network Option → Access Authen. Settings`. The user name is
   usually `sony`; the password is whatever the camera is showing there.
2. **The app:** the Wireless panel in the side panel, or `wireless_user` and
   `wireless_password` in the settings file. The log prints which file that is, at startup.
3. **If either is empty**, the connection cannot complete in Access Point mode. A settings
   file created by `--config-dir` starts with both empty, so a fresh folder means retyping
   them.

The log prints whether the credentials were sent, and how long each was — never the
password itself — so an empty one is visible at a glance rather than after a camera round
trip. The connection also stops at the first refusal now, instead of waiting out its
timeout and then trying a second mode that cannot possibly help.

**Wi-Fi Direct mode needs no credentials at all.** If the camera is its own access point,
clear both fields rather than inventing values.

## If the app finds nothing at all

Wireless discovery depends on the computer already being on the same network as the
camera, so check the computer's Wi-Fi connection first — joining the camera's own network
in mode A is easy to forget.

If it still finds nothing, plug the cable in once and confirm the app sees the camera.
That separates a wireless problem from everything else.

## What is not implemented yet

- **Live view over wireless.** Shelved in this build. See `PLAN.md`.
- **Connecting by address.** Sony's SDK can be handed an IP address instead of searching,
  which helps on networks where discovery is blocked. The API is written up in
  `docs/m1-binding.md`; it waits until discovery proves unreliable in practice.
