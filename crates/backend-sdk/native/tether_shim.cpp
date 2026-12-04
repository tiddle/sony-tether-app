/*
 * tether_shim.cpp — the C++ side of the Sony Camera Remote SDK binding.
 *
 * This is the only file in the project that touches Sony's headers. It keeps the
 * SDK's C++ types on this side of the boundary and exposes plain C.
 *
 * Verified against Camera Remote SDK v2.02.00 headers. The call sequences follow
 * Sony's own SimpleCli sample (app/connect.cpp, app/afShooting.cpp).
 *
 * Threading: every SDK entry point is called under one mutex, because the SDK is
 * not documented as thread-safe. Callbacks arrive on SDK threads and are
 * forwarded out without holding that mutex.
 */

#include "tether_shim.h"

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "CameraRemote_SDK.h"
#include "CrCommandData.h"
#include "CrDeviceProperty.h"
#include "CrError.h"
#include "CrImageDataBlock.h"
#include "IDeviceCallback.h"

/*
 * `CrChar` follows the UNICODE define, and the SDK binary was built one way or the
 * other: Sony's Windows samples compile with `UNICODE _UNICODE`, so on Windows their
 * DLL hands out wide strings. Compiling without it there produced a shim that read
 * "ILCE-7M4" as "I", because reading a UTF-16 buffer as bytes stops at the first zero.
 *
 * Match the platform's own build: wide on Windows, narrow elsewhere.
 */
/*
 * `CrChar` follows the UNICODE define, and the SDK binary was built one way or the
 * other: Sony's Windows samples compile with `UNICODE _UNICODE`, so on Windows their
 * DLL hands out wide strings. Compiling without it there produced a shim that read
 * "ILCE-7M4" as "I", because reading a UTF-16 buffer as bytes stops at the first zero.
 *
 * The rule is to match what the platform's SDK was built with. Their CMake sets the
 * define inside `if(WIN32)`, so Windows is wide and the rest are narrow.
 */
#if defined(_WIN32)
static_assert(sizeof(CrChar) == 2,
              "on Windows the SDK's CrChar is wchar_t, so build the shim with UNICODE "
              "as Sony's own samples do");
#else
static_assert(sizeof(CrChar) == 1,
              "outside Windows the SDK's CrChar is char, so do not define UNICODE");
#endif

namespace {

/* ---------------------------------------------------------------- utilities */

std::string utf8_from_utf16(const uint16_t* text) {
    std::string out;
    if (text == nullptr) {
        return out;
    }
    for (const uint16_t* p = text; *p != 0; ++p) {
        uint32_t code = *p;
        /* Surrogate pair. */
        if (code >= 0xD800 && code <= 0xDBFF && p[1] >= 0xDC00 && p[1] <= 0xDFFF) {
            code = 0x10000 + ((code - 0xD800) << 10) + (p[1] - 0xDC00);
            ++p;
        }
        if (code < 0x80) {
            out += static_cast<char>(code);
        } else if (code < 0x800) {
            out += static_cast<char>(0xC0 | (code >> 6));
            out += static_cast<char>(0x80 | (code & 0x3F));
        } else if (code < 0x10000) {
            out += static_cast<char>(0xE0 | (code >> 12));
            out += static_cast<char>(0x80 | ((code >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (code & 0x3F));
        } else {
            out += static_cast<char>(0xF0 | (code >> 18));
            out += static_cast<char>(0x80 | ((code >> 12) & 0x3F));
            out += static_cast<char>(0x80 | ((code >> 6) & 0x3F));
            out += static_cast<char>(0x80 | (code & 0x3F));
        }
    }
    return out;
}

/* The SDK's own string type, read into UTF-8 whatever width it happens to be. */
std::string text_from(const CrChar* text) {
    if (text == nullptr) {
        return {};
    }
    if (sizeof(CrChar) == 1) {
        return std::string(reinterpret_cast<const char*>(text));
    }
    return utf8_from_utf16(reinterpret_cast<const uint16_t*>(text));
}

/* And the other way, for the calls that take a path or a file name. */
std::basic_string<CrChar> cr_from_utf8(const std::string& text) {
    std::basic_string<CrChar> out;

    if (sizeof(CrChar) == 1) {
        out.assign(text.begin(), text.end());
        return out;
    }

    size_t i = 0;
    while (i < text.size()) {
        uint32_t code = static_cast<unsigned char>(text[i]);
        size_t extra = 0;
        if (code >= 0xF0) {
            code &= 0x07;
            extra = 3;
        } else if (code >= 0xE0) {
            code &= 0x0F;
            extra = 2;
        } else if (code >= 0xC0) {
            code &= 0x1F;
            extra = 1;
        }
        for (size_t k = 0; k < extra && i + 1 < text.size(); ++k) {
            code = (code << 6) | (static_cast<unsigned char>(text[++i]) & 0x3F);
        }
        ++i;

        if (code >= 0x10000) {
            const uint32_t pair = code - 0x10000;
            out.push_back(static_cast<CrChar>(0xD800 + (pair >> 10)));
            out.push_back(static_cast<CrChar>(0xDC00 + (pair & 0x3FF)));
        } else {
            out.push_back(static_cast<CrChar>(code));
        }
    }
    return out;
}

std::string json_escape(const std::string& raw) {
    std::string out;
    out.reserve(raw.size() + 8);
    for (unsigned char c : raw) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out += static_cast<char>(c);
                }
        }
    }
    return out;
}

std::string hex_bytes(const uint8_t* data, uint32_t size) {
    static const char* digits = "0123456789abcdef";
    std::string out;
    out.reserve(size * 2);
    for (uint32_t i = 0; i < size; ++i) {
        out += digits[(data[i] >> 4) & 0x0F];
        out += digits[data[i] & 0x0F];
    }
    return out;
}

/* ------------------------------------------------------------------- state */

class ShimCallback;

struct State {
    SCRSDK::ICrEnumCameraObjectInfo* enumeration = nullptr;
    SCRSDK::CrDeviceHandle handle = 0;
    bool initialised = false;
    bool connected = false;
    ShimCallback* callback = nullptr;
    /// Every callback handed to the SDK this process, freed only at release.
    std::vector<ShimCallback*> callbacks;

    std::string model;
    std::string name;
    std::string connection;
    int32_t usb_pid = 0;
    std::string guid;

    int32_t lv_width = 0;
    int32_t lv_height = 0;
    int32_t lv_buffer = 0;

    std::string last_error;

    /// Wireless credentials, empty for USB. Set by `tether_set_credentials`.
    std::string user_id;
    std::string password;
};

State g_state;
std::mutex g_mutex;

/*
 * Connecting is a request, not an event.
 *
 * `SCRSDK::Connect` returning zero means the SDK accepted the request; the session is
 * not usable until the SDK calls `OnConnected`. Every call in between comes back as
 * `CrError_Api_InvalidCalled` (0x00008402) — properties, the shutter, live view and
 * the contents list all at once, which is exactly what it looked like.
 *
 * Sony's own sample waits for that callback, and so do we. The disconnect callback is
 * signalled too, so a camera that refuses does not cost the full timeout.
 */
std::mutex g_signal_mutex;
std::condition_variable g_signal;
bool g_signalled_connected = false;
bool g_signalled_disconnected = false;

/*
 * The code from the last `OnError`, or 0.
 *
 * The camera reports a refused connection through this callback *after* `Connect` has
 * already returned success, so waiting for a readiness that is never coming is the only
 * thing left to do — unless the failure is noticed as it arrives, which is what this is
 * for. A rejected wireless password took 25 seconds of silence, then a pointless second
 * attempt, before anybody was told anything.
 */
CrInt32u g_signalled_error = 0;

/*
 * The SDK code behind the last failure, for the caller to turn into advice.
 *
 * Atomic: written on whichever thread made the failing call and read from the app's, which
 * is a different one as soon as a transfer is started from a worker.
 */
std::atomic<int32_t> g_last_sdk_error{0};

/*
 * Where the app's callbacks go, and the user pointer that comes with them.
 *
 * Atomics rather than a mutex, and this is the whole point of them.
 *
 * The callback used to take `g_mutex` to read these two pointers, while every call into
 * the SDK holds `g_mutex` for its duration — and several of those calls hold it for
 * seconds, because they retry while the camera is busy writing a file. If the SDK delivers
 * a notification from inside one of those calls, which it does, the callback thread waits
 * for a lock the calling thread is holding and cannot release until the SDK returns: a
 * deadlock. The window stops repainting, Windows offers to close it, and it is reported as
 * "the app crashes when I take a photograph on the camera".
 *
 * Reading two pointers needs no lock. Nothing here calls back into the app while holding
 * `g_mutex` either, which is the other half of the same rule.
 */
std::atomic<tether_event_cb> g_notify{nullptr};
std::atomic<void*> g_notify_user{nullptr};

