#pragma once
#include <freerdp/freerdp.h>

// Called only on the connection worker. PINs never cross the renderer ABI.
BOOL sr_smartcard_configure(freerdp* instance);
BOOL sr_smartcard_ui_allowed(rdpContext* context);
HWND sr_smartcard_window(rdpContext* context);
