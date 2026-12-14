/// Modifier state passed from the GPUI key event into the VT encoder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Encodes a GPUI keystroke into VT100/xterm bytes for the PTY.
///
/// Handles `Ctrl+C`, `Ctrl+D`, `Ctrl+Z`, arrows (honoring `APP_CURSOR` for fullscreen TUIs),
/// `Home`/`End`/`PageUp`/`PageDown`/`Insert`/`Delete`, `F1`–`F12`, `Alt` prefixing,
/// and UTF-8 character input.
pub fn encode_key(
    key: &str,
    key_char: Option<&str>,
    mods: KeyModifiers,
    app_cursor: bool,
) -> Option<Vec<u8>> {
    // 1. Ctrl combinations (e.g., Ctrl+C -> 0x03, Ctrl+D -> 0x04, Ctrl+L -> 0x0C).
    if mods.control && !mods.alt {
        if key.len() == 1 {
            let b = key.as_bytes()[0].to_ascii_lowercase();
            match b {
                b'a'..=b'z' => return Some(vec![b - b'a' + 1]),
                b'[' | b'3' => return Some(vec![0x1b]),
                b'\\' | b'4' => return Some(vec![0x1c]),
                b']' | b'5' => return Some(vec![0x1d]),
                b'^' | b'6' => return Some(vec![0x1e]),
                b'_' | b'7' => return Some(vec![0x1f]),
                b' ' | b'@' | b'2' => return Some(vec![0x00]),
                _ => {}
            }
        }
        if key == "space" {
            return Some(vec![0x00]);
        }
    }

    let csi_mod = xterm_modifier_code(mods);

    // 2. Special / navigation / function keys.
    let encoded: Option<Vec<u8>> = match key {
        "enter" => Some(vec![b'\r']),
        "backspace" => {
            if mods.alt {
                Some(vec![0x1b, 0x7f])
            } else {
                Some(vec![0x7f])
            }
        }
        "tab" => {
            if mods.shift {
                Some(b"\x1b[Z".to_vec())
            } else {
                Some(vec![b'\t'])
            }
        }
        "escape" => Some(vec![0x1b]),
        "space" => Some(if mods.alt {
            vec![0x1b, b' ']
        } else {
            vec![b' ']
        }),
        "up" => Some(encode_cursor_key(b'A', csi_mod, app_cursor)),
        "down" => Some(encode_cursor_key(b'B', csi_mod, app_cursor)),
        "right" => Some(encode_cursor_key(b'C', csi_mod, app_cursor)),
        "left" => Some(encode_cursor_key(b'D', csi_mod, app_cursor)),
        "home" => Some(encode_cursor_key(b'H', csi_mod, app_cursor)),
        "end" => Some(encode_cursor_key(b'F', csi_mod, app_cursor)),
        "insert" => Some(encode_tilde_key(2, csi_mod)),
        "delete" => Some(encode_tilde_key(3, csi_mod)),
        "pageup" => Some(encode_tilde_key(5, csi_mod)),
        "pagedown" => Some(encode_tilde_key(6, csi_mod)),
        "f1" => Some(encode_ss3_or_csi(b'P', csi_mod)),
        "f2" => Some(encode_ss3_or_csi(b'Q', csi_mod)),
        "f3" => Some(encode_ss3_or_csi(b'R', csi_mod)),
        "f4" => Some(encode_ss3_or_csi(b'S', csi_mod)),
        "f5" => Some(encode_tilde_key(15, csi_mod)),
        "f6" => Some(encode_tilde_key(17, csi_mod)),
        "f7" => Some(encode_tilde_key(18, csi_mod)),
        "f8" => Some(encode_tilde_key(19, csi_mod)),
        "f9" => Some(encode_tilde_key(20, csi_mod)),
        "f10" => Some(encode_tilde_key(21, csi_mod)),
        "f11" => Some(encode_tilde_key(23, csi_mod)),
        "f12" => Some(encode_tilde_key(24, csi_mod)),
        _ => None,
    };

    if encoded.is_some() {
        return encoded;
    }

    // 3. Printable UTF-8 character input (optionally Alt-prefixed).
    if let Some(text) = key_char.filter(|t| !t.is_empty()) {
        if mods.alt && !mods.control {
            let mut buf = Vec::with_capacity(text.len() + 1);
            buf.push(0x1b);
            buf.extend_from_slice(text.as_bytes());
            return Some(buf);
        }
        if !mods.control {
            return Some(text.as_bytes().to_vec());
        }
    }

    None
}

/// Mouse buttons forwarded to fullscreen TUI programs when terminal mouse mode is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

/// Returns true when a keystroke represents plain printable text (or `space`) without `Ctrl`/`Alt`
/// modifiers and should flow through the platform IME / `EntityInputHandler::replace_text_in_range`
/// instead of being eagerly consumed in `on_key_down`.
pub fn is_plain_text_key(key: &str, key_char: Option<&str>, mods: KeyModifiers) -> bool {
    if mods.control || mods.alt {
        return false;
    }
    if key == "space" {
        return true;
    }
    if matches!(
        key,
        "enter"
            | "backspace"
            | "tab"
            | "escape"
            | "up"
            | "down"
            | "right"
            | "left"
            | "home"
            | "end"
            | "insert"
            | "delete"
            | "pageup"
            | "pagedown"
            | "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
    ) {
        return false;
    }
    key_char.is_some_and(|s| !s.is_empty() && !s.chars().all(|c| c.is_control()))
}

