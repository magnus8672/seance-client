#include "smartcard.h"
#include <freerdp/settings.h>
#include <freerdp/utils/smartcardlogon.h>
#include <freerdp/crypto/certificate.h>
#include <winpr/string.h>
#include <wincred.h>
#include <cryptuiapi.h>
#include <stdlib.h>

static BOOL choose_certificate(freerdp* instance, SmartcardCertInfo** cards,
                               DWORD count, DWORD* choice, BOOL gateway) {
    if (gateway || !cards || !choice || count == 0 || count > 128 ||
        !sr_smartcard_ui_allowed(instance->context)) return FALSE;
    HCERTSTORE store = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    if (!store) return FALSE;
    BOOL ok = FALSE;
    for (DWORD i = 0; i < count; i++) {
        size_t length = 0;
        BYTE* der = freerdp_certificate_get_der(cards[i]->certificate, &length);
        BOOL added = der && length <= 65536 && CertAddEncodedCertificateToStore(store,
            X509_ASN_ENCODING, der, (DWORD)length, CERT_STORE_ADD_ALWAYS, NULL);
        free(der);
        if (!added) goto done;
    }
    PCCERT_CONTEXT selected = CryptUIDlgSelectCertificateFromStore(store,
        sr_smartcard_window(instance->context), L"Seance smartcard sign-in",
        L"Select a certificate for the verified RDP host.",
        CRYPTUI_SELECT_LOCATION_COLUMN, 0, NULL);
    if (selected) {
        BYTE hash[20]; DWORD length = sizeof(hash);
        if (sr_smartcard_ui_allowed(instance->context) &&
            CertGetCertificateContextProperty(selected, CERT_SHA1_HASH_PROP_ID, hash, &length) && length == 20) {
            for (DWORD i = 0; i < count; i++) {
                if (memcmp(hash, cards[i]->sha1Hash, sizeof(hash)) == 0) {
                    *choice = i; ok = TRUE; break;
                }
            }
        }
        CertFreeCertificateContext(selected);
    }
done:
    CertCloseStore(store, 0);
    return ok;
}

static BOOL request_pin(freerdp* instance, char** username, char** password,
                         char** domain, rdp_auth_reason reason) {
    (void)domain;
    if ((reason != AUTH_NLA && reason != AUTH_SMARTCARD_PIN) || !username ||
        !password || !sr_smartcard_ui_allowed(instance->context)) return FALSE;
    // Missing certificate identity must not turn into current-user SSPI sign-in.
    if (reason == AUTH_NLA && (!*username || !**username)) return FALSE;
    if (*password && **password) return TRUE;
    WCHAR account[CREDUI_MAX_USERNAME_LENGTH + 1] = L"Smartcard PIN";
    WCHAR pin[CREDUI_MAX_PASSWORD_LENGTH + 1] = { 0 };
    WCHAR target[300] = { 0 };
    const char* host = freerdp_settings_get_string(instance->context->settings, FreeRDP_ServerHostname);
    if (!host || ConvertUtf8ToWChar(host, target, ARRAYSIZE(target)) <= 0) return FALSE;
    if (*username && **username && ConvertUtf8ToWChar(*username, account, ARRAYSIZE(account)) <= 0) return FALSE;
    CREDUI_INFOW ui = { 0 };
    ui.cbSize = sizeof(ui); ui.hwndParent = sr_smartcard_window(instance->context);
    ui.pszCaptionText = L"Seance smartcard PIN";
    ui.pszMessageText = L"The PIN is not saved. RDP delegates it to the verified host over the encrypted connection.";
    BOOL save = FALSE;
    DWORD result = CredUIPromptForCredentialsW(&ui, target, NULL, 0, account,
        ARRAYSIZE(account), pin, ARRAYSIZE(pin), &save,
        CREDUI_FLAGS_GENERIC_CREDENTIALS | CREDUI_FLAGS_ALWAYS_SHOW_UI |
        CREDUI_FLAGS_DO_NOT_PERSIST | CREDUI_FLAGS_KEEP_USERNAME);
    char* secret = NULL;
    if (result == NO_ERROR && pin[0] && sr_smartcard_ui_allowed(instance->context))
        secret = ConvertWCharToUtf8Alloc(pin, NULL);
    SecureZeroMemory(pin, sizeof(pin));
    if (!secret) return FALSE;
    if (*password) { SecureZeroMemory(*password, strlen(*password)); free(*password); }
    *password = secret;
    return TRUE;
}

BOOL sr_smartcard_configure(freerdp* instance) {
    rdpSettings* settings = instance->context->settings;
    // Use Windows SSPI explicitly, independent of WINPR_NATIVE_SSPI overrides.
    WCHAR system[MAX_PATH];
    UINT length = GetSystemDirectoryW(system, ARRAYSIZE(system));
    if (!length || length + 14 >= ARRAYSIZE(system)) return FALSE;
    wcscat_s(system, ARRAYSIZE(system), L"\\secur32.dll");
    if (!freerdp_settings_set_string_from_utf16(settings, FreeRDP_SspiModule, system) ||
        !freerdp_settings_set_string(settings, FreeRDP_AuthenticationPackageList, "Kerberos") ||
        !freerdp_settings_set_string(settings, FreeRDP_Password, NULL) ||
        !freerdp_settings_set_bool(settings, FreeRDP_SmartcardLogon, TRUE) ||
        !freerdp_settings_set_bool(settings, FreeRDP_PasswordIsSmartcardPin, TRUE) ||
        !freerdp_settings_set_bool(settings, FreeRDP_SmartcardEmulation, FALSE) ||
        !freerdp_settings_set_bool(settings, FreeRDP_RedirectSmartCards, TRUE)) return FALSE;
    // Let discovery supply identity hints when the operator leaves them blank.
    const char* user = freerdp_settings_get_string(settings, FreeRDP_Username);
    const char* domain = freerdp_settings_get_string(settings, FreeRDP_Domain);
    if (user && !*user && !freerdp_settings_set_string(settings, FreeRDP_Username, NULL)) return FALSE;
    if (domain && !*domain && !freerdp_settings_set_string(settings, FreeRDP_Domain, NULL)) return FALSE;
    instance->ChooseSmartcard = choose_certificate;
    instance->AuthenticateEx = request_pin;
    return TRUE;
}
