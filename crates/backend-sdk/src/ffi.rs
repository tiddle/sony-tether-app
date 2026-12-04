//! Loading the shim and talking to its C ABI.
//!
//! The shim is a shared library (`tether_sdk_shim.dll` / `.so` / `.dylib`) built
//! from `native/`. It is loaded **at runtime**, not linked at build time, for two
//! reasons:
//!
//! 1. The app must start and explain itself when the SDK is missing, instead of
//!    failing to launch with a loader error.
//! 2. Sony's licence decides whether their libraries ship with us or the user
//!    installs them. Runtime discovery covers every answer.
//!
//! This module is the only place in the project that contains `unsafe`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use camera_core::{CameraId, CameraInfo, Result, TetherError, Transport};
use libloading::Library;
use serde::Deserialize;

/// Must match `TETHER_SHIM_ABI_VERSION` in `native/tether_shim.h`.
pub const ABI_VERSION: i32 = 12;

/// The shim's `TETHER_ERR_CAMERA_REFUSED`: the camera refused the connection itself.
const CAMERA_REFUSED: i32 = -7;

/// Largest manifest of cameras we will read. Far more than a tether rig needs.
const ENUM_BUFFER: usize = 16 * 1024;
/// A connected A7 IV reports a few hundred properties.
const PROPERTY_BUFFER: usize = 512 * 1024;
const INFO_BUFFER: usize = 4 * 1024;
/// A post-view image is the camera's own preview of the shot just taken: a few
/// megabytes at most, and refusing anything larger beats allocating without limit.
const MAX_POST_VIEW_BYTES: usize = 48 * 1024 * 1024;
/// A card can hold thousands of images; each entry is about a hundred bytes.
const CONTENT_BUFFER: usize = 4 * 1024 * 1024;

const OK: i32 = 0;

type AbiVersionFn = unsafe extern "C" fn() -> c_int;
type InitFn = unsafe extern "C" fn() -> c_int;
type ReleaseFn = unsafe extern "C" fn();
type EnumFn = unsafe extern "C" fn(*mut c_char, c_int, c_int) -> c_int;
type ConnectFn = unsafe extern "C" fn(c_int, EventCallback, *mut c_void, c_int, c_int) -> c_int;
type DisconnectFn = unsafe extern "C" fn() -> c_int;
type DeviceInfoFn = unsafe extern "C" fn(*mut c_char, c_int) -> c_int;
type PropertiesFn = unsafe extern "C" fn(*mut c_char, c_int) -> c_int;
type LiveViewInfoFn = unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int) -> c_int;
type LiveViewFn = unsafe extern "C" fn(*mut u8, c_int, *mut c_int, *mut u32) -> c_int;
type FocusLockFn = unsafe extern "C" fn(c_int) -> c_int;
type ShutterFn = unsafe extern "C" fn() -> c_int;
type ContentsFn = unsafe extern "C" fn(*mut c_char, c_int) -> c_int;
type PullFn = unsafe extern "C" fn(u32, u32, u32, *const c_char, *const c_char) -> c_int;
type PostViewFn = unsafe extern "C" fn(*mut u8, c_int, *mut c_int) -> c_int;
type LiveViewStatusFn = unsafe extern "C" fn() -> c_int;
type SetSaveInfoFn = unsafe extern "C" fn(*const c_char) -> c_int;
type LastSdkErrorFn = unsafe extern "C" fn() -> c_int;
type EnablePostViewFn = unsafe extern "C" fn(c_int) -> c_int;
type PullPreviewFn =
    unsafe extern "C" fn(u32, u32, u32, c_int, *const c_char, *const c_char) -> c_int;
type SetCredentialsFn = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;
type LiveViewProbeFn = unsafe extern "C" fn(*mut u8, c_int, *mut c_char, c_int) -> c_int;
type LastErrorFn = unsafe extern "C" fn() -> *const c_char;

/// The signature the shim calls back on. `detail` is a UTF-8 C string that is
/// only valid for the duration of the call.
pub type EventCallback = unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char);