/// Say something to the app. Safe to call with `g_mutex` held, by design.
void notify_app(int32_t event, int32_t code, const std::string& detail) {
    const tether_event_cb notify = g_notify.load(std::memory_order_acquire);
    if (notify != nullptr) {
        notify(g_notify_user.load(std::memory_order_acquire), event, code, detail.c_str());
    }
}

int32_t fail(int32_t code, const std::string& message) {
    g_state.last_error = message;
    return code;
}

/*
 * Enumeration returns this when there is no device to attach a transport
 * adapter to, which is what "no camera is plugged in" looks like. Learned by
 * running the real library with no camera attached; the alternative would be an
 * alarming error where the honest answer is an empty list.
 * CrError_Adaptor_Create, CrError.h.
 */
constexpr SCRSDK::CrError kErrorAdaptorCreate = 0x8703;

/// How long to wait for the camera to report itself ready when the caller does not say.
constexpr int kDefaultConnectTimeoutSeconds = 20;

/*
 * Name a few SDK error codes, because "0x00008201" tells a reader nothing and the
 * values themselves are just an API detail. Only the families and the codes we can
 * plausibly run into are here.
 */
/// Four uppercase hex digits, for a code nobody has written down yet.
std::string hex4(CrInt32u value) {
    char text[16];
    std::snprintf(text, sizeof(text), "%04X", static_cast<unsigned>(value));
    return std::string(text);
}

/// The name Sony gives a warning or notification code.
///
/// Warnings share a numbering space with notifications, which is why one of these is
/// `CrNotify_Captured_Event` — the camera saying it has taken a photograph. Reported as a
/// warning, it reads as a fault; named, it reads as what it is.
const char* warning_name(CrInt32u code) {
    switch (code) {
        case SCRSDK::CrNotify_Captured_Event:
            return "a photograph was taken";
        case SCRSDK::CrWarning_DisplayListChanged_Video_EIGainDisplayList:
            return "the camera's menu changed";
        case SCRSDK::CrWarning_ContentsTransferMode_DeviceBusy:
            return "the camera is busy";
        case SCRSDK::CrWarning_ContentsTransferMode_CanceledFromCamera:
            return "the transfer was cancelled on the camera";
        case SCRSDK::CrWarning_ContentsTransferMode_Invalid:
            return "not available in this mode";
        default:
            return nullptr;
    }
}

/// The name Sony gives a contents-transfer notification.
///
/// These are the states of the ContentsTransfer API family's transfer lifecycle —
/// `PullContentsFile` reports start, completion and failure through the same callback. They
/// are **not** an announcement that a new photograph exists, which is worth knowing before
/// treating one as a reason to fetch something: the completion state arrives with a file
/// name, and a fetch on that would start another transfer, whose completion would arrive the
/// same way.
const char* contents_transfer_name(CrInt32u notify) {
    switch (notify) {
        case SCRSDK::CrNotify_ContentsTransfer_Start:
            return "transfer started";
        case SCRSDK::CrNotify_ContentsTransfer_Complete:
            return "transfer complete";
        case SCRSDK::CrWarning_ContentsTransferMode_CanceledFromCamera:
            return "cancelled on the camera";
        case SCRSDK::CrWarning_ContentsTransferMode_DeviceBusy:
            return "the camera is busy";
        case SCRSDK::CrWarning_ContentsTransferMode_Invalid:
            return "not available in this mode";
        case SCRSDK::CrWarning_ContentsTransferMode_StatusError:
            return "the camera is in the wrong state";
        default:
            return "reported";
    }
}

/// A capture time as text that sorts the way the clock does: `20261203134512`.
///
/// Zero-padded fixed width on purpose, so comparing two of them as strings is comparing them
/// in time order — no date arithmetic, and nothing to get wrong across a midnight, a month
/// end or a leap year.
std::string capture_stamp(const SCRSDK::CrCaptureDate& when) {
    char text[32];
    std::snprintf(text, sizeof(text), "%04u%02u%02u%02u%02u%02u",
                  static_cast<unsigned>(when.year), static_cast<unsigned>(when.month),
                  static_cast<unsigned>(when.day), static_cast<unsigned>(when.hour),
                  static_cast<unsigned>(when.minute), static_cast<unsigned>(when.sec));
    return std::string(text);
}

/*
 * The name Sony gives an error code.
 *
 * The cases name the SDK's own constants rather than their numeric values, so the compiler
 * checks every one of them. Writing the numbers by hand was how the whole SSH family came
 * to be missing: the values were never wrong, they were simply never listed, and a
 * wireless failure arrived in the window as a bare hex number that had to be looked up in
 * Sony's header by hand.
 *
 * Two entries in that header are aliases of the same value and cannot both appear here;
 * the corrected spelling is used where Sony provides one.
 */
const char* error_name(SCRSDK::CrError error) {
    switch (static_cast<unsigned>(error)) {
        case SCRSDK::CrError_File: return "CrError_File";
        case SCRSDK::CrError_Connect_Unknown: return "CrError_Connect_Unknown";
        case SCRSDK::CrError_Connect_Connect: return "CrError_Connect_Connect";
        case SCRSDK::CrError_Connect_ConnectIP: return "CrError_Connect_ConnectIP";
        case SCRSDK::CrError_Connect_Release: return "CrError_Connect_Release";
        case SCRSDK::CrError_Connect_GetProperty: return "CrError_Connect_GetProperty";
        case SCRSDK::CrError_Connect_SendCommand: return "CrError_Connect_SendCommand";
        case SCRSDK::CrError_Connect_HandlePlugin: return "CrError_Connect_HandlePlugin";
        case SCRSDK::CrError_Connect_Disconnected: return "CrError_Connect_Disconnected";
        case SCRSDK::CrError_Connect_TimeOut: return "CrError_Connect_TimeOut";
        case SCRSDK::CrError_Reconnect_TimeOut: return "CrError_Reconnect_TimeOut";
        case SCRSDK::CrError_Connect_FailRejected: return "CrError_Connect_FailRejected";
        case SCRSDK::CrError_Connect_FailBusy: return "CrError_Connect_FailBusy";
        case SCRSDK::CrError_Connect_FailUnspecified: return "CrError_Connect_FailUnspecified";
        case SCRSDK::CrError_Connect_Cancel: return "CrError_Connect_Cancel";
        case SCRSDK::CrError_Connect_SessionAlreadyOpened: return "CrError_Connect_SessionAlreadyOpened";
        case SCRSDK::CrError_Connect_ContentsTransfer_NotSupported: return "CrError_Connect_ContentsTransfer_NotSupported";
        case SCRSDK::CrError_Connect_SSH_NotSupported: return "CrError_Connect_SSH_NotSupported";
        case SCRSDK::CrError_Connect_SSH_InvalidParameter: return "CrError_Connect_SSH_InvalidParameter";
        case SCRSDK::CrError_Connect_SSH_ServerConnectFailed: return "CrError_Connect_SSH_ServerConnectFailed";
        case SCRSDK::CrError_Connect_SSH_ServerAuthenticationFailed: return "CrError_Connect_SSH_ServerAuthenticationFailed";
        case SCRSDK::CrError_Connect_SSH_UserAuthenticationFailed: return "CrError_Connect_SSH_UserAuthenticationFailed";
        case SCRSDK::CrError_Connect_SSH_PortForwardFailed: return "CrError_Connect_SSH_PortForwardFailed";
        case SCRSDK::CrError_Connect_SSH_GetFingerprintFailed: return "CrError_Connect_SSH_GetFingerprintFailed";
        case SCRSDK::CrError_Connect_RemoteTransfer_NotSupported: return "CrError_Connect_RemoteTransfer_NotSupported";
        case SCRSDK::CrError_Memory: return "CrError_Memory";
        case SCRSDK::CrError_Api_Unknown: return "CrError_Api_Unknown";
        case SCRSDK::CrError_Api_Insufficient: return "CrError_Api_Insufficient";
        case SCRSDK::CrError_Api_InvalidCalled: return "CrError_Api_InvalidCalled";
        case SCRSDK::CrError_Api_NoApplicableInformation: return "CrError_Api_NoApplicableInformation";
        case SCRSDK::CrError_Api_OutOfModelList: return "CrError_Api_OutOfModelList";
        case SCRSDK::CrError_Api_NotSupportModelOfUSB: return "CrError_Api_NotSupportModelOfUSB";
        case SCRSDK::CrError_Api_NotSupportModelOfEthernet: return "CrError_Api_NotSupportModelOfEthernet";
        case SCRSDK::CrError_Api_InvalidSerialNumber: return "CrError_Api_InvalidSerialNumber";
        case SCRSDK::CrError_Init: return "CrError_Init";
        case SCRSDK::CrError_Polling: return "CrError_Polling";
        case SCRSDK::CrError_Adaptor_Unknown: return "CrError_Adaptor_Unknown";
        case SCRSDK::CrError_Adaptor_InvalidProperty: return "CrError_Adaptor_InvalidProperty";
        case SCRSDK::CrError_Adaptor_GetInfo: return "CrError_Adaptor_GetInfo";
        case SCRSDK::CrError_Adaptor_Create: return "CrError_Adaptor_Create";
        case SCRSDK::CrError_Adaptor_SendCommand: return "CrError_Adaptor_SendCommand";
        case SCRSDK::CrError_Adaptor_CreateDevice: return "CrError_Adaptor_CreateDevice";
        case SCRSDK::CrError_Device: return "CrError_Device";
        case SCRSDK::CrError_Contents: return "CrError_Contents";
        case SCRSDK::CrError_RemoteTransfer_Unknown: return "CrError_RemoteTransfer_Unknown";
        case SCRSDK::CrError_RemoteTransfer_VideoFileNotSupported: return "CrError_RemoteTransfer_VideoFileNotSupported";
        case SCRSDK::CrError_RemoteTransfer_ContentNotFound: return "CrError_RemoteTransfer_ContentNotFound";
        case SCRSDK::CrError_RemoteTransfer_GetContentsDataDisable: return "CrError_RemoteTransfer_GetContentsDataDisable";
        case SCRSDK::CrError_RemoteTransfer_StatusError: return "CrError_RemoteTransfer_StatusError";
        case SCRSDK::CrError_RemoteTransfer_GetContentsInfoListProcessing: return "CrError_RemoteTransfer_GetContentsInfoListProcessing";
        case SCRSDK::CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1: return "CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1";
        case SCRSDK::CrError_RemoteTransfer_ContentsInfoParseFailed_Slot2: return "CrError_RemoteTransfer_ContentsInfoParseFailed_Slot2";
        default: return nullptr;
    }
}

