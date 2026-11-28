//! Journal minimal dans `~/.soundboard/soundboard-rs.log` (l'application n'a pas de console en release).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 1_000_000;
static GATE: Mutex<()> = Mutex::new(());

pub fn write(message: &str) {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let line = format!("[{}.{:03}] {message}", ms / 1000 % 100_000, ms % 1000);
    eprintln!("{line}");

    let _guard = GATE.lock();
    let dir = crate::config::config_dir();
    let path = dir.join("soundboard-rs.log");
    // Le journal ne doit jamais faire planter l'application : erreurs ignorées.
    let _ = fs::create_dir_all(&dir);
    if fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}
