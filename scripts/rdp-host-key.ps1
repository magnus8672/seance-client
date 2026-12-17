#Requires -Version 7.0
# Run locally on the Windows RDP host. Reads public certificates only.
$ErrorActionPreference = 'Stop'
Get-ChildItem -LiteralPath 'Cert:\LocalMachine\Remote Desktop' | ForEach-Object {
    $cert = $_
    $key = [System.Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($cert)
    if ($null -eq $key) {
        $key = [System.Security.Cryptography.X509Certificates.ECDsaCertificateExtensions]::GetECDsaPublicKey($cert)
    }
    if ($null -eq $key) { throw 'Unsupported RDP certificate key algorithm' }
    try {
        $hash = [System.Security.Cryptography.SHA256]::HashData($key.ExportSubjectPublicKeyInfo())
        [pscustomobject]@{
            Subject = $cert.Subject
            CertificateThumbprint = $cert.Thumbprint
            PublicKeySha256 = ($hash | ForEach-Object { $_.ToString('X2') }) -join ':'
            NotAfter = $cert.NotAfter
        }
    } finally { $key.Dispose() }
}