/// Whether one capture date is later than another.
///
/// The camera's list is not documented as ordered, so the newest folder is found by
/// comparing rather than by trusting the last entry.
bool newer_date(const SCRSDK::CrCaptureDate& candidate,
                const SCRSDK::CrCaptureDate& current) {
    if (candidate.year != current.year) return candidate.year > current.year;
    if (candidate.month != current.month) return candidate.month > current.month;
    if (candidate.day != current.day) return candidate.day > current.day;
    if (candidate.hour != current.hour) return candidate.hour > current.hour;
    if (candidate.minute != current.minute) return candidate.minute > current.minute;
    return candidate.sec > current.sec;
}

int32_t fail_sdk(const char* what, SCRSDK::CrError error) {
    /*
     * Recorded for every SDK failure, not only the connection refusal.
     *
     * The app needs to tell "the camera is not accepting transfers" from everything else —
     * that one is worth waiting out rather than retrying — and matching on the text of a
     * message is how that goes wrong later.
     */
    g_last_sdk_error = static_cast<int32_t>(error);

    char buf[320];
    const char* name = error_name(error);
    if (name != nullptr) {
        std::snprintf(buf, sizeof(buf), "%s failed: %s (0x%08X)", what, name,
                      static_cast<unsigned>(error));
    } else {
        std::snprintf(buf, sizeof(buf), "%s failed with SDK error 0x%08X", what,
                      static_cast<unsigned>(error));
    }
    return fail(TETHER_ERR_SDK, buf);
}

/*
 * Writes `text` into the caller's buffer. Reports a too-small buffer rather than
 * silently truncating, because a half-written JSON document is worse than none.
 */
int32_t write_out(char* buf, int32_t len, const std::string& text) {
    if (buf == nullptr || len <= 0) {
        return fail(TETHER_ERR_BAD_ARGUMENT, "no buffer supplied");
    }
    if (static_cast<int32_t>(text.size()) + 1 > len) {
        char message[160];
        std::snprintf(message, sizeof(message),
                      "buffer of %d bytes is too small for %zu bytes", len,
                      text.size() + 1);
        return fail(TETHER_ERR_BUFFER_TOO_SMALL, message);
    }
    std::memcpy(buf, text.c_str(), text.size());
    buf[text.size()] = '\0';
    return static_cast<int32_t>(text.size());
}

}  // namespace

/* --------------------------------------------------------------- callbacks */

namespace {

class ShimCallback : public SCRSDK::IDeviceCallback {
public:
    /*
     * Every callback says so in the window's log.
     *
     * Whether the SDK calls this object at all is the question that decided the last
     * few rounds, and it is answerable by observation rather than by argument.
     */
    static void announce(const char* which) {
        std::string message = std::string("camera callback: ") + which;
        // Through the helper, which takes no lock: calling the app while holding
        // `g_mutex` is the other half of the deadlock this file was fixing.
        notify_app(TETHER_EV_LOG, 0, message);
    }

    void OnConnected(SCRSDK::DeviceConnectionVersioin) override {
        announce("OnConnected");
        {
            std::lock_guard<std::mutex> signal_lock(g_signal_mutex);
            g_signalled_connected = true;
        }
        g_signal.notify_all();
        emit(TETHER_EV_CONNECTED, 0, "");
    }

    void OnDisconnected(CrInt32u error) override {
        announce("OnDisconnected");
        // Told apart from a connection, so waiting for one does not also succeed on
        // the other.
        {
            std::lock_guard<std::mutex> signal_lock(g_signal_mutex);
            g_signalled_disconnected = true;
        }
        g_signal.notify_all();
        emit(TETHER_EV_DISCONNECTED, static_cast<int32_t>(error), "");
    }

    void OnPropertyChanged() override {
        /*
         * Not announced.
         *
         * The camera reports a property change for every dial and every menu step, several
         * per second, and each one produced two log lines — which buried the lines that
         * mattered when a session went wrong. The app is told; the app decides how often to
         * mention it.
         */
        emit(TETHER_EV_PROPERTY_CHANGED, 0, "");
    }

    void OnPropertyChangedCodes(CrInt32u num,
                                CrInt32u* /*codes*/) override {
        emit(TETHER_EV_PROPERTY_CHANGED, static_cast<int32_t>(num), "");
    }

    void OnLvPropertyChanged() override {
        emit(TETHER_EV_PROPERTY_CHANGED, 0, "liveview");
    }

    void OnLvPropertyChangedCodes(CrInt32u num,
                                  CrInt32u* /*codes*/) override {
        emit(TETHER_EV_PROPERTY_CHANGED, static_cast<int32_t>(num), "liveview");
    }

    void OnCompleteDownload(CrChar* filename,
                            CrInt32u type) override {
        emit(TETHER_EV_DOWNLOAD_COMPLETE, static_cast<int32_t>(type),
             text_from(filename));
    }

    void OnNotifyContentsTransfer(CrInt32u notify,
                                  SCRSDK::CrContentHandle handle,
                                  CrChar* filename) override {
        /*
         * The name is only set when the transfer completes, so an empty one means "this is
         * starting" rather than "a file with no name" — which is exactly the sort of thing
         * worth writing down rather than rediscovering.
         */
        std::string detail = contents_transfer_name(notify);
        detail += " (handle " + std::to_string(handle) + ")";
        const std::string name = text_from(filename);
        if (!name.empty()) {
            detail += ", file " + name;
        }
        emit(TETHER_EV_CONTENTS_TRANSFER, static_cast<int32_t>(notify), detail.c_str());
    }

    /*
     * RemoteTransfer mode tells us when the card's contents list changes, and how
     * far a copy has got. This is how a photograph becomes available without
     * polling, and how progress reaches the window without blocking a thread.
     */
    void OnNotifyRemoteTransferContentsListChanged(CrInt32u notify,
                                                   CrInt32u slotNumber,
                                                   CrInt32u addSize) override {
        char detail[32];
        std::snprintf(detail, sizeof(detail), "%u", addSize);
        emit(TETHER_EV_CONTENTS_CHANGED, static_cast<int32_t>(notify), detail_slot(slotNumber, detail));
    }

    void OnNotifyRemoteTransferResult(CrInt32u notify,
                                      CrInt32u per,
                                      CrChar* filename) override {
        /*
         * `per` is the percentage copied and `notify` says whether it worked. Below
         * 100 is progress; at 100 the transfer is over, and the notify code is the
         * only thing that says whether the file is really on disk. Passing it on
         * matters: a failed transfer also finishes.
         */
        if (per >= 100) {
            emit(TETHER_EV_DOWNLOAD_COMPLETE, static_cast<int32_t>(notify),
                 text_from(filename));
        } else {
            emit(TETHER_EV_TRANSFER_PROGRESS, static_cast<int32_t>(per),
                 text_from(filename));
        }
    }

    void OnNotifyPostViewImage(CrChar* filename,
                               CrInt32u size) override {
        char detail[64];
        std::snprintf(detail, sizeof(detail), "%u", size);
        emit(TETHER_EV_POST_VIEW, 0,
             text_from(filename) + std::string("|") + detail);
    }

    void OnCompleteOperation(CrInt32u code,
                             SCRSDK::CrOperationResultData* /*result*/) override {
        emit(TETHER_EV_OPERATION_COMPLETE, static_cast<int32_t>(code), "");
    }

