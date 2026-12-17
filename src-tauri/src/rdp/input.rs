//! Browser physical keys and MCP X11 keysyms to RDP Set-1 scan codes.
use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};

pub fn scan_code(code: &str) -> Option<u16> {
    Some(match code {
        "Escape" => 0x01,
        "Digit1" => 0x02,
        "Digit2" => 0x03,
        "Digit3" => 0x04,
        "Digit4" => 0x05,
        "Digit5" => 0x06,
        "Digit6" => 0x07,
        "Digit7" => 0x08,
        "Digit8" => 0x09,
        "Digit9" => 0x0a,
        "Digit0" => 0x0b,
        "Minus" => 0x0c,
        "Equal" => 0x0d,
        "Backspace" => 0x0e,
        "Tab" => 0x0f,
        "KeyQ" => 0x10,
        "KeyW" => 0x11,
        "KeyE" => 0x12,
        "KeyR" => 0x13,
        "KeyT" => 0x14,
        "KeyY" => 0x15,
        "KeyU" => 0x16,
        "KeyI" => 0x17,
        "KeyO" => 0x18,
        "KeyP" => 0x19,
        "BracketLeft" => 0x1a,
        "BracketRight" => 0x1b,
        "Enter" => 0x1c,
        "ControlLeft" => 0x1d,
        "KeyA" => 0x1e,
        "KeyS" => 0x1f,
        "KeyD" => 0x20,
        "KeyF" => 0x21,
        "KeyG" => 0x22,
        "KeyH" => 0x23,
        "KeyJ" => 0x24,
        "KeyK" => 0x25,
        "KeyL" => 0x26,
        "Semicolon" => 0x27,
        "Quote" => 0x28,
        "Backquote" => 0x29,
        "ShiftLeft" => 0x2a,
        "Backslash" => 0x2b,
        "KeyZ" => 0x2c,
        "KeyX" => 0x2d,
        "KeyC" => 0x2e,
        "KeyV" => 0x2f,
        "KeyB" => 0x30,
        "KeyN" => 0x31,
        "KeyM" => 0x32,
        "Comma" => 0x33,
        "Period" => 0x34,
        "Slash" => 0x35,
        "ShiftRight" => 0x36,
        "NumpadMultiply" => 0x37,
        "AltLeft" => 0x38,
        "Space" => 0x39,
        "CapsLock" => 0x3a,
        "F1" => 0x3b,
        "F2" => 0x3c,
        "F3" => 0x3d,
        "F4" => 0x3e,
        "F5" => 0x3f,
        "F6" => 0x40,
        "F7" => 0x41,
        "F8" => 0x42,
        "F9" => 0x43,
        "F10" => 0x44,
        "F11" => 0x57,
        "F12" => 0x58,
        "NumLock" => 0x45,
        "ScrollLock" => 0x46,
        "Numpad7" => 0x47,
        "Numpad8" => 0x48,
        "Numpad9" => 0x49,
        "NumpadSubtract" => 0x4a,
        "Numpad4" => 0x4b,
        "Numpad5" => 0x4c,
        "Numpad6" => 0x4d,
        "NumpadAdd" => 0x4e,
        "Numpad1" => 0x4f,
        "Numpad2" => 0x50,
        "Numpad3" => 0x51,
        "Numpad0" => 0x52,
        "NumpadDecimal" => 0x53,
        "NumpadEnter" => 0x11c,
        "ControlRight" => 0x11d,
        "NumpadDivide" => 0x135,
        "AltRight" => 0x138,
        "Home" => 0x147,
        "ArrowUp" => 0x148,
        "PageUp" => 0x149,
        "ArrowLeft" => 0x14b,
        "ArrowRight" => 0x14d,
        "End" => 0x14f,
        "ArrowDown" => 0x150,
        "PageDown" => 0x151,
        "Insert" => 0x152,
        "Delete" => 0x153,
        "MetaLeft" => 0x15b,
        "MetaRight" => 0x15c,
        "ContextMenu" => 0x15d,
        _ => return None,
    })
}

pub fn keysym_scan(key: u32) -> Option<u16> {
    let code = match key {
        0xff08 => "Backspace",
        0xff09 => "Tab",
        0xff0d => "Enter",
        0xff1b => "Escape",
        0xffff => "Delete",
        0xff50 => "Home",
        0xff51 => "ArrowLeft",
        0xff52 => "ArrowUp",
        0xff53 => "ArrowRight",
        0xff54 => "ArrowDown",
        0xff55 => "PageUp",
        0xff56 => "PageDown",
        0xff57 => "End",
        0xff63 => "Insert",
        0xffe1 => "ShiftLeft",
        0xffe2 => "ShiftRight",
        0xffe3 => "ControlLeft",
        0xffe4 => "ControlRight",
        0xffe9 => "AltLeft",
        0xffea => "AltRight",
        0xffeb => "MetaLeft",
        0xffec => "MetaRight",
        0xffe5 => "CapsLock",
        0x20 => "Space",
        0xffbe..=0xffc9 => return scan_code(&format!("F{}", key - 0xffbe + 1)),
        0x41..=0x5a | 0x61..=0x7a => {
            return scan_code(&format!("Key{}", (key as u8 as char).to_ascii_uppercase()))
        }
        0x30..=0x39 => return scan_code(&format!("Digit{}", key as u8 as char)),
        _ => return None,
    };
    scan_code(code)
}

pub fn scan_event(scan: u16, down: bool) -> FastPathInputEvent {
    let mut flags = if down {
        KeyboardFlags::empty()
    } else {
        KeyboardFlags::RELEASE
    };
    if scan & 0x100 != 0 {
        flags |= KeyboardFlags::EXTENDED;
    }
    FastPathInputEvent::KeyboardEvent(flags, scan as u8)
}

pub fn unicode_events(key: u32, down: bool) -> Vec<FastPathInputEvent> {
    let key = if key & 0xff00_0000 == 0x0100_0000 {
        key & 0x00ff_ffff
    } else {
        key
    };
    let Some(ch) = char::from_u32(key) else {
        return Vec::new();
    };
    let mut buf = [0; 2];
    let flags = if down {
        KeyboardFlags::empty()
    } else {
        KeyboardFlags::RELEASE
    };
    ch.encode_utf16(&mut buf)
        .iter()
        .map(|u| FastPathInputEvent::UnicodeKeyboardEvent(flags, *u))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_and_extended_keys() {
        assert_eq!(keysym_scan('c' as u32), Some(0x2e));
        assert_eq!(keysym_scan(0xffff), Some(0x153));
        assert_eq!(scan_code("ControlRight"), Some(0x11d));
        assert!(
            matches!(scan_event(0x153,false),FastPathInputEvent::KeyboardEvent(f,0x53) if f.contains(KeyboardFlags::EXTENDED|KeyboardFlags::RELEASE))
        );
    }
    #[test]
    fn unicode_surrogates_and_invalid_scalars() {
        assert_eq!(unicode_events(0x0101_f600, true).len(), 2);
        assert!(unicode_events(0x11_0000, true).is_empty());
    }
}
