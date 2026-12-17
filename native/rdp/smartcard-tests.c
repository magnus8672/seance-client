// Native credential-dialog substitute: never opens UI or touches a physical card.
#include "smartcard.h"
#include <wincred.h>
#include <freerdp/utils/smartcard_call.h>
#include <stdio.h>
#include <string.h>
static BOOL allowed;
static DWORD dialog_result;
static BOOL cancel_during_dialog;
static int prompts;
BOOL sr_smartcard_ui_allowed(rdpContext* context) { (void)context; return allowed; }
HWND sr_smartcard_window(rdpContext* context) { (void)context; return NULL; }
static DWORD WINAPI fake_prompt(PCREDUI_INFOW info, PCWSTR target, PCtxtHandle reserved,
    DWORD error, PWSTR user, ULONG user_size, PWSTR password, ULONG password_size,
    BOOL* save, DWORD flags) {
    (void)reserved; (void)error; (void)user; (void)user_size;
    prompts++;
    if (!info || !target || *save || !(flags & CREDUI_FLAGS_DO_NOT_PERSIST) ||
        !(flags & CREDUI_FLAGS_KEEP_USERNAME) || (flags & CREDUI_FLAGS_SHOW_SAVE_CHECK_BOX))
        return ERROR_INVALID_PARAMETER;
    wcscpy_s(password, password_size, L"test-only-pin");
    if (cancel_during_dialog) allowed = FALSE;
    return dialog_result;
}
#define CredUIPromptForCredentialsW fake_prompt
#include "smartcard.c"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "failed line %d: %s\n", __LINE__, #x); return 1; } } while (0)
int main(void) {
    freerdp* instance = freerdp_new(); CHECK(instance && freerdp_context_new(instance));
    CHECK(freerdp_settings_set_string(instance->context->settings, FreeRDP_ServerHostname, "desktop.lab.example"));
    CHECK(sr_smartcard_configure(instance));
    char* user = NULL; char* pin = NULL; char* domain = NULL;
    CHECK(!request_pin(instance, &user, &pin, &domain, AUTH_NLA) && prompts == 0);
    allowed = TRUE;
    CHECK(!request_pin(instance, &user, &pin, &domain, AUTH_TLS) && prompts == 0);
    CHECK(!request_pin(instance, &user, &pin, &domain, AUTH_NLA) && prompts == 0);
    user = _strdup("operator@lab.example"); CHECK(user);
    dialog_result = ERROR_CANCELLED;
    CHECK(!request_pin(instance, &user, &pin, &domain, AUTH_NLA) && pin == NULL);
    dialog_result = NO_ERROR; cancel_during_dialog = TRUE;
    CHECK(!request_pin(instance, &user, &pin, &domain, AUTH_NLA) && pin == NULL);
    allowed = TRUE; cancel_during_dialog = FALSE;
    CHECK(request_pin(instance, &user, &pin, &domain, AUTH_SMARTCARD_PIN));
    CHECK(pin && strcmp(pin, "test-only-pin") == 0 && !domain);
    SecureZeroMemory(pin, strlen(pin)); free(pin);
    free(user);
    DWORD choice = 99;
    CHECK(!choose_certificate(instance, NULL, 0, &choice, FALSE));
    CHECK(choice == 99);
    scard_call_context* calls = smartcard_call_context_new_with_context(instance->context);
    CHECK(calls);
    wStream* out = Stream_New(NULL, 64); CHECK(out);
    SMARTCARD_OPERATION operation = { 0 };
    operation.outputBufferLength = 65537;
    NTSTATUS status = 0;
    CHECK(smartcard_irp_device_control_call(calls, out, &status, &operation) == SCARD_E_INVALID_PARAMETER);
    CHECK(Stream_Capacity(out) == 64 && Stream_GetPosition(out) == 0);
    Stream_Free(out, TRUE);
    smartcard_call_context_free(calls);
    freerdp_context_free(instance); freerdp_free(instance);
    return 0;
}