    void OnWarning(CrInt32u warning) override {
        /*
         * Most of these are the camera narrating itself — a photograph taken, a menu
         * opened — and calling them warnings was misleading in both directions: a real
         * warning looked like noise, and noise looked like a fault.
         */
        const char* name = warning_name(warning);
        std::string message = name != nullptr
                                  ? std::string("camera says: ") + name
                                  : "camera warning 0x" + hex4(warning);
        notify_app(TETHER_EV_LOG, 0, message);
    }

    void OnError(CrInt32u error) override {
        announce("OnError");
        {
            /* Wake up a connect that is waiting for readiness which this error has just
               made impossible. */
            std::lock_guard<std::mutex> signal_lock(g_signal_mutex);
            g_signalled_error = error;
        }
        g_signal.notify_all();
        emit(TETHER_EV_ERROR, static_cast<int32_t>(error), "");
    }

private:
    /* "slot:added", because the two numbers are both interesting and one int is not enough. */
    static std::string detail_slot(CrInt32u slot, const char* added) {
        return std::to_string(slot) + ":" + std::string(added);
    }

    /*
     * Copy what we need under the lock, then release it before calling out. The
     * Rust side may call back into the shim, which would deadlock otherwise.
     */
    static void emit(int32_t event, int32_t code, const std::string& detail) {
        // No lock. See the note on g_notify: taking one here is what deadlocked the app
        // against a call that was holding it while the SDK delivered this notification.
        notify_app(event, code, detail);
    }
};

}  // namespace

/* ------------------------------------------------------------------ the ABI */

extern "C" {

int32_t tether_abi_version(void) {
    return TETHER_SHIM_ABI_VERSION;
}

int32_t tether_init(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    if (g_state.initialised) {
        return TETHER_OK;
    }
    if (!SCRSDK::Init(0)) {
        return fail(TETHER_ERR_SDK, "SCRSDK::Init failed");
    }
    g_state.initialised = true;
    return TETHER_OK;
}

void tether_release(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!g_state.initialised) {
        return;
    }
    if (g_state.connected) {
        SCRSDK::Disconnect(g_state.handle);
        SCRSDK::ReleaseDevice(g_state.handle);
        g_state.connected = false;
    }
    /*
     * The callbacks are deliberately not freed, and this is not an oversight.
     *
     * Every one of them was handed to the SDK, and the SDK keeps its own threads: over
     * Wi-Fi the network teardown runs asynchronously, so a callback can arrive *after*
     * Disconnect and ReleaseDevice have returned — including from a connection that
     * failed. Freeing these here meant the SDK could call into freed memory, which is
     * exactly the shape of a crash that reports no location. A handful of small objects
     * that live until the process exits costs nothing and removes the whole class of
     * fault.
     */
    g_state.callback = nullptr;
    if (g_state.enumeration != nullptr) {
        g_state.enumeration->Release();
        g_state.enumeration = nullptr;
    }
    SCRSDK::Release();
    g_state.initialised = false;
    g_notify.store(nullptr);
    g_notify_user.store(nullptr);
}

int32_t tether_enum_cameras(char* buf, int32_t len, int32_t timeout_sec) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.initialised) {
        return fail(TETHER_ERR_NOT_INITIALISED, "call tether_init first");
    }
    if (g_state.enumeration != nullptr) {
        g_state.enumeration->Release();
        g_state.enumeration = nullptr;
    }

    SCRSDK::CrError error = SCRSDK::EnumCameraObjects(&g_state.enumeration,
                                                     static_cast<CrInt8u>(
                                                         timeout_sec > 0
                                                             ? timeout_sec
                                                             : 3));
    if (error != 0) {
        if (error == kErrorAdaptorCreate) {
            /*
             * Not an error worth failing over, but not silent either: an adaptor
             * that will not come up means "no camera found", while a successful
             * enumeration that returns nothing means something else. Leave the
             * reason where the caller can read it, so the two are distinguishable.
             */
            g_state.last_error =
                "EnumCameraObjects found no camera: CrError_Adaptor_Create "
                "(0x00008703), meaning the transport adaptor could not start";
            return write_out(buf, len, "[]");
        }
        return fail_sdk("EnumCameraObjects", error);
    }
    if (g_state.enumeration == nullptr) {
        return write_out(buf, len, "[]");
    }

    std::string json = "[";
    const CrInt32u count = g_state.enumeration->GetCount();
    for (CrInt32u i = 0; i < count; ++i) {
        const SCRSDK::ICrCameraObjectInfo* info =
            g_state.enumeration->GetCameraObjectInfo(i);
        if (info == nullptr) {
            continue;
        }
        if (json.size() > 1) {
            json += ",";
        }
        json += "{\"index\":" + std::to_string(i);
        json += ",\"model\":\"" + json_escape(text_from(info->GetModel())) + "\"";
        json += ",\"name\":\"" + json_escape(text_from(info->GetName())) + "\"";
        json += ",\"connection\":\"" +
                json_escape(text_from(info->GetConnectionTypeName())) + "\"";
        json += ",\"usb_pid\":" + std::to_string(info->GetUsbPid());
        json += ",\"guid\":\"" + json_escape(text_from(info->GetGuid())) + "\"";
        json += "}";
    }
    json += "]";

    return write_out(buf, len, json);
}

/*
 * See the note on `g_signal` above: this waits for the SDK to say the session is up,
 * because nothing works until it does.
 */
