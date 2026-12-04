# M1: the Sony SDK binding

Status: **written and validated against the real library** on Linux — the shim
loads, `Init` succeeds, enumeration returns cleanly, `Release` runs. Waiting on a
camera to prove the interesting half.

Everything below is checked against Camera Remote SDK **v2.02.00** headers and
against Sony's own `SimpleCli` sample, not guessed.

## The shape

```
camera-core  ←  backend-sdk  ←  ffi.rs  ←  tether_sdk_shim.{dll,so}  ←  Cr_Core
                                 libloading        C ABI                 Sony
```

| Piece | File |
|---|---|
| C ABI contract | `crates/backend-sdk/native/tether_shim.h` |
| C++ implementation | `crates/backend-sdk/native/tether_shim.cpp` |
| Build | `crates/backend-sdk/native/CMakeLists.txt`, or `cargo xtask shim` |
| Rust loader | `crates/backend-sdk/src/ffi.rs` |
| Backend | `crates/backend-sdk/src/lib.rs` |

## Two decisions worth recording

**The shim is loaded at runtime, not linked.** `ffi.rs` uses `libloading`. If we
linked it, a missing SDK would stop the app from starting at all, with a loader
error instead of a sentence a person can act on. Runtime loading also means the
same binary works whether Sony's libraries ship with us or the user installs them,
which keeps the licence question open.

**No `cxx` crate.** The plan said to use `cxx`. It turns out Sony's SDK is already
a flat `extern "C"` surface — the C++ is only in the argument types — so the shim
exposes plain C and Rust declares `extern "C"` directly. `cxx` would add a
generator and a build-time C++ dependency for nothing. The one C++ interface we
must implement, `IDeviceCallback`, never crosses the boundary; the shim turns it
into a C function pointer callback.

## The ABI

Thirteen functions. Every one returns 0 for success or a negative code, apart from
the ones that fill a buffer, which return the number of bytes written.

```c
int32_t tether_abi_version(void);
int32_t tether_init(void);
void    tether_release(void);
int32_t tether_enum_cameras(char* buf, int32_t len, int32_t timeout_sec);
int32_t tether_connect(int32_t index, tether_event_cb cb, void* user);
int32_t tether_disconnect(void);
int32_t tether_device_info(char* buf, int32_t len);
int32_t tether_properties(char* buf, int32_t len);
int32_t tether_live_view_info(int32_t* width, int32_t* height, int32_t* buffer_size);
int32_t tether_live_view(uint8_t* buf, int32_t len, int32_t* out_size, uint32_t* out_frame_no);
int32_t tether_focus_lock(int32_t on);
int32_t tether_shutter(void);
const char* tether_last_error(void);
```

`tether_abi_version` exists because there is no compile-time check across a
runtime-loaded boundary. The Rust side refuses a shim whose version it does not
know, which turns "mysterious crash" into "rebuild the shim".

## Lifecycle, from Sony's samples

```
Init → EnumCameraObjects → Connect → [ session ] → Disconnect → ReleaseDevice → Release
```

- `Init` and `Release` are process-global, so one session per process is the
  honest model. Two cameras means revisiting this.
- `Connect` keeps a pointer to our `IDeviceCallback`. The shim owns that object
  and frees it on disconnect.
- `CrReconnecting_ON` lets the SDK attempt its own recovery. Whether that is
  enough for unplug and replug is an M3 question — test it, do not assume it.

### Half press and release

Straight from `app/afShooting.cpp`:

```
half press → read property CrDeviceProperty_S1, set CrLockIndicator_Locked, write it back
release    → SendCommand(CrCommandId_Release, Down); 35 ms; SendCommand(..., Up)
```

### Live view is polled

`GetLiveViewImageInfo` gives width, height and buffer size. `GetLiveViewImage`
fills a buffer we own. There is no frame callback, so `lib.rs` runs one thread
that reuses one buffer and drops frames it cannot keep up with. The same buffer is
sized once, at connect, and a buffer above 32 MB is refused as a shim bug rather
than allocated.

