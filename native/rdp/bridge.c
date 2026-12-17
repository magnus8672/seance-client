#include "bridge.h"
#include "audio.h"
#include "smartcard.h"
#include <freerdp/channels/rdpdr.h>
#include <stdlib.h>
#include <string.h>
#include <freerdp/freerdp.h>
#include <freerdp/settings.h>
#include <freerdp/addin.h>
#include <freerdp/client/channels.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/client/rdpgfx.h>
#include <freerdp/channels/channels.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/gdi/gfx.h>
#include <freerdp/graphics.h>
#include <freerdp/codec/color.h>
#include <freerdp/input.h>
#include <winpr/synch.h>
#include <winpr/wlog.h>
#include <openssl/pem.h>

#define SR_GFX_CACHE_SLOTS 4096
#define SR_CURSOR_SIZE 96

typedef struct {
    rdpPointer pointer;
    BYTE* pixels;
} SrPointer;

typedef struct {
    rdpContext context;
    SrSession* owner;
} SrContext;
struct SrSession {
    freerdp* instance;
    SrAudio* audio;
    ADDIN_ARGV audio_args;
    BOOL smartcard, connecting;
    HWND owner_window;
    volatile LONG host_verified, aborted;
    SrCallbacks callbacks;
    volatile LONG codec, graphics_status;
    volatile LONG polls, input_sent, input_failed, surface_commands, frames_completed, snapshots;
    volatile LONG gfx_stage, last_error;
    volatile LONG gfx_acks_sent, gfx_ack_frame, gfx_ack_decoded, gfx_caps_version;
    pSendChannelData send_channel_data;
    double decode_ms;
    pcRdpgfxCreateSurface create_surface;
    pcRdpgfxDeleteSurface delete_surface;
    pcRdpgfxResetGraphics reset_graphics;
    pcRdpgfxSurfaceCommand surface_command;
    pcRdpgfxCapsConfirm caps_confirm;
    pcRdpgfxEndFrame end_frame;
    pcRdpgfxUpdateSurfaces update_surfaces;
    pcRdpgfxSurfaceToCache surface_to_cache;
    pcRdpgfxEvictCacheEntry evict_cache;
    BOOL composing, dirty;
    uint64_t cache[SR_GFX_CACHE_SLOTS], cache_bytes;
    struct { uint16_t id; uint64_t bytes; } surfaces[8];
    uint64_t surface_bytes;
};

SrAudio* sr_audio_for_context(rdpContext* c) { return c ? ((SrContext*)c)->owner->audio : NULL; }
BOOL sr_smartcard_ui_allowed(rdpContext* c) {
    SrSession* s = c ? ((SrContext*)c)->owner : NULL;
    return s && s->smartcard && InterlockedCompareExchange(&s->host_verified, 0, 0) &&
        !InterlockedCompareExchange(&s->aborted, 0, 0);
}
HWND sr_smartcard_window(rdpContext* c) { return ((SrContext*)c)->owner->owner_window; }
static PVIRTUALCHANNELENTRY audio_addin(LPCSTR name, LPCSTR subsystem, LPCSTR type, DWORD flags) {
    if (name && subsystem && strcmp(name, "rdpsnd") == 0 && strcmp(subsystem, "seance") == 0)
        return WINPR_FUNC_PTR_CAST(sr_audio_device_entry, PVIRTUALCHANNELENTRY);
    return freerdp_channels_load_static_addin_entry(name, subsystem, type, flags);
}