int32_t tether_connect(int32_t index, tether_event_cb cb, void* user,
                       int32_t mode, int32_t timeout_seconds) {
    /*
     * Measured across the two blocks below, and reported through the event callback.
     *
     * The callback and its user pointer are captured while the state mutex is held and
     * used later, because the wait must not take any lock the callback thread might
     * want: it takes the signal mutex and then the state mutex, and doing it the other
     * way round here is a deadlock waiting to happen.
     */
    std::chrono::steady_clock::time_point asked_at;
    std::chrono::steady_clock::time_point accepted_at;
    tether_event_cb report_to = nullptr;
    void* report_user = nullptr;

    /*
     * Sony's own sample passes empty strings here rather than null pointers, and it
     * works on this camera while ours — with the defaulted nulls — is accepted and then
     * never becomes ready. Whether the SDK reads a null as "no credentials supplied" or
     * as "authentication pending" is not documented, so the working call is copied
     * rather than reasoned about.
     */
    /* Filled in once the camera object is in hand, below. */
    std::string credentials_user;
    std::string credentials_password;
    std::string fingerprint;
    const char* credentials_user_c = "";
    const char* credentials_password_c = "";
    const char* fingerprint_c = "";
    CrInt32u fingerprint_length = 0;

    {
        std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.initialised) {
        return fail(TETHER_ERR_NOT_INITIALISED, "call tether_init first");
    }
    if (g_state.enumeration == nullptr) {
        return fail(TETHER_ERR_NO_DEVICE, "no cameras enumerated yet");
    }
    if (index < 0 ||
        static_cast<CrInt32u>(index) >= g_state.enumeration->GetCount()) {
        return fail(TETHER_ERR_NO_DEVICE, "camera index out of range");
    }

    const SCRSDK::ICrCameraObjectInfo* info =
        g_state.enumeration->GetCameraObjectInfo(static_cast<CrInt32u>(index));
    if (info == nullptr) {
        return fail(TETHER_ERR_NO_DEVICE, "camera index out of range");
    }

    /*
     * Wireless needs credentials and, when the camera reports SSH support, a fingerprint
     * as well. Sony's sample fetches one and passes all three to `Connect`; empty strings
     * are what a USB connection wants, and the SDK accepts them there.
     */
    credentials_user = g_state.user_id;
    credentials_password = g_state.password;
    credentials_user_c = credentials_user.c_str();
    credentials_password_c = credentials_password.c_str();

    if (info->GetSSHsupport() == SCRSDK::CrSSHsupport_ON) {
        char fingerprint_buffer[256] = {0};
        CrInt32u fingerprint_size = 0;
        const SCRSDK::CrError fingerprint_error =
            SCRSDK::GetFingerprint(const_cast<SCRSDK::ICrCameraObjectInfo*>(info),
                                   fingerprint_buffer, &fingerprint_size);
        if (fingerprint_error != 0) {
            /*
             * Silent until now, and it is the difference between this mode working and
             * not: no fingerprint means the handshake cannot complete, and the only
             * symptom would be a connection that never becomes ready.
             */
            const char* name = error_name(fingerprint_error);
            g_state.last_error =
                std::string("GetFingerprint failed with ") +
                (name != nullptr ? name : std::to_string(fingerprint_error));
            notify_app(TETHER_EV_LOG, 0, g_state.last_error.c_str());
        }
        if (fingerprint_error == 0) {
            /*
             * Clamped. The SDK is asked for a fingerprint and reports how long it is, and
             * trusting that length without checking it against the buffer we offered is a
             * read past the end of an array — a crash with no relationship to the bug it
             * would be blamed on.
             */
            const size_t room = sizeof(fingerprint_buffer);
            const size_t length =
                fingerprint_size < room ? static_cast<size_t>(fingerprint_size) : room;
            fingerprint.assign(fingerprint_buffer, length);
            fingerprint_c = fingerprint.c_str();
            /*
             * And the length has to go with it. This was passed as zero, so the SDK was
             * handed a real fingerprint and told it was empty — on exactly the connection
             * that needs it, since Wi-Fi Access Point mode has SSH authentication on by
             * default. Sony's sample passes `fingerprint.size()` here.
             */
            fingerprint_length = static_cast<CrInt32u>(length);
        }
    }

    /*
     * Remember what the camera calls itself before connecting, so the app can
     * show a model name even if the connection then fails.
     */
    g_state.model = text_from(info->GetModel());
    g_state.name = text_from(info->GetName());
    g_state.connection = text_from(info->GetConnectionTypeName());
    g_state.usb_pid = info->GetUsbPid();
    g_state.guid = text_from(info->GetGuid());

    g_notify.store(cb);
    g_notify_user.store(user);
    g_state.callback = new ShimCallback();
    g_state.callbacks.push_back(g_state.callback);

    {
        std::lock_guard<std::mutex> signal_lock(g_signal_mutex);
        g_signalled_connected = false;
        g_signalled_disconnected = false;
        g_signalled_error = 0;
    }

    /*
     * RemoteTransfer, by default: the camera stays under remote control while its
     * card can be read, so taking a photograph and fetching it do not need a
     * disconnect and reconnect. ContentsTransfer is kept for bulk work.
     */
    SCRSDK::CrSdkControlMode control_mode = SCRSDK::CrSdkControlMode_Remote;
    if (mode == 1) {
        control_mode = SCRSDK::CrSdkControlMode_ContentsTransfer;
    } else if (mode == 2) {
        control_mode = SCRSDK::CrSdkControlMode_RemoteTransfer;
    }

    asked_at = std::chrono::steady_clock::now();
    SCRSDK::CrError error = SCRSDK::Connect(
        const_cast<SCRSDK::ICrCameraObjectInfo*>(info), g_state.callback,
        &g_state.handle, control_mode, SCRSDK::CrReconnecting_ON, credentials_user_c,
        credentials_password_c, fingerprint_c, fingerprint_length);
    accepted_at = std::chrono::steady_clock::now();

    report_to = g_notify.load();
    report_user = g_notify_user.load();

    if (error != 0) {
        delete g_state.callback;
        g_state.callback = nullptr;
        g_notify.store(nullptr);
        g_notify_user.store(nullptr);
        return fail_sdk("Connect", error);
    }
    }  // the mutex is released here: the wait below must not hold it, or the SDK's
       // callback thread could never take it to tell us the session is up.

    {
        std::unique_lock<std::mutex> signal_lock(g_signal_mutex);
        const int seconds =
            timeout_seconds > 0 ? timeout_seconds : kDefaultConnectTimeoutSeconds;
        const bool ready = g_signal.wait_for(
            signal_lock, std::chrono::seconds(seconds), [] {
                return g_signalled_connected || g_signalled_disconnected ||
                       g_signalled_error != 0;
            });
        const CrInt32u refusal = g_signalled_error;

        const auto waited_ms = static_cast<long long>(
            std::chrono::duration_cast<std::chrono::milliseconds>(
                std::chrono::steady_clock::now() - accepted_at)
                .count());
        {
            /* Published straight to the window's log: this is where a slow connection
               spends its time, and guessing has cost enough. */
            std::string message =
                "Connect was accepted in " +
                std::to_string(static_cast<long long>(
                    std::chrono::duration_cast<std::chrono::milliseconds>(accepted_at -
                                                                         asked_at)
                        .count())) +
                " ms, and the camera took " + std::to_string(waited_ms) +
                " ms to report ready";
            if (report_to != nullptr) {
                report_to(report_user, TETHER_EV_LOG, 0, message.c_str());
            }
        }

        if (!ready || !g_signalled_connected) {
            /*
             * The attempt failed, and it has to be tidied up before anyone tries
             * again: `Connect` was accepted, so the transport is occupied until we
             * let it go. Leaving it half open made the next attempt fail with
             * `CrError_Connect_FailBusy` (0x0000820B), which is a confusing way to
             * be told "you never finished the last one".
             */
            std::lock_guard<std::mutex> lock(g_mutex);
            SCRSDK::Disconnect(g_state.handle);
            SCRSDK::ReleaseDevice(g_state.handle);
            g_state.connected = false;

            /*
             * The callback is *not* deleted here.
             *
             * Connect was accepted, so the SDK is still working on it in the
             * background, and it will call this object when it finishes — after the
             * timeout, very possibly. Freeing it now leaves the SDK writing into freed
             * memory, which is a crash with no explanation and no pattern. Callbacks
             * live until `tether_release`, and there is one per attempt, so the waste
             * is bounded.
             */
            g_notify.store(nullptr);
            g_notify_user.store(nullptr);

            /*
             * A refusal from the camera is final and is reported as its own kind of
             * failure, so the caller stops rather than trying another connection mode. The
             * mode is not the problem when a password has been rejected.
             */
            if (refusal != 0) {
                g_last_sdk_error = static_cast<int32_t>(refusal);
                const char* name = error_name(refusal);
                char message[256];
                std::snprintf(message, sizeof(message),
                              "the camera refused the connection while it was being made: "
                              "%s (0x%08X)",
                              name != nullptr ? name : "an unnamed error",
                              static_cast<unsigned>(refusal));
                return fail(TETHER_ERR_CAMERA_REFUSED, message);
            }

            return fail(
                TETHER_ERR_SDK,
                ready ? "the camera disconnected instead of becoming ready"
                      : "the camera accepted the connection but never reported itself "
                        "ready; the attempt was cancelled and the transport released");
        }
    }

    std::lock_guard<std::mutex> lock(g_mutex);
    g_state.connected = true;

    /*
     * Nothing else happens here, deliberately.
     *
     * Live view is shelved, and this function used to probe the live-view properties and
     * the frame geometry on every connection — which is neither shelved nor the right
     * place for it. Two live-view calls on a network transport is how you find out
     * whether a closed-source DLL survives it, and it did not: connecting over Wi-Fi
     * crashed the application.
     *
     * The geometry is now asked for only by `tether_live_view_info`, when something
     * actually wants a picture.
     */
    g_state.lv_width = 0;
    g_state.lv_height = 0;
    g_state.lv_buffer = 0;

    return TETHER_OK;
}

int32_t tether_disconnect(void) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return TETHER_OK;
    }

    SCRSDK::CrError error = SCRSDK::Disconnect(g_state.handle);
    SCRSDK::ReleaseDevice(g_state.handle);
    g_state.connected = false;

    /*
     * The callback is kept, not deleted: the SDK may still call it as the session
     * winds down. See the note in the failed-connection path.
     */
    g_notify.store(nullptr);
    g_notify_user.store(nullptr);

    if (error != 0) {
        return fail_sdk("Disconnect", error);
    }
    return TETHER_OK;
}

int32_t tether_device_info(char* buf, int32_t len) {
    std::lock_guard<std::mutex> lock(g_mutex);

    std::string json = "{";
    json += "\"model\":\"" + json_escape(g_state.model) + "\"";
    json += ",\"name\":\"" + json_escape(g_state.name) + "\"";
    json += ",\"connection\":\"" + json_escape(g_state.connection) + "\"";
    json += ",\"usb_pid\":" + std::to_string(g_state.usb_pid);
    json += ",\"guid\":\"" + json_escape(g_state.guid) + "\"";
    json += ",\"connected\":";
    json += g_state.connected ? "true" : "false";
    json += "}";

    return write_out(buf, len, json);
}

int32_t tether_properties(char* buf, int32_t len) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    SCRSDK::CrDeviceProperty* properties = nullptr;
    CrInt32 count = 0;
    SCRSDK::CrError error =
        SCRSDK::GetDeviceProperties(g_state.handle, &properties, &count);
    if (error != 0) {
        return fail_sdk("GetDeviceProperties", error);
    }

    std::string json = "[";
    for (CrInt32 i = 0; i < count; ++i) {
        const SCRSDK::CrDeviceProperty& property = properties[i];
        if (i > 0) {
            json += ",";
        }
        json += "{\"code\":" + std::to_string(property.GetCode());
        json += ",\"type\":" +
                std::to_string(static_cast<uint32_t>(property.GetValueType()));
        json += ",\"value\":" +
                std::to_string(static_cast<unsigned long long>(
                    property.GetCurrentValue()));
        json += ",\"get_enabled\":";
        json += property.IsGetEnableCurrentValue() ? "true" : "false";
        json += ",\"set_enabled\":";
        json += property.IsSetEnableCurrentValue() ? "true" : "false";
        json += ",\"size\":" + std::to_string(property.GetValueSize());
        json += ",\"str\":\"" +
                json_escape(utf8_from_utf16(
                    reinterpret_cast<const uint16_t*>(property.GetCurrentStr()))) +
                "\"";
        json += "}";
    }
    json += "]";

    SCRSDK::ReleaseDeviceProperties(g_state.handle, properties);
    return write_out(buf, len, json);
}

