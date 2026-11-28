//! Recherche de mises à jour : dernière release publiée sur GitHub.
//!
//! On lit la redirection de `…/releases/latest` (vers `…/releases/tag/vX.Y.Z`) sans la suivre :
//! une seule petite requête, sans passer par l'API GitHub et sa limite de requêtes.

pub mod install;

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;

/// Version de ce binaire (celle de Cargo.toml).
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const REPO_URL: &str = "https://github.com/fbarre61/SoundboardRs";
/// Délai entre deux recherches automatiques.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(12 * 3600);

/// Version plus récente que celle-ci, publiée sur GitHub.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// Ex. « 0.2.0 » (sans le « v » du tag).
    pub version: String,
    /// Page de la release.
    pub url: String,
}

/// `Ok(None)` : déjà à jour.
pub type CheckResult = Result<Option<Release>, String>;

/// État affiché dans l'interface.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    UpToDate,
    Available(Release),
    Failed(String),
}

impl State {
    pub fn from_result(result: CheckResult) -> Self {
        match result {
            Ok(Some(r)) => State::Available(r),
            Ok(None) => State::UpToDate,
            Err(e) => State::Failed(e),
        }
    }
}

/// Lance une recherche en arrière-plan ; le résultat arrive sur le canal retourné.
pub fn spawn_check(ctx: egui::Context) -> Receiver<CheckResult> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        let result = check();
        match &result {
            Ok(Some(r)) => crate::applog::write(&format!("Mise à jour disponible : {} (installée : {CURRENT})", r.version)),
            Ok(None) => {}
            Err(e) => crate::applog::write(&format!("Recherche de mise à jour : {e}")),
        }
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        crate::applog::write(&format!("Recherche de mise à jour : thread impossible : {e}"));
    }
    rx
}

fn check() -> CheckResult {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(format!("soundboard-rs/{CURRENT}"))
        .build()
        .into();
    let response = agent.head(format!("{REPO_URL}/releases/latest")).call().map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_redirection() {
        // 200 sans redirection : aucune release publiée.
        return if status.is_success() { Ok(None) } else { Err(format!("réponse HTTP {status}")) };
    }
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or("redirection sans adresse")?;
    let tag = tag_from_location(location).ok_or_else(|| format!("adresse inattendue : {location}"))?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    Ok(is_newer(version, CURRENT).then(|| Release {
        version: version.to_string(),
        url: format!("{REPO_URL}/releases/tag/{tag}"),
    }))
}

/// `…/releases/tag/v0.2.0` → `v0.2.0`.
fn tag_from_location(location: &str) -> Option<&str> {
    let (_, tag) = location.split_once("/releases/tag/")?;
    let tag = tag.split(['?', '#', '/']).next()?;
    (!tag.is_empty()).then_some(tag)
}

/// « X.Y.Z » ; `None` pour tout autre format (préversions comprises).
fn parse(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("0.2.0-beta", "0.1.0"));
        assert!(!is_newer("0.2", "0.1.0"));
    }

    #[test]
    fn reads_tag_from_redirect() {
        let base = "https://github.com/fbarre61/SoundboardRs/releases/tag/";
        assert_eq!(tag_from_location(&format!("{base}v0.2.0")), Some("v0.2.0"));
        assert_eq!(tag_from_location(&format!("{base}v0.2.0?x=1")), Some("v0.2.0"));
        assert_eq!(tag_from_location("https://github.com/fbarre61/SoundboardRs/releases"), None);
        assert_eq!(tag_from_location(base), None);
    }

    /// Interroge vraiment GitHub : `cargo test -- --ignored live_check --nocapture`.
    #[test]
    #[ignore]
    fn live_check() {
        let result = check();
        println!("installée {CURRENT} → {result:?}");
        assert!(result.is_ok());
    }
}