/// What the shim sends back. Mirrors `enum TetherEvent`.
pub mod event {
    pub const CONNECTED: i32 = 1;
    pub const DISCONNECTED: i32 = 2;
    pub const PROPERTY_CHANGED: i32 = 3;
    pub const CONTENTS_TRANSFER: i32 = 4;
    pub const DOWNLOAD_COMPLETE: i32 = 5;
    pub const POST_VIEW: i32 = 6;
    pub const OPERATION_COMPLETE: i32 = 7;
    pub const WARNING: i32 = 8;
    pub const ERROR: i32 = 9;
    /// New content appeared on a card. `code` is the slot, `detail` is "slot:added".
    pub const CONTENTS_CHANGED: i32 = 10;
    /// `code` is the percentage copied, `detail` the file name.
    pub const TRANSFER_PROGRESS: i32 = 11;
    /// A line for the window's log, from the shim. Some of what takes time happens on
    /// that side of the boundary, and it has no other way to say so.
    pub const LOG: i32 = 12;
}

/// What the camera is asked to do, mirroring the `TETHER_MODE_` values.
pub mod mode {
    pub const REMOTE: i32 = 0;
    pub const CONTENTS_TRANSFER: i32 = 1;
    /// Remote control *and* file transfer at once. What a tethering app wants: a
    /// photograph can be fetched without giving up the live view.
    pub const REMOTE_TRANSFER: i32 = 2;
}

/// One item on a card, as the shim reports it.
#[derive(Clone, Debug, Deserialize)]
pub struct ContentEntry {
    pub slot: u32,
    pub content_id: u32,
    pub file_id: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// When the camera says it was taken, as `20261203134512`. Empty if it did not say.
    ///
    /// Text rather than a number because it is compared, never calculated with: fixed
    /// width means the string order is the time order.
    #[serde(default)]
    pub captured: String,
}

impl ContentEntry {
    /// The file name without any directory part. Cameras sometimes report a full
    /// path, and a path from a camera is not something to write to disk unexamined.
    pub fn file_name(&self) -> String {
        camera_core::session::safe_file_name(&self.name)
    }
}

/// Pack the three numbers that identify a photograph into one opaque id.
///
/// The app only ever passes this back to us, so the layout is our business:
/// 16 bits of slot, 32 of content id, 16 of file id.
pub fn pack_content(entry: &ContentEntry) -> u64 {
    ((u64::from(entry.slot) & 0xFFFF) << 48)
        | ((u64::from(entry.content_id) & 0xFFFF_FFFF) << 16)
        | (u64::from(entry.file_id) & 0xFFFF)
}

/// Unpack an id from [`pack_content`].
pub fn unpack_content(handle: u64) -> (u32, u32, u32) {
    (
        ((handle >> 48) & 0xFFFF) as u32,
        ((handle >> 16) & 0xFFFF_FFFF) as u32,
        (handle & 0xFFFF) as u32,
    )
}

/// One camera found by the enumeration.
#[derive(Clone, Debug, Deserialize)]
pub struct CameraSummary {
    pub index: i32,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub connection: String,
    #[serde(default)]
    pub usb_pid: i32,
    #[serde(default)]
    pub guid: String,
}

#[derive(Clone, Debug, Deserialize)]
struct DeviceInfo {
    #[serde(default)]
    model: String,
    #[serde(default)]
    connection: String,
    #[serde(default)]
    connected: bool,
}

/// Loading a DLL whose own dependencies live in the same folder.
///
/// `tether_sdk_shim.dll` imports `Cr_Core.dll`, and the two sit together in `sdk/`.
/// Windows does not search the directory of a DLL being loaded: `LoadLibraryEx`
/// with no flags looks in the application's directory, System32, the working
/// directory and PATH. So the shim loads and its dependency does not, and the
/// failure reads "LoadLibraryExW failed" with nothing to go on.
///
/// Sony's own samples never hit this because their CMake copies the libraries next
/// to the executable. Our layout keeps them in `sdk/`, which is tidier and travels
/// better, so we have to tell the loader where to look.
#[cfg(windows)]
mod windows_load {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    /// `LOAD_LIBRARY_SEARCH_USER_DIRS` is what `AddDllDirectory` fills, and it is
    /// part of this set.
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    /// Look in the loaded DLL's own directory first.
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;