/// Ask the camera for the main live-view protocol.
///
/// Sony's live-view sample offers `p <1(Main),2(httpLV)> - set live view protocol`, and
/// the property has a `None` value — an application has to choose one before the camera
/// will send anything. We never chose, and the camera answered with a zero-byte buffer.
///
/// Every step is reported to the window's log. "Could not set it" with no reason is the
/// kind of message that has cost this project days: the camera may not report the
/// property at all, it may report it and refuse writes, or the write may fail, and those
/// are three different problems.
///
/// Caller holds `g_mutex`.
void use_main_live_view_protocol() {
    const auto say = [](const std::string& message) {
        notify_app(TETHER_EV_LOG, 0, message);
    };
    const auto name_of = [](SCRSDK::CrError error) {
        const char* name = error_name(error);
        return name != nullptr ? std::string(name)
                               : std::string("error ") + std::to_string(error);
    };

    const CrInt32u wanted = SCRSDK::CrDeviceProperty_LiveViewProtocol;
    SCRSDK::CrDeviceProperty property;
    bool have_it = false;
    std::string how;

    /* Sony's own helper reads it selectively, so that is tried first. */
    {
        CrInt32u code = wanted;
        SCRSDK::CrDeviceProperty* list = nullptr;
        CrInt32 count = 0;
        const SCRSDK::CrError error =
            SCRSDK::GetSelectDeviceProperties(g_state.handle, 1, &code, &list, &count);
        if (error == 0 && list != nullptr && count >= 1) {
            property = list[0];
            have_it = true;
            how = "read selectively";
        } else {
            say("live-view protocol: the selective read failed with " + name_of(error));
        }
        if (list != nullptr) {
            SCRSDK::ReleaseDeviceProperties(g_state.handle, list);
        }
    }

    if (!have_it) {
        SCRSDK::CrDeviceProperty* list = nullptr;
        CrInt32 count = 0;
        const SCRSDK::CrError error =
            SCRSDK::GetDeviceProperties(g_state.handle, &list, &count);
        if (error == 0 && list != nullptr) {
            for (CrInt32 i = 0; i < count; ++i) {
                if (list[i].GetCode() == wanted) {
                    property = list[i];
                    have_it = true;
                    how = "found in the full property list";
                    break;
                }
            }
        }
        if (list != nullptr) {
            SCRSDK::ReleaseDeviceProperties(g_state.handle, list);
        }
    }

    if (!have_it) {
        /*
         * The camera does not report it. Setting it blind is worth trying: the property
         * may exist and simply not be listed, and the alternative is no live view at all.
         */
        SCRSDK::CrDeviceProperty blind;
        blind.SetCode(wanted);
        blind.SetValueType(SCRSDK::CrDataType_UInt32);
        blind.SetCurrentValue(SCRSDK::CrLiveViewProtocol_Main);

        const SCRSDK::CrError error = SCRSDK::SetDeviceProperty(g_state.handle, &blind);
        say(error == 0
                ? "live-view protocol: not reported by the camera; set to Main anyway"
                : "live-view protocol: not reported by the camera, and setting it "
                  "blindly failed with " +
                      name_of(error));
        return;
    }

    const CrInt64u value = property.GetCurrentValue();
    say("live-view protocol: value " + std::to_string(value) + " (" + how +
        "), writable=" + (property.IsSetEnableCurrentValue() ? "yes" : "no"));

    if (value == SCRSDK::CrLiveViewProtocol_Main) {
        say("live-view protocol: already Main");
        return;
    }
    if (!property.IsSetEnableCurrentValue()) {
        say("live-view protocol: the camera will not accept a write, so it stays at " +
            std::to_string(value));
        return;
    }

    property.SetCurrentValue(SCRSDK::CrLiveViewProtocol_Main);
    const SCRSDK::CrError error = SCRSDK::SetDeviceProperty(g_state.handle, &property);
    say(error == 0 ? "live-view protocol: asked the camera for Main"
                   : "live-view protocol: writing Main failed with " + name_of(error));
}

int32_t tether_set_credentials(const char* user_id, const char* password) {
    std::lock_guard<std::mutex> lock(g_mutex);

    g_state.user_id = user_id != nullptr ? user_id : "";
    g_state.password = password != nullptr ? password : "";
    return TETHER_OK;
}

int32_t tether_live_view_probe(uint8_t* buf, int32_t len, char* report,
                               int32_t report_len) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    const auto number = [](long long value) { return std::to_string(value); };

    std::string json = "{";

    // 1. the live-view properties, exactly as their sample reads them
    {
        SCRSDK::CrLiveViewProperty* properties = nullptr;
        CrInt32 count = 0;
        const SCRSDK::CrError error =
            SCRSDK::GetLiveViewProperties(g_state.handle, &properties, &count);
        json += "\"properties_error\":" + number(error);
        json += ",\"properties_count\":" + number(count);
        if (properties != nullptr) {
            SCRSDK::ReleaseLiveViewProperties(g_state.handle, properties);
        }
    }

    // 2. the size the camera reports
    {
        SCRSDK::CrImageInfo info;
        const SCRSDK::CrError error = SCRSDK::GetLiveViewImageInfo(g_state.handle, &info);
        json += ",\"info_error\":" + number(error);
        json += ",\"width\":" + number(info.GetWidth());
        json += ",\"height\":" + number(info.GetHeight());
        json += ",\"reported_buffer\":" + number(info.GetBufferSize());
    }

    // 3. ask for it anyway, with the caller's buffer rather than the reported size
    if (buf != nullptr && len > 0) {
        SCRSDK::CrImageDataBlock image;
        image.SetData(reinterpret_cast<CrInt8u*>(buf));
        image.SetSize(static_cast<CrInt32u>(len));

        const SCRSDK::CrError error = SCRSDK::GetLiveViewImage(g_state.handle, &image);
        json += ",\"image_error\":" + number(error);
        json += ",\"image_size\":" + number(image.GetImageSize());

        const CrInt8u* data = image.GetImageData();
        json += ",\"first_bytes\":\"";
        if (data != nullptr && image.GetImageSize() >= 4) {
            char hex[12];
            std::snprintf(hex, sizeof(hex), "%02x%02x%02x%02x", data[0], data[1],
                          data[2], data[3]);
            json += hex;
        }
        json += "\"";
    }

    json += "}";
    return write_out(report, report_len, json);
}

int32_t tether_set_save_info(const char* dir) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (dir == nullptr || *dir == '\0') {
        return fail(TETHER_ERR_BAD_ARGUMENT, "no save directory given");
    }

    const std::basic_string<CrChar> wide_dir = cr_from_utf8(dir);
    const std::basic_string<CrChar> prefix = cr_from_utf8("DSC");

    const SCRSDK::CrError error = SCRSDK::SetSaveInfo(
        g_state.handle, const_cast<CrChar*>(wide_dir.c_str()),
        const_cast<CrChar*>(prefix.c_str()), -1 /* keep numbering */);
    if (error != 0) {
        return fail_sdk("SetSaveInfo", error);
    }
    return TETHER_OK;
}

/// Report the live-view properties this body does support, so its own view of live
/// view is visible rather than inferred. Caller holds `g_mutex`.
void report_live_view_properties() {
    const auto say = [](const std::string& message) {
        notify_app(TETHER_EV_LOG, 0, message);
    };

    const CrInt32u wanted[2] = {SCRSDK::CrDeviceProperty_LiveViewStatus,
                               SCRSDK::CrDeviceProperty_LiveView_Image_Quality};

    SCRSDK::CrDeviceProperty* list = nullptr;
    CrInt32 count = 0;
    const SCRSDK::CrError error = SCRSDK::GetDeviceProperties(g_state.handle, &list, &count);
    if (error != 0 || list == nullptr) {
        say("live view: could not read the properties (" +
            std::to_string(error) + ")");
        return;
    }

    for (CrInt32u code : wanted) {
        bool found = false;
        for (CrInt32 i = 0; i < count; ++i) {
            if (list[i].GetCode() == code) {
                say("live view: property 0x" + std::to_string(code) + " is " +
                    std::to_string(static_cast<long long>(list[i].GetCurrentValue())) +
                    ", writable=" + (list[i].IsSetEnableCurrentValue() ? "yes" : "no"));
                found = true;
                break;
            }
        }
        if (!found) {
            say("live view: property 0x" + std::to_string(code) + " is not reported");
        }
    }

    SCRSDK::ReleaseDeviceProperties(g_state.handle, list);
}

