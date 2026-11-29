# M1: the Sony SDK binding

Written from the real headers in Camera Remote SDK **v2.02.00**, not from guesswork.
Everything below can be checked against `SimpleCli/app/CRSDK/*.h`.

## What the SDK is

A flat set of `extern "C"` functions exported from `Cr_Core.dll`:

```c
bool       Init(CrInt32u logtype);
bool       Release();
CrError    EnumCameraObjects(ICrEnumCameraObjectInfo** out, CrInt8u timeoutSec);
CrError    Connect(ICrCameraObjectInfo* info, IDeviceCallback* cb,
                   CrDeviceHandle* handle,
                   CrSdkControlMode mode, CrReconnectingSet reconnect, ...);
CrError    Disconnect(CrDeviceHandle handle);
CrError    ReleaseDevice(CrDeviceHandle handle);
CrError    GetDeviceProperties(CrDeviceHandle, CrDeviceProperty** out, CrInt32* n);
CrError    SetDeviceProperty(CrDeviceHandle, CrDeviceProperty* property);
CrError    SendCommand(CrDeviceHandle, CrInt32u commandId, CrCommandParam param);
CrError    GetLiveViewImageInfo(CrDeviceHandle, CrImageInfo* info);
CrError    GetLiveViewImage(CrDeviceHandle, CrImageDataBlock* image);
CrError    GetContentsHandleList(CrDeviceHandle, CrFolderHandle, CrContentHandle**, CrInt32u*);
CrError    GetContentsDetailInfo(CrDeviceHandle, CrContentHandle, CrMtpContentsInfo*);
CrError    PullContentsFile(CrDeviceHandle, CrContentHandle, CrPropertyStillImageTransSize, CrChar* path, CrChar* fileName);
```

The arguments are C++ **classes**, not plain structs: `CrImageDataBlock`,
`CrImageInfo`, `ICrCameraObjectInfo`, `CrDeviceProperty`. They have constructors and
getters, and some are allocated by the SDK and freed by it.

Three consequences:

1. **The shim must be C++.** A pure C ABI cannot construct a `CrImageDataBlock`.
2. **We bind a flat C ABI of our own**, wrapped by the `cxx` crate. The shim is
   about twenty functions, not the whole API.
3. **Ownership matters.** Anything the SDK allocates comes with a matching
   `Release…` call. Miss one and the leak is invisible until a long session.

The one C++ interface we implement ourselves is `IDeviceCallback`, an abstract class
with virtual methods:

| Callback | What it tells us |
|---|---|
| `OnConnected(version)` | session is up |
| `OnDisconnected(error)` | session ended, with a code |
| `OnPropertyChanged()` / `OnPropertyChangedCodes(n, codes)` | re-read properties |
| `OnNotifyContentsTransfer(notify, handle, filename)` | a new image exists on the card |
| `OnCompleteDownload(filename, type)` | a download finished |
| `OnNotifyPostViewImage(filename, size)` | the just-taken image, for instant review |
| `OnWarning(warning)` / `OnError(error)` | something went wrong |
| `OnCompleteOperation(code, result)` | an async command finished |

## Lifecycle

```
Init  →  EnumCameraObjects  →  Connect  →  [ session ]  →  Disconnect  →  ReleaseDevice  →  Release
```

- `Init` and `Release` are process-global. One session per process, guarded by a
  mutex. Two cameras means revisiting this.
- `Connect` keeps a pointer to our `IDeviceCallback`. The callback object must
  outlive the session, so the shim owns it and frees it on disconnect.
- `CrReconnecting_ON` asks the SDK to recover a dropped connection itself. Whether
  that is enough for unplug and replug is a question for M3 — test it, do not
  assume it.

## Live view is polled, not pushed

This is the single most useful thing found in the headers:

```c
GetLiveViewImageInfo(handle, &info);   // width, height, buffer size
image.SetSize(info.GetBufferSize());
image.SetData(buffer);                 // our buffer
GetLiveViewImage(handle, &image);      // fills it
image.GetImageSize(); image.GetImageData();
```

So live view is a **loop**, not a callback. That means:

- One worker thread, one pre-allocated buffer, reused every frame.
- Frames go into the existing `BackendEvent::Frame` channel; the worker drops a
  frame when the previous one has not been consumed, so a slow UI cannot build a
  backlog.
- No SDK-owned thread for the highest-rate path, which removes the worst
  thread-safety puzzle.

## Commands

- Half press and full press: `SendCommand` with the S1/S2 control code
  (`CrControlCode_S1AndS2Button`) and the release code (`CrControlCode_Release`).
  Exact semantics — what counts as half, what completes a shot — get confirmed on
  the camera in M1, using `SimpleCli` as the reference for call order.
- Properties: read with `GetDeviceProperties`, free with `ReleaseDeviceProperties`,
  write with `SetDeviceProperty`. Per-body availability still has to be probed; the
  capability matrix is unchanged by any of this.

## Capture and download

- `OnNotifyContentsTransfer` or polling `GetContentsHandleList` finds the new item.
- `PullContentsFile(..., CrPropertyStillImageTransSize_Original, path, fileName)`
  writes the original file to a path we choose. That maps straight onto
  `CameraBackend::download(image, dest)`.
- `OnNotifyPostViewImage(filename, size)` hands us the just-taken image for review.
  That is the native version of the **Last capture** tab, and it is the natural way
  to make that tab show the shot within a second instead of after a 30 MB download.

## Rust side

```
crates/backend-sdk/
  src/lib.rs        CameraBackend implementation, worker thread, command queue
  src/loader.rs     runtime discovery and manifest validation   [done]
  src/ffi.rs        cxx bridge: the flat C ABI, ~20 functions    [M1]
  native/shim.cpp   IDeviceCallback implementation, buffer ownership, callbacks
  native/shim.h     the C ABI
```

Rules:

- Every SDK call happens on one thread. The SDK is not documented as thread-safe.
  Commands from the UI go through a queue and are executed by that thread.
- No `unsafe` outside `ffi.rs`.
- A panic must never cross the C ABI boundary. Callbacks catch and log.

## Windows specifics that will bite

1. **The device driver.** Sony ships a libusbK driver. The camera will not use the
   in-box PTP driver on Windows. Onboarding has to cover it.
2. **DLL search path.** `Cr_Core.dll` loads `CrAdapter/` siblings at runtime. Add
   both directories to the search path before loading.
3. **Same runtime.** Build the shim with MSVC, matching the Visual C++ 2015-2022
   redistributable that Sony's README requires. Use `x86_64-pc-windows-msvc`, never
   the GNU toolchain.

## First task in M1

Build `SimpleCli` as shipped, unmodified, and watch it talk to the camera. That
proves the driver, the SDK, and the camera settings before a line of our own code is
involved. Only then replace its `main()` with our ABI.