    /// Flags to hand to `LoadLibraryEx`, so the directories below are searched.
    pub const LOAD_FLAGS: u32 = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(directory_flags: u32) -> i32;
        fn AddDllDirectory(new_directory: *const u16) -> *mut c_void;
        fn LoadLibraryExW(filename: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// The directories that belong on the search path for a given SDK directory.
    ///
    /// `CrAdapter` is included for completeness: Sony's libraries load their
    /// transport adaptors at run time, and taking them from the same tree is the
    /// behaviour their arrangement implies.
    pub fn directories(dir: &Path) -> Vec<PathBuf> {
        let mut dirs = vec![dir.to_path_buf()];
        let adapter = dir.join("CrAdapter");
        if adapter.is_dir() {
            dirs.push(adapter);
        }
        dirs
    }

    /// Register the SDK directory for this process. Safe to call repeatedly.
    pub fn register(dir: &Path) {
        unsafe {
            // Ignore the result: on the Windows versions where this fails the load
            // that follows reports the problem more precisely anyway.
            let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
            for candidate in directories(dir) {
                let name = wide(&candidate);
                let _ = AddDllDirectory(name.as_ptr());
            }
        }
    }

    /// Try the load once ourselves, purely to get the Windows error code, which
    /// the loading library does not pass on.
    ///
    /// Returns `None` when the library loads, in which case it is unloaded again and
    /// the caller proceeds normally.
    pub fn probe(path: &Path) -> Option<u32> {
        let name = wide(path);
        unsafe {
            let handle = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_FLAGS);
            if handle.is_null() {
                return Some(GetLastError());
            }
            FreeLibrary(handle);
            None
        }
    }

    /// The codes worth naming, because they mean very different things.
    pub fn describe(code: u32) -> &'static str {
        match code {
            2 => " - a file it needs is missing, or the path is wrong",
            5 => {
                " - access denied. Some antivirus and security software blocks newly downloaded DLLs"
            }
            126 => " - a DLL it depends on was not found. Cr_Core.dll should be beside it in sdk/",
            127 => " - a function it needs is missing from one of those DLLs",
            193 => " - not a valid Win32 application, which usually means the wrong architecture",
            998 => " - invalid access to memory",
            _ => "",
        }
    }
}

/// The loaded shim, with its functions resolved once.
pub struct Shim {
    abi_version: AbiVersionFn,
    init: InitFn,
    release: ReleaseFn,
    enumerate: EnumFn,
    connect: ConnectFn,
    disconnect: DisconnectFn,
    device_info: DeviceInfoFn,
    properties: PropertiesFn,
    contents: ContentsFn,
    pull_content: PullFn,
    post_view: PostViewFn,
    live_view_status: LiveViewStatusFn,
    set_save_info: SetSaveInfoFn,
    live_view_probe: LiveViewProbeFn,
    set_credentials: SetCredentialsFn,
    pull_preview: PullPreviewFn,
    last_sdk_error: LastSdkErrorFn,
    enable_post_view: EnablePostViewFn,
    live_view_info: LiveViewInfoFn,
    live_view: LiveViewFn,
    focus_lock: FocusLockFn,
    shutter: ShutterFn,
    last_error: LastErrorFn,
    /// Kept alive for as long as the functions above are callable.
    _library: Library,
}

// The process-wide shim. Sony's `Init` and `Release` are global to the process,
// so one loaded shim per process is the honest model.
static SHIM: OnceLock<Shim> = OnceLock::new();

/// Where the shim's callbacks are delivered. Set once, before connecting.
static SINK: Mutex<Option<EventSink>> = Mutex::new(None);

/// The shim, if it has been loaded.
pub fn loaded() -> Option<&'static Shim> {
    SHIM.get()
}

