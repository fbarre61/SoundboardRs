//! Raccourcis clavier globaux (actifs même quand la fenêtre n'a pas le focus).
//!
//! - **Windows** : hook clavier bas niveau, installé sur un thread dédié qui pompe ses messages.
//!   Le son est déclenché directement depuis le callback (latence minimale). Windows n'appelle pas
//!   ce hook quand la fenêtre de la soundboard est au premier plan : dans ce cas, les touches sont
//!   lues dans les messages de la fenêtre (sous-classement Win32) et suivent le même chemin.
//! - **Linux (Wayland)** : aucune application ne peut lire le clavier globalement. Les raccourcis
//!   sont déclarés au portail XDG `GlobalShortcuts` (KDE Plasma, GNOME 48+), qui signale leur
//!   activation et leur relâchement. La capture d'un nouveau raccourci se fait dans la fenêtre.
//!
//! Les raccourcis sont toujours enregistrés en codes de touche virtuelle Windows + modificateurs,
//! pour garder un format de configuration unique.

pub mod keys;
#[cfg(any(target_os = "linux", test))]
mod evdev;
#[cfg(target_os = "linux")]
mod portal;

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use crate::audio::AudioEngine;
use crate::model::{PlayMode, PlayOptions};

/// Identifiant d'application (fichier .desktop, app_id Wayland, portail).
pub const APP_ID: &str = "io.github.fbarre61.Soundboard";

/// Vrai quand la capture d'un raccourci doit être alimentée par l'interface : sous Linux avec le
/// portail, l'application ne voit pas le clavier hors de sa fenêtre.
pub fn capture_from_ui() -> bool {
    #[cfg(target_os = "linux")]
    return !evdev::active();
    #[cfg(not(target_os = "linux"))]
    return !cfg!(windows);
}

/// Avertissement à afficher sur le fonctionnement des raccourcis (Linux : repli sur le portail).
static NOTICE: OnceLock<String> = OnceLock::new();

pub fn notice() -> Option<&'static str> {
    NOTICE.get().map(String::as_str)
}

#[derive(Clone)]
pub struct SoundBinding {
    pub sound_id: String,
    pub name: String,
    pub opts: PlayOptions,
}

#[derive(Clone)]
enum Action {
    Sound(SoundBinding),
    StopAll,
}

/// Raccourci tel que déclaré au portail XDG (Linux).
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct PortalShortcut {
    id: String,
    description: String,
    trigger: String,
}

#[cfg_attr(not(windows), allow(dead_code))]
struct HookState {
    engine: Arc<AudioEngine>,
    press: RwLock<HashMap<(u32, u32), Action>>,
    /// Sons en mode Maintien, par touche (le relâchement ignore les modificateurs).
    release: RwLock<HashMap<u32, Vec<String>>>,
    /// Actions par identifiant de raccourci du portail.
    by_id: RwLock<HashMap<String, Action>>,
    pressed: Mutex<HashSet<u32>>,
    capture: Mutex<Option<Sender<(u32, u32)>>>,
    repaint: OnceLock<eframe::egui::Context>,
}

static STATE: OnceLock<HookState> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Active les raccourcis globaux. Retourne une erreur s'ils sont indisponibles.
pub fn install(engine: Arc<AudioEngine>) -> Result<(), String> {
    let state = HookState {
        engine,
        press: RwLock::default(),
        release: RwLock::default(),
        by_id: RwLock::default(),
        pressed: Mutex::default(),
        capture: Mutex::default(),
        repaint: OnceLock::new(),
    };
    if STATE.set(state).is_err() {
        return Ok(());
    }
    platform::start()
}

/// Branche les raccourcis sur la fenêtre principale : rafraîchissement de l'interface après un
/// déclenchement et, sous Windows, lecture des touches quand la fenêtre a le focus.
pub fn attach_window(cc: &eframe::CreationContext<'_>) {
    let Some(s) = STATE.get() else { return };
    let _ = s.repaint.set(cc.egui_ctx.clone());

    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(w)) => platform::watch_window(w.hwnd.get()),
            _ => crate::applog::write("Fenêtre Win32 introuvable : raccourcis inactifs quand la fenêtre a le focus."),
        }
    }
}

fn sound_shortcut_id(sound_id: &str, vk: u32, mods: u32) -> String {
    // La touche fait partie de l'identifiant : le portail mémorise le raccourci choisi par
    // identifiant, un nouvel identifiant lui fait donc reprendre la touche proposée.
    format!("son-{sound_id}-{vk:x}-{mods}")
}

