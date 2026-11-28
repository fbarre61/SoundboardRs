//! Installation d'une mise à jour, dans le format avec lequel l'application a été installée :
//!
//! - Windows, MSI (`%LOCALAPPDATA%\Programs\Soundboard`) : nouveau MSI lancé après la fermeture ;
//! - Windows, exe portable : l'exe est remplacé (l'ancien est renommé en `.old`) ;
//! - Linux, AppImage (`$APPIMAGE`) : le fichier est remplacé ;
//! - Linux, paquet Arch `soundboard-rs` : `pkexec pacman -U`.
//!
//! Chaque téléchargement est vérifié avant d'être installé : `SHA256SUMS.txt` doit être signé
//! par la clé de `packaging/minisign.pub` pour cette version exacte, et le fichier doit avoir
//! l'empreinte SHA-256 qui y figure. L'exécutable en cours n'est jamais modifié sur place :
//! le nouveau fichier est écrit à côté puis renommé. L'application est relancée une fois
//! fermée (jamais deux instances en même temps : micro virtuel, raccourcis).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;
use sha2::{Digest, Sha256};

use super::REPO_URL;

/// Clé publique minisign (deuxième ligne du fichier).
const PUBLIC_KEY_FILE: &str = include_str!("../../packaging/minisign.pub");
/// Taille maximale acceptée pour un téléchargement.
const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;

/// Façon dont cette copie a été installée.
#[derive(Clone, Debug, PartialEq)]
// Chaque système n'utilise que ses propres variantes.
#[allow(dead_code)]
pub enum Method {
    /// Installée par le MSI.
    Msi,
    /// Exe Windows lancé tel quel.
    Portable(PathBuf),
    /// AppImage : chemin du fichier `.AppImage`.
    AppImage(PathBuf),
    /// Paquet Arch `soundboard-rs`.
    Pacman,
    /// Mise à jour à faire à la main ; la raison est affichée.
    Manual(String),
}

impl Method {
    pub fn can_install(&self) -> bool {
        !matches!(self, Method::Manual(_))
    }

    /// Nom du fichier de la release pour cette méthode.
    fn asset(&self, version: &str) -> Option<String> {
        let name = match self {
            Method::Msi => "windows-x86_64.msi",
            Method::Portable(_) => "windows-x86_64.exe",
            Method::AppImage(_) => "linux-x86_64.AppImage",
            Method::Pacman => "linux-x86_64.pkg.tar.zst",
            Method::Manual(_) => return None,
        };
        Some(format!("soundboard-{version}-{name}"))
    }
}

/// Repère comment cette copie a été installée.
pub fn detect() -> Method {
    let Ok(exe) = std::env::current_exe() else {
        return Method::Manual("emplacement de l'exécutable inconnu".into());
    };
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    if std::env::consts::ARCH != "x86_64" {
        return Method::Manual("versions publiées pour x86_64 uniquement".into());
    }
    if exe.components().any(|c| c.as_os_str() == "target") {
        return Method::Manual("version de développement (cargo)".into());
    }
    detect_platform(exe)
}

/// Exécutable installé par le MSI (packaging/windows/soundboard.wxs).
fn msi_exe() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join("Soundboard").join("soundboard.exe"))
}

#[cfg(windows)]
fn detect_platform(exe: PathBuf) -> Method {
    let installed = msi_exe().and_then(|p| fs::canonicalize(p).ok());
    if installed.is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(exe.as_os_str())) {
        Method::Msi
    } else {
        Method::Portable(exe)
    }
}

