#pragma once
#include "bridge.h"
#include <freerdp/client/rdpsnd.h>
#include <freerdp/freerdp.h>

typedef struct SrAudio SrAudio;
SrAudio* sr_audio_new(void);
void sr_audio_free(SrAudio* audio);
void sr_audio_mute(SrAudio* audio, BOOL muted);
UINT32 sr_audio_status(SrAudio* audio);
void sr_audio_diagnostics(SrAudio* audio, SrAudioDiagnostics* diagnostics);
SrAudio* sr_audio_for_context(rdpContext* context);
UINT VCAPITYPE sr_audio_device_entry(PFREERDP_RDPSND_DEVICE_ENTRY_POINTS entry);