/// Remplace toutes les associations.
pub fn set_bindings(sounds: impl IntoIterator<Item = (u32, u32, SoundBinding)>, stop_all: Option<(u32, u32)>) {
    let Some(s) = STATE.get() else { return };
    let mut press = HashMap::new();
    let mut release: HashMap<u32, Vec<String>> = HashMap::new();
    let mut by_id = HashMap::new();
    let mut portal = Vec::new();

    for (vk, mods, binding) in sounds {
        if vk == 0 {
            continue;
        }
        if binding.opts.mode == PlayMode::Hold {
            release.entry(vk).or_default().push(binding.sound_id.clone());
        }
        let id = sound_shortcut_id(&binding.sound_id, vk, mods);
        portal.push(PortalShortcut {
            id: id.clone(),
            description: format!("Jouer « {} »", binding.name),
            trigger: keys::portal_trigger(vk, mods),
        });
        by_id.insert(id, Action::Sound(binding.clone()));
        press.insert((vk, mods), Action::Sound(binding));
    }
    if let Some((vk, mods)) = stop_all.filter(|(vk, _)| *vk != 0) {
        let id = format!("stop-all-{vk:x}-{mods}");
        portal.push(PortalShortcut {
            id: id.clone(),
            description: "Arrêter tous les sons".into(),
            trigger: keys::portal_trigger(vk, mods),
        });
        by_id.insert(id, Action::StopAll);
        press.insert((vk, mods), Action::StopAll);
    }
    *s.press.write().unwrap_or_else(|e| e.into_inner()) = press;
    *s.release.write().unwrap_or_else(|e| e.into_inner()) = release;
    *s.by_id.write().unwrap_or_else(|e| e.into_inner()) = by_id;
    platform::bindings_changed(portal);
}

/// La prochaine touche (hors modificateurs) est capturée au lieu de déclencher un son.
pub fn begin_capture() -> Option<Receiver<(u32, u32)>> {
    let s = STATE.get()?;
    let (tx, rx) = mpsc::channel();
    *lock(&s.capture) = Some(tx);
    Some(rx)
}

pub fn cancel_capture() {
    if let Some(s) = STATE.get() {
        *lock(&s.capture) = None;
    }
}

pub fn is_capturing() -> bool {
    STATE.get().is_some_and(|s| lock(&s.capture).is_some())
}

/// Touche lue par l'interface pendant une capture (Linux).
pub fn capture_key(vk: u32, mods: u32) {
    let Some(s) = STATE.get() else { return };
    if vk == 0 || keys::is_modifier(vk) {
        return;
    }
    if let Some(tx) = lock(&s.capture).take() {
        let _ = tx.send((vk, mods));
        s.repaint();
    }
}

impl HookState {
    fn repaint(&self) {
        if let Some(ctx) = self.repaint.get() {
            ctx.request_repaint();
        }
    }

    /// Appui sur une touche, vu par le hook ou par la fenêtre (Windows). Les deux sources
    /// partagent l'ensemble `pressed` : un même appui n'est jamais traité deux fois.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn key_down(&self, vk: u32, mods: u32) {
        // `insert` retourne false si la touche est déjà enfoncée : répétition automatique de l'OS.
        // On l'ignore pour qu'un son en mode Maintien ne redémarre pas en boucle.
        if !lock(&self.pressed).insert(vk) || keys::is_modifier(vk) {
            return;
        }
        if let Some(tx) = lock(&self.capture).take() {
            let _ = tx.send((vk, mods));
            self.repaint();
            return;
        }
        let action = self.press.read().unwrap_or_else(|e| e.into_inner()).get(&(vk, mods)).cloned();
        match action {
            Some(Action::Sound(b)) => self.engine.press(&b.sound_id, &b.opts),
            Some(Action::StopAll) => self.engine.stop_all(),
            None => return,
        }
        self.repaint();
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn key_up(&self, vk: u32) {
        if !lock(&self.pressed).remove(&vk) {
            return; // relâchement déjà traité par l'autre source
        }
        let ids = self.release.read().unwrap_or_else(|e| e.into_inner()).get(&vk).cloned();
        if let Some(ids) = ids {
            for id in ids {
                self.engine.release(&id, PlayMode::Hold);
            }
            self.repaint();
        }
    }