#[cfg(target_os = "linux")]
fn detect_platform(exe: PathBuf) -> Method {
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Method::AppImage(PathBuf::from(appimage));
    }
    if exe != Path::new("/usr/bin/soundboard-rs") {
        return Method::Manual("installation non reconnue".into());
    }
    let owner = Command::new("pacman").args(["-Qqo", "/usr/bin/soundboard-rs"]).stderr(Stdio::null()).output();
    match owner.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()) {
        Some(p) if p == "soundboard-rs" => Method::Pacman,
        Some(p) if p == "soundboard-rs-git" => {
            Method::Manual("paquet soundboard-rs-git : mettre à jour avec git pull && makepkg -si".into())
        }
        _ => Method::Manual("paquet non reconnu".into()),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn detect_platform(_exe: PathBuf) -> Method {
    Method::Manual("système non pris en charge".into())
}

/// Au démarrage : supprime l'exe remplacé lors d'une mise à jour portable.
pub fn cleanup_previous() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(old_path(&exe));
    }
}

fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Avancement du téléchargement, partagé avec l'interface.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    /// 0 – 1, `None` si la taille est inconnue.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| self.done.load(Ordering::Relaxed) as f32 / total as f32)
    }
}

/// Mise à jour prête : l'application doit se fermer, puis `relaunch` est exécuté.
pub struct Ready {
    relaunch: Command,
}

impl Ready {
    /// Lance le programme qui attend la fermeture de l'application (puis installe et relance).
    /// L'appelant ferme ensuite la fenêtre.
    pub fn start(mut self) -> Result<(), String> {
        self.relaunch.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        self.relaunch.spawn().map(|_| ()).map_err(|e| format!("relance impossible : {e}"))
    }
}

pub struct Job {
    pub progress: Arc<Progress>,
    pub rx: Receiver<Result<Ready, String>>,
}

/// Télécharge, vérifie et installe `version` en arrière-plan.
pub fn spawn(method: Method, version: String, ctx: egui::Context) -> Job {
    let progress = Arc::new(Progress::default());
    let (tx, rx) = mpsc::channel();
    let p = progress.clone();
    let spawned = std::thread::Builder::new().name("update-install".into()).spawn(move || {
        let result = run(&method, &version, &p, &ctx);
        match &result {
            Ok(_) => crate::applog::write(&format!("Mise à jour {version} prête ({method:?})")),
            Err(e) => crate::applog::write(&format!("Mise à jour {version} : {e}")),
        }
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        crate::applog::write(&format!("Mise à jour : thread impossible : {e}"));
    }
    Job { progress, rx }
}

fn run(method: &Method, version: &str, progress: &Progress, ctx: &egui::Context) -> Result<Ready, String> {
    let asset = method.asset(version).ok_or("mise à jour automatique indisponible")?;
    let base = format!("{REPO_URL}/releases/download/v{version}");
    let agent = agent();

    let sums = fetch_text(&agent, &format!("{base}/SHA256SUMS.txt"))?;
    let sig = fetch_text(&agent, &format!("{base}/SHA256SUMS.txt.minisig"))?;
    verify_signature(&sums, &sig, version)?;
    let expected = expected_hash(&sums, &asset).ok_or_else(|| format!("{asset} absent de SHA256SUMS.txt"))?;

    let dest_dir = match method {
        // À côté du fichier remplacé : le renommage final reste sur le même disque.
        Method::Portable(p) | Method::AppImage(p) => p.parent().map(Path::to_path_buf).ok_or("dossier inconnu")?,
        _ => std::env::temp_dir(),
    };
    let part = dest_dir.join(format!(".{asset}.part"));
    let download = download(&agent, &format!("{base}/{asset}"), &part, progress, ctx);
    let hash = match download {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };
    if hash != expected {
        let _ = fs::remove_file(&part);
        return Err(format!("empreinte SHA-256 incorrecte pour {asset}"));
    }
    install(method, &part, &dest_dir.join(&asset))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        // Les fichiers des releases sont servis par une redirection vers le stockage GitHub.
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .user_agent(format!("soundboard-rs/{}", super::CURRENT))
        .build()
        .into()
}

fn fetch_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut response = agent.get(url).call().map_err(|e| format!("{url} : {e}"))?;
    response.body_mut().with_config().limit(1024 * 1024).read_to_string().map_err(|e| format!("{url} : {e}"))
}

