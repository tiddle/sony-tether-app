/*
 * tether_shim.h — the C ABI between our Rust app and Sony's Camera Remote SDK.
 *
 * Sony's SDK exports flat `extern "C"` functions, but its arguments are C++
 * classes, so somebody has to be C++: this shim. Everything above this line is
 * plain C types, which is why Rust can bind it without a C++ binding generator.
 *
 * Nothing here exposes a Sony type. Change this ABI and bump
 * TETHER_SHIM_ABI_VERSION; the Rust side refuses a shim it does not understand.
 *
 * Conventions
 *   - Return 0 for success, negative for failure.
 *   - Functions that fill a buffer return the number of bytes written.
 *   - On failure, `tether_last_error()` describes what went wrong.
 */

#ifndef TETHER_SHIM_H
#define TETHER_SHIM_H

#include <stdint.h>

#if defined(_WIN32)
#define TETHER_EXPORT extern "C" __declspec(dllexport)
#else
#define TETHER_EXPORT extern "C" __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* Bump when the functions below change shape. */
#define TETHER_SHIM_ABI_VERSION 12

/* Error codes returned by the functions below. */
#define TETHER_OK 0
#define TETHER_ERR_NOT_INITIALISED (-1)
#define TETHER_ERR_NO_DEVICE (-2)
#define TETHER_ERR_NOT_CONNECTED (-3)
#define TETHER_ERR_SDK (-4)
#define TETHER_ERR_BUFFER_TOO_SMALL (-5)
#define TETHER_ERR_BAD_ARGUMENT (-6)

/*
 * The camera itself refused the connection, and said so through a callback while we were
 * waiting. Distinct from a generic SDK failure because it is final: retrying another
 * connection mode cannot fix a rejected password, and doing so costs the caller half a
 * minute and produces a second, misleading error from a half-released transport.
 */
#define TETHER_ERR_CAMERA_REFUSED (-7)

/* Event kinds passed to the callback. */
enum TetherEvent {
    TETHER_EV_CONNECTED = 1,
    TETHER_EV_DISCONNECTED = 2,
    TETHER_EV_PROPERTY_CHANGED = 3,
    TETHER_EV_CONTENTS_TRANSFER = 4,
    TETHER_EV_DOWNLOAD_COMPLETE = 5,
    TETHER_EV_POST_VIEW = 6,
    TETHER_EV_OPERATION_COMPLETE = 7,
    TETHER_EV_WARNING = 8,
    TETHER_EV_ERROR = 9,
    /* A deal of new content appeared on the card. `code` is the slot, `detail` the
       number added. RemoteTransfer mode builds the contents list itself and tells
       us when it changes. */
    TETHER_EV_CONTENTS_CHANGED = 10,
    /* `code` is the percentage transferred, `detail` the file name. */
    TETHER_EV_TRANSFER_PROGRESS = 11,
    /* Something worth putting in the window's log. From the shim, because some of
       what takes time happens on this side of the boundary. */
    TETHER_EV_LOG = 12
};

/*
 * What the SDK is asked to do with the camera. RemoteTransfer does remote control
 * *and* file transfer at once, which is what a tethering app wants: no
 * disconnect/reconnect to fetch a photograph. ContentsTransfer is the older,
 * faster-for-bulk mode that takes the camera away from remote control.
 */
#define TETHER_MODE_REMOTE 0
#define TETHER_MODE_CONTENTS_TRANSFER 1
#define TETHER_MODE_REMOTE_TRANSFER 2

/*
 * Called from SDK-owned threads. It must not block, and it must never unwind
 * into C++: the Rust side of it is written to swallow everything.
 */
typedef void (*tether_event_cb)(void* user, int32_t event, int32_t code,
                                const char* detail);

TETHER_EXPORT int32_t tether_abi_version(void);

/* Process-global setup. Safe to call twice; the second call is a no-op. */
TETHER_EXPORT int32_t tether_init(void);
TETHER_EXPORT void tether_release(void);

/*
 * Fill `buf` with a JSON array of the cameras found, one object per camera:
 *   [{"index":0,"model":"ILCE-7M4","name":"...","connection":"USB","usb_pid":1234}]
 * Returns bytes written, or an error code.
 */
TETHER_EXPORT int32_t tether_enum_cameras(char* buf, int32_t len,
                                          int32_t timeout_sec);

/*
 * Connect to one camera from the last enumeration, in the given mode.
 *
 * `timeout_seconds` is how long to wait for the camera to report itself ready, which
 * is not instant and differs by mode: RemoteTransfer prepares a contents list first.
 * Waiting is cheaper than a false failure, but not free, so the caller decides.
 */
TETHER_EXPORT int32_t tether_connect(int32_t index, tether_event_cb cb,
                                     void* user, int32_t mode,
                                     int32_t timeout_seconds);
TETHER_EXPORT int32_t tether_disconnect(void);

/* JSON object describing the connected camera. */
TETHER_EXPORT int32_t tether_device_info(char* buf, int32_t len);

/* JSON array of every device property the camera reports. */
TETHER_EXPORT int32_t tether_properties(char* buf, int32_t len);

