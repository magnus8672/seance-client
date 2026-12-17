# RDP Smartcard Qualification Lab

Status: experimental Windows FreeRDP implementation, not yet live-qualified.
This lab tests ordinary hardware-backed PIV/smartcard sign-in and redirection.
It does not require a Seance server, custom credential provider, FIDO2,
WebAuthn, Windows Hello integration, or a particular security-key model.

## Topology

Use an isolated test domain on the available ESXi infrastructure. These names
are examples, not machines Seance has provisioned:

| Machine | Role |
| --- | --- |
| `dc01.lab.seance.test` | Patched Windows Server AD DS, DNS and KDC. |
| `ca01.lab.seance.test` | Enterprise AD CS issuing CA. A single lab root is sufficient for this test, not a production PKI architecture recommendation. |
| `rdp01.lab.seance.test` | Domain-joined Windows Pro/Enterprise or Windows Server, RDP and NLA enabled. |
| `client01.lab.seance.test` | Domain-joined Windows test client running mstsc and the native Seance release, with a spare PIV key locally attached. |

Use the VM console with USB passthrough, or a physical test client. Avoid a
nested RDP connection into the test client: it introduces a second smartcard
redirection layer and makes initial failures ambiguous. Use a nonprivileged
test account with Remote Desktop logon rights. Keep a separate recovery admin.
Do not join or reconfigure an everyday machine automatically for this test.

## Provisioning Checklist

1. Establish working domain DNS, time synchronization, and client access to the
   KDC. Connect to the RDP target by its real FQDN, not `10.7.11.70` or an alias
   without the corresponding service principal. Seance deliberately rejects
   IP addresses and short names in this experimental smartcard mode.
2. Install the supported Windows smartcard minidriver for the chosen PIV key.
   Use a spare key and lab identity. Generate its private key on the device;
   do not export a PFX, reset an existing key, or overwrite a working credential.
   For ordinary PIV, slot 9a is the authentication slot. RSA 2048 is a useful
   first interoperability baseline; ECC can be a separate qualification row.
3. Issue a user certificate suitable for Windows smartcard logon, with the
   appropriate Smart Card Logon and Client Authentication EKUs and UPN SAN.
   Use current strong certificate mapping, normally the AD CS SID security
   extension, or a supported strong explicit mapping. A UPN alone is not a
   substitute for current domain-controller strong-binding requirements.
4. Enroll suitable domain-controller/KDC certificates, commonly through the
   Kerberos Authentication template. Establish the required chain and NTAuth
   trust, and make certificate revocation locations reachable by the parties
   performing validation. Follow the Microsoft requirements linked below.
5. Prove smartcard sign-in using Microsoft's `mstsc.exe` from the same test
   client, with the same card, account and target FQDN, while NLA remains on.
   Resolve PKI, domain and driver problems here before testing Seance.

Do not work around a failure by disabling NLA, certificate strong mapping,
revocation checks, or host trust. Do not put a PIN in chat, command-line
arguments, screenshots, saved connection files, or diagnostic logs.

## Seance Test

Build with `scripts/build-rdp-native.ps1`, then follow the release steps
in `native/rdp/README.md`. The default IronRDP build does not support smartcards.

1. Select RDP, then **Smartcard (experimental)** and the target's FQDN.
2. Leave username blank to use certificate identity hints, or provide the
   intended account when necessary. The password field is absent.
3. Explicitly approve local smartcard use for this connection. Approval is not
   saved and must be renewed after reconnect or target changes.
4. Independently verify and approve the host-key fingerprint on first contact.
   The certificate chooser and PIN callback require that host verification.
5. Select the certificate in Windows' native chooser when multiple suitable
   certificates exist. One suitable certificate may be selected automatically.
   Enter the PIN only in the native local credential dialog.
6. Verify the remote account, a responsive desktop, window movement, audio,
   lock/unlock behavior, and card availability in the remote session.

Classic CredSSP smartcard authentication delegates the PIN to the verified
remote host over encryption. The private key stays on the hardware card.
Redirection authorizes the remote host to use local smartcards; this is not a
per-application or per-reader access boundary. Use only a trusted test host and
attach only the test key during initial qualification. Background tabs can
retain smartcard access until disconnected; muting audio does not revoke it.

## Acceptance Matrix

Record Windows builds, minidriver and card firmware versions, Seance build,
certificate algorithm and template, target FQDN, outcome, and numeric errors.
Keep PINs, private keys, certificate dumps and account-identifying screenshots
out of shared evidence. Each row is pending until observed:

| Test | Required result |
| --- | --- |
| Same setup succeeds in mstsc | Establishes the baseline independently of Seance. |
| Initial Seance sign-in | Correct account; NLA remains enabled; confirm Kerberos in Windows authentication events rather than inferring it from the UI badge. |
| No card / no suitable certificate | Clear failure; no password or logged-in-user fallback. |
| Chooser or PIN cancellation | No remote session; no credential retained for retry. |
| Host-key mismatch or rejected first-use trust | No PIN callback and no authentication. |
| Bad PIN | At most one controlled attempt after checking the spare key's retry count; no automatic retry loop. Never intentionally block the key. |
| Card removal / reinsertion | No hang; explicit failure or recovery; do not assume removal locks an already-authenticated session without host policy. |
| Multiple suitable certificates | Native selection chooses the intended identity; cancellation remains safe. |
| Expired / revoked throwaway lab certificate | Authentication fails under normal Windows validation policy. |
| DNS / KDC unavailable | Failure without disabling NLA or falling back to NTLM/password. |
| Lock / unlock and reconnect | Expected Windows behavior, fresh Seance redirection consent after reconnect. |
| Disconnect / tab switch | Disconnect stops session access; tab switch alone does not. Test teardown while a card operation is pending. |
| Saved profile / password regression | Mode is saved without PIN or consent; ordinary password sessions expose no smartcard device and retain working graphics/audio/input. |

Native modal dialogs and smartcard drivers are not forcibly interrupted by a
connection deadline. Cancellation prevents continuation when a dialog returns,
but the operator may need to dismiss it. Driver stalls, malicious-host fuzzing,
reader-specific authorization and process isolation remain hardening work.

## What This Does Not Change

The directory and CA are dependencies of the Windows smartcard environment
being accessed through raw RDP. They are not new dependencies of Seance's own
host identity or connectivity, which remain self-contained.

## Primary References

- [Microsoft smartcard certificate requirements](https://learn.microsoft.com/en-us/windows/security/identity-protection/smart-cards/smart-card-certificate-requirements-and-enumeration)
- [Microsoft smartcards and Remote Desktop Services](https://learn.microsoft.com/en-us/windows/security/identity-protection/smart-cards/smart-card-and-remote-desktop-services)
- [Microsoft strong certificate mapping changes, KB5014754](https://support.microsoft.com/en-us/servicing/os/windows-server/2022/05/kb5014754-certificate-based-authentication-changes-on-windows-domain-controllers)
- [Yubico Windows minidriver enrollment](https://docs.yubico.com/software/yubikey/tools/minidriver/md_self-enroll.html)
- [Yubico PIV application and slots](https://docs.yubico.com/hardware/yubikey/yk-tech-manual/yk5-apps-piv.html)
