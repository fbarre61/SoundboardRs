//! Raccourcis globaux sous Linux par lecture directe du clavier (`/dev/input/event*`).
//!
//! Contrairement au portail XDG (KDE réserve la touche pour l'application : un raccourci sur
//! « P » empêche alors d'écrire « p » ailleurs), les touches sont seulement **écoutées** : jamais
//! capturées (pas d'`EVIOCGRAB`), elles arrivent normalement aux autres applications, comme avec
//! le hook clavier de Windows.
//!
//! Il faut le droit de lire `/dev/input` : être membre du groupe `input`
//! (`sudo usermod -aG input $USER`, puis se reconnecter). Sinon, retour au portail.
//!
//! Les codes evdev désignent des positions physiques (QWERTY) : les lettres sont traduites selon
//! la disposition du clavier (AZERTY…) avec libxkbcommon, pour que « A » reste « A ». Sous KDE,
//! la disposition active est suivie (D-Bus `org.kde.keyboard`) quand l'utilisateur en change.

#[cfg(target_os = "linux")]
pub use io::{active, start};

/// Le périphérique a-t-il des touches de clavier ? `caps` est le contenu de
/// `/sys/class/input/eventN/device/capabilities/key` : des mots hexadécimaux de 64 bits, le plus
/// significatif en premier.
fn is_keyboard(caps: &str) -> bool {
    let words: Vec<u64> = caps.split_whitespace().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
    let has = |code: usize| {
        let (word, bit) = (code / 64, code % 64);
        words.len() > word && words[words.len() - 1 - word] & (1 << bit) != 0
    };
    // Échap, Q, A, Espace, Entrée ou le pavé numérique : exclut souris et manettes.
    [1, 16, 30, 57, 28, 82].iter().filter(|&&c| has(c)).count() >= 2
}

/// Disposition XKB (modèle, disposition, variante, options). Vide = valeur par défaut de libxkbcommon.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rmlvo {
    model: String,
    layout: String,
    variant: String,
    options: String,
}

/// Une disposition par élément de la liste (`fr,us` + `oss,` → `fr` `oss`, puis `us`), dans
/// l'ordre de KDE : son index de disposition active y renvoie.
fn split_layouts(layouts: &str, variants: &str, model: &str, options: &str) -> Vec<Rmlvo> {
    let variants: Vec<&str> = variants.split(',').collect();
    layouts
        .split(',')
        .map(str::trim)
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
        .map(|(i, l)| Rmlvo {
            model: model.trim().to_string(),
            layout: l.to_string(),
            variant: variants.get(i).map_or("", |v| v.trim()).to_string(),
            options: options.trim().to_string(),
        })
        .collect()
}

/// `~/.config/kxkbrc` (dispositions choisies dans les paramètres de KDE).
fn parse_kxkbrc(text: &str) -> Vec<Rmlvo> {
    let mut in_layout = false;
    let (mut layouts, mut variants, mut model, mut options) = ("", "", "", "");
    let mut used = true;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_layout = line == "[Layout]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_layout) else { continue };
        match key.trim() {
            "LayoutList" => layouts = value,
            "VariantList" => variants = value,
            "Model" => model = value,
            "Options" => options = value,
            "Use" => used = value.trim() == "true",
            _ => {}
        }
    }
    if used { split_layouts(layouts, variants, model, options) } else { Vec::new() }
}

/// `/etc/X11/xorg.conf.d/00-keyboard.conf` (écrit par `localectl set-x11-keymap`).
fn parse_xorg_keyboard(text: &str) -> Vec<Rmlvo> {
    let (mut layouts, mut variants, mut model, mut options) = ("", "", "", "");
    for line in text.lines() {
        let parts: Vec<&str> = line.split('"').collect();
        if parts.len() < 4 || !parts[0].trim().eq_ignore_ascii_case("Option") {
            continue;
        }
        let value = parts[3];
        match parts[1] {
            "XkbLayout" => layouts = value,
            "XkbVariant" => variants = value,
            "XkbModel" => model = value,
            "XkbOptions" => options = value,
            _ => {}
        }
    }
    split_layouts(layouts, variants, model, options)
}

#[cfg(target_os = "linux")]
mod io {
    use std::collections::{HashMap, HashSet};
    use std::ffi::CString;
    use std::fs::File;
    use std::io::Read;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use super::{Rmlvo, is_keyboard, parse_kxkbrc, parse_xorg_keyboard};
    use crate::applog;
    use crate::hotkeys::{STATE, keys, lock};

