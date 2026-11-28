//! Libellés lisibles des touches virtuelles Windows (« Ctrl+F5 »).

pub const MOD_CTRL: u32 = 1;
pub const MOD_ALT: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;

/// Vrai pour Ctrl, Alt, Maj et Windows (touches qui ne peuvent pas être un raccourci seules).
pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5 | 0x5B | 0x5C)
}

pub fn build_label(vk: u32, mods: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (flag, name) in [(MOD_CTRL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")] {
        if mods & flag != 0 {
            parts.push(name.into());
        }
    }
    parts.push(key_text(vk));
    parts.join("+")
}

pub fn key_text(vk: u32) -> String {
    let named = match vk {
        0x30..=0x39 | 0x41..=0x5A => return char::from_u32(vk).unwrap_or('?').to_string(),
        0x60..=0x69 => return format!("Num {}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        0x08 => "Retour",
        0x09 => "Tab",
        0x0D => "Entrée",
        0x13 => "Pause",
        0x14 => "VerrMaj",
        0x1B => "Échap",
        0x20 => "Espace",
        0x21 => "PageHaut",
        0x22 => "PageBas",
        0x23 => "Fin",
        0x24 => "Début",
        0x25 => "Gauche",
        0x26 => "Haut",
        0x27 => "Droite",
        0x28 => "Bas",
        0x2C => "ImprÉcran",
        0x2D => "Inser",
        0x2E => "Suppr",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0x90 => "VerrNum",
        0x91 => "ArrêtDéfil",
        0xAD => "Muet",
        0xAE => "Volume-",
        0xAF => "Volume+",
        0xB0 => "Piste suivante",
        0xB1 => "Piste précédente",
        0xB2 => "Stop média",
        0xB3 => "Lecture/Pause",
        0xBA => "Oem1",
        0xBB => "OemPlus",
        0xBC => "OemComma",
        0xBD => "OemMinus",
        0xBE => "OemPeriod",
        0xBF => "Oem2",
        0xC0 => "²",
        0xDB => "Oem4",
        0xDC => "Oem5",
        0xDD => "Oem6",
        0xDE => "Oem7",
        0xDF => "Oem8",
        0xE2 => "Oem102",
        _ => return format!("0x{vk:02X}"),
    };
    named.to_string()
}

/// Raccourci au format du portail XDG (spécification « shortcuts » de freedesktop) :
/// modificateurs `CTRL`, `ALT`, `SHIFT`, `LOGO` puis nom de touche XKB, ex. `CTRL+SHIFT+F5`.
pub fn portal_trigger(vk: u32, mods: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (flag, name) in [(MOD_CTRL, "CTRL"), (MOD_ALT, "ALT"), (MOD_SHIFT, "SHIFT"), (MOD_WIN, "LOGO")] {
        if mods & flag != 0 {
            parts.push(name.into());
        }
    }
    parts.push(xkb_name(vk));
    parts.join("+")
}

/// Nom XKB (keysym) d'une touche virtuelle Windows.
fn xkb_name(vk: u32) -> String {
    let named = match vk {
        0x30..=0x39 => return char::from_u32(vk).unwrap_or('0').to_string(),
        0x41..=0x5A => return char::from_u32(vk + 0x20).unwrap_or('a').to_string(),
        0x60..=0x69 => return format!("KP_{}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        0x08 => "BackSpace",
        0x09 => "Tab",
        0x0D => "Return",
        0x13 => "Pause",
        0x1B => "Escape",
        0x20 => "space",
        0x21 => "Prior",
        0x22 => "Next",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2C => "Print",
        0x2D => "Insert",
        0x2E => "Delete",
        0x6A => "KP_Multiply",
        0x6B => "KP_Add",
        0x6D => "KP_Subtract",
        0x6E => "KP_Decimal",
        0x6F => "KP_Divide",
        0xAD => "XF86AudioMute",
        0xAE => "XF86AudioLowerVolume",
        0xAF => "XF86AudioRaiseVolume",
        0xB0 => "XF86AudioNext",
        0xB1 => "XF86AudioPrev",
        0xB2 => "XF86AudioStop",
        0xB3 => "XF86AudioPlay",
        0xBA => "semicolon",
        0xBB => "equal",
        0xBC => "comma",
        0xBD => "minus",
        0xBE => "period",
        0xBF => "slash",
        0xC0 => "grave",
        0xDB => "bracketleft",
        0xDC => "backslash",
        0xDD => "bracketright",
        0xDE => "apostrophe",
        _ => return key_text(vk),
    };
    named.to_string()
}

/// Code de touche virtuelle Windows d'une touche egui (capture dans la fenêtre, sous Linux).
#[cfg_attr(windows, allow(dead_code))]
pub fn vk_from_egui(key: eframe::egui::Key) -> Option<u32> {
    use eframe::egui::Key as K;
    let letters = [
        K::A, K::B, K::C, K::D, K::E, K::F, K::G, K::H, K::I, K::J, K::K, K::L, K::M, K::N, K::O, K::P, K::Q, K::R,
        K::S, K::T, K::U, K::V, K::W, K::X, K::Y, K::Z,
    ];
    if let Some(i) = letters.iter().position(|k| *k == key) {
        return Some(0x41 + i as u32);
    }
    let digits = [K::Num0, K::Num1, K::Num2, K::Num3, K::Num4, K::Num5, K::Num6, K::Num7, K::Num8, K::Num9];
    if let Some(i) = digits.iter().position(|k| *k == key) {
        return Some(0x30 + i as u32);
    }
    let fkeys = [
        K::F1, K::F2, K::F3, K::F4, K::F5, K::F6, K::F7, K::F8, K::F9, K::F10, K::F11, K::F12, K::F13, K::F14, K::F15,
        K::F16, K::F17, K::F18, K::F19, K::F20, K::F21, K::F22, K::F23, K::F24,
    ];
    if let Some(i) = fkeys.iter().position(|k| *k == key) {
        return Some(0x70 + i as u32);
    }
    Some(match key {
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Enter => 0x0D,
        K::Escape => 0x1B,
        K::Space => 0x20,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::End => 0x23,
        K::Home => 0x24,
        K::ArrowLeft => 0x25,
        K::ArrowUp => 0x26,
        K::ArrowRight => 0x27,
        K::ArrowDown => 0x28,
        K::Insert => 0x2D,
        K::Delete => 0x2E,
        K::Semicolon => 0xBA,
        K::Equals | K::Plus => 0xBB,
        K::Comma => 0xBC,
        K::Minus => 0xBD,
        K::Period => 0xBE,
        K::Slash => 0xBF,
        K::Backtick => 0xC0,
        K::OpenBracket => 0xDB,
        K::Backslash => 0xDC,
        K::CloseBracket => 0xDD,
        K::Quote => 0xDE,
        _ => return None,
    })
}

/// Touche virtuelle Windows d'un code de touche Linux (evdev, `KEY_*`), d'après sa position sur un
/// clavier QWERTY. Les lettres sont ensuite corrigées selon la disposition réelle (AZERTY…).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn vk_from_evdev(code: u16) -> u32 {
    const LETTERS: [(u16, u8); 26] = [
        (16, b'Q'), (17, b'W'), (18, b'E'), (19, b'R'), (20, b'T'), (21, b'Y'), (22, b'U'), (23, b'I'), (24, b'O'),
        (25, b'P'), (30, b'A'), (31, b'S'), (32, b'D'), (33, b'F'), (34, b'G'), (35, b'H'), (36, b'J'), (37, b'K'),
        (38, b'L'), (44, b'Z'), (45, b'X'), (46, b'C'), (47, b'V'), (48, b'B'), (49, b'N'), (50, b'M'),
    ];
    if let Some((_, c)) = LETTERS.iter().find(|(k, _)| *k == code) {
        return u32::from(*c);
    }
    match code {
        1 => 0x1B,
        2..=10 => 0x31 + u32::from(code - 2), // 1 – 9
        11 => 0x30,
        12 => 0xBD,
        13 => 0xBB,
        14 => 0x08,
        15 => 0x09,
        26 => 0xDB,
        27 => 0xDD,
        28 | 96 => 0x0D,
        29 => 0xA2,
        39 => 0xBA,
        40 => 0xDE,
        41 => 0xC0,
        42 => 0xA0,
        43 => 0xDC,
        51 => 0xBC,
        52 => 0xBE,
        53 => 0xBF,
        54 => 0xA1,
        55 => 0x6A,
        56 => 0xA4,
        57 => 0x20,
        58 => 0x14,
        59..=68 => 0x70 + u32::from(code - 59), // F1 – F10
        69 => 0x90,
        70 => 0x91,
        71 => 0x67,
        72 => 0x68,
        73 => 0x69,
        74 => 0x6D,
        75 => 0x64,
        76 => 0x65,
        77 => 0x66,
        78 => 0x6B,
        79 => 0x61,
        80 => 0x62,
        81 => 0x63,
        82 => 0x60,
        83 => 0x6E,
        86 => 0xE2,
        87 => 0x7A,
        88 => 0x7B,
        97 => 0xA3,
        98 => 0x6F,
        99 => 0x2C,
        100 => 0xA5,
        102 => 0x24,
        103 => 0x26,
        104 => 0x21,
        105 => 0x25,
        106 => 0x27,
        107 => 0x23,
        108 => 0x28,
        109 => 0x22,
        110 => 0x2D,
        111 => 0x2E,
        113 => 0xAD,
        114 => 0xAE,
        115 => 0xAF,
        119 => 0x13,
        125 => 0x5B,
        126 => 0x5C,
        163 => 0xB0,
        164 => 0xB3,
        165 => 0xB1,
        166 => 0xB2,
        183..=194 => 0x7C + u32::from(code - 183), // F13 – F24
        _ => 0,
    }
}

#[cfg_attr(windows, allow(dead_code))]
pub fn mods_from_egui(m: eframe::egui::Modifiers) -> u32 {
    let mut out = 0;
    if m.ctrl {
        out |= MOD_CTRL;
    }
    if m.alt {
        out |= MOD_ALT;
    }
    if m.shift {
        out |= MOD_SHIFT;
    }
    if m.mac_cmd {
        out |= MOD_WIN;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_triggers() {
        assert_eq!(portal_trigger(0x46, MOD_CTRL), "CTRL+f");
        assert_eq!(portal_trigger(0x74, MOD_CTRL | MOD_SHIFT), "CTRL+SHIFT+F5");
        assert_eq!(portal_trigger(0x63, MOD_WIN), "LOGO+KP_3");
        assert_eq!(portal_trigger(0x20, MOD_ALT), "ALT+space");
    }

    #[test]
    fn egui_keys() {
        use eframe::egui::Key;
        assert_eq!(vk_from_egui(Key::A), Some(0x41));
        assert_eq!(vk_from_egui(Key::Num7), Some(0x37));
        assert_eq!(vk_from_egui(Key::F9), Some(0x78));
        assert_eq!(vk_from_egui(Key::Escape), Some(0x1B));
        let m = eframe::egui::Modifiers { ctrl: true, shift: true, ..Default::default() };
        assert_eq!(mods_from_egui(m), MOD_CTRL | MOD_SHIFT);
    }

    #[test]
    fn labels() {
        assert_eq!(build_label(0x31, MOD_CTRL), "Ctrl+1");
        assert_eq!(build_label(0x74, MOD_CTRL | MOD_SHIFT), "Ctrl+Shift+F5");
        assert_eq!(build_label(0x41, 0), "A");
        assert_eq!(build_label(0x63, MOD_ALT | MOD_WIN), "Alt+Win+Num 3");
        assert_eq!(key_text(0x1B), "Échap");
        assert_eq!(key_text(0xFE), "0xFE");
    }

    #[test]
    fn evdev_codes() {
        assert_eq!(vk_from_evdev(16), 0x51); // KEY_Q
        assert_eq!(vk_from_evdev(25), 0x50); // KEY_P
        assert_eq!(vk_from_evdev(2), 0x31); // KEY_1
        assert_eq!(vk_from_evdev(11), 0x30); // KEY_0
        assert_eq!(vk_from_evdev(59), 0x70); // KEY_F1
        assert_eq!(vk_from_evdev(88), 0x7B); // KEY_F12
        assert_eq!(vk_from_evdev(194), 0x87); // KEY_F24
        assert_eq!(vk_from_evdev(82), 0x60); // KEY_KP0
        assert!(is_modifier(vk_from_evdev(29)) && is_modifier(vk_from_evdev(100)) && is_modifier(vk_from_evdev(125)));
        assert_eq!(vk_from_evdev(0x110), 0, "boutons de souris ignorés");
    }

    #[test]
    fn modifiers() {
        assert!(is_modifier(0x11));
        assert!(is_modifier(0xA3));
        assert!(!is_modifier(0x41));
    }
}
