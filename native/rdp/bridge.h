#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define SR_API __declspec(dllexport)
#else
#define SR_API
#endif
typedef struct SrSession SrSession;
typedef struct {
    void* user;
    int (*verify)(void* user, const uint8_t* der, size_t length);
    int (*frame)(void* user, const uint8_t* rgba, uint32_t width, uint32_t height, uint32_t stride, uint32_t codec);
    // kind: 0=default, 1=hidden, 2=RGBA shape. Pixels are borrowed during the call.
    int (*cursor)(void* user, uint32_t kind, const uint8_t* rgba, uint32_t width, uint32_t height, uint32_t hot_x, uint32_t hot_y);
} SrCallbacks;
typedef struct {
    uint32_t formats, compatible, packets, received_bytes, written_bytes, completed_buffers;
    uint32_t muted_drops, queue_drops, invalid_drops, error, bits, muted, volume, status;
    uint32_t sample_rate;
} SrAudioDiagnostics;
typedef struct {
    uint32_t polls, input_sent, input_failed, surface_commands, frames_completed, snapshots;
    uint32_t gfx_stage, last_error, graphics_status, codec;
    uint32_t gfx_acks_sent, gfx_ack_frame, gfx_ack_decoded, gfx_caps_version;
    SrAudioDiagnostics audio;
} SrDiagnostics;
SR_API SrSession* sr_new(const char* host, uint16_t port, const char* username,
    const char* domain, const char* password, uint32_t width, uint32_t height, SrCallbacks callbacks);
SR_API int sr_connect(SrSession* session);
// Opt-in before connect only. Owner is a local HWND, never supplied by the host.
SR_API int sr_enable_smartcard(SrSession* session, uintptr_t owner);
SR_API int sr_poll(SrSession* session, uint32_t wait_ms);
SR_API int sr_input(SrSession* session, uint32_t kind, uint16_t flags, uint16_t code, uint16_t x, uint16_t y);
SR_API void sr_dimensions(SrSession* session, uint32_t* width, uint32_t* height);
SR_API double sr_take_decode_ms(SrSession* session);
// Cumulative bits: addins, drdynvc, GFX, caps, commands, H.264, activation focus synchronized.
SR_API uint32_t sr_graphics_status(SrSession* session);
SR_API uint32_t sr_last_codec(SrSession* session);
// Atomic counters only; safe to sample while the owning worker is blocked.
SR_API void sr_diagnostics(SrSession* session, SrDiagnostics* diagnostics);
SR_API uint32_t sr_error(SrSession* session);
SR_API void sr_abort(SrSession* session);
SR_API void sr_set_audio_muted(SrSession* session, int muted);
// 0=awaiting audio, 1=output open, 2=output unavailable.
SR_API uint32_t sr_get_audio_status(SrSession* session);
SR_API void sr_free(SrSession* session);
