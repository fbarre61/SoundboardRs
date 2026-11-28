//! Runtime tokio unique de l'application (Linux).
//!
//! ashpd garde une seule connexion D-Bus pour tout le processus : elle doit vivre sur un runtime
//! qui tourne jusqu'à la fermeture (raccourcis globaux, dialogues de fichiers, accessibilité).

use std::sync::OnceLock;

use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

pub fn get() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tokio")
            .enable_all()
            .build()
            .expect("création du runtime tokio")
    })
}
