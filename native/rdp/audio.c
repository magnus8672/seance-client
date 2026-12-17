#include "audio.h"
#include <windows.h>
#include <mmsystem.h>
#include <stdlib.h>
#include <string.h>

#define AUDIO_SLOTS 16
#define AUDIO_CHUNK 8192
#define AUDIO_QUEUE_MS 250

typedef struct { WAVEHDR header; BYTE bytes[AUDIO_CHUNK]; } AudioSlot;
struct SrAudio {
    CRITICAL_SECTION lock;
    HWAVEOUT output;
    WAVEFORMATEX format;
    AudioSlot slots[AUDIO_SLOTS];
    volatile LONG muted, status;
    BOOL applied_muted;
    volatile LONG volume;
    volatile LONG formats, compatible, packets, received_bytes, written_bytes, completed_buffers;
    volatile LONG muted_drops, queue_drops, invalid_drops, error, bits, sample_rate;
};
typedef struct { rdpsndDevicePlugin plugin; SrAudio* audio; } SrAudioDevice;

static BOOL format_supported(rdpsndDevicePlugin* device, const AUDIO_FORMAT* f) {
    (void)device;
    return f && f->wFormatTag == WAVE_FORMAT_PCM && f->nChannels == 2 &&
        f->nSamplesPerSec >= 8000 && f->nSamplesPerSec <= 48000 && f->cbSize == 0 &&
        (f->wBitsPerSample == 8 || f->wBitsPerSample == 16 ||
         f->wBitsPerSample == 24 || f->wBitsPerSample == 32) &&
        f->nBlockAlign == f->nChannels * (f->wBitsPerSample / 8) &&
        f->nAvgBytesPerSec == f->nSamplesPerSec * f->nBlockAlign;
}
static UINT validate_formats(rdpsndDevicePlugin* device, const AUDIO_FORMAT* formats, size_t count) {
    if (count > 512 || (count && !formats)) return ERROR_INVALID_DATA;
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    InterlockedExchange(&a->formats, (LONG)count);
    InterlockedExchange(&a->compatible, 0);
    for (size_t i = 0; i < count; i++) {
        const AUDIO_FORMAT* f = &formats[i];
        if (format_supported(device, f)) InterlockedIncrement(&a->compatible);
        // FreeRDP also considers its DSP decoders during selection. Validate
        // every format matching our fixed PCM filter before that fallback.
        if (f->wFormatTag == WAVE_FORMAT_PCM && f->nChannels == 2 &&
            !format_supported(device, f)) return ERROR_INVALID_DATA;
    }
    return CHANNEL_RC_OK;
}
static size_t reclaim(SrAudio* a, size_t* available) {
    size_t queued = 0;
    *available = 0;
    for (size_t i = 0; i < AUDIO_SLOTS; i++) {
        WAVEHDR* h = &a->slots[i].header;
        if ((h->dwFlags & WHDR_PREPARED) && (h->dwFlags & WHDR_DONE)) {
            if (waveOutUnprepareHeader(a->output, h, sizeof(*h)) == MMSYSERR_NOERROR)
                InterlockedIncrement(&a->completed_buffers);
        }
        if (h->dwFlags & WHDR_PREPARED) queued += h->dwBufferLength;
        else (*available)++;
    }
    return queued;
}
// Called with lock held. Never release storage still owned by the audio driver.
static BOOL close_locked(SrAudio* a) {
    if (!a->output) return TRUE;
    if (waveOutReset(a->output) != MMSYSERR_NOERROR) return FALSE;
    for (size_t i = 0; i < AUDIO_SLOTS; i++) {
        WAVEHDR* h = &a->slots[i].header;
        if ((h->dwFlags & WHDR_PREPARED) &&
            waveOutUnprepareHeader(a->output, h, sizeof(*h)) != MMSYSERR_NOERROR) return FALSE;
    }
    if (waveOutClose(a->output) != MMSYSERR_NOERROR) return FALSE;
    a->output = NULL;
    return TRUE;
}
static BOOL audio_open(rdpsndDevicePlugin* device, const AUDIO_FORMAT* f, UINT32 latency) {
    (void)latency;
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    EnterCriticalSection(&a->lock);
    InterlockedExchange(&a->status, 2);
    if (close_locked(a) && format_supported(device, f)) {
        InterlockedExchange(&a->bits, f->wBitsPerSample);
        InterlockedExchange(&a->sample_rate, (LONG)f->nSamplesPerSec);
        a->format = (WAVEFORMATEX){ WAVE_FORMAT_PCM, f->nChannels, f->nSamplesPerSec,
            f->nAvgBytesPerSec, f->nBlockAlign, f->wBitsPerSample, 0 };
        MMRESULT result = waveOutOpen(&a->output, WAVE_MAPPER, &a->format, 0, 0, CALLBACK_NULL);
        InterlockedExchange(&a->error, (LONG)result);
        if (result == MMSYSERR_NOERROR) {
            InterlockedExchange(&a->status, 1);
            a->applied_muted = InterlockedCompareExchange(&a->muted, 0, 0) != 0;
            waveOutSetVolume(a->output, a->applied_muted ? 0 : a->volume);
        } else a->output = NULL;
    }
    LeaveCriticalSection(&a->lock);
    // A missing output device must not terminate the remote desktop session.
    return TRUE;
}
static UINT audio_play(rdpsndDevicePlugin* device, const BYTE* data, size_t size) {
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    InterlockedIncrement(&a->packets);
    if (size <= UINT32_MAX) InterlockedExchangeAdd(&a->received_bytes, (LONG)size);
    EnterCriticalSection(&a->lock);
    UINT latency = 0;
    BOOL muted = InterlockedCompareExchange(&a->muted, 0, 0) != 0;
    if (!a->output || InterlockedCompareExchange(&a->status, 0, 0) != 1) goto done;
    if (a->applied_muted != muted) {
        a->applied_muted = muted;
        waveOutSetVolume(a->output, muted ? 0 : a->volume);
        if (muted && waveOutReset(a->output) != MMSYSERR_NOERROR) {
            InterlockedExchange(&a->status, 2);
            goto done;
        }
    }
    if (muted) { InterlockedIncrement(&a->muted_drops); goto done; }
    size_t available = 0;
    size_t queued = reclaim(a, &available);
    size_t chunk = AUDIO_CHUNK - AUDIO_CHUNK % a->format.nBlockAlign;
    size_t limit = (size_t)a->format.nAvgBytesPerSec * AUDIO_QUEUE_MS / 1000;
    latency = (UINT)(queued * 1000 / a->format.nAvgBytesPerSec);
    if (!data || !size || size > limit || size % a->format.nBlockAlign) {
        InterlockedIncrement(&a->invalid_drops); goto done;
    }
    if (queued > limit - size || (size + chunk - 1) / chunk > available) {
        InterlockedIncrement(&a->queue_drops); goto done;
    }
    for (size_t i = 0; i < AUDIO_SLOTS && size; i++) {
        AudioSlot* slot = &a->slots[i];
        if (slot->header.dwFlags & WHDR_PREPARED) continue;
        size_t n = size < chunk ? size : chunk;
        memcpy(slot->bytes, data, n);
        memset(&slot->header, 0, sizeof(slot->header));
        slot->header.lpData = (LPSTR)slot->bytes;
        slot->header.dwBufferLength = (DWORD)n;
        MMRESULT result = waveOutPrepareHeader(a->output, &slot->header, sizeof(WAVEHDR));
        if (result == MMSYSERR_NOERROR) result = waveOutWrite(a->output, &slot->header, sizeof(WAVEHDR));
        if (result != MMSYSERR_NOERROR) {
            InterlockedExchange(&a->error, (LONG)result);
            InterlockedExchange(&a->status, 2);
            close_locked(a);
            break;
        }
        InterlockedExchangeAdd(&a->written_bytes, (LONG)n);
        queued += n; size -= n; data += n;
    }
    latency = (UINT)(queued * 1000 / a->format.nAvgBytesPerSec);
done:
    LeaveCriticalSection(&a->lock);
    return latency;
}
static UINT32 get_volume(rdpsndDevicePlugin* device) {
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    EnterCriticalSection(&a->lock);
    UINT32 value = a->volume;
    LeaveCriticalSection(&a->lock);
    return value;
}
static BOOL set_volume(rdpsndDevicePlugin* device, UINT32 value) {
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    EnterCriticalSection(&a->lock);
    InterlockedExchange(&a->volume, (LONG)value);
    if (a->output) waveOutSetVolume(a->output, InterlockedCompareExchange(&a->muted, 0, 0) ? 0 : value);
    LeaveCriticalSection(&a->lock);
    return TRUE;
}
static void audio_close(rdpsndDevicePlugin* device) {
    SrAudio* a = ((SrAudioDevice*)device)->audio;
    EnterCriticalSection(&a->lock);
    InterlockedExchange(&a->status, close_locked(a) ? 0 : 2);
    LeaveCriticalSection(&a->lock);
}
static void device_free(rdpsndDevicePlugin* device) { audio_close(device); free(device); }