int32_t tether_live_view_status(void) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    /*
     * Asking for one property is the cheap way, but the camera is entitled not to
     * answer a selective request, and this one evidently does not. Falling back to the
     * full list costs a little and answers the question, which matters more.
     */
    const CrInt32u wanted = SCRSDK::CrDeviceProperty_LiveViewStatus;
    CrInt32u code = wanted;
    SCRSDK::CrDeviceProperty* properties = nullptr;
    CrInt32 count = 0;

    SCRSDK::CrError error =
        SCRSDK::GetSelectDeviceProperties(g_state.handle, 1, &code, &properties, &count);
    if (error == 0 && properties != nullptr && count >= 1) {
        const CrInt64u value = properties[0].GetCurrentValue();
        SCRSDK::ReleaseDeviceProperties(g_state.handle, properties);
        return static_cast<int32_t>(value);
    }

    const std::string selective_error = error_name(error) != nullptr
                                            ? error_name(error)
                                            : std::to_string(error);

    if (properties != nullptr) {
        SCRSDK::ReleaseDeviceProperties(g_state.handle, properties);
    }

    properties = nullptr;
    count = 0;
    error = SCRSDK::GetDeviceProperties(g_state.handle, &properties, &count);
    if (error != 0 || properties == nullptr) {
        return fail_sdk("GetDeviceProperties", error);
    }

    int32_t found = -1;
    for (CrInt32 i = 0; i < count; ++i) {
        if (properties[i].GetCode() == wanted) {
            found = static_cast<int32_t>(properties[i].GetCurrentValue());
            break;
        }
    }
    SCRSDK::ReleaseDeviceProperties(g_state.handle, properties);

    if (found < 0) {
        return fail(TETHER_ERR_SDK,
                    "the camera does not report LiveViewStatus at all (a selective "
                    "request failed with " +
                        selective_error + ")");
    }
    return found;
}

int32_t tether_live_view_info(int32_t* width, int32_t* height,
                              int32_t* buffer_size) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (width == nullptr || height == nullptr || buffer_size == nullptr) {
        return fail(TETHER_ERR_BAD_ARGUMENT, "null out parameter");
    }

    /*
     * Choose the protocol first. Sony's sample makes this a command the user has to
     * issue, and until it is set the camera has no protocol to send a picture on — which
     * is what a zero-byte buffer means.
     */
    static bool reported = false;
    if (!reported) {
        reported = true;
        report_live_view_properties();
    }

    /*
     * Read the live-view properties immediately before asking for the image size — and
     * every time, not once at connection.
     *
     * This is the only difference left between Sony's working call and ours. Their
     * `_getLiveView` does exactly this:
     *
     *     GetLiveViewProperties(handle, &property, &num);
     *     ReleaseLiveViewProperties(handle, property);
     *     GetLiveViewImageInfo(handle, &imageInfo);
     *     bufSize = imageInfo.GetBufferSize();
     *
     * We read those properties once, at connect, and then asked for the size in a loop.
     * The camera answered with a zero-byte buffer every time, for an hour of releases.
     */
    {
        SCRSDK::CrLiveViewProperty* properties = nullptr;
        CrInt32 count = 0;
        const SCRSDK::CrError properties_error =
            SCRSDK::GetLiveViewProperties(g_state.handle, &properties, &count);
        if (properties != nullptr) {
            SCRSDK::ReleaseLiveViewProperties(g_state.handle, properties);
        }

        if (properties_error != 0) {
            /*
             * Say it once. If this call is failing, nothing below it can work, and that
             * is worth knowing rather than deducing from a zero-sized buffer.
             */
            static bool complained = false;
            if (!complained) {
                complained = true;
                const char* name = error_name(properties_error);
                const std::string message =
                    "live view: reading the live-view properties failed with " +
                    (name != nullptr ? std::string(name)
                                     : std::to_string(properties_error));
                notify_app(TETHER_EV_LOG, 0, message);
            }
        }
    }

    SCRSDK::CrImageInfo info;
    SCRSDK::CrError error = SCRSDK::GetLiveViewImageInfo(g_state.handle, &info);
    if (error != 0) {
        return fail_sdk("GetLiveViewImageInfo", error);
    }

    g_state.lv_width = static_cast<int32_t>(info.GetWidth());
    g_state.lv_height = static_cast<int32_t>(info.GetHeight());
    g_state.lv_buffer = static_cast<int32_t>(info.GetBufferSize());

    *width = g_state.lv_width;
    *height = g_state.lv_height;
    *buffer_size = g_state.lv_buffer;
    return TETHER_OK;
}

int32_t tether_live_view(uint8_t* buf, int32_t len, int32_t* out_size,
                         uint32_t* out_frame_no) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (buf == nullptr || len <= 0 || out_size == nullptr ||
        out_frame_no == nullptr) {
        return fail(TETHER_ERR_BAD_ARGUMENT, "bad live-view buffer");
    }

    SCRSDK::CrImageDataBlock image;
    // Data first, then size: the order Sony's sample uses. It should not matter, and
    // matching a known-good call costs nothing.
    image.SetData(reinterpret_cast<CrInt8u*>(buf));
    image.SetSize(static_cast<CrInt32u>(len));

    SCRSDK::CrError error = SCRSDK::GetLiveViewImage(g_state.handle, &image);
    if (error != 0) {
        return fail_sdk("GetLiveViewImage", error);
    }

    *out_size = static_cast<int32_t>(image.GetImageSize());
    *out_frame_no = image.GetFrameNo();
    return TETHER_OK;
}

int32_t tether_focus_lock(int32_t on) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    /*
     * Sony's sample reads the property, sets the lock indicator and writes it
     * back. Follows app/afShooting.cpp.
     */
    SCRSDK::CrDeviceProperty property;
    CrInt32u code = SCRSDK::CrDeviceProperty_S1;
    SCRSDK::CrDeviceProperty* properties = nullptr;
    CrInt32 count = 0;

    SCRSDK::CrError error = SCRSDK::GetSelectDeviceProperties(
        g_state.handle, 1, &code, &properties, &count);
    if (error != 0) {
        return fail_sdk("GetSelectDeviceProperties(S1)", error);
    }
    if (count < 1) {
        return fail(TETHER_ERR_SDK, "camera does not report the S1 property");
    }

    property = properties[0];
    SCRSDK::ReleaseDeviceProperties(g_state.handle, properties);

    property.SetCurrentValue(on ? SCRSDK::CrLockIndicator_Locked
                                : SCRSDK::CrLockIndicator_Unlocked);

    error = SCRSDK::SetDeviceProperty(g_state.handle, &property);
    if (error != 0) {
        return fail_sdk("SetDeviceProperty(S1)", error);
    }
    return TETHER_OK;
}

int32_t tether_shutter(void) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    /* Down, a short hold, then up. Follows app/afShooting.cpp. */
    SCRSDK::CrError error =
        SCRSDK::SendCommand(g_state.handle, SCRSDK::CrCommandId_Release,
                            SCRSDK::CrCommandParam_Down);
    if (error != 0) {
        return fail_sdk("SendCommand(Release, Down)", error);
    }

    std::this_thread::sleep_for(std::chrono::milliseconds(35));

    error = SCRSDK::SendCommand(g_state.handle, SCRSDK::CrCommandId_Release,
                                SCRSDK::CrCommandParam_Up);
    if (error != 0) {
        return fail_sdk("SendCommand(Release, Up)", error);
    }
    return TETHER_OK;
}

int32_t tether_post_view(uint8_t* buf, int32_t len, int32_t* out_size) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (buf == nullptr || len <= 0 || out_size == nullptr) {
        return fail(TETHER_ERR_BAD_ARGUMENT, "no buffer for the post-view image");
    }

    /*
     * Sony's callback says how big the picture is; the caller sizes the buffer from
     * that. Nothing is stored here: the camera holds the image until the next shot.
     */
    SCRSDK::CrError error = SCRSDK::PullPostViewImage(
        g_state.handle, reinterpret_cast<CrInt8u*>(buf),
        static_cast<CrInt32u>(len));
    if (error != 0) {
        return fail_sdk("PullPostViewImage", error);
    }

    *out_size = len;
    return TETHER_OK;
}