/// Encodes a mouse press, release, motion, or wheel event in SGR (1006) or X10 normal mode.
/// `col_0` and `row_0` are 0-based terminal viewport coordinates.
pub fn encode_mouse_event(
    button: TerminalMouseButton,
    col_0: usize,
    row_0: usize,
    pressed: bool,
    motion: bool,
    mods: KeyModifiers,
    sgr: bool,
) -> Option<Vec<u8>> {
    let mut cb: u8 = match button {
        TerminalMouseButton::Left => 0,
        TerminalMouseButton::Middle => 1,
        TerminalMouseButton::Right => 2,
        TerminalMouseButton::WheelUp => 64,
        TerminalMouseButton::WheelDown => 65,
    };
    if !pressed
        && !sgr
        && !matches!(
            button,
            TerminalMouseButton::WheelUp | TerminalMouseButton::WheelDown
        )
    {
        cb = 3;
    }
    if mods.shift {
        cb |= 4;
    }
    if mods.alt {
        cb |= 8;
    }
    if mods.control {
        cb |= 16;
    }
    if motion {
        cb |= 32;
    }

    let col_1 = col_0.saturating_add(1);
    let row_1 = row_0.saturating_add(1);

    if sgr {
        let suffix = if pressed
            || motion
            || matches!(
                button,
                TerminalMouseButton::WheelUp | TerminalMouseButton::WheelDown
            ) {
            'M'
        } else {
            'm'
        };
        Some(format!("\x1b[<{cb};{col_1};{row_1}{suffix}").into_bytes())
    } else if col_1 <= 223 && row_1 <= 223 {
        Some(vec![
            0x1b,
            b'[',
            b'M',
            32u8.saturating_add(cb),
            32u8.saturating_add(col_1 as u8),
            32u8.saturating_add(row_1 as u8),
        ])
    } else {
        None
    }
}

/// Encodes clipboard text for terminal paste, wrapping in bracketed paste escapes when enabled.
pub fn encode_bracketed_paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut out = Vec::with_capacity(text.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

fn xterm_modifier_code(mods: KeyModifiers) -> Option<u8> {
    let mut code = 1u8;
    if mods.shift {
        code += 1;
    }
    if mods.alt {
        code += 2;
    }
    if mods.control {
        code += 4;
    }
    (code > 1).then_some(code)
}

fn encode_cursor_key(final_byte: u8, csi_mod: Option<u8>, app_cursor: bool) -> Vec<u8> {
    if let Some(m) = csi_mod {
        format!("\x1b[1;{m}{}", final_byte as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', final_byte]
    } else {
        vec![0x1b, b'[', final_byte]
    }
}

fn encode_ss3_or_csi(final_byte: u8, csi_mod: Option<u8>) -> Vec<u8> {
    if let Some(m) = csi_mod {
        format!("\x1b[1;{m}{}", final_byte as char).into_bytes()
    } else {
        vec![0x1b, b'O', final_byte]
    }
}

fn encode_tilde_key(num: u8, csi_mod: Option<u8>) -> Vec<u8> {
    if let Some(m) = csi_mod {
        format!("\x1b[{num};{m}~").into_bytes()
    } else {
        format!("\x1b[{num}~").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ctrl_c_and_navigation_keys() {
        let ctrl = KeyModifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(encode_key("c", Some("c"), ctrl, false), Some(vec![0x03]));
        assert_eq!(encode_key("d", Some("d"), ctrl, false), Some(vec![0x04]));

        let none = KeyModifiers::default();
        assert_eq!(
            encode_key("up", None, none, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(encode_key("up", None, none, true), Some(b"\x1bOA".to_vec()));
        assert_eq!(
            encode_key("left", None, ctrl, false),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_bracketed_paste("hello", true),
            b"\x1b[200~hello\x1b[201~".to_vec()
        );
    }

    #[test]
    fn encodes_sgr_and_x10_mouse_events() {
        let none = KeyModifiers::default();
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Left, 4, 2, true, false, none, true),
            Some(b"\x1b[<0;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Left, 4, 2, false, false, none, true),
            Some(b"\x1b[<0;5;3m".to_vec())
        );
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::WheelUp, 0, 0, true, false, none, true),
            Some(b"\x1b[<64;1;1M".to_vec())
        );
        let ctrl = KeyModifiers {
            control: true,
            ..Default::default()
        };
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Right, 1, 1, true, true, ctrl, true),
            Some(b"\x1b[<50;2;2M".to_vec())
        );
        assert_eq!(
            encode_mouse_event(TerminalMouseButton::Left, 0, 0, true, false, none, false),
            Some(vec![0x1b, b'[', b'M', 32, 33, 33])
        );
    }

    #[test]
    fn classifies_plain_text_keys_separately_from_control_and_nav_keys() {
        let none = KeyModifiers::default();
        let ctrl = KeyModifiers {
            control: true,
            ..Default::default()
        };
        assert!(is_plain_text_key("a", Some("a"), none));
        assert!(is_plain_text_key("space", Some(" "), none));
        assert!(!is_plain_text_key("c", Some("c"), ctrl));
        assert!(!is_plain_text_key("enter", None, none));
        assert!(!is_plain_text_key("up", None, none));
        assert!(!is_plain_text_key("f1", None, none));
    }
}
