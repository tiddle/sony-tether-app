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

## What M2 adds

- `PullContentsFile(handle, contentHandle, CrPropertyStillImageTransSize_Original, dir, name)`
  for download. The plan is a `tether_pull_content` function in the shim.
- `OnNotifyPostViewImage(filename, size)` already arrives as a shim event. Wiring
  it to the Last capture tab is what makes that tab show the shot within a second
  instead of after a 30 MB transfer.
- Firmware version, which lives in a device property rather than in
  `tether_device_info`. The property dump is the place to find it.