SrAudio* sr_audio_new(void) {
    SrAudio* a = calloc(1, sizeof(*a));
    if (!a) return NULL;
    InitializeCriticalSection(&a->lock);
    a->muted = TRUE; a->volume = 0xFFFFFFFF;
    return a;
}
void sr_audio_free(SrAudio* a) {
    if (!a) return;
    EnterCriticalSection(&a->lock);
    BOOL closed = close_locked(a);
    LeaveCriticalSection(&a->lock);
    // Exceptional driver failure: retain these fixed buffers rather than cause UAF.
    if (!closed) return;
    DeleteCriticalSection(&a->lock);
    SecureZeroMemory(a, sizeof(*a));
    free(a);
}
void sr_audio_mute(SrAudio* a, BOOL muted) {
    // The graphics/input worker never calls a driver or waits on the audio lock.
    // Playback applies changes at the next packet; without packets, <=250ms drains.
    InterlockedExchange(&a->muted, muted != 0);
}
UINT32 sr_audio_status(SrAudio* a) {
    return (UINT32)InterlockedCompareExchange(&a->status, 0, 0);
}
void sr_audio_diagnostics(SrAudio* a, SrAudioDiagnostics* d) {
#define READ(field) d->field = (UINT32)InterlockedCompareExchange(&a->field, 0, 0)
    READ(formats); READ(compatible); READ(packets); READ(received_bytes);
    READ(written_bytes); READ(completed_buffers); READ(muted_drops); READ(queue_drops);
    READ(invalid_drops); READ(error); READ(bits); READ(muted); READ(volume); READ(status);
    READ(sample_rate);
#undef READ
}
UINT VCAPITYPE sr_audio_device_entry(PFREERDP_RDPSND_DEVICE_ENTRY_POINTS entry) {
    SrAudio* audio = sr_audio_for_context(freerdp_rdpsnd_get_context(entry->rdpsnd));
    if (!audio) return ERROR_INVALID_DATA;
    SrAudioDevice* d = calloc(1, sizeof(*d));
    if (!d) return CHANNEL_RC_NO_MEMORY;
    d->audio = audio;
    d->plugin.FormatSupported = format_supported;
    d->plugin.ServerFormatAnnounce = validate_formats;
    d->plugin.Open = audio_open; d->plugin.Play = audio_play;
    d->plugin.GetVolume = get_volume; d->plugin.SetVolume = set_volume;
    d->plugin.Close = audio_close; d->plugin.Free = device_free;
    entry->pRegisterRdpsndDevice(entry->rdpsnd, &d->plugin);
    return CHANNEL_RC_OK;
}