/// Écrit le fichier dans `part` et retourne son empreinte SHA-256 (hexadécimal).
fn download(agent: &ureq::Agent, url: &str, part: &Path, progress: &Progress, ctx: &egui::Context) -> Result<String, String> {
    let response = agent.get(url).call().map_err(|e| format!("téléchargement : {e}"))?;
    let body = response.into_body();
    progress.total.store(body.content_length().unwrap_or(0), Ordering::Relaxed);
    let mut reader = body.into_with_config().limit(MAX_DOWNLOAD).reader();
    let mut file = fs::File::create(part).map_err(|e| format!("écriture de {} : {e}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("téléchargement : {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| format!("écriture : {e}"))?;
        done += n as u64;
        progress.done.store(done, Ordering::Relaxed);
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    file.sync_all().map_err(|e| format!("écriture : {e}"))?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `SHA256SUMS.txt` doit être signé par notre clé, avec le commentaire de cette version
/// (signé lui aussi) : une ancienne release signée ne peut pas passer pour une nouvelle.
fn verify_signature(sums: &str, sig: &str, version: &str) -> Result<(), String> {
    let key_line = PUBLIC_KEY_FILE.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment"));
    let key = minisign_verify::PublicKey::from_base64(key_line.unwrap_or_default())
        .map_err(|e| format!("clé publique invalide : {e}"))?;
    let signature = minisign_verify::Signature::decode(sig).map_err(|e| format!("signature illisible : {e}"))?;
    key.verify(sums.as_bytes(), &signature, false).map_err(|e| format!("signature invalide : {e}"))?;
    let comment = signature.trusted_comment();
    let comment = comment.strip_prefix("trusted comment: ").unwrap_or(comment).trim();
    if comment != format!("soundboard {version}") {
        return Err(format!("signature d'une autre version ({comment})"));
    }
    Ok(())
}

/// Ligne « <empreinte>  <fichier> » de `SHA256SUMS.txt`.
fn expected_hash(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.trim().split_once(char::is_whitespace)?;
        (name.trim().trim_start_matches('*') == asset).then(|| hash.to_ascii_lowercase())
    })
}

/// Installe le fichier vérifié `part` ; `named` est son nom définitif (même dossier).
fn install(method: &Method, part: &Path, named: &Path) -> Result<Ready, String> {
    let pid = std::process::id();
    match method {
        Method::Msi => {
            fs::rename(part, named).map_err(|e| format!("renommage : {e}"))?;
            let exe = msi_exe().ok_or("dossier LOCALAPPDATA inconnu")?;
            Ok(Ready { relaunch: windows_relauncher(pid, Some(named), &exe) })
        }
        Method::Portable(exe) => {
            let old = old_path(exe);
            let _ = fs::remove_file(&old);
            // Windows permet de renommer un exe en cours d'exécution, pas de l'écraser.
            fs::rename(exe, &old).map_err(|e| format!("renommage de l'exe actuel : {e}"))?;
            if let Err(e) = fs::rename(part, exe) {
                let _ = fs::rename(&old, exe);
                return Err(format!("remplacement de l'exe : {e}"));
            }
            Ok(Ready { relaunch: windows_relauncher(pid, None, exe) })
        }
        Method::AppImage(appimage) => {
            set_executable(part)?;
            fs::rename(part, appimage).map_err(|e| format!("remplacement de l'AppImage : {e}"))?;
            Ok(Ready { relaunch: unix_relauncher(pid, appimage) })
        }
        Method::Pacman => {
            fs::rename(part, named).map_err(|e| format!("renommage : {e}"))?;
            let status = Command::new("pkexec")
                .args(["pacman", "-U", "--noconfirm"])
                .arg(named)
                .status()
                .map_err(|e| format!("pkexec : {e}"));
            let _ = fs::remove_file(named);
            match status?.code() {
                Some(0) => Ok(Ready { relaunch: unix_relauncher(pid, Path::new("/usr/bin/soundboard-rs")) }),
                // 126 : authentification refusée ou fenêtre fermée.
                Some(126) | Some(127) => Err("installation annulée (mot de passe administrateur)".into()),
                code => Err(format!("pacman -U a échoué (code {code:?})")),
            }
        }
        Method::Manual(reason) => Err(reason.clone()),
    }
}

#[cfg(unix)]
fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| format!("chmod : {e}"))
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Attend la fin du processus `pid`, puis relance `program`.
fn unix_relauncher(pid: u32, program: &Path) -> Command {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2""#, "sh"])
        .arg(pid.to_string())
        .arg(program);
    cmd
}