## What running the real library taught us

Things no amount of reading would have produced:

1. **Enumeration with no camera returns `CrError_Adaptor_Create` (0x8703)**, not an
   empty list. The shim now maps that to an empty list, so the app shows its
   setup checklist instead of an error code.
2. **The SDK's types are split across namespaces.** `CrChar`, `CrInt32u` and
   friends are global; `CrError`, `CrDeviceHandle`, `CrDeviceProperty` and
   everything else are in `namespace SCRSDK`. Getting this wrong is a page of
   compiler errors.
3. **`CrChar` is `char` only when `UNICODE` is not defined.** The shim has a
   `static_assert` so a build with the wrong flag fails immediately instead of
   corrupting strings.
4. **Sony's Linux library needs `libxml2.so.2`.** Ubuntu 26.04 ships
   `libxml2.so.16`, so the Linux SDK does not load there without help. Another
   reason Windows, where the camera actually is, stays primary.
5. **Windows does not search the directory of a DLL it is loading.** Our shim
   imports `Cr_Core.dll` from the same folder, `LoadLibraryEx` was called
   with no flags, and the result was `LoadLibraryExW failed` with no explanation.
   Sony's samples never hit it because their CMake copies the libraries next to the
   executable — which is also why their sample working told us nothing about our
   layout. The loader now registers the SDK folder and its `CrAdapter/`, passes
   `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`, and probes the load first so a failure names
   the Windows error code. Full detail in [docs/sdk-layout.md](sdk-layout.md).

Lesson worth keeping: a vendor sample that works proves the vendor's layout, not
ours. The two were different in exactly the way that broke.

## Testing

Without a camera:

```
cargo test --workspace
```

