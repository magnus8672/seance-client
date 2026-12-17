//! Authentication selection is backend policy, not an inference from empty passwords.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    #[default]
    Password,
    Smartcard,
}

pub fn validate(
    mode: AuthMode,
    host: &str,
    password: Option<&str>,
    consent: bool,
    native_supported: bool,
) -> Result<(), &'static str> {
    match mode {
        AuthMode::Password if consent => Err("Smartcard permission requires smartcard authentication"),
        AuthMode::Password => Ok(()),
        AuthMode::Smartcard if !native_supported => Err("Smartcard sign-in requires the Windows FreeRDP build"),
        AuthMode::Smartcard if !consent => Err("Approve smartcard access for this connection before signing in"),
        AuthMode::Smartcard if password.is_some() => Err("Enter the smartcard PIN only in the native Windows prompt"),
        AuthMode::Smartcard if host.parse::<std::net::IpAddr>().is_ok() || host.contains(':') ||
            !host.contains('.') => Err("Smartcard sign-in requires the host's domain DNS name, not an IP address or short name"),
        AuthMode::Smartcard => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn smartcard_requires_explicit_supported_consent_and_no_renderer_secret() {
        let host = "desktop.lab.example";
        assert!(validate(AuthMode::Smartcard, host, None, true, true).is_ok());
        assert!(validate(AuthMode::Smartcard, host, None, false, true).is_err());
        assert!(validate(AuthMode::Smartcard, host, None, true, false).is_err());
        assert!(validate(AuthMode::Smartcard, host, Some("123456"), true, true).is_err());
        assert!(validate(AuthMode::Smartcard, host, Some(""), true, true).is_err());
        for host in ["10.7.11.70", "::1", "[::1]", "tower"] {
            assert!(validate(AuthMode::Smartcard, host, None, true, true).is_err());
        }
        assert!(validate(AuthMode::Password, host, Some("password"), false, false).is_ok());
        assert!(validate(AuthMode::Password, host, Some("password"), true, true).is_err());
    }
}