static int dimensions_ok(uint32_t w, uint32_t h) {
    return w >= 200 && h >= 200 && w <= 4096 && h <= 2400;
}
static SrSession* from_gfx(RdpgfxClientContext* gfx) {
    rdpGdi* gdi = (rdpGdi*)gfx->custom;
    return ((SrContext*)gdi->context)->owner;
}
static UINT gfx_result(SrSession* s, UINT result) {
    if (result != CHANNEL_RC_OK)
        InterlockedCompareExchange(&s->last_error, (LONG)result, 0);
    return result;
}
static BOOL pointer_new(rdpContext* c, rdpPointer* p) {
    SrPointer* pointer = (SrPointer*)p;
    SrSession* s = ((SrContext*)c)->owner;
    if (!p->width || !p->height || p->width > SR_CURSOR_SIZE || p->height > SR_CURSOR_SIZE ||
        p->xPos >= p->width || p->yPos >= p->height || !p->xorMaskData ||
        p->lengthXorMask > SR_CURSOR_SIZE * SR_CURSOR_SIZE * 4 ||
        p->lengthAndMask > SR_CURSOR_SIZE * ((SR_CURSOR_SIZE + 15) / 16) * 2 ||
        (p->lengthAndMask && !p->andMaskData)) {
        gfx_result(s, ERROR_INVALID_DATA); return FALSE;
    }
    pointer->pixels = calloc((size_t)p->width * p->height, 4);
    if (!pointer->pixels) { gfx_result(s, ERROR_NOT_ENOUGH_MEMORY); return FALSE; }
    if (!freerdp_image_copy_from_pointer_data(pointer->pixels, PIXEL_FORMAT_RGBA32, 0, 0, 0,
        p->width, p->height, p->xorMaskData, p->lengthXorMask, p->andMaskData,
        p->lengthAndMask, p->xorBpp, &c->gdi->palette)) {
        free(pointer->pixels); pointer->pixels = NULL;
        gfx_result(s, ERROR_INVALID_DATA); return FALSE;
    }
    return TRUE;
}
static void pointer_free(rdpContext* c, rdpPointer* p) {
    (void)c;
    free(((SrPointer*)p)->pixels); ((SrPointer*)p)->pixels = NULL;
}
static BOOL publish_pointer(rdpContext* c, uint32_t kind, const BYTE* pixels,
                            uint32_t width, uint32_t height, uint32_t x, uint32_t y) {
    SrSession* s = ((SrContext*)c)->owner;
    if (!s->callbacks.cursor) return TRUE;
    BOOL ok = s->callbacks.cursor(s->callbacks.user, kind, pixels, width, height, x, y) == 1;
    if (!ok) gfx_result(s, ERROR_INVALID_DATA);
    return ok;
}
static BOOL pointer_set(rdpContext* c, rdpPointer* p) {
    return publish_pointer(c, 2, ((SrPointer*)p)->pixels, p->width, p->height, p->xPos, p->yPos);
}
static BOOL pointer_hidden(rdpContext* c) { return publish_pointer(c, 1, NULL, 0, 0, 0, 0); }
static BOOL pointer_default(rdpContext* c) { return publish_pointer(c, 0, NULL, 0, 0, 0, 0); }
static UINT bounded_create(RdpgfxClientContext* gfx, const RDPGFX_CREATE_SURFACE_PDU* p) {
    SrSession* s = from_gfx(gfx);
    uint64_t bytes = (uint64_t)((p->width + 15) & ~15u) * ((p->height + 15) & ~15u) * 4;
    if (!p->width || !p->height || p->width > 4096 || p->height > 2400 || s->surface_bytes + bytes > 128u * 1024 * 1024)
        return gfx_result(s, ERROR_INVALID_DATA);
    int slot = -1;
    for (int i = 0; i < 8; i++) {
        if (s->surfaces[i].bytes && s->surfaces[i].id == p->surfaceId) return gfx_result(s, ERROR_INVALID_DATA);
        if (!s->surfaces[i].bytes) slot = i;
    }
    if (slot < 0) return gfx_result(s, ERROR_INVALID_DATA);
    UINT rc = s->create_surface(gfx, p);
    if (rc == CHANNEL_RC_OK) {
        s->surfaces[slot].id = p->surfaceId; s->surfaces[slot].bytes = bytes; s->surface_bytes += bytes;
    }
    return gfx_result(s, rc);
}
static UINT bounded_delete(RdpgfxClientContext* gfx, const RDPGFX_DELETE_SURFACE_PDU* p) {
    SrSession* s = from_gfx(gfx);
    UINT rc = s->delete_surface(gfx, p);
    if (rc == CHANNEL_RC_OK) for (int i = 0; i < 8; i++) {
        if (s->surfaces[i].bytes && s->surfaces[i].id == p->surfaceId) {
            s->surface_bytes -= s->surfaces[i].bytes; s->surfaces[i].bytes = 0;
        }
    }
    return gfx_result(s, rc);
}
static UINT bounded_reset(RdpgfxClientContext* gfx, const RDPGFX_RESET_GRAPHICS_PDU* p) {
    SrSession* s = from_gfx(gfx);
    if (!dimensions_ok(p->width, p->height)) return gfx_result(s, ERROR_INVALID_DATA);
    return gfx_result(s, s->reset_graphics(gfx, p));
}
static UINT observed_surface(RdpgfxClientContext* gfx, const RDPGFX_SURFACE_COMMAND* p) {
    SrSession* s = from_gfx(gfx);
    InterlockedIncrement(&s->surface_commands);
    LONG stage = InterlockedExchange(&s->gfx_stage, 1);
    InterlockedExchange(&s->codec, p->codecId);
    InterlockedOr(&s->graphics_status, 16);
    if (p->codecId == RDPGFX_CODECID_AVC420 || p->codecId == RDPGFX_CODECID_AVC444 || p->codecId == RDPGFX_CODECID_AVC444v2)
        InterlockedOr(&s->graphics_status, 32);
    UINT rc = s->surface_command(gfx, p);
    if (rc != CHANNEL_RC_OK) InterlockedExchange(&s->last_error, (LONG)rc);
    InterlockedExchange(&s->gfx_stage, stage);
    return rc;
}
static BOOL emit_frame(rdpContext* c) {
    rdpGdi* g = c->gdi;
    SrSession* s = ((SrContext*)c)->owner;
    if (!dimensions_ok(g->width, g->height) || g->stride < g->width * 4) return FALSE;
    LONG stage = InterlockedExchange(&s->gfx_stage, 3);
    BOOL ok = s->callbacks.frame(s->callbacks.user, g->primary_buffer, g->width, g->height, g->stride, sr_last_codec(s)) == 1;
    if (ok) InterlockedIncrement(&s->snapshots);
    else InterlockedExchange(&s->last_error, ERROR_INVALID_DATA);
    InterlockedExchange(&s->gfx_stage, stage);
    return ok;
}
static UINT observed_end_frame(RdpgfxClientContext* gfx, const RDPGFX_END_FRAME_PDU* p) {
    SrSession* s = from_gfx(gfx);
    LONG stage = InterlockedExchange(&s->gfx_stage, 4);
    UINT rc = s->end_frame(gfx, p);
    if (rc == CHANNEL_RC_OK) InterlockedIncrement(&s->frames_completed);
    else InterlockedExchange(&s->last_error, (LONG)rc);
    InterlockedExchange(&s->gfx_stage, stage);
    return rc;
}
static UINT observed_caps(RdpgfxClientContext* gfx, const RDPGFX_CAPS_CONFIRM_PDU* p) {
    SrSession* s = from_gfx(gfx);
    UINT rc = s->caps_confirm ? s->caps_confirm(gfx, p) : CHANNEL_RC_OK;
    if (rc == CHANNEL_RC_OK) {
        InterlockedExchange(&s->gfx_caps_version, (LONG)p->capsSet->version);
        InterlockedOr(&s->graphics_status, 8);
    }
    return rc;
}
static BOOL observed_channel_write(freerdp* instance, UINT16 channel, const BYTE* data, size_t length) {
    SrSession* s = ((SrContext*)instance->context)->owner;
    BOOL ok = s->send_channel_data(instance, channel, data, length);
    // Observe only complete outgoing GFX ACKs, after successful transport
    // submission. The only enabled dynamic plugin is rdpgfx. Never log payloads.
    if (!ok || !data || length < 22 ||
        channel != freerdp_channels_get_id_by_name(instance, "drdynvc") ||
        (data[0] & 0xFC) != 0x30 || (data[0] & 3) == 3) return ok;
    size_t header = 1 + ((size_t)1 << (data[0] & 3));
    if (length != header + 20) return ok;
    wStream packet = { 0 };
    Stream_StaticConstInit(&packet, data + header, 20);
    UINT16 command, flags; UINT32 size, depth, frame, decoded;
    Stream_Read_UINT16(&packet, command); Stream_Read_UINT16(&packet, flags);
    Stream_Read_UINT32(&packet, size); Stream_Read_UINT32(&packet, depth);
    Stream_Read_UINT32(&packet, frame); Stream_Read_UINT32(&packet, decoded);
    (void)depth;
    if (command == RDPGFX_CMDID_FRAMEACKNOWLEDGE && flags == 0 && size == 20) {
        InterlockedExchange(&s->gfx_ack_frame, (LONG)frame);
        InterlockedExchange(&s->gfx_ack_decoded, (LONG)decoded);
        InterlockedIncrement(&s->gfx_acks_sent);
    }
    return ok;
}
static UINT composed_surfaces(RdpgfxClientContext* gfx) {
    SrSession* s = from_gfx(gfx);
    LONG stage = InterlockedExchange(&s->gfx_stage, 2);
    s->composing = TRUE; s->dirty = FALSE;
    UINT rc = s->update_surfaces(gfx);
    s->composing = FALSE;
    // One snapshot after ALL mapped surfaces, never a partial surface composition.
    if (rc == CHANNEL_RC_OK && s->dirty && !emit_frame(((rdpGdi*)gfx->custom)->context))
        rc = ERROR_INVALID_DATA;
    if (rc != CHANNEL_RC_OK) InterlockedExchange(&s->last_error, (LONG)rc);
    InterlockedExchange(&s->gfx_stage, stage);
    return rc;
}
static UINT bounded_cache(RdpgfxClientContext* gfx, const RDPGFX_SURFACE_TO_CACHE_PDU* p) {
    SrSession* s = from_gfx(gfx);
    if (p->cacheSlot >= SR_GFX_CACHE_SLOTS || p->rectSrc.right <= p->rectSrc.left || p->rectSrc.bottom <= p->rectSrc.top)
        return gfx_result(s, ERROR_INVALID_DATA);
    uint32_t w = p->rectSrc.right - p->rectSrc.left, h = p->rectSrc.bottom - p->rectSrc.top;
    uint64_t bytes = (uint64_t)((w * 4 + 15) & ~15u) * h;
    if (w > 4096 || h > 2400 || s->cache_bytes - s->cache[p->cacheSlot] + bytes > 64u * 1024 * 1024)
        return gfx_result(s, ERROR_INVALID_DATA);
    UINT rc = s->surface_to_cache(gfx, p);
    if (rc == CHANNEL_RC_OK) {
        s->cache_bytes = s->cache_bytes - s->cache[p->cacheSlot] + bytes;
        s->cache[p->cacheSlot] = bytes;
    }
    return gfx_result(s, rc);
}
static UINT bounded_evict(RdpgfxClientContext* gfx, const RDPGFX_EVICT_CACHE_ENTRY_PDU* p) {
    SrSession* s = from_gfx(gfx);
    if (p->cacheSlot >= SR_GFX_CACHE_SLOTS) return gfx_result(s, ERROR_INVALID_DATA);
    UINT rc = s->evict_cache(gfx, p);
    if (rc == CHANNEL_RC_OK) { s->cache_bytes -= s->cache[p->cacheSlot]; s->cache[p->cacheSlot] = 0; }
    return gfx_result(s, rc);
}
static void channel_connected(void* context, const ChannelConnectedEventArgs* e) {
    SrContext* c = (SrContext*)context;
    if (strcmp(e->name, "drdynvc") == 0) {
        InterlockedOr(&c->owner->graphics_status, 2);
        return;
    }
    if (strcmp(e->name, RDPGFX_DVC_CHANNEL_NAME) != 0) return;
    RdpgfxClientContext* gfx = (RdpgfxClientContext*)e->pInterface;
    if (!gdi_graphics_pipeline_init(c->context.gdi, gfx)) {
        freerdp_abort_connect_context(&c->context); return;
    }
    SrSession* s = c->owner;
    s->create_surface = gfx->CreateSurface; gfx->CreateSurface = bounded_create;
    s->delete_surface = gfx->DeleteSurface; gfx->DeleteSurface = bounded_delete;
    s->reset_graphics = gfx->ResetGraphics; gfx->ResetGraphics = bounded_reset;
    s->surface_command = gfx->SurfaceCommand; gfx->SurfaceCommand = observed_surface;
    s->caps_confirm = gfx->CapsConfirm; gfx->CapsConfirm = observed_caps;
    s->end_frame = gfx->EndFrame; gfx->EndFrame = observed_end_frame;
    s->update_surfaces = gfx->UpdateSurfaces; gfx->UpdateSurfaces = composed_surfaces;
    s->surface_to_cache = gfx->SurfaceToCache; gfx->SurfaceToCache = bounded_cache;
    s->evict_cache = gfx->EvictCacheEntry; gfx->EvictCacheEntry = bounded_evict;
    InterlockedOr(&s->graphics_status, 4);
}
static void channel_disconnected(void* context, const ChannelDisconnectedEventArgs* e) {
    SrContext* c = (SrContext*)context;
    if (strcmp(e->name, RDPGFX_DVC_CHANNEL_NAME) == 0)
        gdi_graphics_pipeline_uninit(c->context.gdi, (RdpgfxClientContext*)e->pInterface);
}
static int verify_certificate(freerdp* instance, const BYTE* pem, size_t length,
                             const char* hostname, UINT16 port, DWORD flags) {
    SrSession* s = ((SrContext*)instance->context)->owner;
    (void)hostname; (void)port;
    InterlockedExchange(&s->host_verified, 0);
    // No gateway/redirection handoff may reuse the original endpoint's trust.
    if (flags & (VERIFY_CERT_FLAG_GATEWAY | VERIFY_CERT_FLAG_REDIRECT) || length > 65536) return 0;
    BIO* bio = BIO_new_mem_buf(pem, (int)length);
    X509* cert = bio ? PEM_read_bio_X509(bio, NULL, NULL, NULL) : NULL;
    BIO_free(bio);
    if (!cert) return 0;
    int count = i2d_X509(cert, NULL);
    unsigned char* der = count > 0 && count <= 65536 ? malloc((size_t)count) : NULL;
    int accepted = 0;
    if (der) {
        unsigned char* cursor = der;
        if (i2d_X509(cert, &cursor) == count) accepted = s->callbacks.verify(s->callbacks.user, der, (size_t)count);
        free(der);
    }
    X509_free(cert);
    InterlockedExchange(&s->host_verified, accepted == 1);
    return accepted == 1 ? 1 : 0;
}
static BOOL begin_paint(rdpContext* c) {
    c->gdi->primary->hdc->hwnd->invalid->null = TRUE;
    return TRUE;
}
static BOOL end_paint(rdpContext* c) {
    rdpGdi* g = c->gdi;
    SrSession* s = ((SrContext*)c)->owner;
    if (g->primary->hdc->hwnd->invalid->null) return TRUE;
    if (s->composing) { s->dirty = TRUE; return TRUE; }
    return emit_frame(c);
}
static BOOL resize_desktop(rdpContext* c) {
    uint32_t w = freerdp_settings_get_uint32(c->settings, FreeRDP_DesktopWidth);
    uint32_t h = freerdp_settings_get_uint32(c->settings, FreeRDP_DesktopHeight);
    return dimensions_ok(w, h) && gdi_resize(c->gdi, w, h);
}
static BOOL pre_connect(freerdp* instance) {
    rdpContext* c = instance->context;
    if (PubSub_SubscribeChannelConnected(c->pubSub, channel_connected) < 0 ||
        PubSub_SubscribeChannelDisconnected(c->pubSub, channel_disconnected) < 0) return FALSE;
    return TRUE;
}
static BOOL load_channels(freerdp* instance) {
    // FreeRDP replaces the channel manager after PreConnect. Registration must
    // happen here so it populates the manager used by the actual connection.
    rdpContext* c = instance->context;
    SrSession* s = ((SrContext*)c)->owner;
    // Password sessions use control-only RDPDR; smartcards require explicit opt-in.
    // Seed static rdpsnd before the helper to avoid its fake/dynamic audio fallback.
    UINT32 devices = freerdp_settings_get_uint32(c->settings, FreeRDP_DeviceCount);
    if (devices > (s->smartcard ? 1u : 0u)) return FALSE;
    if (devices == 1 && !freerdp_device_collection_find_type(c->settings, RDPDR_DTYP_SMARTCARD)) return FALSE;
    if (
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectDrives) ||
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectHomeDrive) ||
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectPrinters) ||
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectSmartCards) != s->smartcard ||
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectSerialPorts) ||
        freerdp_settings_get_bool(c->settings, FreeRDP_RedirectParallelPorts)) return FALSE;
    if (!freerdp_settings_set_bool(c->settings, FreeRDP_AudioPlayback, FALSE)) return FALSE;
    if (!freerdp_client_add_static_channel(c->settings, s->audio_args.argc,
        (const char* const*)s->audio_args.argv)) return FALSE;
    if (!freerdp_client_load_addins(c->channels, c->settings)) return FALSE;
    if (!freerdp_dynamic_channel_collection_find(c->settings, "rdpgfx") ||
        !freerdp_settings_get_bool(c->settings, FreeRDP_SupportDynamicChannels) ||
        freerdp_settings_get_uint32(c->settings, FreeRDP_DynamicChannelCount) != 1) return FALSE;
    if (!freerdp_settings_set_bool(c->settings, FreeRDP_AudioPlayback, TRUE) ||
        !freerdp_settings_get_bool(c->settings, FreeRDP_DeviceRedirection) ||
        freerdp_settings_get_uint32(c->settings, FreeRDP_DeviceCount) != (s->smartcard ? 1u : 0u) ||
        freerdp_settings_get_bool(c->settings, FreeRDP_AudioCapture) ||
        freerdp_settings_get_uint32(c->settings, FreeRDP_ChannelCount) != 3) return FALSE;
    InterlockedOr(&((SrContext*)c)->owner->graphics_status, 1);
    return TRUE;
}
static BOOL post_connect(freerdp* instance) {
    rdpContext* c = instance->context;
    if (!dimensions_ok(freerdp_settings_get_uint32(c->settings, FreeRDP_DesktopWidth),
                       freerdp_settings_get_uint32(c->settings, FreeRDP_DesktopHeight))) return FALSE;
    if (!gdi_init(instance, PIXEL_FORMAT_RGBA32)) return FALSE;
    rdpPointer pointer = { 0 };
    pointer.size = sizeof(SrPointer);
    pointer.New = pointer_new; pointer.Free = pointer_free; pointer.Set = pointer_set;
    pointer.SetNull = pointer_hidden; pointer.SetDefault = pointer_default;
    graphics_register_pointer(c->graphics, &pointer);
    c->update->BeginPaint = begin_paint;
    c->update->EndPaint = end_paint;
    c->update->DesktopResize = resize_desktop;
    return TRUE;
}