With an SDK directory (the shim plus Sony's libraries):

```
TETHER_TEST_SDK_DIR=~/sony-crsdk/test-sdk cargo test -p backend-sdk -- --nocapture
```

That second command loads the real shim, calls `Init`, enumerates and releases.
CI cannot run it: hosted runners have no SDK, by design.

## Threading

- The shim holds one mutex over every SDK call, because the SDK is not documented
  as thread-safe. The live-view thread and the UI thread therefore never overlap
  inside Sony's code.
- Callbacks arrive on SDK threads. `IDeviceCallback` forwards them without
  holding the mutex, because the Rust side may call back into the shim.
- The Rust callback is `extern "C"` and must not panic. It copies the C string,
  sends on a channel, and drops the result.

## Running our app on Windows

**Nothing is built on the photography PC.** CI builds the release; that machine
downloads one zip. See the README section "Installing it on the computer that takes
the photographs".

### What CI does

`.github/workflows/release.yml`, job `sdk`, on a hosted Windows runner:

1. Downloads Sony's Camera Remote SDK from Sony. It is never committed and never
   cached in GitHub — it exists only in the runner's workspace for the length of the
   build.
2. Assembles the layout CMake wants:
   `sdk-root\include\CRSDK` from Sony's `SimpleCli\app\CRSDK`, and `sdk-root\lib`
   from `SimpleCli\external\crsdk`.
3. Sets `SONY_SDK_ROOT` and runs `cargo xtask release --bundle-sdk`, which builds the
   shim with MSVC, builds the app, assembles the package — shim, Sony's runtime files
   and `manifest.json` beside the executable — and writes the zip.
4. Uploads the zip, and publishes it as a GitHub Release when asked.

Two things keep this within Sony's licence: the packager copies only the runtime
files, leaving import libraries and headers behind, and the app shows the notices
before it can be used. See [docs/licence.md](licence.md).

### Building locally, for development

If you do have the toolchain, on a machine with Sony's SDK:

```powershell
$env:SONY_SDK_ROOT = "C:\sdk"    # include\CRSDK and lib
cargo xtask release --bundle-sdk "C:\sdk\lib"
```

`cargo run -p tether-app` skips packaging altogether, but then the app looks for the
SDK files beside the debug binary rather than in the package.

### What M1 passes look like

- The status line names the camera instead of saying `disconnected`.
- The log reports `found ILCE-7M4 (...) on USB`.
- Live view fills in. Before M2 it reports the frame size rather than the picture.
- **Focus (half press)** and **Shoot** are enabled, and the shutter fires.
- **Write properties file** writes `captures\camera-properties.json`, which is the
  M1 evidence.

### What is still expected to fail

- **Save last capture** and download: M2.
- Anything to do with wireless: M5.

## M0.5: proving the camera with Sony's own sample

`connect.exe` is not in the SDK download. Sony ships C++ source in `SimpleCli.zip`
and CMake builds **eighteen** executables from it, one per `app/*.cpp`:

```
afShooting  connect  connectMulti  ContentsTransferMode  controlFTPJob
CreateCameraObjectInfo  CustomGridLine  downloadUploadSettingFile  Eframing
FTPServerSetting  getLensInformation  getLiveViewAndOSD  getLiveViewAndOSDhttp
getSetDeviceProperty  getSetDevicePropertyStr  monitoring  RemoteTransferMode
reqOperation
```

Build it:

```
cd C:\CrSDK\SimpleCli
cmake --preset Win                  # generator: Visual Studio 17 2022, x64
cmake --build --preset auto         # config Release, all targets
```

The executable lands at `SimpleCli\build\Release\connect.exe`. One target only:

```
cmake --build build --config Release --target connect
```

Or open `build\SimpleCli.sln` in Visual Studio and build the `connect` project.

Two details from `SimpleCli/CMakeLists.txt` worth knowing:

- The `afShooting` target — first in the list — carries a PRE_BUILD step that copies
  `external/crsdk/*` into the output directory, and every other target depends on
  it. That is how `connect.exe` finds `Cr_Core.dll` and `CrAdapter/`. Build one
  target and you get the copy for free.
- On Windows Sony compiles these samples with `UNICODE` and `_UNICODE` defined,
  which makes their `CrChar` a `wchar_t`. Our shim deliberately does **not**, so its
  `CrChar` is `char`, and it has a `static_assert` to catch a build that defines it.
  Both work because the header decides. Do not copy Sony's flags into our shim.

Run `connect.exe` from a terminal (not by double-clicking, or you lose the output).
It prints usage, connects, sets a save folder on the PC, then waits for input; type
`q` to quit.

## M2: fetching the photographs

Written and compiled, validated against the real library except for the parts that
need a camera.

### The mode matters

Content transfer is not available in `CrSdkControlMode_Remote`, which is what we
originally connected with. Sony provides three modes, and the compatibility table's
R, C and T columns are them:

| Mode | What it does |
|---|---|
| `Remote` | remote control only |
| `ContentsTransfer` | media access, no shooting. The older way, and faster for bulk |
| `RemoteTransfer` | **both at once.** Remote control and file transfer without a disconnect |

We try `RemoteTransfer` first, and fall back to `Remote` if the camera refuses it.
A camera that will not do transfers is still perfectly able to shoot, so a refusal
should not cost the connection. Sony's own sample connects in `Remote`, which is why
"their sample works" never proved this mode does — and the first release that used
`RemoteTransfer` was the first release that could tell us.

When the fallback happens the app says so, and disables fetching rather than
offering something that cannot work.

### The sequence

```c
GetRemoteTransferCapturedDateList(handle, slot, &dates, &dateCount);
GetRemoteTransferContentsInfoList(handle, slot, CrGetContentsInfoListType_All,
                                  &anyDate, 0, &contents, &contentCount);
// each CrContentsInfo holds a contentId and files[] of CrContentsFile,
// each with a fileId, filePath and fileSize
ReleaseRemoteTransferContentsInfoList(handle, contents);
ReleaseRemoteTransferCapturedDateList(handle, dates);

GetRemoteTransferContentsDataFile(handle, slot, contentId, fileId,
                                  divisionSize, dir, name);
```

`divisionSize` is how much the camera sends per block. Sony's own sample uses
`0x5000000` (80 MB) on Windows and `0x1000000` (16 MB) on Linux; we use the same.

The transfer is **asynchronous**. `GetRemoteTransferContentsDataFile` returns as soon
as the camera has been asked, and the file arrives while progress is reported
through `OnNotifyRemoteTransferResult(notify, percent, filename)`. Completion is
100 percent. That is why our `CameraBackend::download` returns immediately rather
than blocking: a 33 MP RAW over Wi-Fi is not something to hold a thread for.

The contents list is maintained by the SDK, which tells us when it grows through
`OnNotifyRemoteTransferContentsListChanged(notify, slot, added)`. So nothing polls.

### How the app decides what is new

Not by position: the camera does not promise an order. Every item the shim reports
is packed into one opaque id — 16 bits of slot, 32 of content id, 16 of file id —
and the app keeps the set of ids it has seen. Anything absent from that set is new,
and is fetched if "fetch each photograph as it is taken" is ticked.

File names come from the camera, reduced to their last path component, and a name
already present in the folder gains a suffix rather than overwriting. Cameras reuse
names after 9999 frames, and quietly replacing yesterday's photograph is not
acceptable behaviour for a tethering tool.

### Naming the failure

SDK errors arrive as hex codes, which tell a reader nothing. The shim names the ones
we can plausibly meet — the `Connect` family (`0x8200`–), the adaptor codes, and the
families for init, memory, polling, contents and transfers — so a failure reads
`Connect failed: CrError_Connect_Connect (0x00008201)` rather than `0x8201`.

The app also says which step it reached: looking for cameras, connecting in which
mode, connected. A report that stops mid-sequence is then diagnostic rather than
merely bad news.

### Connecting is a request, not an event

The third run connected, reported `ILCE-7M4` correctly, and then every single call
failed with `CrError_Api_InvalidCalled` (0x00008402) — properties, the shutter, focus
lock, live view and the contents list, all of them at once.

`SCRSDK::Connect` returning zero means the SDK accepted the request. The session is not
usable until the SDK calls `OnConnected`. Sony's own sample waits for that callback;
we were using the device the instant `Connect` returned, which is why everything looked
broken at once. The shim now waits for `OnConnected`, with a ten second timeout, and
also watches `OnDisconnected` so a camera that refuses does not cost the full wait.

Worth remembering: an API that returns success, followed by every subsequent call
failing, is an incomplete handshake rather than a broken device.

#### Two things that followed from it

**A failed attempt has to be tidied up.** `Connect` having been accepted means the
transport is occupied until it is released. The first attempt `RemoteTransfer` never
reported ready, and the fallback then failed with `CrError_Connect_FailBusy`
(0x0000820B) — a confusing way to be told "you never finished the last one". The shim
now disconnects and releases the device when an attempt fails, so the next mode starts
clean.

**Modes do not all become ready at the same speed.** `RemoteTransfer` prepares a
contents list before it reports ready, which on a card with photographs on it is not
instant. The caller now says how long to wait, and the mode worth having is given 25
seconds against the fallback's 10.

### Showing what the camera sends

Live view frames were arriving from the very first attempt and being thrown away: the
window drew a placeholder reporting the frame size and never decoded the picture. It
now decodes at most one frame per repaint and keeps only the newest, so a slow machine
drops frames instead of falling further behind.

The camera also offers its own rendering of the shot just taken:
`OnNotifyPostViewImage` announces it and `PullPostViewImage` fetches it. That is what
makes a photograph appear on screen a moment after the shutter, rather than after a
33 MP file has crossed the cable.

### What the first camera attempt taught us

The camera was found and connected on the first try with the flat layout. Three things
came out of the run, all of them ours:

**`CrChar` was the wrong width.** The report showed the body as `I /  on U`, which is
`ILCE-7M4` read as bytes: `wchar_t` strings stop at the first zero byte. Sony's Windows
samples compile with `UNICODE _UNICODE`, so their DLL hands out wide strings, and a
shim built without it reads one character and stops. The shim now compiles with
UNICODE on Windows, converts in both directions, and asserts the platform's
convention rather than a size. `CrContentsFile::filePath` is `CrInt8*` and stays
narrow in both builds.

This is worth remembering as a class: a header whose types depend on a preprocessor
define is an ABI that depends on the build flags of whoever compiled the binary you
are linking against. The only way to know is to look at how the vendor builds theirs.

**Live view was called out of order.** `GetLiveViewImageInfo` returned
`CrError_Api_InvalidCalled` (0x00008402) until `GetLiveViewProperties` was called
first, which is what Sony's sample does.

**The error decoder was missing the `Api` family**, so 0x8402 was unmamed when it
first appeared. It names them now.

The shim loaded, `Init` succeeded, and `EnumCameraObjects` returned no camera with no
error — which reads as "not plugged in" and was not. Two things came out of it:

1. **The layout mattered.** Sony's samples always have `Cr_Core.dll` and `CrAdapter/`
   beside the executable. Ours lived in an `sdk/` subfolder. A transport adaptor that
   cannot be loaded is indistinguishable from an absent camera at the API surface, so
   the package now uses their arrangement.
2. **We were hiding the reason.** `CrError_Adaptor_Create` was mapped to an empty
   list, for a friendlier message, which threw away the one detail that separates
   "nothing is plugged in" from "the adaptor would not start". The reason is now kept
   and logged alongside the friendly text.

Also worth keeping: if a camera is connected, `connect.exe` works and ours does not,
the difference will be in the process, not the camera. The candidates in order are
another program holding the device — only one can, and Sony's sample holds it until
you type `q` — then layout, then search path.

### Still to prove

Everything above is proved to compile, link and load, and the pure parts are unit
tested. The camera-facing half — that a card reports its contents, and that a file
lands intact — needs the camera. That is the next session on the Windows PC.

## Can the card listing be avoided?

Asked, reasonably: the app knows a photograph was just taken, so why ask the card for its
whole contents?

**This was attempted twice. Both attempts rested on a misreading, both were reverted, and the
listing stays. It is written down here so it is not tried a third time.**

The tempting callback is this one:

```cpp
void OnNotifyContentsTransfer(CrInt32u notify, CrContentHandle handle, CrChar* filename);
```

It carries a **content handle and a file name**, and there are calls that take a handle:
`GetContentsDetailInfo`, then `PullContentsFile(handle, size, path, name)`, where `size` is
`Original` or `SmallSize`. That reads like everything needed to fetch a photograph without
listing anything.

**It is not a new-photograph announcement.** From Sony's status-code reference for
`PullContentsFile`:

| `notify` | Meaning |
|---|---|
| `CrNotify_ContentsTransfer_Start` | acquisition starts — **no file name** |
| `CrNotify_ContentsTransfer_Complete` | acquisition complete — **file name set** |
| `CrError_xx` | acquisition failed |

It is the **transfer lifecycle of the ContentsTransfer API family**. The handle belongs to a
transfer that is happening, not to a photograph that has appeared.

**Why that matters:** treating the completion state as "new content, fetch it" starts a
transfer — whose completion arrives the same way, with the file name — so the app fetches the
same photograph again, for ever, on a wireless connection, once per photograph.

**And the handle route does not avoid the listing even when used as documented.** Sony's
reference says the handle must come from `GetContentsHandleList`, which is itself a listing of
a folder's contents. The route trades one listing for another.

**What a new photograph actually looks like in the mode we connect in:**
`OnNotifyRemoteTransferContentsListChanged(notify, slot, addSize)` — a slot and a count, no
ids. The contents list is the only way from there to the `contentId` and `fileId` that the
fetch call needs. That is not a limitation worth fighting; it is the API.

So the listing is kept, and its cost is attacked from the other side: it asks for the newest
date folder only, runs once per photograph rather than twice, and skips everything older than
the newest capture time already seen.

### What the notification is good for

Naming its states. The app logs content transfers by name now — started, complete, cancelled
on the camera — which is the honest use of a callback that reports work we asked for.

### The reverted attempt, on the record

Before those states were read, a handle-based fetch was built: a shim entry point, a backend
method, an app path that fetched whatever the camera named, and a guard so the listing would
not fetch the same photographs twice. It passed every check the project has — the test suite,
clippy on both the host and the Windows target, the shim loading with a matching ABI — and it
was wrong. It was reverted whole, and the check that caught it was reading the callback's
documentation rather than trusting the shape of its arguments.

## What M2 adds

- `PullContentsFile(handle, contentHandle, CrPropertyStillImageTransSize_Original, dir, name)`
  for download. The plan is a `tether_pull_content` function in the shim.
- `OnNotifyPostViewImage(filename, size)` already arrives as a shim event. Wiring
  it to the Last capture tab is what makes that tab show the shot within a second
  instead of after a 30 MB transfer.
- Firmware version, which lives in a device property rather than in
  `tether_device_info`. The property dump is the place to find it.

## Wireless

Supported on this body: Sony's compatibility table for v2.02.00 lists the A7 IV as
USB (all three capabilities) and Wireless (all three). Wired LAN is not available on
this camera. The transport adapter for it, `Cr_PTP_IP`, is already in our manifest.

Sony's own warning, worth repeating to any user: Wi-Fi has a narrower data band than
wired, is more sensitive to interference, and is "intended for indoor use such as
video content production and tethered shooting". It is not a replacement for a cable.

### What the camera must be set to

Two modes, and they behave differently:

| | Wi-Fi Direct | Access Point |
|---|---|---|
| Camera setting | `Network > Cnct./Remote Sht. > Remote Shoot Function > Wi-Fi Direct Info` shows an SSID and password | `Network > Wi-Fi > Access Point Set.` joins your network |
| Who is the access point | The camera | Your router |
| Discovery | The computer joins the camera's SSID, then `EnumCameraObjects()` finds only that camera | Camera gets a DHCP address; read it at `Network > Wi-Fi > Display Wi-Fi Info` |
| Reconnects by itself | No. The menu has to be operated again after each camera start | Yes |
| Authentication | Pairing is disabled in this mode | SSH access authentication is on by default |

### What the shim has to add

Two things, both small:

1. **Pass authentication through `Connect`.** Our current call passes only the first
   five arguments, so `userId`, `userPassword`, `fingerprint` and
   `pairingDisplayName` are null. Wi-Fi Access Point mode has SSH access
   authentication on by default, so those are needed:
   `Network > Network Option > Access Authen. Settings > Access Authen.` The
   defaults work, but the app must send them.
2. **Connect by address instead of by discovery.**

   ```c
   CreateCameraObjectInfoEthernetConnection(&info, model, ipAddress, macAddress, sshSupport)
   ```

   `ipAddress` is a packed `CrInt32u`, little-endian by octet — the sample builds it
   as `ips[i] << (i * 8)`, so `192.168.1.10` is `0x0A01A8C0`. The MAC may be all
   zeros. `sshSupport` is `CrSSHsupport_ON` or `_OFF`.

   Note `CrCameraDeviceModelList` is required here, unlike the USB path, so the app
   needs to know which body it is talking to before it has connected. That is a real
   difference from USB and worth designing the UI around.

### Troubleshooting Sony lists

- Windows firewall blocking the app: allow incoming connections for it.
- Camera airplane mode on: `Network > Network Option > Airplane Mode` → Off.
- A VPN on the computer: turn it off.
- Keep camera and computer within 5 m, Bluetooth off, and prefer the 5 GHz band.

### The honest caveat

None of this can be tested without the camera, and network paths have more ways to
fail than USB: discovery, DHCP, firewall, authentication, pairing. We already learned
what that costs — enumeration returning `CrError_Adaptor_Create` was invisible in the
headers and obvious the first time we ran it. Expect the same for wireless.

Also worth saying plainly: **wireless is worth little until M2 lands.** Without
download, wireless gives live view and the shutter, which is not why anyone would
untether a camera. M2 makes both transports useful at once.
