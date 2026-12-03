# Live view: shelved

**Status: shelved, as of alpha.31.** Nothing polls the camera for live view. The app says
so in the side panel and in the log.

This file is the record: what was tried, what was ruled out, what was established as fact,
and what to do first if anybody picks it up again. It exists so the next attempt does not
start from the beginning.

## The problem, stated exactly

The app asks the camera for a live-view frame and gets a **zero-byte buffer** back. The
call reports success and the buffer is empty.

The same camera, on the same machine, over the same cable, streams live view to Sony's own
`getLiveViewAndOSD.exe` from the SDK's `samples/` folder. So live view works on this body,
this firmware and this computer. **The fault is in our code or our process**, not in the
hardware, the driver or the firmware.

## Facts established along the way

These cost releases to find. Treat them as known.

| Fact | How it was established |
|---|---|
| `CrDeviceProperty_LiveViewProtocol` is **not supported** on `ILCE-7M4` | Sony's per-model API table, and the camera refusing the property |
| `LiveViewStatus` and `LiveView_Image_Quality` **are** supported on `ILCE-7M4` | The same table, and the property dump returning values |
| Live-view calls must come **after** `OnConnected` | Calling them earlier returns `0x00008402`, `CrError_Api_InvalidCalled` |
| `GetLiveViewImage` can report success **and** return nothing | Reproduced in every build, with the size logged either side of the call |
| Our connect path was calling live-view functions too early | Found by reading, not running. Removed in ABI 9 |

## Theories already tried and ruled out

Four, each with a fix that did not produce a picture:

1. **Wrong call order.** Live-view setup was hoisted before the connection completed.
   Fixed; still nothing.
2. **Wrong property.** Believing the body supported `LiveViewProtocol`, the app set it.
   The body refuses it; the fix removed the set and changed nothing else.
3. **Buffer size.** The app trusted the size the camera reported. Also tried ignoring that
   size and asking for a buffer of our own choosing. Neither produced bytes.
4. **Nothing polling at all.** A full rewrite of the polling loop, with the status and the
   frame info logged on every pass, showed the status never reaching a state that offers
   frames.

## The two experiments that remain

Both are written up in [PLAN.md](../PLAN.md) as the rule from here. Neither was run
because live view was shelved first, and both are cheap.

1. **Ask for a frame when the camera reports a zero-size buffer.** Sony's sample gives up
   at that point, so nobody has tried asking anyway.
   `tether-app.exe --live-view-test` runs the whole sequence in one command, bounded to 25
   seconds, and prints every value it produced.
2. **Vendor their function into a standalone binary.** Copy `_getLiveView` from
   `samples/` verbatim into a binary our build system produces. If their code, built by our
   build, delivers a picture, the difference is our process state — the callback object, or
   something called before live view. If it fails, the difference is the build.

## How to resume

1. Run `tether-app.exe --live-view-test` with the camera connected and read the values.
   The sequence is already instrumented; the answer is in what it prints.
2. Compare the build flags with Sony's `CMakeLists.txt`, character for character. The
   project has already been bitten once by a build-flag difference: `UNICODE` and the
   empty-string credentials both mattered, and both were found by copying the vendor's
   build rather than the vendor's API.
3. Then experiment 2 above, and read the result rather than guessing at a fifth theory.

The call sequence is kept in `backend-sdk::spawn_live_view`: unused, marked as shelved, and
compiled, so a future attempt does not have to write it again.

## Why shelving was the right call

A tethering workflow's "preview" nearly always means *"show me the shot I just took"*
rather than continuous video. That is the **post-view image** — a different mechanism from
the live-view stream — and it works. Over Wi-Fi the app now asks the camera for a
screen-sized copy of the shot, which arrives in about a second while the original is still
crossing the wire.

So the hole left by live view is narrower than it sounds, and the app is useful without it.