    /// Oublie une touche marquée enfoncée (son relâchement a été manqué).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn forget(&self, vk: u32) {
        lock(&self.pressed).remove(&vk);
    }

    /// Raccourci du portail activé (`active`) ou relâché (Linux).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn shortcut(&self, id: &str, active: bool) {
        if lock(&self.capture).is_some() {
            return; // l'utilisateur est en train de choisir une touche
        }
        let action = self.by_id.read().unwrap_or_else(|e| e.into_inner()).get(id).cloned();
        match (action, active) {
            (Some(Action::Sound(b)), true) => self.engine.press(&b.sound_id, &b.opts),
            (Some(Action::Sound(b)), false) => self.engine.release(&b.sound_id, b.opts.mode),
            (Some(Action::StopAll), true) => self.engine.stop_all(),
            _ => return,
        }
        self.repaint();
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{NOTICE, PortalShortcut, evdev, portal};
    use crate::applog;

    /// Lecture directe du clavier si possible (les touches restent utilisables ailleurs), sinon
    /// portail XDG (KDE réserve alors les touches choisies à la soundboard).
    pub fn start() -> Result<(), String> {
        match evdev::start() {
            Ok(()) => Ok(()),
            Err(e) => {
                applog::write(&format!("Lecture directe du clavier impossible : {e} ; repli sur le portail XDG"));
                let _ = NOTICE.set(
                    concat!(
                        "Raccourcis via KDE : les touches choisies sont réservées à la soundboard. ",
                        "Pour qu'elles restent utilisables ailleurs : sudo usermod -aG input $USER, puis reconnectez-vous."
                    )
                    .into(),
                );
                portal::start()
            }
        }
    }

    pub fn bindings_changed(list: Vec<PortalShortcut>) {
        if !evdev::active() {
            portal::bindings_changed(list);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn start() -> Result<(), String> {
        Err("raccourcis globaux non pris en charge sur ce système".into())
    }

    pub fn bindings_changed(_list: Vec<super::PortalShortcut>) {}
}

#[cfg(windows)]
mod platform {
    use std::ptr::null_mut;
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW, TranslateMessage,
        WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{STATE, keys};

    /// Code envoyé à la place de la vraie touche quand un éditeur de méthode d'entrée (IME) la traite.
    const VK_PROCESSKEY: u32 = 0xE5;

    pub fn start() -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || unsafe {
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), GetModuleHandleW(std::ptr::null()), 0);
                if hook.is_null() {
                    let _ = tx.send(Err(format!("SetWindowsHookEx a échoué (erreur {})", std::io::Error::last_os_error())));
                    return;
                }
                let _ = tx.send(Ok(()));
                // Le hook est appelé depuis cette boucle de messages ; elle vit jusqu'à la fin du processus.
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    /// Le hook lit directement les touches : rien à déclarer au système.
    pub fn bindings_changed(_list: Vec<super::PortalShortcut>) {}

    /// Intercepte les messages clavier de la fenêtre principale (à appeler depuis son thread).
    pub fn watch_window(hwnd: isize) {
        let ok = unsafe { SetWindowSubclass(hwnd as HWND, Some(window_proc), 1, 0) };
        if ok == 0 {
            crate::applog::write("SetWindowSubclass a échoué : raccourcis inactifs quand la fenêtre a le focus.");
        }
    }

    fn is_down(vk: i32) -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    }

    fn current_modifiers() -> u32 {
        let mut m = 0;
        if is_down(0x11) {
            m |= keys::MOD_CTRL;
        }
        if is_down(0x12) {
            m |= keys::MOD_ALT;
        }
        if is_down(0x10) {
            m |= keys::MOD_SHIFT;
        }
        if is_down(0x5B) || is_down(0x5C) {
            m |= keys::MOD_WIN;
        }
        m
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            if let Some(state) = STATE.get() {
                let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
                match wparam as u32 {
                    WM_KEYDOWN | WM_SYSKEYDOWN => state.key_down(kb.vkCode, current_modifiers()),
                    WM_KEYUP | WM_SYSKEYUP => state.key_up(kb.vkCode),
                    _ => {}
                }
            }
        }
        unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        if let Some(state) = STATE.get() {
            let vk = wparam as u32;
            match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN if vk != VK_PROCESSKEY => {
                    // Bit 30 de lParam : la touche était déjà enfoncée (répétition automatique).
                    // Un appui neuf efface un éventuel relâchement manqué.
                    if lparam & (1 << 30) == 0 {
                        state.forget(vk);
                    }
                    state.key_down(vk, current_modifiers());
                }
                WM_KEYUP | WM_SYSKEYUP => state.key_up(vk),
                _ => {}
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
}