SR_API SrSession* sr_new(const char* host, uint16_t port, const char* username, const char* domain,
                         const char* password, uint32_t width, uint32_t height, SrCallbacks callbacks) {
    if (!host || !username || !password || !callbacks.verify || !callbacks.frame || !dimensions_ok(width, height)) return NULL;
    WLog_SetLogLevel(WLog_GetRoot(), WLOG_ERROR);
    freerdp_register_addin_provider(audio_addin, 0);
    SrSession* s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    WSADATA sockets;
    if (WSAStartup(MAKEWORD(2, 2), &sockets) != 0) { free(s); return NULL; }
    s->callbacks = callbacks;
    s->instance = freerdp_new();
    if (!s->instance) { WSACleanup(); free(s); return NULL; }
    s->instance->ContextSize = sizeof(SrContext);
    if (!freerdp_context_new(s->instance)) { freerdp_free(s->instance); WSACleanup(); free(s); return NULL; }
    ((SrContext*)s->instance->context)->owner = s;
    s->audio = sr_audio_new();
    if (!s->audio) goto fail;
    static char* args[] = { "rdpsnd", "sys:seance", "format:1", "channel:2", "latency:60", "quality:high" };
    s->audio_args.argc = sizeof(args) / sizeof(args[0]); s->audio_args.argv = args;
    s->instance->PreConnect = pre_connect;
    s->instance->LoadChannels = load_channels;
    s->instance->PostConnect = post_connect;
    s->instance->VerifyX509Certificate = verify_certificate;
    s->send_channel_data = s->instance->SendChannelData;
    s->instance->SendChannelData = observed_channel_write;
    rdpSettings* settings = s->instance->context->settings;
#define BOOL_SETTING(key, val) if (!freerdp_settings_set_bool(settings, FreeRDP_##key, val)) goto fail
#define U32_SETTING(key, val) if (!freerdp_settings_set_uint32(settings, FreeRDP_##key, val)) goto fail
#define STR_SETTING(key, val) if (!freerdp_settings_set_string(settings, FreeRDP_##key, val)) goto fail
    STR_SETTING(ServerHostname, host); U32_SETTING(ServerPort, port);
    STR_SETTING(Username, username); STR_SETTING(Domain, domain); STR_SETTING(Password, password);
    STR_SETTING(AuthenticationPackageList, "none,ntlm");
    U32_SETTING(DesktopWidth, width); U32_SETTING(DesktopHeight, height); U32_SETTING(ColorDepth, 32);
    U32_SETTING(TcpConnectTimeout, 15000); U32_SETTING(AuthenticationLevel, 2);
    if (!freerdp_settings_set_uint16(settings, FreeRDP_TLSMinVersion, 0x0303)) goto fail;
    BOOL_SETTING(ExternalCertificateManagement, TRUE);
    BOOL_SETTING(NlaSecurity, TRUE); BOOL_SETTING(TlsSecurity, FALSE); BOOL_SETTING(RdpSecurity, FALSE);
    BOOL_SETTING(NegotiateSecurityLayer, TRUE); BOOL_SETTING(IgnoreCertificate, FALSE);
    BOOL_SETTING(AutoReconnectionEnabled, FALSE); BOOL_SETTING(GatewayEnabled, FALSE);
    BOOL_SETTING(RedirectClipboard, FALSE); BOOL_SETTING(DeviceRedirection, TRUE);
    BOOL_SETTING(RedirectDrives, FALSE); BOOL_SETTING(RedirectHomeDrive, FALSE);
    BOOL_SETTING(RedirectPrinters, FALSE); BOOL_SETTING(RedirectSmartCards, FALSE);
    BOOL_SETTING(RedirectSerialPorts, FALSE); BOOL_SETTING(RedirectParallelPorts, FALSE);
    BOOL_SETTING(AudioPlayback, FALSE); BOOL_SETTING(AudioCapture, FALSE);
    BOOL_SETTING(RemoteConsoleAudio, FALSE);
    BOOL_SETTING(NetworkAutoDetect, FALSE); BOOL_SETTING(SupportHeartbeatPdu, FALSE);
    // Do not advertise AUTODETECT while refusing its measurement channel.
    U32_SETTING(ConnectionType, CONNECTION_TYPE_LAN);
    BOOL_SETTING(SupportMultitransport, FALSE); BOOL_SETTING(SupportDisplayControl, FALSE);
    BOOL_SETTING(AsyncUpdate, FALSE); BOOL_SETTING(AsyncChannels, FALSE);
    BOOL_SETTING(SoftwareGdi, TRUE); BOOL_SETTING(FastPathInput, TRUE); BOOL_SETTING(FastPathOutput, TRUE);
    // Keep bitmap cursors within browser cursor limits; never warp the local OS pointer.
    U32_SETTING(LargePointerFlag, LARGE_POINTER_FLAG_96x96);
    U32_SETTING(PointerCacheSize, 32); U32_SETTING(ColorPointerCacheSize, 32);
    BOOL_SETTING(GrabMouse, FALSE);
    BOOL_SETTING(SupportGraphicsPipeline, TRUE); BOOL_SETTING(GfxH264, TRUE);
    BOOL_SETTING(GfxAVC444, TRUE); BOOL_SETTING(GfxAVC444v2, TRUE);
    BOOL_SETTING(GfxSmallCache, TRUE); U32_SETTING(FrameAcknowledge, 2);
    return s;
fail:
    sr_free(s); return NULL;
}
SR_API int sr_enable_smartcard(SrSession* s, uintptr_t owner) {
    if (!s || s->connecting || s->smartcard) return 0;
    const char* password = freerdp_settings_get_string(s->instance->context->settings, FreeRDP_Password);
    if (password && *password) return 0;
    if (!sr_smartcard_configure(s->instance)) return 0;
    s->smartcard = TRUE; s->owner_window = (HWND)owner;
    return 1;
}
SR_API int sr_connect(SrSession* s) {
    s->connecting = TRUE;
    int ok = freerdp_connect(s->instance) ? 1 : 0;
    if (!freerdp_settings_set_string(s->instance->context->settings, FreeRDP_Password, NULL)) return 0;
    return ok;
}
SR_API int sr_poll(SrSession* s, uint32_t wait_ms) {
    InterlockedIncrement(&s->polls);
    // Async DVC receive can discard a rejected PDU and keep running. Do not
    // allow a failed graphics boundary to leave an apparently live session.
    if (InterlockedCompareExchange(&s->last_error, 0, 0)) return -1;
    rdpContext* c = s->instance->context;
    if (freerdp_shall_disconnect_context(c)) return 0;
    if (freerdp_is_active_state(c) &&
        !freerdp_settings_get_bool(c->settings, FreeRDP_SuspendInput) &&
        freerdp_focus_required(s->instance)) {
        // Match upstream clients: Windows activation requests two focus syncs.
        // Use neutral toggle state, consistent with our synthesized input.
        if (!freerdp_input_send_focus_in_event(c->input, 0) ||
            !freerdp_input_send_focus_in_event(c->input, 0)) return -1;
        InterlockedOr(&s->graphics_status, 64);
    }
    HANDLE handles[MAXIMUM_WAIT_OBJECTS];
    DWORD count = freerdp_get_event_handles(c, handles, MAXIMUM_WAIT_OBJECTS);
    if (!count || count > MAXIMUM_WAIT_OBJECTS) return -1;
    DWORD status = WaitForMultipleObjects(count, handles, FALSE, wait_ms);
    if (status == WAIT_FAILED) return -1;
    // Even an idle wakeup must service FreeRDP's timers and pending work.
    LARGE_INTEGER start, end, frequency;
    QueryPerformanceCounter(&start); QueryPerformanceFrequency(&frequency);
    BOOL ok = freerdp_check_event_handles(c);
    QueryPerformanceCounter(&end);
    s->decode_ms += (double)(end.QuadPart - start.QuadPart) * 1000.0 / (double)frequency.QuadPart;
    return ok && !InterlockedCompareExchange(&s->last_error, 0, 0) ? 1 : -1;
}
SR_API int sr_input(SrSession* s, uint32_t kind, uint16_t flags, uint16_t code, uint16_t x, uint16_t y) {
    rdpInput* input = s->instance->context->input;
    BOOL ok = FALSE;
    // Upstream returns success for silently skipped input. Do not report that
    // as a successful submission or leave a session appearing controllable.
    if (!InterlockedCompareExchange(&s->last_error, 0, 0) && freerdp_is_active_state(input->context) &&
        !freerdp_settings_get_bool(input->context->settings, FreeRDP_SuspendInput)) {
        if (kind == 0) ok = freerdp_input_send_keyboard_event(input, flags, code);
        else if (kind == 1) ok = freerdp_input_send_unicode_keyboard_event(input, flags, code);
        else if (kind == 2) ok = freerdp_input_send_mouse_event(input, flags, x, y);
    }
    InterlockedIncrement(ok ? &s->input_sent : &s->input_failed);
    return ok ? 1 : 0;
}
SR_API void sr_dimensions(SrSession* s, uint32_t* w, uint32_t* h) {
    *w = freerdp_settings_get_uint32(s->instance->context->settings, FreeRDP_DesktopWidth);
    *h = freerdp_settings_get_uint32(s->instance->context->settings, FreeRDP_DesktopHeight);
}
SR_API double sr_take_decode_ms(SrSession* s) { double v = s->decode_ms; s->decode_ms = 0; return v; }
SR_API uint32_t sr_graphics_status(SrSession* s) { return (uint32_t)InterlockedCompareExchange(&s->graphics_status, 0, 0); }
SR_API uint32_t sr_last_codec(SrSession* s) { return (uint32_t)InterlockedCompareExchange(&s->codec, 0, 0); }
SR_API void sr_diagnostics(SrSession* s, SrDiagnostics* d) {
    if (!s || !d) return;
#define READ_COUNTER(field) d->field = (uint32_t)InterlockedCompareExchange(&s->field, 0, 0)
    READ_COUNTER(polls); READ_COUNTER(input_sent); READ_COUNTER(input_failed);
    READ_COUNTER(surface_commands); READ_COUNTER(frames_completed); READ_COUNTER(snapshots);
    READ_COUNTER(gfx_stage); READ_COUNTER(last_error); READ_COUNTER(graphics_status); READ_COUNTER(codec);
    READ_COUNTER(gfx_acks_sent); READ_COUNTER(gfx_ack_frame); READ_COUNTER(gfx_ack_decoded); READ_COUNTER(gfx_caps_version);
#undef READ_COUNTER
    sr_audio_diagnostics(s->audio, &d->audio);
}
SR_API uint32_t sr_error(SrSession* s) {
    LONG error = InterlockedCompareExchange(&s->last_error, 0, 0);
    return error ? (uint32_t)error : freerdp_get_last_error(s->instance->context);
}
SR_API void sr_abort(SrSession* s) {
    InterlockedExchange(&s->aborted, 1);
    freerdp_abort_connect_context(s->instance->context);
}
SR_API void sr_set_audio_muted(SrSession* s, int muted) { sr_audio_mute(s->audio, muted != 0); }
SR_API uint32_t sr_get_audio_status(SrSession* s) { return sr_audio_status(s->audio); }
SR_API void sr_free(SrSession* s) {
    if (!s) return;
    if (s->instance) {
        freerdp_disconnect(s->instance);
        if (s->instance->context->gdi) gdi_free(s->instance);
        freerdp_context_free(s->instance); freerdp_free(s->instance);
    }
    sr_audio_free(s->audio);
    WSACleanup();
    free(s);
}