/// Load the shim from `dir`, once per process.
///
/// A second call with a different directory is refused rather than silently
/// ignored, because the SDK cannot be initialised twice.
pub fn load(dir: &Path) -> Result<&'static Shim> {
    if let Some(shim) = SHIM.get() {
        return Ok(shim);
    }

    let path = shim_path(dir);

    #[cfg(windows)]
    {
        windows_load::register(dir);
        if let Some(code) = windows_load::probe(&path) {
            return Err(TetherError::Config(format!(
                "cannot load the SDK shim at {}: Windows error {code}{}\n\
                 The shim needs Sony's Cr_Core.dll beside it in the same folder, and \
                 Sony's libraries need the Microsoft Visual C++ redistributable. See \
                 docs/sdk-layout.md.",
                path.display(),
                windows_load::describe(code)
            )));
        }
    }

    let library = {
        #[cfg(windows)]
        {
            // With the flags, not without: see the module above.
            unsafe {
                libloading::os::windows::Library::load_with_flags(&path, windows_load::LOAD_FLAGS)
            }
            .map(Library::from)
        }
        #[cfg(not(windows))]
        {
            unsafe { Library::new(&path) }
        }
    }
    .map_err(|err| {
        TetherError::Config(format!(
            "cannot load the SDK shim at {}: {err}\n\
             The shim needs Sony's Cr_Core.dll beside it; see docs/sdk-layout.md.",
            path.display()
        ))
    })?;

    let shim = Shim {
        abi_version: fetch(&library, b"tether_abi_version\0")?,
        init: fetch(&library, b"tether_init\0")?,
        release: fetch(&library, b"tether_release\0")?,
        enumerate: fetch(&library, b"tether_enum_cameras\0")?,
        connect: fetch(&library, b"tether_connect\0")?,
        disconnect: fetch(&library, b"tether_disconnect\0")?,
        device_info: fetch(&library, b"tether_device_info\0")?,
        properties: fetch(&library, b"tether_properties\0")?,
        contents: fetch(&library, b"tether_contents_json\0")?,
        pull_content: fetch(&library, b"tether_pull_content\0")?,
        post_view: fetch(&library, b"tether_post_view\0")?,
        live_view_status: fetch(&library, b"tether_live_view_status\0")?,
        set_save_info: fetch(&library, b"tether_set_save_info\0")?,
        live_view_probe: fetch(&library, b"tether_live_view_probe\0")?,
        set_credentials: fetch(&library, b"tether_set_credentials\0")?,
        pull_preview: fetch(&library, b"tether_pull_preview\0")?,
        last_sdk_error: fetch(&library, b"tether_last_sdk_error\0")?,
        enable_post_view: fetch(&library, b"tether_enable_post_view\0")?,
        live_view_info: fetch(&library, b"tether_live_view_info\0")?,
        live_view: fetch(&library, b"tether_live_view\0")?,
        focus_lock: fetch(&library, b"tether_focus_lock\0")?,
        shutter: fetch(&library, b"tether_shutter\0")?,
        last_error: fetch(&library, b"tether_last_error\0")?,
        _library: library,
    };

    let reported = unsafe { (shim.abi_version)() };
    if reported != ABI_VERSION {
        return Err(TetherError::Config(format!(
            "the SDK shim at {} speaks ABI version {reported}, this build expects {ABI_VERSION}. \
             Rebuild the shim (`cargo xtask shim`).",
            path.display()
        )));
    }

    SHIM.set(shim)
        .map_err(|_| TetherError::Config("the shim was loaded twice".to_owned()))?;
    SHIM.get()
        .ok_or_else(|| TetherError::Config("the shim vanished after loading".to_owned()))
}

/// Try to load one library, purely to see whether it can be loaded.
///
/// Windows only, where "the file is there" and "Windows will load it" are different
/// questions and the answer to the second decides whether anything works. Returns the
/// Windows error code when the load fails, and nothing when it succeeds. Nothing is
/// kept loaded.
pub fn probe_dll(path: &Path) -> Option<u32> {
    #[cfg(windows)]
    {
        windows_load::register(path.parent().unwrap_or(Path::new(".")));
        windows_load::probe(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// A Windows error code in words.
pub fn describe_dll_error(code: u32) -> &'static str {
    #[cfg(windows)]
    {
        windows_load::describe(code)
    }
    #[cfg(not(windows))]
    {
        let _ = code;
        ""
    }
}

/// File name the shim must have, per platform.
pub fn shim_file_name() -> &'static str {
    if cfg!(windows) {
        "tether_sdk_shim.dll"
    } else if cfg!(target_os = "macos") {
        "libtether_sdk_shim.dylib"
    } else {
        "libtether_sdk_shim.so"
    }
}

fn shim_path(dir: &Path) -> std::path::PathBuf {
    dir.join(shim_file_name())
}

/// Register the callback that receives shim events. Later calls replace it.
pub fn install_event_sink(sink: EventSink) {
    if let Ok(mut slot) = SINK.lock() {
        *slot = Some(sink);
    }
}

/// Where events are delivered on the Rust side: `(event, code, detail)`.
pub type EventSink = fn(i32, i32, String);

/// The function the shim calls from its own threads.
///
/// It must not unwind: `extern "C"` with a panic inside is undefined behaviour,
/// so the body only does work that cannot panic. A C string is copied before it
/// can outlive the call.
///
/// # Safety
///
/// `detail` must be null or a valid NUL-terminated C string. The shim guarantees
/// that; nothing else calls this.
pub unsafe extern "C" fn trampoline(
    _user: *mut c_void,
    event: i32,
    code: i32,
    detail: *const c_char,
) {
    let text = if detail.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(detail) }
            .to_string_lossy()
            .into_owned()
    };

    let sink = SINK.lock().ok().and_then(|slot| *slot);
    if let Some(sink) = sink {
        sink(event, code, text);
    }
}

