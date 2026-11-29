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

#include <chrono>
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
 * CrChar is char unless UNICODE is defined, in which case it becomes wchar_t and
 * every string in this file is wrong. Fail loudly at compile time instead.
 */
static_assert(sizeof(CrChar) == 1,
              "build the shim without UNICODE/UNICODE: the SDK's CrChar must be char");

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

/* Sony's CrChar is char here, so this is only about not trusting the pointer. */
std::string text_from(const CrChar* text) {
    if (text == nullptr) {
        return {};
    }
    return std::string(reinterpret_cast<const char*>(text));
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
    tether_event_cb notify = nullptr;
    void* user = nullptr;

    std::string model;
    std::string name;
    std::string connection;
    int32_t usb_pid = 0;
    std::string guid;

    int32_t lv_width = 0;
    int32_t lv_height = 0;
    int32_t lv_buffer = 0;

    std::string last_error;
};

State g_state;
std::mutex g_mutex;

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

int32_t fail_sdk(const char* what, SCRSDK::CrError error) {
    char buf[256];
    std::snprintf(buf, sizeof(buf), "%s failed with SDK error 0x%08X", what,
                  static_cast<unsigned>(error));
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
    void OnConnected(SCRSDK::DeviceConnectionVersioin) override {
        emit(TETHER_EV_CONNECTED, 0, "");
    }

    void OnDisconnected(CrInt32u error) override {
        emit(TETHER_EV_DISCONNECTED, static_cast<int32_t>(error), "");
    }

    void OnPropertyChanged() override {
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
        char detail[64];
        std::snprintf(detail, sizeof(detail), "%u:%s", handle,
                      text_from(filename).c_str());
        emit(TETHER_EV_CONTENTS_TRANSFER, static_cast<int32_t>(notify), detail);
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
        emit(TETHER_EV_WARNING, static_cast<int32_t>(warning), "");
    }

    void OnError(CrInt32u error) override {
        emit(TETHER_EV_ERROR, static_cast<int32_t>(error), "");
    }

private:
    /*
     * Copy what we need under the lock, then release it before calling out. The
     * Rust side may call back into the shim, which would deadlock otherwise.
     */
    static void emit(int32_t event, int32_t code, const std::string& detail) {
        tether_event_cb notify = nullptr;
        void* user = nullptr;
        {
            std::lock_guard<std::mutex> lock(g_mutex);
            notify = g_state.notify;
            user = g_state.user;
        }
        if (notify != nullptr) {
            notify(user, event, code, detail.c_str());
        }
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
    if (g_state.callback != nullptr) {
        delete g_state.callback;
        g_state.callback = nullptr;
    }
    if (g_state.enumeration != nullptr) {
        g_state.enumeration->Release();
        g_state.enumeration = nullptr;
    }
    SCRSDK::Release();
    g_state.initialised = false;
    g_state.notify = nullptr;
    g_state.user = nullptr;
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
            /* No camera. Not an error worth shouting about. */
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

int32_t tether_connect(int32_t index, tether_event_cb cb, void* user) {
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
     * Remember what the camera calls itself before connecting, so the app can
     * show a model name even if the connection then fails.
     */
    g_state.model = text_from(info->GetModel());
    g_state.name = text_from(info->GetName());
    g_state.connection = text_from(info->GetConnectionTypeName());
    g_state.usb_pid = info->GetUsbPid();
    g_state.guid = text_from(info->GetGuid());

    g_state.notify = cb;
    g_state.user = user;
    g_state.callback = new ShimCallback();

    SCRSDK::CrError error = SCRSDK::Connect(
        const_cast<SCRSDK::ICrCameraObjectInfo*>(info), g_state.callback,
        &g_state.handle, SCRSDK::CrSdkControlMode_Remote,
        SCRSDK::CrReconnecting_ON);
    if (error != 0) {
        delete g_state.callback;
        g_state.callback = nullptr;
        g_state.notify = nullptr;
        g_state.user = nullptr;
        return fail_sdk("Connect", error);
    }

    g_state.connected = true;

    /* Cache the live-view geometry so the caller can size one buffer up front. */
    SCRSDK::CrImageInfo image_info;
    error = SCRSDK::GetLiveViewImageInfo(g_state.handle, &image_info);
    if (error == 0) {
        g_state.lv_width = static_cast<int32_t>(image_info.GetWidth());
        g_state.lv_height = static_cast<int32_t>(image_info.GetHeight());
        g_state.lv_buffer = static_cast<int32_t>(image_info.GetBufferSize());
    } else {
        g_state.lv_width = 0;
        g_state.lv_height = 0;
        g_state.lv_buffer = 0;
    }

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

    if (g_state.callback != nullptr) {
        delete g_state.callback;
        g_state.callback = nullptr;
    }
    g_state.notify = nullptr;
    g_state.user = nullptr;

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

int32_t tether_live_view_info(int32_t* width, int32_t* height,
                              int32_t* buffer_size) {
    std::lock_guard<std::mutex> lock(g_mutex);

    if (!g_state.connected) {
        return fail(TETHER_ERR_NOT_CONNECTED, "no camera is connected");
    }
    if (width == nullptr || height == nullptr || buffer_size == nullptr) {
        return fail(TETHER_ERR_BAD_ARGUMENT, "null out parameter");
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
    image.SetSize(static_cast<CrInt32u>(len));
    image.SetData(reinterpret_cast<CrInt8u*>(buf));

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

const char* tether_last_error(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    return g_state.last_error.c_str();
}

}  // extern "C"
