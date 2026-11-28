//! Raccourcis globaux sous Linux via le portail XDG `org.freedesktop.portal.GlobalShortcuts`
//! (KDE Plasma, GNOME 48+, Hyprland…).
//!
//! Le portail mémorise les touches par identifiant de raccourci ; l'utilisateur peut les modifier
//! dans les paramètres du bureau (KDE : Configuration du système › Raccourcis).

use std::sync::OnceLock;

use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{APP_ID, PortalShortcut, STATE};
use crate::applog;

static TX: OnceLock<UnboundedSender<Vec<PortalShortcut>>> = OnceLock::new();

pub fn start() -> Result<(), String> {
    let (tx, rx) = unbounded_channel();
    let _ = TX.set(tx);
    std::thread::Builder::new()
        .name("portal".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => return applog::write(&format!("Runtime du portail : {e}")),
            };
            if let Err(e) = rt.block_on(run(rx)) {
                applog::write(&format!("Raccourcis globaux (portail XDG) indisponibles : {e}"));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn bindings_changed(list: Vec<PortalShortcut>) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(list);
    }
}

async fn run(mut rx: UnboundedReceiver<Vec<PortalShortcut>>) -> ashpd::Result<()> {
    // Une application non empaquetée (hors Flatpak) doit annoncer son identifiant, sinon le
    // portail ne sait pas à qui rattacher les raccourcis. Ignoré par les anciens portails.
    match ashpd::AppID::try_from(APP_ID) {
        Ok(app_id) => {
            if let Err(e) = ashpd::register_host_app(app_id).await {
                applog::write(&format!("Enregistrement auprès du portail : {e}"));
            }
        }
        Err(e) => applog::write(&format!("Identifiant d'application invalide : {e}")),
    }

    let proxy = GlobalShortcuts::new().await?;
    let activated = proxy.receive_activated().await?;
    let deactivated = proxy.receive_deactivated().await?;
    futures_util::pin_mut!(activated, deactivated);

    let mut session = None;
    let mut current: Option<Vec<PortalShortcut>> = None;
    loop {
        tokio::select! {
            list = rx.recv() => {
                let Some(mut list) = list else { break };
                // Plusieurs changements rapprochés : seul le dernier compte.
                while let Ok(newer) = rx.try_recv() {
                    list = newer;
                }
                if current.as_ref() == Some(&list) {
                    continue;
                }
                if let Some(old) = session.take() {
                    let _ = ashpd::desktop::Session::close(&old).await;
                }
                if !list.is_empty() {
                    let s = proxy.create_session().await?;
                    let shortcuts: Vec<NewShortcut> = list
                        .iter()
                        .map(|p| NewShortcut::new(p.id.clone(), p.description.clone()).preferred_trigger(Some(p.trigger.as_str())))
                        .collect();
                    // KDE peut demander une confirmation à l'utilisateur la première fois.
                    match proxy.bind_shortcuts(&s, &shortcuts, None).await.and_then(|r| r.response()) {
                        Ok(bound) => applog::write(&format!("{} raccourci(s) enregistré(s) auprès du portail", bound.shortcuts().len())),
                        Err(e) => applog::write(&format!("Enregistrement des raccourcis refusé : {e}")),
                    }
                    session = Some(s);
                }
                current = Some(list);
            }
            Some(a) = activated.next() => {
                if let Some(state) = STATE.get() {
                    state.shortcut(a.shortcut_id(), true);
                }
            }
            Some(d) = deactivated.next() => {
                if let Some(state) = STATE.get() {
                    state.shortcut(d.shortcut_id(), false);
                }
            }
        }
    }
    Ok(())
}