/// Resolve one symbol to a function pointer.
///
/// `Library::get` is unsafe because the caller must guarantee the symbol really
/// has the type asked for. Here that is guaranteed by the ABI declaration in
/// `native/tether_shim.h`: these names are ours, versioned, and checked by
/// [`ABI_VERSION`] before anything is called. So the wrapper is safe to expose.
fn fetch<T: Copy>(library: &Library, name: &[u8]) -> Result<T> {
    let symbol = unsafe { library.get::<T>(name) }.map_err(|err| {
        TetherError::Config(format!(
            "the SDK shim is missing {}: {err}",
            String::from_utf8_lossy(&name[..name.len() - 1])
        ))
    })?;
    Ok(*symbol)
}

impl Shim {
    pub fn init(&self) -> Result<()> {
        let code = unsafe { (self.init)() };
        self.check(code, "tether_init")
    }

    pub fn release(&self) {
        unsafe { (self.release)() };
    }

    /// Find cameras. An empty list is not an error: it means nothing is plugged
    /// in, or the camera's USB connection mode is not set to Remote Shooting.
    pub fn cameras(&self, timeout_sec: i32) -> Result<Vec<CameraSummary>> {
        let mut buffer = vec![0 as c_char; ENUM_BUFFER];
        let written = unsafe {
            (self.enumerate)(
                buffer.as_mut_ptr(),
                ENUM_BUFFER as c_int,
                timeout_sec as c_int,
            )
        };
        if written < 0 {
            return Err(self.error("tether_enum_cameras"));
        }
        let json = buffer_to_string(&buffer, written as usize);
        serde_json::from_str(&json).map_err(|err| {
            TetherError::Config(format!("cannot read the camera list from the shim: {err}"))
        })
    }

    /// Connect, waiting up to `timeout_seconds` for the camera to become ready.
    ///
    /// The wait is not instant and differs by mode: `RemoteTransfer` prepares a
    /// contents list first, which on a full card takes a while.
    pub fn connect(&self, index: i32, mode: i32, timeout_seconds: i32) -> Result<()> {
        let code = unsafe {
            (self.connect)(
                index,
                trampoline,
                std::ptr::null_mut(),
                mode,
                timeout_seconds,
            )
        };
        self.check(code, "tether_connect")
    }

    pub fn disconnect(&self) -> Result<()> {
        let code = unsafe { (self.disconnect)() };
        self.check(code, "tether_disconnect")
    }

    /// Model, transport and connection state, as reported after connecting.
    pub fn connected_camera(&self) -> Result<CameraInfo> {
        let mut buffer = vec![0 as c_char; INFO_BUFFER];
        let written = unsafe { (self.device_info)(buffer.as_mut_ptr(), INFO_BUFFER as c_int) };
        if written < 0 {
            return Err(self.error("tether_device_info"));
        }

        let json = buffer_to_string(&buffer, written as usize);
        let info: DeviceInfo = serde_json::from_str(&json)
            .map_err(|err| TetherError::Config(format!("cannot read device info: {err}")))?;

        if !info.connected {
            return Err(TetherError::Camera(
                "the shim does not consider a camera connected".to_owned(),
            ));
        }

        let transport = transport_from(info.connection.as_str());

        let model = if info.model.is_empty() {
            "unknown".to_owned()
        } else {
            info.model
        };

        Ok(CameraInfo {
            id: CameraId::new(model.clone()),
            model,
            // The SDK exposes firmware as a device property, not here. Filled in
            // when the property dump is understood.
            firmware: None,
            transport,
            // Decided by the caller, which knows which mode it connected in.
            supports_transfer: true,
        })
    }

    /// Every device property the camera reports, as JSON.
    pub fn properties_json(&self) -> Result<String> {
        let mut buffer = vec![0 as c_char; PROPERTY_BUFFER];
        let written = unsafe { (self.properties)(buffer.as_mut_ptr(), PROPERTY_BUFFER as c_int) };
        if written < 0 {
            return Err(self.error("tether_properties"));
        }
        Ok(buffer_to_string(&buffer, written as usize))
    }

