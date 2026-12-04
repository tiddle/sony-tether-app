cmake_minimum_required(VERSION 3.20)
project(tether_sdk_shim LANGUAGES CXX)

# The shim is the only place in this project that compiles against Sony's SDK.
# Everything else is Rust and knows nothing about it.
#
# Build with:  cargo xtask shim
# or by hand:  cmake -S crates/backend-sdk/native -B target/shim -DSONY_SDK_ROOT=...
#
# SONY_SDK_ROOT must contain:
#   include/CRSDK/   the SDK's public headers
#   lib/             Cr_Core.lib and friends, or libCr_Core.so and friends

if(NOT DEFINED SONY_SDK_ROOT OR SONY_SDK_ROOT STREQUAL "")
    message(FATAL_ERROR
        "SONY_SDK_ROOT is not set.\n"
        "Point it at the extracted Camera Remote SDK, for example:\n"
        "  cmake -S crates/backend-sdk/native -B target/shim -DSONY_SDK_ROOT=C:/sdk/CrSDK")
endif()

if(NOT IS_DIRECTORY "${SONY_SDK_ROOT}/include/CRSDK")
    message(FATAL_ERROR
        "SONY_SDK_ROOT=${SONY_SDK_ROOT} has no include/CRSDK directory.\n"
        "The public headers live in Sony's sample package under app/CRSDK; copy them there.")
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

add_library(tether_sdk_shim SHARED tether_shim.cpp)

# Warnings from Sony's own headers are not our business, so they are system
# includes. Warnings from tether_shim.cpp are, so that file is not.
target_include_directories(tether_sdk_shim SYSTEM PRIVATE "${SONY_SDK_ROOT}/include/CRSDK")

if(WIN32)
    # -L for the import library. Windows has no rpath, so nothing leaks.
    target_link_directories(tether_sdk_shim PRIVATE "${SONY_SDK_ROOT}/lib")
    target_link_libraries(tether_sdk_shim PRIVATE Cr_Core)
    # Sony's README requires the DLL runtime (/MD). Anything else and the C
    # runtime is shared twice, which is how you get silent crashes.
    set_property(TARGET tether_sdk_shim PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreadedDLL")

    # And UNICODE, which decides whether the SDK's CrChar is char or wchar_t. Sony's
    # own samples set it on Windows, so their DLL was built with wchar_t and hands out
    # wide strings. Building without it produced a shim that read "ILCE-7M4" as "I".
    target_compile_definitions(tether_sdk_shim PRIVATE UNICODE _UNICODE)
else()
    # Link the library by full path rather than through -L. A -L directory ends up
    # in the RUNPATH, which would bake this machine's SDK location into a shipped
    # artifact and could silently load a library from the wrong place.
    find_library(CR_CORE_LIBRARY NAMES Cr_Core PATHS "${SONY_SDK_ROOT}/lib" REQUIRED)
    target_link_libraries(tether_sdk_shim PRIVATE "${CR_CORE_LIBRARY}")

    # Cr_Core and its CrAdapter siblings are found next to the shim, wherever the
    # user put them. SKIP_BUILD_RPATH stops CMake adding its own rpath entries,
    # which would otherwise include this machine's SDK directory.
    set_target_properties(tether_sdk_shim PROPERTIES
        SKIP_BUILD_RPATH TRUE
        INSTALL_RPATH "$ORIGIN;$ORIGIN/CrAdapter")
    target_link_options(tether_sdk_shim PRIVATE
        "-Wl,-rpath,$ORIGIN"
        "-Wl,-rpath,$ORIGIN/CrAdapter")
endif()

# On Windows this produces tether_sdk_shim.dll, and on Linux
# libtether_sdk_shim.so — which is exactly what crates/shim-name/src/lib.rs holds.
set_target_properties(tether_sdk_shim PROPERTIES
    OUTPUT_NAME "tether_sdk_shim"
    POSITION_INDEPENDENT_CODE ON)
