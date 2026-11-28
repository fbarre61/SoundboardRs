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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn modifiers() {
        assert!(is_modifier(0x11));
        assert!(is_modifier(0xA3));
        assert!(!is_modifier(0x41));
    }
}