int32_t tether_contents_json(char* buf, int32_t len) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    std::string json = "[";

    /*
     * An empty slot answers with an error, so a failed read looks exactly like a card
     * with nothing on it. If *no* slot answers, the difference is the whole diagnosis,
     * so it is remembered and reported rather than swallowed.
     */
    bool any_slot_answered = false;
    SCRSDK::CrError last_error = 0;

    /* Both card slots are worth asking about; the camera answers for empty ones. */
    for (SCRSDK::CrSlotNumber slot = SCRSDK::CrSlotNumber_Slot1;
         slot <= SCRSDK::CrSlotNumber_Slot2;
         slot = static_cast<SCRSDK::CrSlotNumber>(static_cast<CrInt32u>(slot) + 1)) {
        SCRSDK::CrCaptureDate* dates = nullptr;
        CrInt32u date_count = 0;
        SCRSDK::CrError error = SCRSDK::GetRemoteTransferCapturedDateList(
            g_state.handle, slot, &dates, &date_count);
        if (error != 0 || dates == nullptr) {
            last_error = error;
            continue;
        }
        any_slot_answered = true;

        /*
         * Only the newest folder, not the whole card.
         *
         * Asking for everything made connecting take about twenty seconds on a card
         * with any history on it, and it is not what a tethering session wants: the
         * photographs being taken now, not last month's.
         */
        SCRSDK::CrCaptureDate newest;
        bool have_date = false;
        for (CrInt32u i = 0; i < date_count; ++i) {
            if (!have_date || newer_date(dates[i], newest)) {
                newest = dates[i];
                have_date = true;
            }
        }

        SCRSDK::CrContentsInfo* contents = nullptr;
        CrInt32u content_count = 0;
        /*
         * Zero, meaning the whole list, which is what Sony's own sample asks for.
         *
         * This was briefly 32, to save time over Wi-Fi on a listing that runs once per
         * shot. Then the camera started reporting
         * `CrError_RemoteTransfer_ContentsInfoParseFailed_Slot1` — the SDK failing to
         * parse the list it was handed. That is correlation, not proof, but the rule in
         * docs/verification.md is to copy the vendor's call sequence rather than improve
         * on it, and the improvement bought a fault we cannot see inside. Reverted.
         */
        const CrInt32u wanted = 0;
        error = SCRSDK::GetRemoteTransferContentsInfoList(
            g_state.handle, slot,
            have_date ? SCRSDK::CrGetContentsInfoListType_Range_Day
                      : SCRSDK::CrGetContentsInfoListType_All,
            have_date ? &newest : nullptr, wanted, &contents, &content_count);

        if (error == 0 && contents != nullptr) {
            any_slot_answered = true;
        } else if (error != 0) {
            last_error = error;
        }

        if (error == 0 && contents != nullptr) {
            for (CrInt32u i = 0; i < content_count; ++i) {
                const SCRSDK::CrContentsInfo& item = contents[i];
                if (item.dummyContent) {
                    continue;
                }
                for (CrInt32u f = 0; f < item.filesNum; ++f) {
                    const SCRSDK::CrContentsFile& file = item.files[f];
                    const std::string name =
                        file.filePath == nullptr
                            ? std::string()
                            : std::string(
                                  reinterpret_cast<const char*>(file.filePath));
                    if (name.empty()) {
                        continue;
                    }
                    if (json.size() > 1) {
                        json += ",";
                    }
                    json += "{\"slot\":" +
                            std::to_string(static_cast<CrInt32u>(slot));
                    json += ",\"content_id\":" + std::to_string(item.contentId);
                    json += ",\"file_id\":" + std::to_string(file.fileId);
                    json += ",\"name\":\"" + json_escape(name) + "\"";
                    json += ",\"size\":" +
                            std::to_string(static_cast<unsigned long long>(
                                file.fileSize));
                    json += ",\"format\":" +
                            std::to_string(static_cast<uint32_t>(file.fileFormat));
                    /*
                     * When the camera says it was taken.
                     *
                     * Without this the app can only judge "new" by what it has seen
                     * before, which is a guess: list too early after connecting and the
                     * next listing looks like a card full of new photographs, so it
                     * fetches the lot. A timestamp compares against the clock instead.
                     */
                    json += ",\"captured\":\"" +
                            capture_stamp(item.creationDatetimeLocaltime) + "\"";
                    json += "}";
                }
            }
            SCRSDK::ReleaseRemoteTransferContentsInfoList(g_state.handle,
                                                          contents);
        }

        SCRSDK::ReleaseRemoteTransferCapturedDateList(g_state.handle, dates);
    }

    json += "]";

    if (!any_slot_answered && last_error != 0) {
        return fail_sdk("GetRemoteTransferCapturedDateList", last_error);
    }

    return write_out(buf, len, json);
}

int32_t tether_enable_post_view(int32_t enable) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }

    /*
     * Two calls, in this order, exactly as Sony's own RemoteTransfer sample makes them:
     * enable the post-view image, then say how it should be transferred.
     *
     * `UserSelect_RAM` transfers it through memory rather than writing a file, which is what
     * makes it a preview rather than another download. `Legacy` is the file-based default,
     * and is what turning this off restores.
     */
    const CrInt32u on = enable != 0 ? 1 : 0;
    SCRSDK::CrError error =
        SCRSDK::SetDeviceSetting(g_state.handle, SCRSDK::Setting_Key_EnablePostView, on);
    if (error != 0) {
        return fail_sdk("SetDeviceSetting(EnablePostView)", error);
    }

    const CrInt32u how = enable != 0
                             ? static_cast<CrInt32u>(
                                   SCRSDK::CrPostViewTransferring_UserSelect_RAM)
                             : static_cast<CrInt32u>(SCRSDK::CrPostViewTransferring_Legacy);
    error = SCRSDK::SetDeviceSetting(g_state.handle,
                                     SCRSDK::Setting_Key_PostViewTransferringType, how);
    if (error != 0) {
        return fail_sdk("SetDeviceSetting(PostViewTransferringType)", error);
    }

    return TETHER_OK;
}

int32_t tether_last_sdk_error(void) { return g_last_sdk_error.load(std::memory_order_acquire); }

int32_t tether_pull_preview(uint32_t slot, uint32_t content_id, uint32_t file_id,
                            int32_t kind, const char* dir, const char* name) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (dir == nullptr || name == nullptr || *dir == '\0' || *name == '\0') {
        return fail(TETHER_ERR_BAD_ARGUMENT, "a preview needs a directory and a name");
    }

    const SCRSDK::CrGetContentsCompressedDataType type =
        kind == 1 ? SCRSDK::CrGetContentsCompressedDataType_Thumbnail
                  : SCRSDK::CrGetContentsCompressedDataType_Screennail;

    const std::basic_string<CrChar> wide_dir = cr_from_utf8(dir);
    const std::basic_string<CrChar> wide_name = cr_from_utf8(name);

    /*
     * The same three transient answers the full transfer gives: the camera may still be
     * building its list, and being told "not yet" is not a failure.
     */
    SCRSDK::CrError error = 0;
    for (int attempt = 0; attempt < 5; ++attempt) {
        error = SCRSDK::GetRemoteTransferContentsCompressedDataFile(
            g_state.handle, static_cast<SCRSDK::CrSlotNumber>(slot), content_id,
            file_id, type, const_cast<CrChar*>(wide_dir.c_str()),
            const_cast<CrChar*>(wide_name.c_str()));

        if (error == 0) {
            return TETHER_OK;
        }
        if (error != 0x8D03 && error != 0x8D04 && error != 0x8D05) {
            break;
        }
        /*
         * Short on purpose. This holds `g_mutex`, so every millisecond here is a
         * millisecond the window is not repainting — and the app now keeps its own queue
         * and asks again a few times, which costs the window nothing.
         */
        std::this_thread::sleep_for(std::chrono::milliseconds(150));
    }

    return fail_sdk("GetRemoteTransferContentsCompressedDataFile", error);
}

int32_t tether_pull_content(uint32_t slot, uint32_t content_id, uint32_t file_id,
                            const char* dir, const char* name) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (dir == nullptr || name == nullptr || *dir == '\0' || *name == '\0') {
        return fail(TETHER_ERR_BAD_ARGUMENT, "pull needs a directory and a name");
    }

    /*
     * Sony's own sample uses 80 MB on Windows and 16 MB on Linux. The camera
     * writes the file in blocks of this size and reports progress as it goes.
     */
#if defined(_WIN32)
    const CrInt32u division_size = 0x5000000;
#else
    const CrInt32u division_size = 0x1000000;
#endif

    const std::basic_string<CrChar> wide_dir = cr_from_utf8(dir);
    const std::basic_string<CrChar> wide_name = cr_from_utf8(name);

    /*
     * Three of these codes are the camera saying "not yet" rather than "no":
     *
     *   0x8D03 GetContentsDataDisable          it will not hand over data just now
     *   0x8D04 StatusError                     it is in the middle of something
     *   0x8D05 GetContentsInfoListProcessing   it is still building the list
     *
     * The SDK is explicit that the contents list is assembled asynchronously and
     * announced through OnNotifyRemoteTransferContentsListChanged. Acting on the
     * photograph immediately after the shutter is therefore racing it, and the race is
     * usually lost by a fraction of a second.
     */
    SCRSDK::CrError error = 0;
    for (int attempt = 0; attempt < 5; ++attempt) {
        error = SCRSDK::GetRemoteTransferContentsDataFile(
            g_state.handle, static_cast<SCRSDK::CrSlotNumber>(slot), content_id,
            file_id, division_size, const_cast<CrChar*>(wide_dir.c_str()),
            const_cast<CrChar*>(wide_name.c_str()));

        if (error == 0) {
            return TETHER_OK;
        }
        if (error != 0x8D03 && error != 0x8D04 && error != 0x8D05) {
            break;
        }

        std::this_thread::sleep_for(std::chrono::milliseconds(300));
    }

    return fail_sdk("GetRemoteTransferContentsDataFile", error);
}

const char* tether_last_error(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    return g_state.last_error.c_str();
}

}  // extern "C"