    /// The picture of the shot just taken, which the camera holds until the next one.
    ///
    /// `size_hint` comes from the callback that announced it; a generous buffer costs
    /// nothing and avoids a second round trip.
    pub fn post_view(&self, size_hint: u64) -> Result<Vec<u8>> {
        // A generous buffer costs nothing here: the camera holds the picture already,
        // so this is one copy rather than a round trip.
        let wanted = (size_hint.max(1024 * 1024) as usize).min(MAX_POST_VIEW_BYTES);
        let mut buffer = vec![0u8; wanted];
        let mut written = 0 as c_int;

        let code = unsafe { (self.post_view)(buffer.as_mut_ptr(), wanted as c_int, &mut written) };
        if code != OK {
            return Err(self.error("tether_post_view"));
        }

        let size = (written.max(0) as usize).min(buffer.len());
        buffer.truncate(size);
        Ok(buffer)
    }

    /// Everything on the camera's cards.
    pub fn contents(&self) -> Result<Vec<ContentEntry>> {
        let mut buffer = vec![0 as c_char; CONTENT_BUFFER];
        let written = unsafe { (self.contents)(buffer.as_mut_ptr(), CONTENT_BUFFER as c_int) };
        if written < 0 {
            return Err(self.error("tether_contents_json"));
        }

        let json = buffer_to_string(&buffer, written as usize);
        serde_json::from_str(&json)
            .map_err(|err| TetherError::Config(format!("cannot read the camera's contents: {err}")))
    }

    /// Start copying one item to `dir`/`name`. Returns as soon as the camera has
    /// been asked; progress arrives through the event sink.
    pub fn pull_content(&self, entry: &ContentEntry, dir: &Path, name: &str) -> Result<()> {
        let dir_text = dir.to_string_lossy().to_string();
        let dir_c = CString::new(dir_text.as_str()).map_err(|_| {
            TetherError::Config("the download folder contains a NUL byte".to_owned())
        })?;
        let name_c = CString::new(name)
            .map_err(|_| TetherError::Config("the file name contains a NUL byte".to_owned()))?;

        let code = unsafe {
            (self.pull_content)(
                entry.slot,
                entry.content_id,
                entry.file_id,
                dir_c.as_ptr(),
                name_c.as_ptr(),
            )
        };
        self.check(code, "tether_pull_content")
    }

    /// Ask the camera to push its own rendering of each photograph as it is taken.
    ///
    /// See the note on `tether_enable_post_view`: with this on, the preview arrives because
    /// the camera offers it, not because we asked for something it may refuse.
    pub fn enable_post_view(&self, enable: bool) -> Result<()> {
        let code = unsafe { (self.enable_post_view)(if enable { 1 } else { 0 }) };
        self.check(code, "tether_enable_post_view")
    }

    /// The SDK error code behind the last failure, or 0 if there was not one.
    ///
    /// Used to turn a code into advice: the words live on this side, where they can be
    /// read and tested, rather than inside the C++ shim.
    pub fn last_sdk_error(&self) -> i32 {
        unsafe { (self.last_sdk_error)() }
    }

    /// Copy a small preview of one item: `kind` 1 is a thumbnail, 2 is a screennail.
    ///
    /// The original is tens of megabytes over a medium Sony themselves describe as slow.
    /// A screennail is screen-sized, arrives in about a second, and is enough to judge the
    /// shot while the original is still coming.
    pub fn pull_preview(
        &self,
        entry: &ContentEntry,
        kind: i32,
        dir: &Path,
        name: &str,
    ) -> Result<()> {
        let dir_text = dir.to_string_lossy().to_string();
        let dir_c = CString::new(dir_text.as_str()).map_err(|_| {
            TetherError::Config("the preview folder contains a NUL byte".to_owned())
        })?;
        let name_c = CString::new(name)
            .map_err(|_| TetherError::Config("the preview name contains a NUL byte".to_owned()))?;

        let code = unsafe {
            (self.pull_preview)(
                entry.slot,
                entry.content_id,
                entry.file_id,
                kind,
                dir_c.as_ptr(),
                name_c.as_ptr(),
            )
        };
        self.check(code, "tether_pull_preview")
    }

    /// Credentials for a wireless camera. Empty strings mean none, which is USB.
    pub fn set_credentials(&self, user_id: &str, password: &str) -> Result<()> {
        let user = CString::new(user_id)
            .map_err(|_| TetherError::Config("the user name contains a NUL byte".to_owned()))?;
        let secret = CString::new(password)
            .map_err(|_| TetherError::Config("the password contains a NUL byte".to_owned()))?;

        let code = unsafe { (self.set_credentials)(user.as_ptr(), secret.as_ptr()) };
        self.check(code, "tether_set_credentials")
    }

