# How the app finds Sony's SDK

Sony's licence decides whether you may ship their libraries with your app or
whether the user installs them. So the app **finds the SDK at runtime** instead of
linking it at build time. One binary then covers every answer.

| If Sony's agreement says | Deployment | Same binary? |
|---|---|---|
| You may distribute the runtime libraries | The package places them beside the exe | Yes |
| You may not redistribute | The user points at their own SDK copy | Yes |
| No answer yet | Development uses `TETHER_SDK_DIR`; ship when the clause is read | Yes |

A second benefit: a user whose camera firmware is newer than our build can drop in
a newer SDK without waiting for a release, as long as our shim still works with it.

## What Sony actually ships

Verified against **Camera Remote SDK v2.02.00** (build `20260610a`), from the
Windows x64 and Linux x64 packages. Both use the same shape, with a `CrAdapter/`
subdirectory.

### Windows x64

```
Cr_Core.dll                  1,057,176   main library
Cr_Core.lib                    153,360   import library for linking
monitor_protocol.dll         8,449,456
monitor_protocol_pf.dll      2,911,664
CrAdapter/Cr_PTP_USB.dll       108,960   USB transport
CrAdapter/Cr_PTP_IP.dll        221,088   network transport
CrAdapter/libusb-1.0.dll       148,480
CrAdapter/libssh2.dll        2,598,400
```

### Linux x64

```
libCr_Core.so
libmonitor_protocol.so
libmonitor_protocol_pf.so
CrAdapter/libCr_PTP_USB.so
CrAdapter/libCr_PTP_IP.so
CrAdapter/libusb-1.0.so
CrAdapter/libssh2.so
```

Plus the public headers, which live in the sample packages under `app/CRSDK/`.

## Directory layout beside our app

**The camera files sit next to the executable**, not in a subfolder, because that is
the arrangement Sony's SDK expects:

```
tether-app.exe
manifest.json                   lists what must be present
tether_sdk_shim.dll             our shim, built from crates/backend-sdk/native
Cr_Core.dll                     Sony's libraries, however they got there
monitor_protocol.dll
monitor_protocol_pf.dll
CrAdapter/
  Cr_PTP_USB.dll
  libusb-1.0.dll
  ...
```

That flat shape cost a release to learn. The first attempt put everything in an
`sdk/` subfolder, which is tidier and works on paper, and `EnumCameraObjects`
returned no camera with `Init` succeeding and no error to explain it. Sony's samples
never distinguish the cases — their CMake copies `external/crsdk/*` next to the
executable, so `Cr_Core.dll` and `CrAdapter/` are always in the same directory as the
program, and it is impossible to tell from outside whether `Cr_Core` finds its
adaptors relative to its own module, the working directory, or the executable's
folder. Rather than guess, we match their arrangement: all three answers become the
same answer.

A subfolder still works for a user-supplied SDK: see the search order below.

## `manifest.json`

```json
{
  "schema_version": 1,
  "files": [
    "tether_sdk_shim.dll",
    "Cr_Core.dll",
    "monitor_protocol.dll",
    "monitor_protocol_pf.dll",
    "CrAdapter/Cr_PTP_USB.dll",
    "CrAdapter/libusb-1.0.dll"
  ],
  "notes": "Sony Camera Remote SDK v2.02.00, obtained by the user"
}
```

Rules:

- Entries are paths relative to the manifest. `CrAdapter/...` is expected, because
  that is where Sony puts the transport adaptors.
- Absolute paths, drive letters and `..` are rejected. A manifest comes from
  outside the program and is treated as hostile.
- `schema_version` must match the constant in `crates/backend-sdk/src/loader.rs`.
- Every listed file must exist, or the app refuses to load and names the ones that
  are missing.

Sony's filenames are recorded here rather than hard-coded in the source.

## Search order

1. `TETHER_SDK_DIR`, if set.
2. `sdk_dir` in `tether.toml`. This is the one to tell a user about: it needs no
   environment variables and no installer. A **relative** path here is relative to the
   executable, so an install copied to another machine still finds its own files;
   `TETHER_SDK_DIR` is used as written, because a script setting it means "relative to
   where I ran this".
3. **The executable's own folder**, if it holds a `manifest.json`. This is the
   packaged case, and it mirrors Sony's arrangement.
4. `sdk/` beside the executable. What an installer might create.
5. `sdk/` in the current working directory, for development.