    const EV_KEY: u16 = 1;

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    /// Périphériques en cours de lecture.
    static OPEN: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
    /// Modificateurs enfoncés (codes evdev), tous claviers confondus.
    static HELD: Mutex<Option<HashSet<u16>>> = Mutex::new(None);
    /// Touches enfoncées : code evdev → touche virtuelle envoyée à l'appui, pour relâcher la même
    /// même si la disposition change entre-temps.
    static DOWN: Mutex<Option<HashMap<u16, u32>>> = Mutex::new(None);
    /// Dispositions configurées et, pour chacune, table code evdev → touche virtuelle Windows.
    static LAYOUTS: Mutex<Option<(Vec<Rmlvo>, Vec<Vec<u32>>)>> = Mutex::new(None);
    /// Index de la disposition active (KDE) dans `LAYOUTS`.
    static CURRENT: AtomicUsize = AtomicUsize::new(0);

    pub fn active() -> bool {
        ACTIVE.load(Ordering::Relaxed)
    }

    /// Démarre la lecture des claviers ; erreur si aucun n'est lisible.
    pub fn start() -> Result<(), String> {
        let found = keyboards();
        if found.is_empty() {
            return Err("aucun clavier trouvé dans /dev/input".into());
        }
        let mut opened = Vec::new();
        let mut denied = false;
        for path in found {
            match File::open(&path) {
                Ok(f) => opened.push((path, f)),
                Err(e) => denied |= e.kind() == std::io::ErrorKind::PermissionDenied,
            }
        }
        if opened.is_empty() {
            return Err(if denied {
                "lecture de /dev/input refusée (l'utilisateur n'est pas dans le groupe « input »)".into()
            } else {
                "aucun clavier lisible dans /dev/input".into()
            });
        }
        reload_layouts();
        crate::runtime::get().spawn(async {
            if let Err(e) = follow_kde_layout().await {
                applog::write(&format!("Disposition active de KDE non suivie : {e}"));
            }
        });
        applog::write(&format!("Raccourcis globaux : lecture directe de {} clavier(s) (/dev/input)", opened.len()));
        for (path, f) in opened {
            spawn_reader(path, f);
        }
        ACTIVE.store(true, Ordering::Relaxed);
        // Claviers branchés après le démarrage.
        let _ = std::thread::Builder::new().name("evdev-scan".into()).spawn(|| loop {
            std::thread::sleep(Duration::from_secs(3));
            // Dispositions modifiées dans les paramètres.
            reload_layouts();
            for path in keyboards() {
                if lock(&OPEN).as_ref().is_some_and(|s| s.contains(&path)) {
                    continue;
                }
                if let Ok(f) = File::open(&path) {
                    applog::write(&format!("Nouveau clavier : {}", path.display()));
                    spawn_reader(path, f);
                }
            }
        });
        Ok(())
    }

    fn keyboards() -> Vec<PathBuf> {
        let Ok(dir) = std::fs::read_dir("/dev/input") else { return Vec::new() };
        let mut out: Vec<PathBuf> = dir
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
            .filter(|e| {
                let caps = format!("/sys/class/input/{}/device/capabilities/key", e.file_name().to_string_lossy());
                std::fs::read_to_string(caps).is_ok_and(|c| is_keyboard(&c))
            })
            .map(|e| e.path())
            .collect();
        out.sort();
        out
    }