/// Attend la fin du processus `pid`, installe le MSI s'il y en a un, puis relance `exe`.
fn windows_relauncher(pid: u32, msi: Option<&Path>, exe: &Path) -> Command {
    let quote = |p: &Path| p.display().to_string().replace('\'', "''");
    let mut script = format!("Wait-Process -Id {pid} -ErrorAction SilentlyContinue; ");
    if let Some(msi) = msi {
        let m = quote(msi);
        script += &format!(
            "$p = Start-Process msiexec -ArgumentList '/i', '\"{m}\"', '/passive', '/norestart' -Wait -PassThru; \
             Remove-Item -LiteralPath '{m}' -ErrorAction SilentlyContinue; \
             if ($p.ExitCode -ne 0 -and $p.ExitCode -ne 3010) {{ exit $p.ExitCode }}; "
        );
    }
    script += &format!("Start-Process -FilePath '{}'", quote(exe));
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    const SUMS: &str = "\
cd75bbf59424a1fee1039316c77b0c65dd8c13d7b39f3156308b0e3124e17c48  soundboard-0.1.0-linux-x86_64.AppImage
fed0c7b6109728215f2d90a67a24b648238126dcae9cb3eb0e4a19c1e89db3ea  soundboard-0.1.0-windows-x86_64.exe
";

    #[test]
    fn finds_hash_by_exact_name() {
        assert_eq!(
            expected_hash(SUMS, "soundboard-0.1.0-windows-x86_64.exe").as_deref(),
            Some("fed0c7b6109728215f2d90a67a24b648238126dcae9cb3eb0e4a19c1e89db3ea")
        );
        assert_eq!(expected_hash(SUMS, "soundboard-0.1.0-windows-x86_64.msi"), None);
        assert_eq!(expected_hash(SUMS, "x86_64.exe"), None);
    }

    #[test]
    fn asset_names_match_release_files() {
        assert_eq!(Method::Msi.asset("0.2.0").as_deref(), Some("soundboard-0.2.0-windows-x86_64.msi"));
        assert_eq!(Method::Pacman.asset("0.2.0").as_deref(), Some("soundboard-0.2.0-linux-x86_64.pkg.tar.zst"));
        assert_eq!(Method::Manual("x".into()).asset("0.2.0"), None);
    }

    #[test]
    fn rejects_garbage_signature() {
        assert!(verify_signature(SUMS, "pas une signature", "0.1.0").is_err());
    }

    /// Vérifie la vraie release 0.1.1 : `cargo test -- --ignored live_signature`.
    #[test]
    #[ignore]
    fn live_signature() {
        let agent = agent();
        let base = format!("{REPO_URL}/releases/download/v0.1.1");
        let sums = fetch_text(&agent, &format!("{base}/SHA256SUMS.txt")).unwrap();
        let sig = fetch_text(&agent, &format!("{base}/SHA256SUMS.txt.minisig")).unwrap();
        verify_signature(&sums, &sig, "0.1.1").unwrap();
        assert!(verify_signature(&sums, &sig, "0.1.2").is_err());
        assert!(verify_signature(&sums.replace('a', "b"), &sig, "0.1.1").is_err());
    }
}