The first path that **exists** wins. If it exists but fails validation, that error
is reported as is, because a broken `sdk/` next to the exe is the common real
failure and a silent fallback would hide it.

## Windows: two traps

1. **The device driver.** Sony ships `Driver.zip` — a libusbK driver
   (`srcameradriver.inf` and `.cat`, plus `libusbK.dll` and
   `WdfCoInstaller01009.dll`). The camera does **not** use the in-box PTP driver on
   Windows. Install instructions live in `RemoteSampleApp_IM_v2.02.00.pdf`.
2. **DLL search path** — handled in `crates/backend-sdk/src/ffi.rs`, and worth
   understanding because it cost a release to learn.

   Our shim imports `Cr_Core.dll`, and the two sit together. Windows does
   **not** search the directory of a DLL being loaded: `LoadLibraryEx` with no flags
   looks in the application's directory, System32, the working directory and PATH.
   So the shim loaded and its dependency did not, and the failure read
   `LoadLibraryExW failed` with nothing to go on.

   Sony's own samples never hit this because their CMake copies the libraries next
   to the executable — which is also why the sample working proved nothing about our
   layout.

   The fix: `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)` to drop the
   working directory and PATH from the search, `AddDllDirectory` for the SDK folder and
   its `CrAdapter/`, and `LoadLibraryEx` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
   LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`. libloading passes no flags of its own, so the
   load goes through `libloading::os::windows::Library::load_with_flags`.

   A one-shot probe loads the shim first, purely to read the Windows error code, so
   a failure now names the cause: 126 is a missing dependency, 193 the wrong
   architecture, 5 access denied — usually security software reacting to a freshly
   downloaded file.

The shim must also be built with the MSVC toolchain, not GNU: Sony's README
requires the Visual C++ 2015-2022 redistributable. Rust's default
`x86_64-pc-windows-msvc` target satisfies this.

## Linux: two traps

1. **`usbfs` memory.** Sony's documentation says the USB bulk transfer rate must be
   set to 150 MB. The Linux default is 16 MB, so a 33 MP RAW transfer fails until
   it is raised.
2. **Device permissions.** The SDK drives the camera through libusb, so the process
   needs access to the USB device. Either run as root or add a udev rule.

## Checking a package without running it

`cargo xtask release` writes `BUILD-INFO.txt` and `SHA256SUMS.txt` inside the zip, and
the workflow prints the zip's contents, but the quickest check is to open the zip: the
app is `tether-app.exe`, and everything it needs sits beside it — the shim, Sony's
runtime files and `manifest.json` in the same folder. The release page also offers
GitHub's auto-generated `Source code` archives, which contain no binaries at all and
are a frequent source of "the shim is missing".

## When nothing is found

The app still starts. It shows a banner naming every path it tried, and the settings
file to put the right one in. `SdkBackend::connect` returns the same list as an error,
so a bug report carries the diagnosis.

That order is a pure function, `loader::search_paths`, so it is tested without
touching the environment or the user's real settings file.

## Packaging

`cargo xtask release` builds and packages a zip into `dist/`, and prints its SHA-256.

| Mode | Command | What ships | Can tether |
|---|---|---|---|
| Stub | `cargo xtask release --allow-stub` | exe, docs | No. The tool refuses without the flag, and names the artifact `...-stub` |
| SDK, user installs | `cargo xtask release` | exe, docs, the shim and its `manifest.json` beside it | Yes, once the user supplies Sony's libraries |
| SDK, bundled | `cargo xtask release --bundle-sdk <dir>` | exe, docs, the shim, Sony's runtime files and a `manifest.json` beside it | Yes, out of the box. Sony's agreement permits this; see [licence.md](licence.md) |

What decides the mode is **the shim**, not `SONY_SDK_ROOT`. The app itself builds
without the SDK, because the shim is loaded at runtime, so `release` looks for
`target/shim/...`, which `cargo xtask shim` writes.

The packager writes a `manifest.json` beside the executable, listing the shim and
Sony's runtime files, so a missing library is named when the app starts instead of
surfacing as a dynamic-loader error.

Every package contains `BUILD-INFO.txt` stating the version, the commit, whether the
shim is in it, and how many of Sony's files are bundled. Read it before publishing
anything.

## What lands in M1

See [m1-binding.md](m1-binding.md) for the binding design. In short: load the shim
with `LoadLibraryEx`, check a version handshake so a stale shim fails with a
sentence instead of a crash, then bring up a session.
