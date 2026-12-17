// Deterministic WinMM substitute: no speakers or remote host are used.
#include "audio.h"
#include <windows.h>
#include <mmsystem.h>
#include <stdio.h>
static WAVEHDR* pending[16];
static size_t writes, resets;
static DWORD volume;
static BOOL fail_open, fail_write;
static MMRESULT WINAPI mock_open(LPHWAVEOUT out, UINT id, LPCWAVEFORMATEX f, DWORD_PTR cb, DWORD_PTR user, DWORD flags) {
    (void)id; (void)f; (void)cb; (void)user; (void)flags;
    if (fail_open) return MMSYSERR_NODRIVER;
    *out = (HWAVEOUT)1; return 0;
}
static MMRESULT WINAPI mock_prepare(HWAVEOUT out, LPWAVEHDR h, UINT size) {
    (void)out; (void)size; h->dwFlags = WHDR_PREPARED; return 0;
}
static MMRESULT WINAPI mock_write(HWAVEOUT out, LPWAVEHDR h, UINT size) {
    (void)out; (void)size;
    if (fail_write) return MMSYSERR_ERROR;
    for (size_t i = 0; i < 16; i++) if (!pending[i]) {
        pending[i] = h; h->dwFlags |= WHDR_INQUEUE; writes++; return 0;
    }
    return MMSYSERR_NOMEM;
}
static MMRESULT WINAPI mock_unprepare(HWAVEOUT out, LPWAVEHDR h, UINT size) {
    (void)out; (void)size;
    if ((h->dwFlags & WHDR_INQUEUE) && !(h->dwFlags & WHDR_DONE)) return WAVERR_STILLPLAYING;
    for (size_t i = 0; i < 16; i++) if (pending[i] == h) pending[i] = NULL;
    h->dwFlags = 0; return 0;
}
static MMRESULT WINAPI mock_reset(HWAVEOUT out) {
    (void)out; resets++;
    for (size_t i = 0; i < 16; i++) if (pending[i]) pending[i]->dwFlags |= WHDR_DONE;
    return 0;
}
static MMRESULT WINAPI mock_close(HWAVEOUT out) { (void)out; return 0; }
static MMRESULT WINAPI mock_volume(HWAVEOUT out, DWORD value) { (void)out; volume = value; return 0; }
#define waveOutOpen mock_open
#define waveOutPrepareHeader mock_prepare
#define waveOutWrite mock_write
#define waveOutUnprepareHeader mock_unprepare
#define waveOutReset mock_reset
#define waveOutClose mock_close
#define waveOutSetVolume mock_volume
#include "audio.c"
SrAudio* sr_audio_for_context(rdpContext* c) { (void)c; return NULL; }
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "failed line %d: %s\n", __LINE__, #x); return 1; } } while (0)
int main(void) {
    SrAudio* a = sr_audio_new(); CHECK(a);
    SrAudioDevice d = { 0 }; d.audio = a;
    AUDIO_FORMAT f = { 0 };
    f.wFormatTag = WAVE_FORMAT_PCM; f.nChannels = 2; f.nSamplesPerSec = 48000;
    f.wBitsPerSample = 16; f.nBlockAlign = 4; f.nAvgBytesPerSec = 192000;
    CHECK(format_supported(&d.plugin, &f));
    f.nSamplesPerSec = 44100; f.nAvgBytesPerSec = 176400;
    CHECK(format_supported(&d.plugin, &f));
    f.nSamplesPerSec = 7999; f.nAvgBytesPerSec = 7999 * 4; CHECK(!format_supported(&d.plugin, &f));
    f.nSamplesPerSec = 48001; f.nAvgBytesPerSec = 48001 * 4; CHECK(!format_supported(&d.plugin, &f));
    f.nSamplesPerSec = 48000; f.nAvgBytesPerSec = 192000;
    CHECK(validate_formats(&d.plugin, &f, 1) == CHANNEL_RC_OK);
    CHECK(validate_formats(&d.plugin, &f, 513) == ERROR_INVALID_DATA);
    CHECK(validate_formats(&d.plugin, NULL, 1) == ERROR_INVALID_DATA);
    f.nAvgBytesPerSec = 1; CHECK(validate_formats(&d.plugin, &f, 1) == ERROR_INVALID_DATA); f.nAvgBytesPerSec = 192000;
    f.nBlockAlign = 3; CHECK(!format_supported(&d.plugin, &f)); f.nBlockAlign = 4;
    f.wFormatTag = 0x55; CHECK(!format_supported(&d.plugin, &f)); f.wFormatTag = 1;
    CHECK(audio_open(&d.plugin, &f, 60) && sr_audio_status(a) == 1);
    BYTE bytes[48000] = { 0 };
    CHECK(audio_play(&d.plugin, bytes, 4000) == 0 && writes == 0);
    sr_audio_mute(a, FALSE);
    CHECK(audio_play(&d.plugin, bytes, sizeof(bytes)) == 250 && writes == 6);
    CHECK(volume == 0xFFFFFFFF);
    CHECK(audio_play(&d.plugin, bytes, 4000) == 250 && writes == 6);
    CHECK(audio_play(&d.plugin, bytes, SIZE_MAX) == 250 && writes == 6);
    SrAudioDiagnostics diagnostics = { 0 }; sr_audio_diagnostics(a, &diagnostics);
    CHECK(diagnostics.packets == 4 && diagnostics.received_bytes == 56000);
    CHECK(diagnostics.written_bytes == 48000 && diagnostics.muted_drops == 1);
    CHECK(diagnostics.queue_drops == 1 && diagnostics.invalid_drops == 1 && diagnostics.muted == 0);
    sr_audio_mute(a, TRUE);
    CHECK(audio_play(&d.plugin, bytes, 4000) == 0 && writes == 6);
    CHECK(volume == 0 && resets >= 1);
    CHECK(set_volume(&d.plugin, 0x44445555) && volume == 0);
    CHECK(audio_play(&d.plugin, bytes, 4000) == 0 && writes == 6);
    sr_audio_mute(a, FALSE);
    CHECK(audio_play(&d.plugin, bytes, 4000) <= 21 && writes == 7);
    CHECK(volume == 0x44445555);
    CHECK(audio_play(&d.plugin, bytes, 3) <= 21 && writes == 7);
    audio_close(&d.plugin);
    CHECK(sr_audio_status(a) == 0);
    // Tiny packets hit the slot cap even before the duration cap.
    CHECK(audio_open(&d.plugin, &f, 60));
    for (size_t i = 0; i < 16; i++) audio_play(&d.plugin, bytes, 4);
    size_t before = writes; audio_play(&d.plugin, bytes, 4); CHECK(writes == before);
    mock_reset(a->output); audio_play(&d.plugin, bytes, 4); CHECK(writes == before + 1);
    fail_write = TRUE; audio_play(&d.plugin, bytes, 4); CHECK(sr_audio_status(a) == 2);
    fail_write = FALSE; fail_open = TRUE;
    CHECK(audio_open(&d.plugin, &f, 60) && sr_audio_status(a) == 2);
    CHECK(audio_play(&d.plugin, bytes, 4000) == 0);
    fail_open = FALSE;
    // 24-bit stereo chunks must remain six-byte aligned.
    f.wBitsPerSample = 24; f.nBlockAlign = 6; f.nAvgBytesPerSec = 288000;
    CHECK(audio_open(&d.plugin, &f, 60));
    audio_play(&d.plugin, bytes, 48000);
    for (size_t i = 0; i < 16; i++) if (pending[i]) CHECK(pending[i]->dwBufferLength % 6 == 0);
    sr_audio_free(a);
    for (size_t i = 0; i < 16; i++) CHECK(!pending[i]);
    puts("Audio format, bounded queue, mute, volume, reclamation and failure tests passed.");
    return 0;
}