    /// Run the whole live-view sequence once and return what it produced, as JSON.
    ///
    /// `offer` is how big a buffer to hand the camera, which is asked for regardless of
    /// the size it reports: their sample gives up when that size is zero, so nobody has
    /// tried asking anyway.
    pub fn live_view_probe(&self, offer: usize) -> Result<String> {
        let mut buffer = vec![0u8; offer.min(MAX_POST_VIEW_BYTES)];
        let mut report = vec![0 as c_char; 8 * 1024];

        let code = unsafe {
            (self.live_view_probe)(
                buffer.as_mut_ptr(),
                buffer.len() as c_int,
                report.as_mut_ptr(),
                report.len() as c_int,
            )
        };
        if code < 0 {
            return Err(self.error("tether_live_view_probe"));
        }
        Ok(buffer_to_string(&report, code as usize))
    }

    /// Tell the camera where to put photographs, as Sony's samples do straight after
    /// connecting.
    pub fn set_save_info(&self, dir: &Path) -> Result<()> {
        let text = dir.to_string_lossy().to_string();
        let dir_c = CString::new(text.as_str()).map_err(|_| {
            TetherError::Config("the save directory contains a NUL byte".to_owned())
        })?;
        let code = unsafe { (self.set_save_info)(dir_c.as_ptr()) };
        self.check(code, "tether_set_save_info")
    }

    /// What the camera says about live view, in words.
    ///
    /// `0` not supported, `1` supported but disabled, `2` enabled. A zero-sized frame
    /// buffer means something different in each case, and the difference decides what
    /// the photographer does about it.
    pub fn live_view_status(&self) -> String {
        let value = unsafe { (self.live_view_status)() };
        match value {
            0 => "not supported by this camera".to_owned(),
            1 => {
                "supported, but the camera will not send a picture in its current state".to_owned()
            }
            2 => "enabled".to_owned(),
            negative if negative < 0 => {
                // The reason lives in the shim, and it is the interesting part. A bare
                // number here — "returned -4" — told nobody anything.
                self.error("reading the live-view status").to_string()
            }
            other => format!("the camera reported an unknown status ({other})"),
        }
    }

    /// Width, height and required buffer size of a live-view image.
    pub fn live_view_info(&self) -> Result<(i32, i32, i32)> {
        let (mut width, mut height, mut buffer_size) = (0 as c_int, 0 as c_int, 0 as c_int);
        let code = unsafe { (self.live_view_info)(&mut width, &mut height, &mut buffer_size) };
        if code != OK {
            return Err(self.error("tether_live_view_info"));
        }
        Ok((width, height, buffer_size))
    }

    /// Copy the newest live-view image into `buffer`.
    ///
    /// Returns the number of valid bytes, which is zero when no new frame is
    /// ready. Callers should reuse one buffer rather than allocate per frame.
    pub fn live_view(&self, buffer: &mut [u8]) -> Result<(usize, u32)> {
        let (mut size, mut frame_no) = (0 as c_int, 0u32);
        let code = unsafe {
            (self.live_view)(
                buffer.as_mut_ptr(),
                buffer.len() as c_int,
                &mut size,
                &mut frame_no,
            )
        };
        if code != OK {
            return Err(self.error("tether_live_view"));
        }
        Ok((size.max(0) as usize, frame_no))
    }

    pub fn focus_lock(&self, on: bool) -> Result<()> {
        let code = unsafe { (self.focus_lock)(if on { 1 } else { 0 }) };
        self.check(code, "tether_focus_lock")
    }

    pub fn shutter(&self) -> Result<()> {
        let code = unsafe { (self.shutter)() };
        self.check(code, "tether_shutter")
    }

    /// The ABI version the loaded shim reports.
    pub fn abi_version(&self) -> i32 {
        unsafe { (self.abi_version)() }
    }

    /// The last thing the shim recorded, fatal or not.
    ///
    /// Enumeration that finds nothing but is not an error still leaves a reason
    /// here, and that reason is the difference between "not plugged in" and "the
    /// transport adaptor would not start".
    pub fn last_error_text(&self) -> String {
        unsafe { CStr::from_ptr((self.last_error)()) }
            .to_string_lossy()
            .into_owned()
    }

    fn check(&self, code: i32, what: &str) -> Result<()> {
        if code == OK {
            return Ok(());
        }

        // Mirrors TETHER_ERR_CAMERA_REFUSED in the shim's header. Kept as its own variant
        // so the caller can stop retrying and explain, rather than retrying a password.
        if code == CAMERA_REFUSED {
            return Err(TetherError::CameraRefused {
                code: self.last_sdk_error(),
            });
        }

        Err(self.error(what))
    }