/*
 * Fill `buf` with a JSON array of everything on the camera's cards:
 *   [{"slot":1,"content_id":12,"file_id":1,"name":"DSC01234.ARW","size":34567890}]
 *
 * Only meaningful in RemoteTransfer mode, where the SDK keeps the list up to date
 * and tells us through TETHER_EV_CONTENTS_CHANGED when it grows.
 */
TETHER_EXPORT int32_t tether_contents_json(char* buf, int32_t len);

/*
 * Copy the picture the camera just took into `buf`.
 *
 * The camera announces it through TETHER_EV_POST_VIEW with the size; this is how the
 * app shows a shot immediately, without waiting for a 33 MP file to come across.
 */
TETHER_EXPORT int32_t tether_post_view(uint8_t* buf, int32_t len,
                                       int32_t* out_size);

/*
 * Copy one item given the content handle the camera itself supplied, asking for the reduced
 * size when `small` is not zero.
 *
 * This is the route that needs no card listing. The camera tells us about a photograph —
 * `OnNotifyContentsTransfer` carries a handle and a file name — and a handle is all these
 * calls need. It also takes the size as a parameter, so the small copy is a different
 * argument to the same call rather than a second call that this camera refuses.
 */
TETHER_EXPORT int32_t tether_pull_by_handle(uint32_t handle, int32_t small,
                                            const char* dir, const char* name);

/*
 * The SDK error code behind the last failure, or 0 if the last failure was not the SDK's.
 *
 * The caller uses it to turn a code into advice. Handing back the number is better than
 * formatting advice here: the words belong with the rest of the app's messages, where they
 * can be read and tested together.
 */
TETHER_EXPORT int32_t tether_last_sdk_error(void);

/*
 * Copy a small preview of one item instead of the original: 1 for a thumbnail, 2 for a
 * "screennail", which is screen-sized.
 *
 * This is what makes a shot appear quickly over Wi-Fi. The original is tens of megabytes
 * and the medium is slow; the preview is a fraction of that and arrives in about the time
 * the shutter takes to feel finished.
 */
TETHER_EXPORT int32_t tether_pull_preview(uint32_t slot, uint32_t content_id,
                                          uint32_t file_id, int32_t kind,
                                          const char* dir, const char* name);

/*
 * Start copying one item to `dir`/`name`. Asynchronous: progress and completion
 * arrive as TETHER_EV_TRANSFER_PROGRESS events, because a 33 MP RAW over USB is
 * not something to block a thread on.
 */
TETHER_EXPORT int32_t tether_pull_content(uint32_t slot, uint32_t content_id,
                                          uint32_t file_id, const char* dir,
                                          const char* name);

/*
 * Credentials for a wireless camera.
 *
 * Wi-Fi Access Point mode has SSH access authentication on by default, and the camera
 * will not finish a connection without it. Find them on the camera under
 * `Network > Network Option > Access Authen. Settings`. Empty strings mean none, which is
 * what a USB connection wants.
 */
TETHER_EXPORT int32_t tether_set_credentials(const char* user_id,
                                             const char* password);

/*
 * Run the whole live-view sequence once and report every value it produced, as JSON.
 *
 * `len` is the buffer to offer the camera. Their sample bails out when the reported size
 * is zero, so nobody has ever tried asking anyway; this does.
 */
TETHER_EXPORT int32_t tether_live_view_probe(uint8_t* buf, int32_t len,
                                             char* report, int32_t report_len);

/*
 * Tell the camera where to put photographs.
 *
 * Sony's samples call this immediately after connecting, before doing anything else,
 * and it is the one step of their sequence we had left out. Whether live view depends
 * on it is not documented; matching a known-good sequence is cheaper than finding out.
 */
TETHER_EXPORT int32_t tether_set_save_info(const char* dir);

/*
 * What the camera says about live view: 0 not supported, 1 supported but disabled,
 * 2 enabled, negative when it will not say.
 *
 * A zero-sized buffer means different things depending on this, and the difference
 * decides what the photographer does about it.
 */
TETHER_EXPORT int32_t tether_live_view_status(void);

/*
 * Size of one live-view image. Call before tether_live_view so the caller can
 * allocate a buffer big enough.
 */
TETHER_EXPORT int32_t tether_live_view_info(int32_t* width, int32_t* height,
                                            int32_t* buffer_size);

/*
 * Copy the newest live-view image into `buf`. `out_size` receives the number of
 * valid bytes, which is 0 when no new frame is ready yet. Returns 0 on success.
 */
TETHER_EXPORT int32_t tether_live_view(uint8_t* buf, int32_t len,
                                       int32_t* out_size,
                                       uint32_t* out_frame_no);

/* Half press and release (`on` = 1 locks focus, 0 unlocks). */
TETHER_EXPORT int32_t tether_focus_lock(int32_t on);

/* Full press: release the shutter. */
TETHER_EXPORT int32_t tether_shutter(void);

/* Human-readable description of the last failure. Never null. */
TETHER_EXPORT const char* tether_last_error(void);

#ifdef __cplusplus
}
#endif

#endif /* TETHER_SHIM_H */
