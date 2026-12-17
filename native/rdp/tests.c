// White-box tests exercise the actual adapter callbacks without a network host.
#include "bridge.c"
#include <libfreerdp/cache/cache.h>
#include <libfreerdp/cache/pointer.h>
#include <libfreerdp/core/utils.h>
#include <libfreerdp/core/rdp.h>
#include <libfreerdp/core/client.h>
#include <libfreerdp/core/mcs.h>
#include <winpr/thread.h>
#include <freerdp/config.h>
#include <freerdp/codec/zgfx.h>
#include <freerdp/channels/rdpdr.h>
#include <stdio.h>

#if !defined(WITH_OPENH264) || defined(WITH_MEDIA_FOUNDATION) || defined(CHANNEL_CLIPRDR) || !defined(CHANNEL_RDPDR) || defined(CHANNEL_DRIVE) || defined(CHANNEL_PRINTER) || !defined(CHANNEL_SMARTCARD) || defined(CHANNEL_SERIAL) || defined(CHANNEL_PARALLEL) || defined(CHANNEL_AUDIN) || defined(WITH_SMARTCARD_EMULATE)
#error Unexpected decoder or redirection build configuration
#endif

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "failed line %d: %s\n", __LINE__, #x); return 1; } } while (0)
static int snapshots;
static int reject(void* user, const uint8_t* der, size_t n);
static int snapshot(void* user, const uint8_t* pixels, uint32_t w, uint32_t h, uint32_t stride, uint32_t codec);
static int mouse_submissions;
static uint32_t cursor_kind, cursor_width, cursor_hot_x, cursor_hot_y, cursor_calls;
static BYTE cursor_pixels[96 * 96 * 4];
static int cursor_snapshot(void* user, uint32_t kind, const BYTE* pixels,
                           uint32_t width, uint32_t height, uint32_t x, uint32_t y) {
    (void)user;
    if (kind > 2 || width > 96 || height > 96) return 0;
    cursor_kind = kind; cursor_width = width; cursor_hot_x = x; cursor_hot_y = y; cursor_calls++;
    if (kind == 2) memcpy(cursor_pixels, pixels, (size_t)width * height * 4);
    return 1;
}
static int pointer_shapes(void) {
    SrCallbacks callbacks = { NULL, reject, snapshot, cursor_snapshot };
    SrSession* s = sr_new("localhost", 3389, "test", "", "", 3840, 2160, callbacks);
    CHECK(s);
    rdpContext* c = s->instance->context;
    c->cache = cache_new(c); CHECK(c->cache && post_connect(s->instance));
    pointer_cache_register_callbacks(c->update);
    CHECK(freerdp_settings_get_uint32(c->settings, FreeRDP_LargePointerFlag) == LARGE_POINTER_FLAG_96x96);
    CHECK(freerdp_settings_get_uint32(c->settings, FreeRDP_PointerCacheSize) == 32);
    CHECK(!freerdp_settings_get_bool(c->settings, FreeRDP_GrabMouse));
    BYTE rgba[] = { 255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,0 };
    BYTE mask[] = { 0,0,0,0 };
    POINTER_NEW_UPDATE update = { 0 }; update.xorBpp = 32;
    update.colorPtrAttr.cacheIndex = 3; update.colorPtrAttr.width = 2; update.colorPtrAttr.height = 2;
    update.colorPtrAttr.hotSpotX = 1; update.colorPtrAttr.hotSpotY = 1;
    update.colorPtrAttr.xorMaskData = rgba; update.colorPtrAttr.lengthXorMask = sizeof(rgba);
    update.colorPtrAttr.andMaskData = mask; update.colorPtrAttr.lengthAndMask = sizeof(mask);
    CHECK(c->update->pointer->PointerNew(c, &update));
    CHECK(cursor_kind == 2 && cursor_width == 2 && cursor_hot_x == 1 && cursor_hot_y == 1);
    // BGRA bottom-up input becomes top-down RGBA, retaining alpha.
    const BYTE expected[] = { 255,0,0,255, 255,255,255,0, 0,0,255,255, 0,255,0,255 };
    CHECK(memcmp(cursor_pixels, expected, sizeof(expected)) == 0);
    POINTER_SYSTEM_UPDATE system = { SYSPTR_NULL };
    CHECK(c->update->pointer->PointerSystem(c, &system) && cursor_kind == 1);
    system.type = SYSPTR_DEFAULT;
    CHECK(c->update->pointer->PointerSystem(c, &system) && cursor_kind == 0);
    POINTER_CACHED_UPDATE cached = { 3 };
    CHECK(c->update->pointer->PointerCached(c, &cached) && cursor_kind == 2);
    CHECK(memcmp(cursor_pixels, expected, sizeof(expected)) == 0);
    memset(rgba, 0, sizeof(rgba));
    CHECK(c->update->pointer->PointerNew(c, &update));
    CHECK(c->update->pointer->PointerCached(c, &cached));
    CHECK(cursor_pixels[3] == 0);
    // Monochrome AND/XOR path, including transparent pixels.
    BYTE mono[] = { 0x80,0, 0,0 };
    BYTE and_bits[] = { 0,0, 0x80,0 };
    update.xorBpp = 1; update.colorPtrAttr.xorMaskData = mono;
    update.colorPtrAttr.lengthXorMask = sizeof(mono); update.colorPtrAttr.andMaskData = and_bits;
    CHECK(c->update->pointer->PointerNew(c, &update));
    BYTE large_pixels[96 * 96 * 4] = { 0 };
    large_pixels[(96 * 95) * 4 + 2] = 255;
    large_pixels[(96 * 95) * 4 + 3] = 255;
    POINTER_LARGE_UPDATE large = { 0 };
    large.xorBpp = 32; large.cacheIndex = 31; large.width = 96; large.height = 96;
    large.hotSpotX = 95; large.hotSpotY = 95;
    large.xorMaskData = large_pixels; large.lengthXorMask = sizeof(large_pixels);
    CHECK(c->update->pointer->PointerLarge(c, &large));
    CHECK(cursor_width == 96 && cursor_hot_x == 95 && cursor_hot_y == 95 && cursor_pixels[0] == 255);
    update.colorPtrAttr.width = 97;
    CHECK(!c->update->pointer->PointerNew(c, &update));
    CHECK(sr_error(s) == ERROR_INVALID_DATA);
    sr_free(s);
    return 0;
}
static int focus_submissions, idle_reads;
static BOOL accept_focus(rdpInput* input, UINT16 flags) {
    (void)input;
    if (flags != 0) return FALSE;
    focus_submissions++;
    return TRUE;
}
static int idle_read(rdpTransport* transport, wStream* data) {
    (void)transport; (void)data;
    idle_reads++;
    return 0;
}
static int activation_poll(void) {
    SrCallbacks callbacks = { NULL, reject, snapshot };
    SrSession* s = sr_new("localhost", 3389, "test", "", "", 3840, 2160, callbacks);
    CHECK(s);
    rdpContext* c = s->instance->context;
    rdpTransportIo io = *freerdp_get_io_callbacks(c);
    io.ReadPdu = idle_read;
    CHECK(freerdp_set_io_callbacks(c, &io));
    c->input->FocusInEvent = accept_focus;
    c->rdp->state = CONNECTION_STATE_ACTIVE;
    freerdp_set_focus(s->instance);
    CHECK(sr_poll(s, 0) == 1);
    CHECK(focus_submissions == 2);
    CHECK(sr_graphics_status(s) & 64);
    CHECK(idle_reads == 1);
    CHECK(sr_poll(s, 0) == 1);
    CHECK(focus_submissions == 2 && idle_reads == 2);
    // Reactivation requests a new synchronization, not a flood on every poll.
    freerdp_set_focus(s->instance);
    CHECK(sr_poll(s, 0) == 1 && focus_submissions == 4);
    CHECK(freerdp_settings_set_bool(c->settings, FreeRDP_SuspendInput, TRUE));
    freerdp_set_focus(s->instance);
    CHECK(sr_poll(s, 0) == 1 && focus_submissions == 4);
    CHECK(freerdp_settings_set_bool(c->settings, FreeRDP_SuspendInput, FALSE));
    CHECK(sr_poll(s, 0) == 1 && focus_submissions == 6);
    c->rdp->state = CONNECTION_STATE_INITIAL;
    freerdp_set_focus(s->instance);
    CHECK(sr_poll(s, 0) == 1 && focus_submissions == 6);
    sr_free(s);
    return 0;
}
static BOOL accept_mouse(rdpInput* input, UINT16 flags, UINT16 x, UINT16 y) {
    (void)input; (void)flags; (void)x; (void)y;
    mouse_submissions++;
    return TRUE;
}
static HANDLE decode_entered, decode_release;
static UINT blocked_surface(RdpgfxClientContext* gfx, const RDPGFX_SURFACE_COMMAND* p) {
    (void)gfx; (void)p;
    SetEvent(decode_entered);
    WaitForSingleObject(decode_release, 5000);
    return ERROR_INVALID_DATA;
}
static DWORD WINAPI blocked_decode(void* arg) {
    RDPGFX_SURFACE_COMMAND command = { 0 };
    return observed_surface(arg, &command);
}
static int reject(void* user, const uint8_t* der, size_t n) { (void)user; (void)der; (void)n; return 0; }
static int snapshot(void* user, const uint8_t* pixels, uint32_t w, uint32_t h, uint32_t stride, uint32_t codec) {
    (void)user; (void)pixels; (void)w; (void)h; (void)stride; (void)codec;
    snapshots++; return 1;
}
static UINT fake_create(RdpgfxClientContext* c, const RDPGFX_CREATE_SURFACE_PDU* p) { (void)c; (void)p; return CHANNEL_RC_OK; }
static UINT fake_delete(RdpgfxClientContext* c, const RDPGFX_DELETE_SURFACE_PDU* p) { (void)c; (void)p; return CHANNEL_RC_OK; }
static UINT fake_cache(RdpgfxClientContext* c, const RDPGFX_SURFACE_TO_CACHE_PDU* p) { (void)c; (void)p; return CHANNEL_RC_OK; }
static UINT fake_evict(RdpgfxClientContext* c, const RDPGFX_EVICT_CACHE_ENTRY_PDU* p) { (void)c; (void)p; return CHANNEL_RC_OK; }
static UINT fake_surface(RdpgfxClientContext* c, const RDPGFX_SURFACE_COMMAND* p) { (void)c; (void)p; return CHANNEL_RC_OK; }
static UINT fake_compose(RdpgfxClientContext* gfx) {
    rdpContext* c = ((rdpGdi*)gfx->custom)->context;
    c->gdi->primary->hdc->hwnd->invalid->null = FALSE;
    if (!end_paint(c) || !end_paint(c) || snapshots != 0) return ERROR_INVALID_DATA;
    return CHANNEL_RC_OK;
}
static void* surface_data[2];
static UINT set_surface(RdpgfxClientContext* gfx, UINT16 id, void* data) {
    (void)gfx;
    if (id >= 2) return ERROR_INVALID_DATA;
    surface_data[id] = data;
    return CHANNEL_RC_OK;
}
static void* get_surface(RdpgfxClientContext* gfx, UINT16 id) {
    (void)gfx;
    return id < 2 ? surface_data[id] : NULL;
}
static UINT surface_ids(RdpgfxClientContext* gfx, UINT16** ids, UINT16* count) {
    (void)gfx;
    *ids = calloc(2, sizeof(UINT16));
    if (!*ids) return ERROR_NOT_ENOUGH_MEMORY;
    *count = 0;
    for (UINT16 i = 0; i < 2; i++) if (surface_data[i]) (*ids)[(*count)++] = i;
    return CHANNEL_RC_OK;
}
static int real_gdi_frames(SrSession* s) {
    RdpgfxClientContext gfx = { 0 };
    gfx.GetSurfaceData = get_surface; gfx.SetSurfaceData = set_surface;
    gfx.GetSurfaceIds = surface_ids;
    ChannelConnectedEventArgs connected = { 0 };
    connected.name = RDPGFX_DVC_CHANNEL_NAME; connected.pInterface = &gfx;
    channel_connected(s->instance->context, &connected);
    CHECK(gfx.custom && gfx.EndFrame && gfx.SolidFill);
    for (UINT16 id = 0; id < 2; id++) {
        RDPGFX_CREATE_SURFACE_PDU create = { 0 };
        create.surfaceId = id; create.width = 200; create.height = 200;
        create.pixelFormat = GFX_PIXEL_FORMAT_XRGB_8888;
        CHECK(gfx.CreateSurface(&gfx, &create) == CHANNEL_RC_OK);
        RDPGFX_MAP_SURFACE_TO_OUTPUT_PDU map = { 0 };
        map.surfaceId = id; map.outputOriginX = id * 200;
        CHECK(gfx.MapSurfaceToOutput(&gfx, &map) == CHANNEL_RC_OK);
    }
    for (UINT32 frame_id = 1; frame_id <= 3; frame_id++) {
        int before = snapshots;
        RDPGFX_START_FRAME_PDU start = { 0 }; start.frameId = frame_id;
        CHECK(gfx.StartFrame(&gfx, &start) == CHANNEL_RC_OK);
        for (UINT16 id = 0; id < 2; id++) {
            RECTANGLE_16 rect = { 0, 0, 200, 200 };
            RDPGFX_SOLID_FILL_PDU fill = { 0 };
            fill.surfaceId = id; fill.fillRectCount = 1; fill.fillRects = &rect;
            fill.fillPixel.R = (BYTE)(frame_id * 40 + id);
            CHECK(gfx.SolidFill(&gfx, &fill) == CHANNEL_RC_OK);
            CHECK(snapshots == before);
        }
        RDPGFX_END_FRAME_PDU end = { 0 }; end.frameId = frame_id;
        CHECK(gfx.EndFrame(&gfx, &end) == CHANNEL_RC_OK);
        CHECK(snapshots == before + 1);
        BYTE* pixels = s->instance->context->gdi->primary_buffer;
        CHECK(pixels[0] == frame_id * 40 && pixels[200 * 4] == frame_id * 40 + 1);
    }
    for (UINT16 id = 0; id < 2; id++) {
        RDPGFX_DELETE_SURFACE_PDU remove = { 0 }; remove.surfaceId = id;
        CHECK(gfx.DeleteSurface(&gfx, &remove) == CHANNEL_RC_OK);
    }
    gdi_graphics_pipeline_uninit(s->instance->context->gdi, &gfx);
    return 0;
}
static UINT32 wire_acks, wire_caps;
static BOOL accept_channel_write(freerdp* instance, UINT16 channel, const BYTE* data, size_t length) {
    (void)instance; (void)channel; (void)data; (void)length;
    return TRUE;
}
static BOOL reject_channel_write(freerdp* instance, UINT16 channel, const BYTE* data, size_t length) {
    (void)instance; (void)channel; (void)data; (void)length;
    return FALSE;
}
static int ack_observation(SrSession* s) {
    s->send_channel_data = accept_channel_write;
    for (BYTE size_code = 0; size_code < 3; size_code++) {
        wStream* p = Stream_New(NULL, 32); CHECK(p);
        Stream_Write_UINT8(p, 0x30 | size_code);
        Stream_Zero(p, (size_t)1 << size_code);
        Stream_Write_UINT16(p, RDPGFX_CMDID_FRAMEACKNOWLEDGE); Stream_Write_UINT16(p, 0);
        Stream_Write_UINT32(p, 20); Stream_Write_UINT32(p, 0);
        Stream_Write_UINT32(p, 100 + size_code); Stream_Write_UINT32(p, 13 + size_code);
        size_t length = Stream_GetPosition(p);
        SrDiagnostics before = { 0 }, after = { 0 }; sr_diagnostics(s, &before);
        // Ignored observations still forward unchanged. Rejected writes do not count.
        CHECK(observed_channel_write(s->instance, 1005, Stream_Buffer(p), length));
        CHECK(observed_channel_write(s->instance, 1004, Stream_Buffer(p), length - 1));
        s->send_channel_data = reject_channel_write;
        CHECK(!observed_channel_write(s->instance, 1004, Stream_Buffer(p), length));
        sr_diagnostics(s, &after); CHECK(after.gfx_acks_sent == before.gfx_acks_sent);
        s->send_channel_data = accept_channel_write;
        CHECK(observed_channel_write(s->instance, 1004, Stream_Buffer(p), length));
        sr_diagnostics(s, &after);
        CHECK(after.gfx_acks_sent == before.gfx_acks_sent + 1 && after.gfx_ack_frame == 100 + size_code);
        CHECK(after.gfx_ack_decoded == 13 + size_code);
        Stream_Free(p, TRUE);
    }
    return 0;
}
static int audio_formats, audio_training, audio_waves;
static UINT32 device_identity, device_name, device_caps, device_lists;
static BOOL capture_channel_write(freerdp* instance, UINT16 channel, const BYTE* data, size_t length) {
    (void)instance;
    if (channel == 1006) {
        if (length < 4 || data[0] != 0x72 || data[1] != 0x44) return FALSE;
        UINT16 command = data[2] | ((UINT16)data[3] << 8);
        switch (command) {
        case PAKID_CORE_CLIENTID_CONFIRM:
            if (length != 12) return FALSE;
            device_identity++; break;
        case PAKID_CORE_CLIENT_NAME:
            if (length < 16) return FALSE;
            device_name++; break;
        case PAKID_CORE_CLIENT_CAPABILITY:
            // General capability only, despite the host offering drive support.
            if (length != 52 || data[4] != 1 || data[5] || data[8] != 1 || data[9]) return FALSE;
            device_caps++; break;
        case PAKID_CORE_DEVICELIST_ANNOUNCE:
            if (length != 8 || data[4] || data[5] || data[6] || data[7]) return FALSE;
            device_lists++; break;
        default: return FALSE;
        }
        return TRUE;
    }
    if (channel == 1005) {
        if (length < 4) return FALSE;
        if (data[0] == SNDC_FORMATS) {
            // Exactly one PCM format, and no UDP audio port.
            if (length != 42 || data[16] || data[17] || data[18] != 1 || data[19] || data[24] != 1) return FALSE;
            audio_formats++;
        }
        if (data[0] == SNDC_TRAINING) audio_training++;
        if (data[0] == SNDC_WAVECONFIRM) audio_waves++;
        return TRUE;
    }
    if (channel != 1004 || length < 1) return FALSE;
    // DVC DATA on channel 1; client-to-server GFX PDUs are not ZGFX wrapped.
    if (length >= 10 && data[0] == 0x30 && data[1] == 1) {
        wStream* p = Stream_New((BYTE*)data, length);
        if (!p) return FALSE;
        UINT16 command; UINT32 frame_id, decoded;
        Stream_Seek(p, 2); Stream_Read_UINT16(p, command);
        if (command == RDPGFX_CMDID_CAPSADVERTISE) wire_caps++;
        if (command == RDPGFX_CMDID_FRAMEACKNOWLEDGE) {
            if (length != 22) { Stream_Free(p, FALSE); return FALSE; }
            Stream_Seek(p, 10); Stream_Read_UINT32(p, frame_id); Stream_Read_UINT32(p, decoded);
            if (frame_id != wire_acks + 1 || decoded != frame_id) {
                Stream_Free(p, FALSE); return FALSE;
            }
            wire_acks++;
        }
        Stream_Free(p, FALSE);
    }
    return TRUE;
}
static BOOL feed_channel(SrSession* s, const BYTE* data, size_t length) {
    return freerdp_channels_data(s->instance, 1004, data, length,
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, length);
}
static void gfx_header(wStream* p, UINT16 command, UINT32 payload_length) {
    Stream_Write_UINT16(p, command); Stream_Write_UINT16(p, 0);
    Stream_Write_UINT32(p, 8 + payload_length);
}
static int wire_device_control(SrSession* s) {
    device_identity = device_name = device_caps = device_lists = 0;
    const BYTE announce[] = { 0x72,0x44,0x6e,0x49, 1,0,12,0, 1,0,0,0 };
    CHECK(freerdp_channels_data(s->instance, 1006, announce, sizeof(announce),
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, sizeof(announce)));
    ULONGLONG deadline = GetTickCount64() + 2000;
    while ((!device_identity || !device_name) && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
    CHECK(device_identity == 1 && device_name == 1);
    wStream* p = Stream_New(NULL, 64); CHECK(p);
    Stream_Write_UINT16(p, RDPDR_CTYP_CORE); Stream_Write_UINT16(p, PAKID_CORE_SERVER_CAPABILITY);
    Stream_Write_UINT16(p, 2); Stream_Write_UINT16(p, 0);
    Stream_Write_UINT16(p, CAP_GENERAL_TYPE); Stream_Write_UINT16(p, 44);
    Stream_Write_UINT32(p, GENERAL_CAPABILITY_VERSION_02);
    Stream_Write_UINT32(p, 0); Stream_Write_UINT32(p, 0);
    Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 12);
    Stream_Write_UINT32(p, 0xFFFF); Stream_Write_UINT32(p, 0);
    Stream_Write_UINT32(p, RDPDR_USER_LOGGEDON_PDU);
    Stream_Write_UINT32(p, 0); Stream_Write_UINT32(p, 0); Stream_Write_UINT32(p, 0);
    Stream_Write_UINT16(p, CAP_DRIVE_TYPE); Stream_Write_UINT16(p, 8); Stream_Write_UINT32(p, 2);
    CHECK(freerdp_channels_data(s->instance, 1006, Stream_Buffer(p), Stream_GetPosition(p),
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, Stream_GetPosition(p)));
    Stream_Free(p, TRUE);
    const BYTE confirm[] = { 0x72,0x44,0x43,0x43, 1,0,12,0, 1,0,0,0 };
    CHECK(freerdp_channels_data(s->instance, 1006, confirm, sizeof(confirm),
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, sizeof(confirm)));
    deadline = GetTickCount64() + 2000;
    while (!device_caps && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
    // Upstream suppresses device-list announcements when no devices exist.
    CHECK(device_caps == 1 && device_lists == 0);
    return 0;
}
static int wire_audio(SrSession* s, UINT32 rate) {
    CHECK(device_identity && device_name && device_caps && device_lists == 0);
    wStream* p = Stream_New(NULL, 128); CHECK(p);
    Stream_Write_UINT8(p, SNDC_FORMATS); Stream_Write_UINT8(p, 0); Stream_Write_UINT16(p, 38);
    Stream_Write_UINT32(p, 3); Stream_Write_UINT32(p, 0xFFFFFFFF); Stream_Write_UINT32(p, 0);
    Stream_Write_UINT16(p, 0); Stream_Write_UINT16(p, 1); Stream_Write_UINT8(p, 0);
    Stream_Write_UINT16(p, 8); Stream_Write_UINT8(p, 0);
    Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 2); Stream_Write_UINT32(p, rate);
    Stream_Write_UINT32(p, rate * 4); Stream_Write_UINT16(p, 4); Stream_Write_UINT16(p, 16); Stream_Write_UINT16(p, 0);
    audio_formats = audio_training = audio_waves = 0;
    CHECK(freerdp_channels_data(s->instance, 1005, Stream_Buffer(p), Stream_GetPosition(p),
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, Stream_GetPosition(p)));
    const BYTE training[] = { SNDC_TRAINING, 0, 4, 0, 1, 0, 8, 0 };
    CHECK(freerdp_channels_data(s->instance, 1005, training, 4, CHANNEL_FLAG_FIRST, sizeof(training)));
    CHECK(freerdp_channels_data(s->instance, 1005, training + 4, 4, CHANNEL_FLAG_LAST, sizeof(training)));
    ULONGLONG deadline = GetTickCount64() + 2000;
    while ((audio_formats != 1 || audio_training != 1) && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
    CHECK(audio_formats == 1 && audio_training == 1);
    // A muted, silent PCM packet exercises Open/Play and the real wave ACK.
    const BYTE wave[] = { SNDC_WAVE2, 0, 16, 0, 1,0, 0,0, 1,0,0,0, 0,0,0,0, 0,0,0,0 };
    CHECK(freerdp_channels_data(s->instance, 1005, wave, sizeof(wave),
        CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, sizeof(wave)));
    deadline = GetTickCount64() + 2000;
    while (audio_waves < 2 && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
    CHECK(audio_waves == 2 && sr_get_audio_status(s) != 0);
    SrDiagnostics d = { 0 }; sr_diagnostics(s, &d);
    CHECK(d.audio.formats == 1 && d.audio.compatible == 1 && d.audio.sample_rate == rate && d.audio.bits == 16);
    Stream_Free(p, TRUE);
    return 0;
}
static wStream* gfx_packet(void) {
    wStream* p = Stream_New(NULL, 256);
    if (!p) return NULL;
    Stream_Write_UINT8(p, 0x30); Stream_Write_UINT8(p, 1);
    // One literal ZGFX segment, followed by one or more GFX PDUs.
    Stream_Write_UINT8(p, 0xE0); Stream_Write_UINT8(p, 0x04);
    return p;
}
static int wire_graphics_frames(BOOL synchronous) {
    SrCallbacks callbacks = { NULL, reject, snapshot };
    SrSession* s = sr_new("localhost", 3389, "test", "", "", 3840, 2160, callbacks);
    CHECK(s);
    rdpContext* c = s->instance->context;
    CHECK(freerdp_settings_set_bool(c->settings, FreeRDP_SynchronousDynamicChannels, synchronous));
    CHECK(pre_connect(s->instance) && utils_reload_channels(c));
    c->cache = cache_new(c);
    CHECK(c->cache && post_connect(s->instance));
    CHECK(c->rdp->mcs->channelMaxCount >= 3 && c->rdp->mcs->channels);
    c->rdp->mcs->channelCount = 3;
    strcpy_s(c->rdp->mcs->channels[0].Name, sizeof(c->rdp->mcs->channels[0].Name), "drdynvc");
    c->rdp->mcs->channels[0].ChannelId = 1004;
    c->rdp->mcs->channels[0].joined = TRUE;
    strcpy_s(c->rdp->mcs->channels[1].Name, sizeof(c->rdp->mcs->channels[1].Name), "rdpsnd");
    c->rdp->mcs->channels[1].ChannelId = 1005;
    c->rdp->mcs->channels[1].joined = TRUE;
    strcpy_s(c->rdp->mcs->channels[2].Name, sizeof(c->rdp->mcs->channels[2].Name), "rdpdr");
    c->rdp->mcs->channels[2].ChannelId = 1006;
    c->rdp->mcs->channels[2].joined = TRUE;
    rdpTransportIo io = *freerdp_get_io_callbacks(c); io.ReadPdu = idle_read;
    CHECK(freerdp_set_io_callbacks(c, &io));
    c->rdp->state = CONNECTION_STATE_ACTIVE;
    c->input->FocusInEvent = accept_focus;
    s->send_channel_data = capture_channel_write;
    wire_acks = 0; wire_caps = 0;
    CHECK(freerdp_channels_post_connect(c->channels, s->instance) == CHANNEL_RC_OK);
    CHECK(wire_device_control(s) == 0);
    CHECK(wire_audio(s, synchronous ? 48000 : 44100) == 0);
    const BYTE caps[] = { 0x50, 0, 1, 0 };
    CHECK(feed_channel(s, caps, sizeof(caps)));
    const BYTE create[] = "\x10\x01" RDPGFX_DVC_CHANNEL_NAME;
    CHECK(feed_channel(s, create, sizeof(create)));
    ULONGLONG deadline = GetTickCount64() + 2000;
    while (wire_caps == 0 && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
    CHECK(wire_caps == 1 && (sr_graphics_status(s) & 7) == 7);
    wStream* p = gfx_packet(); CHECK(p);
    gfx_header(p, RDPGFX_CMDID_CAPSCONFIRM, 12);
    Stream_Write_UINT32(p, RDPGFX_CAPVERSION_107); Stream_Write_UINT32(p, 4);
    Stream_Write_UINT32(p, RDPGFX_CAPS_FLAG_SMALL_CACHE | RDPGFX_CAPS_FLAG_SCALEDMAP_DISABLE);
    gfx_header(p, RDPGFX_CMDID_CREATESURFACE, 7);
    Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 200); Stream_Write_UINT16(p, 200);
    Stream_Write_UINT8(p, GFX_PIXEL_FORMAT_XRGB_8888);
    gfx_header(p, RDPGFX_CMDID_MAPSURFACETOOUTPUT, 12);
    Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 0);
    Stream_Write_UINT32(p, 0); Stream_Write_UINT32(p, 0);
    CHECK(feed_channel(s, Stream_Buffer(p), Stream_GetPosition(p)));
    Stream_Free(p, TRUE);
    for (UINT32 frame_id = 1; frame_id <= 12; frame_id++) {
        p = gfx_packet(); CHECK(p);
        gfx_header(p, RDPGFX_CMDID_STARTFRAME, 8);
        Stream_Write_UINT32(p, frame_id * 16); Stream_Write_UINT32(p, frame_id);
        gfx_header(p, RDPGFX_CMDID_SOLIDFILL, 16);
        Stream_Write_UINT16(p, 1); Stream_Write_UINT32(p, frame_id * 10 << 16);
        Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 0); Stream_Write_UINT16(p, 0);
        Stream_Write_UINT16(p, 200); Stream_Write_UINT16(p, 200);
        if (frame_id >= 8) {
            // SMALL_CACHE permits 4096 slots, not 256. Exercise replacement too.
            UINT16 slot = frame_id < 10 ? 300 : 4095;
            gfx_header(p, RDPGFX_CMDID_SURFACETOCACHE, 20);
            Stream_Write_UINT16(p, 1); Stream_Write_UINT64(p, frame_id);
            Stream_Write_UINT16(p, slot);
            Stream_Write_UINT16(p, 0); Stream_Write_UINT16(p, 0);
            Stream_Write_UINT16(p, 64); Stream_Write_UINT16(p, 64);
            gfx_header(p, RDPGFX_CMDID_CACHETOSURFACE, 10);
            Stream_Write_UINT16(p, slot); Stream_Write_UINT16(p, 1);
            Stream_Write_UINT16(p, 1); Stream_Write_UINT16(p, 100); Stream_Write_UINT16(p, 100);
            if (frame_id == 12) {
                gfx_header(p, RDPGFX_CMDID_EVICTCACHEENTRY, 2); Stream_Write_UINT16(p, 300);
                gfx_header(p, RDPGFX_CMDID_EVICTCACHEENTRY, 2); Stream_Write_UINT16(p, 4095);
            }
        }
        gfx_header(p, RDPGFX_CMDID_ENDFRAME, 4); Stream_Write_UINT32(p, frame_id);
        CHECK(feed_channel(s, Stream_Buffer(p), Stream_GetPosition(p)));
        Stream_Free(p, TRUE);
        deadline = GetTickCount64() + 2000;
        while (wire_acks < frame_id && GetTickCount64() < deadline) CHECK(sr_poll(s, 1) == 1);
        CHECK(wire_acks == frame_id);
        SrDiagnostics d = { 0 }; sr_diagnostics(s, &d);
        CHECK(d.frames_completed == frame_id && d.snapshots == frame_id && d.last_error == 0);
        CHECK(d.gfx_acks_sent == frame_id && d.gfx_ack_frame == frame_id && d.gfx_ack_decoded == frame_id);
        CHECK(d.gfx_caps_version == RDPGFX_CAPVERSION_107);
        CHECK(s->instance->context->gdi->primary_buffer[(100 * 3840 + 100) * 4] == frame_id * 10);
        CHECK(s->cache_bytes == (frame_id < 8 || frame_id == 12 ? 0 : frame_id < 10 ? 16384 : 32768));
    }
    CHECK(ack_observation(s) == 0);
    CHECK(device_lists == 0);
    p = gfx_packet(); CHECK(p);
    gfx_header(p, RDPGFX_CMDID_SURFACETOCACHE, 20);
    Stream_Write_UINT16(p, 1); Stream_Write_UINT64(p, 13);
    Stream_Write_UINT16(p, SR_GFX_CACHE_SLOTS);
    Stream_Write_UINT16(p, 0); Stream_Write_UINT16(p, 0);
    Stream_Write_UINT16(p, 64); Stream_Write_UINT16(p, 64);
    CHECK(feed_channel(s, Stream_Buffer(p), Stream_GetPosition(p)));
    Stream_Free(p, TRUE);
    deadline = GetTickCount64() + 2000;
    int poll = 1;
    while (poll == 1 && GetTickCount64() < deadline) poll = sr_poll(s, 1);
    CHECK(poll == -1 && sr_error(s) == ERROR_INVALID_DATA);
    CHECK(sr_input(s, 2, PTR_FLAGS_MOVE, 0, 10, 10) == 0);
    CHECK(s->cache_bytes == 0);
    const BYTE bad_audio[] = { SNDC_TRAINING, 0, 4, 0 };
    clearChannelError(c);
    freerdp_channels_data(s->instance, 1005, bad_audio, sizeof(bad_audio), CHANNEL_FLAG_FIRST, 128 * 1024 + 1);
    CHECK(getChannelError(c) == ERROR_INVALID_DATA);
    clearChannelError(c);
    freerdp_channels_data(s->instance, 1005, bad_audio, sizeof(bad_audio), CHANNEL_FLAG_LAST, sizeof(bad_audio));
    CHECK(getChannelError(c) == ERROR_INVALID_DATA);
    clearChannelError(c);
    freerdp_channels_data(s->instance, 1006, bad_audio, sizeof(bad_audio), CHANNEL_FLAG_FIRST, 64 * 1024 + 1);
    CHECK(getChannelError(c) == ERROR_INVALID_DATA);
    clearChannelError(c);
    freerdp_channels_data(s->instance, 1006, bad_audio, sizeof(bad_audio), CHANNEL_FLAG_LAST, sizeof(bad_audio));
    CHECK(getChannelError(c) == ERROR_INVALID_DATA);
    sr_free(s);
    snapshots = 0;
    return 0;
}
static int smartcard_policy(void) {
    SrCallbacks callbacks = { NULL, reject, snapshot };
    SrSession* s = sr_new("desktop.lab.example", 3389, "", "", "", 3840, 2160, callbacks);
    CHECK(s && sr_enable_smartcard(s, 0));
    CHECK(!sr_enable_smartcard(s, 0));
    rdpContext* c = s->instance->context;
    CHECK(!sr_smartcard_ui_allowed(c));
    char* user = NULL; char* pin = NULL; char* domain = NULL;
    CHECK(!s->instance->AuthenticateEx(s->instance, &user, &pin, &domain, AUTH_NLA));
    CHECK(!user && !pin && !domain);
    CHECK(freerdp_settings_get_bool(c->settings, FreeRDP_SmartcardLogon));
    CHECK(freerdp_settings_get_bool(c->settings, FreeRDP_RedirectSmartCards));
    CHECK(!freerdp_settings_get_bool(c->settings, FreeRDP_SmartcardEmulation));
    CHECK(!freerdp_settings_get_string(c->settings, FreeRDP_Password));
    CHECK(strcmp(freerdp_settings_get_string(c->settings, FreeRDP_AuthenticationPackageList), "Kerberos") == 0);
    CHECK(freerdp_settings_get_bool(c->settings, FreeRDP_NlaSecurity));
    CHECK(!freerdp_settings_get_bool(c->settings, FreeRDP_TlsSecurity));
    CHECK(!freerdp_settings_get_bool(c->settings, FreeRDP_RdpSecurity));
    CHECK(pre_connect(s->instance) && utils_reload_channels(c));
    CHECK(freerdp_settings_get_uint32(c->settings, FreeRDP_DeviceCount) == 1);
    CHECK(freerdp_device_collection_find_type(c->settings, RDPDR_DTYP_SMARTCARD));
    CHECK(utils_reload_channels(c));
    CHECK(freerdp_settings_get_uint32(c->settings, FreeRDP_DeviceCount) == 1);
    CHECK(freerdp_settings_get_uint32(c->settings, FreeRDP_ChannelCount) == 3);
    InterlockedExchange(&s->host_verified, 1);
    CHECK(sr_smartcard_ui_allowed(c));
    sr_abort(s); CHECK(!sr_smartcard_ui_allowed(c));
    sr_free(s);
    s = sr_new("desktop.lab.example", 3389, "test", "", "password", 3840, 2160, callbacks);
    CHECK(s && !sr_enable_smartcard(s, 0));
    sr_free(s);
    return 0;
}
int main(void) {
    CHECK(smartcard_policy() == 0);
    CHECK(pointer_shapes() == 0);
    CHECK(activation_poll() == 0);
    CHECK(wire_graphics_frames(FALSE) == 0);
    CHECK(wire_graphics_frames(TRUE) == 0);
    ZGFX_CONTEXT* codec = zgfx_context_new(FALSE);
    CHECK(codec);
    BYTE* decoded = NULL; UINT32 decoded_size = 0;
    const BYTE oversized[] = { 0xE1, 0, 0, 1, 0, 0, 4 };
    CHECK(zgfx_decompress(codec, oversized, sizeof(oversized), &decoded, &decoded_size, 0) < 0);
    CHECK(!decoded);
    const BYTE literal_packet[] = { 0xE0, 0x04, 42 };
    CHECK(zgfx_decompress(codec, literal_packet, sizeof(literal_packet), &decoded, &decoded_size, 0) > 0);
    CHECK(decoded_size == 1 && decoded[0] == 42);
    free(decoded); zgfx_context_free(codec);
    SrCallbacks callbacks = { NULL, reject, snapshot };
    CHECK(!sr_new("localhost", 3389, "", "", "", 4097, 2400, callbacks));
    SrSession* s = sr_new("localhost", 3389, "test", "", "", 3840, 2160, callbacks);
    CHECK(s);
    rdpSettings* settings = s->instance->context->settings;
    rdpInput* input = s->instance->context->input;
    input->MouseEvent = accept_mouse;
    CHECK(sr_input(s, 2, PTR_FLAGS_MOVE, 0, 10, 10) == 0 && mouse_submissions == 0);
    CONNECTION_STATE saved_state = s->instance->context->rdp->state;
    s->instance->context->rdp->state = CONNECTION_STATE_ACTIVE;
    CHECK(sr_input(s, 2, PTR_FLAGS_MOVE, 0, 10, 10) == 1 && mouse_submissions == 1);
    CHECK(freerdp_settings_set_bool(settings, FreeRDP_SuspendInput, TRUE));
    CHECK(sr_input(s, 2, PTR_FLAGS_MOVE, 0, 10, 10) == 0 && mouse_submissions == 1);
    CHECK(freerdp_settings_set_bool(settings, FreeRDP_SuspendInput, FALSE));
    s->instance->context->rdp->state = saved_state;
    SrDiagnostics diagnostics = { 0 };
    sr_diagnostics(s, &diagnostics);
    CHECK(diagnostics.input_sent == 1 && diagnostics.input_failed == 2);
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_NlaSecurity));
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_ExternalCertificateManagement));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_TlsSecurity));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_RdpSecurity));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_IgnoreCertificate));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_RedirectClipboard));
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_DeviceRedirection));
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_DeviceCount) == 0);
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_AudioPlayback));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_NetworkAutoDetect));
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_ConnectionType) == CONNECTION_TYPE_LAN);
    CHECK(strcmp(freerdp_settings_get_string(settings, FreeRDP_AuthenticationPackageList), "none,ntlm") == 0);
    CHECK(pre_connect(s->instance));
    // freerdp_connect replaces the channel manager after PreConnect. Exercise
    // that exact path, not merely the adapter's initial add-in registration.
    CHECK(utils_reload_channels(s->instance->context));
    CHECK(freerdp_dynamic_channel_collection_find(settings, "rdpgfx"));
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_SupportDynamicChannels));
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_ChannelCount) == 3);
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_AudioPlayback));
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_AudioCapture));
    // The static interface is only available after the channel is opened.
    CHECK(sr_graphics_status(s) == 1);
    CHECK(utils_reload_channels(s->instance->context));
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_ChannelCount) == 3);
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_DynamicChannelCount) == 1);
    CHECK(freerdp_settings_get_bool(settings, FreeRDP_DeviceRedirection));
    CHECK(freerdp_settings_get_uint32(settings, FreeRDP_DeviceCount) == 0);
    CHECK(!freerdp_settings_get_bool(settings, FreeRDP_RedirectClipboard));
    const FreeRDP_Settings_Keys_Bool forbidden[] = { FreeRDP_RedirectDrives,
        FreeRDP_RedirectHomeDrive, FreeRDP_RedirectPrinters, FreeRDP_RedirectSmartCards,
        FreeRDP_RedirectSerialPorts, FreeRDP_RedirectParallelPorts };
    for (size_t i = 0; i < sizeof(forbidden) / sizeof(forbidden[0]); i++) {
        CHECK(freerdp_settings_set_bool(settings, forbidden[i], TRUE));
        CHECK(!load_channels(s->instance));
        CHECK(freerdp_settings_set_bool(settings, forbidden[i], FALSE));
    }
    ChannelConnectedEventArgs connected = { 0 }; connected.name = "drdynvc";
    channel_connected(s->instance->context, &connected);
    CHECK(sr_graphics_status(s) == 3 && sr_last_codec(s) == 0);
    CHECK(!verify_certificate(s->instance, (const BYTE*)"bad", 3, "localhost", 3389, 0));
    CHECK(!verify_certificate(s->instance, NULL, 100000, "localhost", 3389, 0));
    CHECK(!verify_certificate(s->instance, NULL, 0, "localhost", 3389, VERIFY_CERT_FLAG_REDIRECT));
    s->instance->context->cache = cache_new(s->instance->context);
    CHECK(s->instance->context->cache);
    CHECK(post_connect(s->instance));
    RdpgfxClientContext gfx = { 0 };
    gfx.custom = s->instance->context->gdi;
    s->surface_command = fake_surface;
    RDPGFX_SURFACE_COMMAND command = { 0 };
    CHECK(observed_surface(&gfx, &command) == CHANNEL_RC_OK);
    CHECK(sr_last_codec(s) == 0 && (sr_graphics_status(s) & 16) && !(sr_graphics_status(s) & 32));
    command.codecId = RDPGFX_CODECID_AVC420;
    CHECK(observed_surface(&gfx, &command) == CHANNEL_RC_OK);
    CHECK(sr_last_codec(s) == 11 && (sr_graphics_status(s) & 32));
    command.codecId = RDPGFX_CODECID_UNCOMPRESSED;
    CHECK(observed_surface(&gfx, &command) == CHANNEL_RC_OK);
    CHECK(sr_last_codec(s) == 0 && (sr_graphics_status(s) & 32));
    RDPGFX_CAPS_CONFIRM_PDU caps = { 0 };
    RDPGFX_CAPSET capset = { 0 }; caps.capsSet = &capset;
    CHECK(observed_caps(&gfx, &caps) == CHANNEL_RC_OK && (sr_graphics_status(s) & 8));
    s->create_surface = fake_create; s->delete_surface = fake_delete;
    RDPGFX_CREATE_SURFACE_PDU create = { 0 };
    create.width = 3840; create.height = 2160; create.surfaceId = 1;
    CHECK(bounded_create(&gfx, &create) == CHANNEL_RC_OK);
    CHECK(bounded_create(&gfx, &create) != CHANNEL_RC_OK);
    create.surfaceId = 2; create.width = 5000;
    CHECK(bounded_create(&gfx, &create) != CHANNEL_RC_OK);
    RDPGFX_DELETE_SURFACE_PDU remove = { 0 }; remove.surfaceId = 1;
    CHECK(bounded_delete(&gfx, &remove) == CHANNEL_RC_OK && s->surface_bytes == 0);
    s->surface_to_cache = fake_cache; s->evict_cache = fake_evict;
    RDPGFX_SURFACE_TO_CACHE_PDU cache = { 0 };
    cache.rectSrc.right = 4096; cache.rectSrc.bottom = 2400;
    CHECK(bounded_cache(&gfx, &cache) == CHANNEL_RC_OK);
    cache.cacheSlot = 1;
    CHECK(bounded_cache(&gfx, &cache) != CHANNEL_RC_OK);
    cache.cacheSlot = SR_GFX_CACHE_SLOTS;
    CHECK(bounded_cache(&gfx, &cache) != CHANNEL_RC_OK);
    RDPGFX_EVICT_CACHE_ENTRY_PDU evict = { 0 };
    CHECK(bounded_evict(&gfx, &evict) == CHANNEL_RC_OK && s->cache_bytes == 0);
    InterlockedExchange(&s->last_error, 0); // Independent success-path composition fixture.
    s->update_surfaces = fake_compose;
    CHECK(composed_surfaces(&gfx) == CHANNEL_RC_OK && snapshots == 1);
    CHECK(real_gdi_frames(s) == 0);
    sr_diagnostics(s, &diagnostics);
    CHECK(diagnostics.frames_completed == 3 && diagnostics.snapshots == 4);
    CHECK(diagnostics.gfx_stage == 0 && diagnostics.last_error == 0);
    decode_entered = CreateEvent(NULL, TRUE, FALSE, NULL);
    decode_release = CreateEvent(NULL, TRUE, FALSE, NULL);
    CHECK(decode_entered && decode_release);
    s->surface_command = blocked_surface;
    HANDLE thread = CreateThread(NULL, 0, blocked_decode, &gfx, 0, NULL);
    CHECK(thread && WaitForSingleObject(decode_entered, 2000) == WAIT_OBJECT_0);
    sr_diagnostics(s, &diagnostics);
    CHECK(diagnostics.gfx_stage == 1 && diagnostics.surface_commands == 4);
    SetEvent(decode_release);
    CHECK(WaitForSingleObject(thread, 2000) == WAIT_OBJECT_0);
    CloseHandle(thread); CloseHandle(decode_entered); CloseHandle(decode_release);
    sr_diagnostics(s, &diagnostics);
    CHECK(diagnostics.gfx_stage == 0 && diagnostics.last_error == ERROR_INVALID_DATA);
    sr_free(s);
    puts("native policy, bounds, malformed certificate, and composition tests passed");
    return 0;
}