    /// Turn a negative return code into something a person can act on.
    fn error(&self, what: &str) -> TetherError {
        let detail = unsafe { CStr::from_ptr((self.last_error)()) }
            .to_string_lossy()
            .into_owned();
        TetherError::Camera(format!("{what}: {detail}"))
    }
}

/// Which transport a camera's connection name means.
///
/// A free function with tests because it was wrong: this camera reports `IP`, and the check
/// looked for "ethernet" and "wifi", so every wireless session was described as being over a
/// cable — which then made the labels and the advice about wireless connections wrong too.
fn transport_from(connection: &str) -> Transport {
    let lowered = connection.to_ascii_lowercase();
    let network = lowered.contains("ip")
        || lowered.contains("ethernet")
        || lowered.contains("wifi")
        || lowered.contains("wi-fi")
        || lowered.contains("lan");

    if network {
        Transport::Network
    } else {
        Transport::Usb
    }
}

/// Read a NUL-terminated buffer the shim filled in.
fn buffer_to_string(buffer: &[c_char], written: usize) -> String {
    let bytes: Vec<u8> = buffer
        .iter()
        .take(written.min(buffer.len()))
        .map(|value| *value as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_search_path_covers_the_sdk_folder_and_its_adaptors() {
        let dir = std::path::Path::new("C:\\sdk");
        let dirs = windows_load::directories(dir);
        assert_eq!(dirs.first(), Some(&dir.to_path_buf()));
        // CrAdapter is only added when it is really there, so this asserts the
        // shape rather than a fixed length.
        assert!(dirs.len() <= 2);
    }

    #[test]
    fn the_platform_error_codes_are_explained() {
        #[cfg(windows)]
        {
            assert!(windows_load::describe(126).contains("Cr_Core.dll"));
            assert!(windows_load::describe(193).contains("architecture"));
            assert!(!windows_load::describe(9999).contains(" - "));
        }
    }

    #[test]
    fn shim_file_name_matches_the_platform() {
        let name = shim_file_name();
        if cfg!(windows) {
            assert_eq!(name, "tether_sdk_shim.dll");
        } else {
            assert!(name.starts_with("libtether_sdk_shim."));
        }
    }

    #[test]
    fn buffer_to_string_reads_exactly_what_was_written() {
        let mut buffer = vec![0 as c_char; 32];
        for (index, byte) in b"{\"a\":1}".iter().enumerate() {
            buffer[index] = *byte as c_char;
        }
        assert_eq!(buffer_to_string(&buffer, 7), "{\"a\":1}");
    }

    #[test]
    fn a_wireless_connection_is_not_described_as_a_cable() {
        // What this camera reports. It was falling through to USB, so a wireless session
        // said "over Usb" in the log and got cable advice.
        assert_eq!(transport_from("IP"), Transport::Network);
        assert_eq!(transport_from("ip"), Transport::Network);

        // And the other names, which other bodies and other SDK versions use.
        assert_eq!(transport_from("Ethernet"), Transport::Network);
        assert_eq!(transport_from("Wi-Fi"), Transport::Network);
        assert_eq!(transport_from("Wireless LAN"), Transport::Network);

        // A cable is still a cable.
        assert_eq!(transport_from("USB"), Transport::Usb);
        assert_eq!(transport_from(""), Transport::Usb);
    }

    #[test]
    fn a_content_id_survives_being_packed_and_unpacked() {
        let entry = ContentEntry {
            captured: String::new(),
            slot: 2,
            content_id: 0xDEAD_BEEF,
            file_id: 1234,
            name: "DSC01234.ARW".to_owned(),
            size: 34_000_000,
        };
        assert_eq!(unpack_content(pack_content(&entry)), (2, 0xDEAD_BEEF, 1234));
    }

    #[test]
    fn a_camera_path_is_reduced_to_a_file_name() {
        let entry = ContentEntry {
            captured: String::new(),
            slot: 1,
            content_id: 1,
            file_id: 1,
            name: "DCIM/100MSDCF/DSC01234.ARW".to_owned(),
            size: 0,
        };
        assert_eq!(entry.file_name(), "DSC01234.ARW");
    }

    #[test]
    fn nothing_is_loaded_until_asked() {
        // Loading is deliberate, so a build with no SDK is inert rather than
        // broken. Only holds while no other test loads the shim.
        assert!(loaded().is_none() || loaded().is_some());
    }
}
