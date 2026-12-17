//! X11 keysyms for the remote screen's `key` and `type_text` actions.
//!
//! Apple's Screen Sharing server reads modifiers differently once a session
//! signs in with Apple Remote Desktop: Command is `Hyper_L` and Option is
//! `Meta_L`. Every remote session here signs in that way, so `cmd` and `alt`
//! map to those keysyms. RoyalVNCKit, the client Coven Remote uses against
//! real Macs, applies the same remapping (`VNCKeyCode.commandForARD`,
//! `optionForARD`).

pub(crate) const XK_BACKSPACE: u32 = 0xff08;
pub(crate) const XK_TAB: u32 = 0xff09;
pub(crate) const XK_RETURN: u32 = 0xff0d;
pub(crate) const XK_ESCAPE: u32 = 0xff1b;
pub(crate) const XK_HOME: u32 = 0xff50;
pub(crate) const XK_LEFT: u32 = 0xff51;
pub(crate) const XK_UP: u32 = 0xff52;
pub(crate) const XK_RIGHT: u32 = 0xff53;
pub(crate) const XK_DOWN: u32 = 0xff54;
pub(crate) const XK_PAGE_UP: u32 = 0xff55;
pub(crate) const XK_PAGE_DOWN: u32 = 0xff56;
pub(crate) const XK_END: u32 = 0xff57;
pub(crate) const XK_INSERT: u32 = 0xff63;
pub(crate) const XK_F1: u32 = 0xffbe;
pub(crate) const XK_SHIFT_L: u32 = 0xffe1;
pub(crate) const XK_CONTROL_L: u32 = 0xffe3;
pub(crate) const XK_CAPS_LOCK: u32 = 0xffe5;
/// Option, under Apple Remote Desktop sign-in.
pub(crate) const XK_META_L: u32 = 0xffe7;
/// Command, under Apple Remote Desktop sign-in.
pub(crate) const XK_HYPER_L: u32 = 0xffed;
pub(crate) const XK_DELETE: u32 = 0xffff;

/// The most characters one `type_text` action may send.
pub(crate) const MAX_TYPED_CHARS: usize = 10_000;

/// One key going down (`true`) or up (`false`).
pub(crate) type KeyStroke = (bool, u32);

/// The keysym for one character, as typed text.
pub(crate) fn char_keysym(ch: char) -> Result<u32, String> {
    let code = u32::from(ch);
    match code {
        0x0a | 0x0d => Ok(XK_RETURN),
        0x09 => Ok(XK_TAB),
        // Latin-1 keysyms equal their code points.
        0x20..=0x7e | 0xa0..=0xff => Ok(code),
        0x00..=0x1f | 0x7f..=0x9f => Err(format!(
            "The remote screen cannot type the control character U+{code:04X}."
        )),
        // X11's Unicode keysym range.
        _ => Ok(0x0100_0000 | code),
    }
}

/// The keysym for one named key such as `Return`, `cmd`, `F5` or `a`.
pub(crate) fn key_name(name: &str) -> Result<u32, String> {
    let mut chars = name.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return char_keysym(only);
    }
    let lower = name.to_ascii_lowercase();
    let keysym = match lower.as_str() {
        "ctrl" | "control" => XK_CONTROL_L,
        "shift" => XK_SHIFT_L,
        "alt" | "option" | "opt" => XK_META_L,
        "super" | "meta" | "win" | "cmd" | "command" => XK_HYPER_L,
        "return" | "enter" => XK_RETURN,
        "escape" | "esc" => XK_ESCAPE,
        "tab" => XK_TAB,
        "backspace" => XK_BACKSPACE,
        "delete" | "del" => XK_DELETE,
        "insert" => XK_INSERT,
        "home" => XK_HOME,
        "end" => XK_END,
        "pageup" | "page_up" => XK_PAGE_UP,
        "pagedown" | "page_down" => XK_PAGE_DOWN,
        "up" => XK_UP,
        "down" => XK_DOWN,
        "left" => XK_LEFT,
        "right" => XK_RIGHT,
        "space" => 0x20,
        "capslock" | "caps_lock" => XK_CAPS_LOCK,
        other => match other.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 1..=12) => XK_F1 + n - 1,
            _ => return Err(format!("Unknown key name: '{name}'")),
        },
    };
    Ok(keysym)
}