    fn spawn_reader(path: PathBuf, mut file: File) {
        lock(&OPEN).get_or_insert_default().insert(path.clone());
        let name = format!("evdev-{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let spawned = std::thread::Builder::new().name(name).spawn(move || {
            let mut buf = [0u8; size_of::<libc::input_event>()];
            // S'arrête quand le clavier est débranché (erreur de lecture).
            while file.read_exact(&mut buf).is_ok() {
                // SAFETY : le noyau écrit des `input_event` complets ; lecture non alignée du tampon.
                let ev: libc::input_event = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
                if ev.type_ == EV_KEY {
                    key_event(ev.code, ev.value);
                }
            }
            lock(&OPEN).get_or_insert_default().remove(&path);
        });
        if spawned.is_err() {
            applog::write("Création d'un thread de lecture clavier impossible");
        }
    }

    fn key_event(code: u16, value: i32) {
        let Some(state) = STATE.get() else { return };
        match value {
            1 => {
                let vk = current_vk(code);
                if vk == 0 {
                    return;
                }
                lock(&DOWN).get_or_insert_default().insert(code, vk);
                let mods = {
                    let mut held = lock(&HELD);
                    let held = held.get_or_insert_default();
                    if keys::is_modifier(vk) {
                        held.insert(code);
                    }
                    modifiers(held)
                };
                state.key_down(vk, mods);
            }
            0 => {
                lock(&HELD).get_or_insert_default().remove(&code);
                let vk = lock(&DOWN).get_or_insert_default().remove(&code);
                if let Some(vk) = vk {
                    state.key_up(vk);
                }
            }
            _ => {} // 2 = répétition automatique
        }
    }

    /// Touche virtuelle d'un code evdev dans la disposition active.
    fn current_vk(code: u16) -> u32 {
        let layouts = lock(&LAYOUTS);
        let Some((_, maps)) = layouts.as_ref() else { return keys::vk_from_evdev(code) };
        let map = maps.get(CURRENT.load(Ordering::Relaxed)).or(maps.first());
        map.and_then(|m| m.get(usize::from(code)).copied()).unwrap_or(0)
    }

    /// Relit les dispositions configurées ; ne recalcule les tables que si elles ont changé.
    fn reload_layouts() {
        let mut list = user_layouts();
        if list.is_empty() {
            list.push(Rmlvo::default());
        }
        if lock(&LAYOUTS).as_ref().is_some_and(|(old, _)| *old == list) {
            return;
        }
        applog::write(&format!("Dispositions du clavier : {list:?}"));
        let maps = list.iter().map(build_map).collect();
        *lock(&LAYOUTS) = Some((list, maps));
    }

    fn set_current(index: u32) {
        let index = index as usize;
        if CURRENT.swap(index, Ordering::Relaxed) != index {
            let name = lock(&LAYOUTS).as_ref().and_then(|(l, _)| l.get(index).map(|r| format!("{} {}", r.layout, r.variant)));
            applog::write(&format!("Disposition active : n° {index} {}", name.unwrap_or_default().trim_end()));
        }
    }

    /// Suit la disposition active de KDE (raccourci Meta+Alt+K, icône de la barre des tâches…).
    async fn follow_kde_layout() -> ashpd::zbus::Result<()> {
        use ashpd::zbus;
        use futures_util::StreamExt;

        let conn = zbus::Connection::session().await?;
        let proxy = zbus::Proxy::new(&conn, "org.kde.keyboard", "/Layouts", "org.kde.KeyboardLayouts").await?;
        let mut changed = proxy.receive_signal("layoutChanged").await?;
        let mut list_changed = proxy.receive_signal("layoutListChanged").await?;
        set_current(proxy.call("getLayout", &()).await?);
        loop {
            tokio::select! {
                Some(msg) = changed.next() => {
                    if let Ok(index) = msg.body().deserialize::<u32>() {
                        set_current(index);
                    }
                }
                Some(_) = list_changed.next() => {
                    // kxkbrc vient d'être réécrit par les paramètres de KDE.
                    reload_layouts();
                    if let Ok(index) = proxy.call::<_, _, u32>("getLayout", &()).await {
                        set_current(index);
                    }
                }
                else => break,
            }
        }
        Ok(())
    }

    fn modifiers(held: &HashSet<u16>) -> u32 {
        let any = |codes: [u16; 2]| codes.iter().any(|c| held.contains(c));
        let mut m = 0;
        if any([29, 97]) {
            m |= keys::MOD_CTRL;
        }
        if any([56, 100]) {
            m |= keys::MOD_ALT;
        }
        if any([42, 54]) {
            m |= keys::MOD_SHIFT;
        }
        if any([125, 126]) {
            m |= keys::MOD_WIN;
        }
        m
    }

    /// Table code evdev → touche virtuelle, lettres corrigées selon la disposition du clavier.
    fn build_map(rmlvo: &Rmlvo) -> Vec<u32> {
        let mut map: Vec<u32> = (0..256u16).map(keys::vk_from_evdev).collect();
        match layout_letters(rmlvo) {
            Some(letters) => {
                // Les lettres déplacées par la disposition (A ↔ Q en AZERTY…) remplacent la position QWERTY.
                for vk in map.iter_mut().filter(|vk| (0x41..=0x5A).contains(*vk)) {
                    *vk = 0;
                }
                for (code, vk) in letters {
                    if (0x41..=0x5A).contains(&vk) || map[code] == 0 {
                        map[code] = vk;
                    }
                }
            }
            None => applog::write(&format!("Disposition {rmlvo:?} inconnue : lettres lues en QWERTY")),
        }
        map
    }

    /// Lettres (et ponctuation) produites par chaque touche (sans modificateur) dans une disposition.
    fn layout_letters(rmlvo: &Rmlvo) -> Option<Vec<(usize, u32)>> {
        use xkbcommon_dl::{xkb_context_flags, xkb_keymap_compile_flags, xkb_rule_names};

        let xkb = xkbcommon_dl::xkbcommon_option()?;
        let cstr = |s: &str| CString::new(s).ok().filter(|c| !c.as_bytes().is_empty());
        let (model, layout, variant, options) = (cstr(&rmlvo.model), cstr(&rmlvo.layout), cstr(&rmlvo.variant), cstr(&rmlvo.options));
        let ptr = |c: &Option<CString>| c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let names = xkb_rule_names {
            rules: std::ptr::null(),
            model: ptr(&model),
            layout: ptr(&layout),
            variant: ptr(&variant),
            options: ptr(&options),
        };
        // SAFETY : appels libxkbcommon documentés ; chaque objet créé est libéré avant de sortir.
        unsafe {
            let ctx = (xkb.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if ctx.is_null() {
                return None;
            }
            let keymap = (xkb.xkb_keymap_new_from_names)(ctx, &names, xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS);
            if keymap.is_null() {
                (xkb.xkb_context_unref)(ctx);
                return None;
            }
            let mut out = Vec::new();
            for code in 1..256usize {
                let mut syms: *const u32 = std::ptr::null();
                // Codes XKB = codes evdev + 8.
                let n = (xkb.xkb_keymap_key_get_syms_by_level)(keymap, code as u32 + 8, 0, 0, &mut syms);
                if n > 0 && !syms.is_null() {
                    match *syms {
                        s @ 0x61..=0x7A => out.push((code, s - 0x20)),
                        s @ 0x41..=0x5A => out.push((code, s)),
                        // Ponctuation : seulement pour les touches libérées par une lettre (« , » en AZERTY).
                        0x2C => out.push((code, 0xBC)),
                        0x2E => out.push((code, 0xBE)),
                        0x3B => out.push((code, 0xBA)),
                        0x2D => out.push((code, 0xBD)),
                        0x3D => out.push((code, 0xBB)),
                        0x2F => out.push((code, 0xBF)),
                        _ => {}
                    }
                }
            }
            (xkb.xkb_keymap_unref)(keymap);
            (xkb.xkb_context_unref)(ctx);
            Some(out)
        }
    }

    /// Dispositions de KDE, sinon celles du système ; vide = variables `XKB_DEFAULT_*` ou « us ».
    fn user_layouts() -> Vec<Rmlvo> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        let kde = config.and_then(|c| std::fs::read_to_string(c.join("kxkbrc")).ok()).map(|t| parse_kxkbrc(&t)).unwrap_or_default();
        if !kde.is_empty() {
            return kde;
        }
        std::fs::read_to_string("/etc/X11/xorg.conf.d/00-keyboard.conf").map(|t| parse_xorg_keyboard(&t)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_capabilities() {
        // Clavier complet (extrait réel) et souris (boutons uniquement, codes ≥ 0x110).
        let keyboard = "1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe";
        let mouse = "1f0000 0 0 0 0";
        assert!(is_keyboard(keyboard));
        assert!(!is_keyboard(mouse));
        assert!(!is_keyboard(""));
    }

    #[test]
    fn kde_layout() {
        let text = "[$Version]\nupdate_info=kxkb.upd\n\n[Layout]\nDisplayNames=,\nLayoutList=fr,us\nModel=pc105\nUse=true\nVariantList=oss,\n";
        let r = parse_kxkbrc(text);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].layout.as_str(), r[0].variant.as_str(), r[0].model.as_str()), ("fr", "oss", "pc105"));
        assert_eq!((r[1].layout.as_str(), r[1].variant.as_str(), r[1].model.as_str()), ("us", "", "pc105"));
        assert_eq!(parse_kxkbrc("[Layout]\nLayoutList=fr,de\n")[1].variant, "", "variantes absentes");
        assert!(parse_kxkbrc("[Layout]\nLayoutList=fr\nUse=false\n").is_empty());
        assert!(parse_kxkbrc("[Other]\nLayoutList=fr\n").is_empty());
    }

    #[test]
    fn xorg_layout() {
        let text = "Section \"InputClass\"\n        Identifier \"system-keyboard\"\n        MatchIsKeyboard \"on\"\n        Option \"XkbLayout\" \"fr\"\n        Option \"XkbVariant\" \"azerty\"\nEndSection\n";
        let r = parse_xorg_keyboard(text);
        assert_eq!((r[0].layout.as_str(), r[0].variant.as_str()), ("fr", "azerty"));
        assert!(parse_xorg_keyboard("Section \"InputClass\"\nEndSection\n").is_empty());
    }
}
