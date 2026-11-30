# tether_sdk_shim

This is the only directory in the project that touches Sony's Camera Remote SDK
headers. It builds the shim that the Rust app loads at runtime.

```
tether_shim.h      the C ABI, the contract with Rust
tether_shim.cpp    the implementation: SDK types stay on this side
CMakeLists.txt     builds the shared library
```

## Why a shim exists

Sony's SDK exports flat `extern "C"` functions, but their arguments are C++
classes (`CrImageDataBlock`, `CrDeviceProperty`, `ICrCameraObjectInfo`) and one
interface we must implement (`IDeviceCallback`). Somebody has to be C++. That is
the whole job of this directory: expose plain C types, keep the C++ inside.

## Why it is loaded at runtime

The app loads `tether_sdk_shim` with `libloading` rather than linking it, so:

- The app still starts, and explains itself, when the SDK is missing.
- Sony's licence decides whether their libraries ship with us or the user
  installs them. Both work with the same binary.

## Building it

You need Sony's SDK and CMake 3.20 or later (tested with 4.5). Point
`SONY_SDK_ROOT` at a directory laid out like this:

```
$SONY_SDK_ROOT/
  include/CRSDK/     the public headers, from Sony's sample package (app/CRSDK)
  lib/               Cr_Core.lib + the DLLs, or libCr_Core.so + the .so files
```

Then:

```
cargo xtask shim
```

or by hand:

```
cmake -S crates/backend-sdk/native -B target/shim -DSONY_SDK_ROOT=/path/to/sdk -DCMAKE_BUILD_TYPE=Release
cmake --build target/shim --config Release
```

The result is `tether_sdk_shim.dll` (Windows), `libtether_sdk_shim.so` (Linux) or
`libtether_sdk_shim.dylib` (macOS). Put it beside Sony's libraries in the runtime
`sdk/` directory described in [docs/sdk-layout.md](../../../docs/sdk-layout.md).

## Rules

1. **Never commit Sony headers, libraries, samples or documentation.** The build
   reads `SONY_SDK_ROOT`. A pull request that adds vendor files is rejected,
   because it would put the project in breach of Sony's licence.
2. **Build without `UNICODE`.** With it defined, the SDK's `CrChar` becomes
   `wchar_t` and every string in `tether_shim.cpp` is wrong. There is a
   `static_assert` that catches this at compile time.
3. **Match the runtime to Sony's DLLs.** Use the MSVC toolchain on Windows with
   the DLL runtime (`/MD`), per Sony's README. Rust's default
   `x86_64-pc-windows-msvc` target does the right thing.
4. **No Type C++ types cross the boundary**, except through the opaque functions
   in `tether_shim.h`. Change that ABI and bump `TETHER_SHIM_ABI_VERSION`; the
   Rust side refuses a shim it does not understand.
5. **Callbacks must not block.** They arrive on SDK threads. Copy what is needed,
   release any lock, then call out.