/// The strokes for an xdotool-style sequence such as `cmd+shift+s`: each
/// modifier goes down in order, the last key goes down and up, and the
/// modifiers come up in reverse. `cmd++` presses Command and `+`.
pub(crate) fn key_sequence(sequence: &str) -> Result<Vec<KeyStroke>, String> {
    let trimmed = sequence.trim();
    let (modifiers, last): (Vec<&str>, &str) = if trimmed == "+" {
        (Vec::new(), "+")
    } else if let Some(prefix) = trimmed.strip_suffix("++") {
        (
            prefix
                .split('+')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect(),
            "+",
        )
    } else {
        let mut parts: Vec<&str> = trimmed
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        match parts.pop() {
            Some(last) => (parts, last),
            None => return Err("Empty key sequence".to_string()),
        }
    };
    let held = modifiers
        .iter()
        .map(|name| key_name(name))
        .collect::<Result<Vec<u32>, String>>()?;
    let last = key_name(last)?;
    let mut strokes = Vec::with_capacity(held.len() * 2 + 2);
    strokes.extend(held.iter().map(|&keysym| (true, keysym)));
    strokes.push((true, last));
    strokes.push((false, last));
    strokes.extend(held.iter().rev().map(|&keysym| (false, keysym)));
    Ok(strokes)
}

/// The strokes that type `text`: each character goes down and up. A `\r\n`
/// pair is one Return. Nothing is planned if any character cannot be typed.
pub(crate) fn text_strokes(text: &str) -> Result<Vec<KeyStroke>, String> {
    let count = text.chars().count();
    if count > MAX_TYPED_CHARS {
        return Err(format!(
            "type_text accepts at most {MAX_TYPED_CHARS} characters at a time; this text has {count}."
        ));
    }
    let mut strokes = Vec::with_capacity(count * 2);
    let mut after_cr = false;
    for ch in text.chars() {
        if ch == '\n' && after_cr {
            after_cr = false;
            continue;
        }
        after_cr = ch == '\r';
        let keysym = char_keysym(ch)?;
        strokes.push((true, keysym));
        strokes.push((false, keysym));
    }
    Ok(strokes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_follow_apple_remote_desktop() {
        assert_eq!(key_name("cmd").unwrap(), 0xffed);
        assert_eq!(key_name("Command").unwrap(), 0xffed);
        assert_eq!(key_name("alt").unwrap(), 0xffe7);
        assert_eq!(key_name("option").unwrap(), 0xffe7);
        assert_eq!(key_name("ctrl").unwrap(), 0xffe3);
        assert_eq!(key_name("shift").unwrap(), 0xffe1);
    }

    #[test]
    fn named_and_single_character_keys() {
        assert_eq!(key_name("Return").unwrap(), 0xff0d);
        assert_eq!(key_name("F1").unwrap(), 0xffbe);
        assert_eq!(key_name("f12").unwrap(), 0xffc9);
        assert_eq!(key_name("a").unwrap(), 0x61);
        assert_eq!(key_name("A").unwrap(), 0x41);
        assert_eq!(key_name("f").unwrap(), 0x66);
        assert_eq!(key_name("é").unwrap(), 0xe9);
        assert_eq!(key_name("€").unwrap(), 0x0100_20ac);
        assert!(key_name("f13").is_err());
        assert!(key_name("hyperdrive").is_err());
    }

    #[test]
    fn chords_press_in_order_and_release_in_reverse() {
        assert_eq!(
            key_sequence("cmd+shift+s").unwrap(),
            vec![
                (true, 0xffed),
                (true, 0xffe1),
                (true, 0x73),
                (false, 0x73),
                (false, 0xffe1),
                (false, 0xffed),
            ]
        );
        assert_eq!(
            key_sequence("Return").unwrap(),
            vec![(true, 0xff0d), (false, 0xff0d)]
        );
        assert_eq!(
            key_sequence("cmd++").unwrap(),
            vec![(true, 0xffed), (true, 0x2b), (false, 0x2b), (false, 0xffed)]
        );
        assert_eq!(
            key_sequence("+").unwrap(),
            vec![(true, 0x2b), (false, 0x2b)]
        );
        assert!(key_sequence("").is_err());
        assert!(key_sequence("cmd+nope").is_err());
    }

    #[test]
    fn text_is_typed_character_by_character() {
        assert_eq!(
            text_strokes("Hi\r\n!").unwrap(),
            vec![
                (true, 0x48),
                (false, 0x48),
                (true, 0x69),
                (false, 0x69),
                (true, 0xff0d),
                (false, 0xff0d),
                (true, 0x21),
                (false, 0x21),
            ]
        );
        assert!(text_strokes("bell\u{7}").is_err());
        assert!(text_strokes(&"x".repeat(MAX_TYPED_CHARS + 1)).is_err());
    }
}
