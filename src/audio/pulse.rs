//! Backend audio Linux (PipeWire, via les outils de compatibilité PulseAudio).
//!
//! - Chaque sortie est un processus `pacat` qui lit du PCM float mono 48 kHz sur son entrée
//!   standard. Un thread y écrit le mixage en continu ; le tampon du tube est réduit à 4 Kio
//!   pour garder une latence faible.
//! - L'injection crée un micro virtuel « Soundboard Micro » avec `pactl` :
//!
//!   ```text
//!   micro réel ──(module-loopback)──┐
//!                                   ├──► soundboard_mix (null-sink) ──.monitor──► Soundboard Micro
//!   sons (pacat) ───────────────────┘                                  (module-remap-source)
//!   ```
//!
//!   Discord / TeamSpeak n'a plus qu'à utiliser « Soundboard Micro » comme microphone.
//!   Toutes les 2 s, les flux internes sont remis sur leurs périphériques si le bureau les a
//!   déplacés (KDE le fait quand on change le micro par défaut).

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use super::mixer::Mixer;
use super::{Command, DeviceInfo, DeviceLists, InjectionInfo, RATE};
use crate::applog;

const MIX_SINK: &str = "soundboard_mix";
const MIC_SOURCE: &str = "soundboard_mic";
const MIC_LABEL: &str = "Soundboard Micro";
/// Tout ce que l'application crée dans PipeWire porte ce préfixe.
const PREFIX: &str = "soundboard_";
/// Fréquence de vérification du routage du micro virtuel.
const WATCH_PERIOD: Duration = Duration::from_secs(2);

pub fn run(rx: Receiver<Command>, local: Arc<Mixer>) {
    // Un arrêt brutal précédent a pu laisser un micro virtuel orphelin.
    VirtualMic::remove_stale();

    let mut local_out: Option<PacatStream> = None;
    let mut injection: Option<(VirtualMic, PacatStream)> = None;

    loop {
        let cmd = match rx.recv_timeout(WATCH_PERIOD) {
            Ok(cmd) => cmd,
            Err(RecvTimeoutError::Timeout) => {
                if let Some((vm, sounds)) = &injection {
                    vm.keep_routes(sounds.pid(), false);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match cmd {
            Command::ListDevices(reply) => {
                let _ = reply.send(list_devices());
            }
            Command::StartLocal { device, latency_ms, reply } => {
                local_out = None;
                let label = if device.is_empty() { "Sortie par défaut".to_string() } else { device.clone() };
                let result = PacatStream::start(&device, latency_ms, local.clone(), "Sons").map(|s| {
                    local_out = Some(s);
                    label
                });
                let _ = reply.send(result);
            }
            Command::StartInjection { mic, cable: _, latency_ms, sounds, voice, reply } => {
                injection = None;
                let voice = voice.load(Ordering::Relaxed);
                let result = VirtualMic::create(&mic, latency_ms, voice).and_then(|vm| {
                    let out = PacatStream::start(MIX_SINK, latency_ms, sounds, "Sons (micro)")?;
                    vm.keep_routes(out.pid(), true);
                    let mic_name = source_label(&vm.mic);
                    injection = Some((vm, out));
                    Ok(InjectionInfo {
                        mic_name,
                        virtual_mic: MIC_LABEL.into(),
                        // Boucle micro + tampon de pacat + période PipeWire.
                        estimated_latency_ms: latency_ms * 2 + 10,
                    })
                });
                let _ = reply.send(result);
            }
            Command::SetVoice(on) => {
                if let Some((vm, _)) = injection.as_mut()
                    && let Err(e) = vm.set_voice(on)
                {
                    applog::write(&format!("Micro virtuel : impossible de {} la voix : {e}", if on { "rétablir" } else { "couper" }));
                }
            }
            Command::StopInjection(reply) => {
                injection = None;
                let _ = reply.send(());
            }
            Command::Shutdown(reply) => {
                drop(injection.take());
                drop(local_out.take());
                let _ = reply.send(());
                return;
            }
        }
    }
}

// ── pactl ───────────────────────────────────────────────────────────────────

fn pactl(args: &[&str]) -> Result<String, String> {
    let out = Process::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("pactl introuvable ({e}). Installez les paquets libpulse et pipewire-pulse."))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!("pactl {} : {err}", args.first().copied().unwrap_or_default()))
    }
}

/// `pactl --format=json list <kind>` (liste vide en cas d'erreur).
fn json_list(kind: &str) -> Vec<Value> {
    pactl(&["--format=json", "list", kind])
        .ok()
        .and_then(|json| serde_json::from_str::<Value>(&json).ok())
        .and_then(|v| match v {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .unwrap_or_default()
}

/// Nombre JSON, éventuellement écrit comme une chaîne selon la version de pactl.
fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

/// Numéro du périphérique `name` dans une liste `json_list("sinks" | "sources")`.
fn index_of(items: &[Value], name: &str) -> Option<u64> {
    items.iter().find(|i| i.get("name").and_then(|n| n.as_str()) == Some(name)).and_then(|i| num(i.get("index")?))
}

fn move_stream(action: &str, stream: &Value, target: &str) {
    let Some(index) = stream.get("index").and_then(num) else { return };
    match pactl(&[action, &index.to_string(), target]) {
        Ok(_) => applog::write(&format!("Micro virtuel : flux n° {index} remis sur {target}")),
        Err(e) => applog::write(&format!("Micro virtuel : impossible de remettre le flux n° {index} sur {target} : {e}")),
    }
}

/// Micro réel à boucler dans le micro virtuel. Jamais le nôtre : la boucle s'écouterait elle-même.
fn resolve_mic(mic: &str) -> Result<String, String> {
    if !mic.is_empty() && !mic.starts_with(PREFIX) {
        return Ok(mic.to_string());
    }
    let default = pactl(&["get-default-source"]).unwrap_or_default().trim().to_string();
    if !default.is_empty() && !default.starts_with(PREFIX) && !default.ends_with(".monitor") {
        return Ok(default);
    }
    list_nodes("sources").into_iter().next().map(|d| d.id).ok_or_else(|| "Aucun micro trouvé.".to_string())
}

/// Nom lisible d'une source (sinon son identifiant).
fn source_label(name: &str) -> String {
    list_nodes("sources").into_iter().find(|d| d.id == name).map(|d| d.label).unwrap_or_else(|| name.to_string())
}

/// Charge un module PipeWire et renvoie son numéro.
fn load_module(args: &[&str]) -> Result<String, String> {
    let mut full = vec!["load-module"];
    full.extend_from_slice(args);
    Ok(pactl(&full)?.trim().to_string())
}

/// Liste les sources (`sources`) ou sorties (`sinks`) PipeWire, sans les nôtres ni les moniteurs.
fn list_nodes(kind: &str) -> Vec<DeviceInfo> {
    // Format JSON (pactl ≥ 16) pour avoir les descriptions lisibles.
    if let Ok(json) = pactl(&["--format=json", "list", kind]) {
        if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&json) {
            return items
                .iter()
                .filter_map(|item| {
                    let id = item.get("name")?.as_str()?.to_string();
                    let label = item.get("description").and_then(|d| d.as_str()).unwrap_or(&id).to_string();
                    Some(DeviceInfo { id, label })
                })
                .filter(|d| !d.id.starts_with(PREFIX) && !d.id.ends_with(".monitor"))
                .collect();
        }
    }
    // Repli : `pactl list short` (noms techniques seulement).
    pactl(&["list", "short", kind])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split('\t').nth(1))
        .filter(|n| !n.starts_with(PREFIX) && !n.ends_with(".monitor"))
        .map(|n| DeviceInfo::same(n.to_string()))
        .collect()
}

fn list_devices() -> DeviceLists {
    DeviceLists { inputs: list_nodes("sources"), outputs: list_nodes("sinks") }
}

/// Modules PipeWire qui forment le micro virtuel ; retirés quand la valeur est détruite.
struct VirtualMic {
    /// Mixeur et micro virtuel, dans l'ordre de chargement.
    modules: Vec<String>,
    /// Boucle micro réel → mixeur : chargée seulement quand la voix est transmise.
    loopback: Option<String>,
    mic: String,
    latency_ms: u32,
}

impl VirtualMic {
    fn create(mic: &str, latency_ms: u32, voice: bool) -> Result<Self, String> {
        let mic = resolve_mic(mic)?;
        let mut vm = VirtualMic { modules: Vec::new(), loopback: None, mic, latency_ms };
        // En cas d'erreur, `vm` est détruit et les modules déjà chargés sont retirés.
        vm.modules.push(load_module(&[
            "module-null-sink",
            &format!("sink_name={MIX_SINK}"),
            "sink_properties=device.description=\"Soundboard (mixage)\"",
            "channels=1",
            &format!("rate={RATE}"),
        ])?);
        vm.modules.push(load_module(&[
            "module-remap-source",
            &format!("master={MIX_SINK}.monitor"),
            &format!("source_name={MIC_SOURCE}"),
            &format!("source_properties=device.description=\"{MIC_LABEL}\""),
        ])?);
        vm.set_voice(voice)?;
        Ok(vm)
    }

    /// Transmet (ou coupe) la voix du micro réel dans le micro virtuel.
    fn set_voice(&mut self, on: bool) -> Result<(), String> {
        match (on, self.loopback.take()) {
            (true, None) => {
                self.loopback = Some(load_module(&[
                    "module-loopback",
                    &format!("source={}", self.mic),
                    &format!("sink={MIX_SINK}"),
                    &format!("latency_msec={}", self.latency_ms),
                    "source_dont_move=true",
                    "sink_dont_move=true",
                ])?);
            }
            (false, Some(id)) => {
                if let Err(e) = pactl(&["unload-module", &id]) {
                    self.loopback = Some(id);
                    return Err(e);
                }
            }
            (_, current) => self.loopback = current,
        }
        Ok(())
    }

    /// Remet les flux internes du micro virtuel sur leurs périphériques. KDE, quand on change le
    /// micro ou la sortie par défaut, déplace *tous* les flux, y compris les nôtres : choisir
    /// « Soundboard Micro » comme micro par défaut faisait lire à la boucle sa propre sortie
    /// (grésillement, plus de voix).
    fn keep_routes(&self, sounds_pid: u32, verbose: bool) {
        let module_id = |m: &String| m.parse::<u64>().ok();
        let loopback = self.loopback.as_ref().and_then(module_id);
        let remap = self.modules.get(1).and_then(module_id);
        let owner = |item: &Value| item.get("owner_module").and_then(num);
        let monitor = format!("{MIX_SINK}.monitor");

        // Entrées : la boucle lit le vrai micro, le micro virtuel lit le mixeur.
        let sources = json_list("sources");
        let mut found = (false, false, false);
        for so in json_list("source-outputs") {
            let want = match owner(&so) {
                Some(m) if Some(m) == loopback => {
                    found.0 = true;
                    self.mic.as_str()
                }
                Some(m) if Some(m) == remap => {
                    found.1 = true;
                    monitor.as_str()
                }
                _ => continue,
            };
            if so.get("source").and_then(num) != index_of(&sources, want) {
                move_stream("move-source-output", &so, want);
            }
        }

        // Sorties : la boucle micro et les sons vont dans le mixeur.
        let mix = index_of(&json_list("sinks"), MIX_SINK);
        let pid = sounds_pid.to_string();
        for si in json_list("sink-inputs") {
            let is_loopback = loopback.is_some() && owner(&si) == loopback;
            let is_sounds = si.pointer("/properties/application.process.id").and_then(|v| v.as_str()) == Some(pid.as_str());
            found.2 |= is_sounds;
            if (is_loopback || is_sounds) && si.get("sink").and_then(num) != mix {
                move_stream("move-sink-input", &si, MIX_SINK);
            }
        }
        if verbose {
            applog::write(&format!(
                "Micro virtuel : boucle micro {}, micro virtuel {}, sons {}",
                if loopback.is_none() { "désactivée" } else if found.0 { "surveillée" } else { "introuvable" },
                if found.1 { "surveillé" } else { "introuvable" },
                if found.2 { "surveillés" } else { "introuvables" },
            ));
        }
    }

    /// Retire les modules d'une exécution précédente qui n'a pas pu nettoyer.
    fn remove_stale() {
        let Ok(list) = pactl(&["list", "short", "modules"]) else { return };
        for line in list.lines().filter(|l| l.contains(MIX_SINK) || l.contains(MIC_SOURCE)) {
            if let Some(id) = line.split('\t').next() {
                let _ = pactl(&["unload-module", id]);
            }
        }
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        // Ordre inverse : la boucle micro, puis la source virtuelle, le mixeur en dernier.
        for id in self.loopback.iter().chain(self.modules.iter().rev()) {
            if let Err(e) = pactl(&["unload-module", id]) {
                applog::write(&format!("Impossible de retirer le module {id} : {e}"));
            }
        }
    }
}

// ── pacat ───────────────────────────────────────────────────────────────────

/// Un processus `pacat` alimenté en continu par un mixeur.
struct PacatStream {
    child: Child,
    stop: Arc<AtomicBool>,
    writer: Option<JoinHandle<()>>,
}

impl PacatStream {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `device` vide = sortie par défaut.
    fn start(device: &str, latency_ms: u32, mixer: Arc<Mixer>, stream_name: &str) -> Result<Self, String> {
        let mut cmd = Process::new("pacat");
        cmd.args([
            "--playback",
            "--raw",
            "--format=float32le",
            &format!("--rate={RATE}"),
            "--channels=1",
            &format!("--latency-msec={latency_ms}"),
            // Nom d'application distinct par flux : WirePlumber mémorise la sortie par application,
            // le flux du micro ne doit pas hériter de celle du casque (ni l'inverse).
            &format!("--client-name=Soundboard - {stream_name}"),
            &format!("--stream-name={stream_name}"),
        ]);
        if !device.is_empty() {
            cmd.arg(format!("--device={device}"));
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("pacat introuvable ({e}). Installez les paquets libpulse et pipewire-pulse."))?;

        let stdin = child.stdin.take().ok_or("pacat : pas d'entrée standard")?;
        shrink_pipe(&stdin);

        // pacat échoue tout de suite si la sortie demandée n'existe pas.
        std::thread::sleep(Duration::from_millis(150));
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = e.read_to_string(&mut err);
            }
            return Err(format!("pacat s'est arrêté ({status}) : {}", err.trim()));
        }
        if !device.is_empty() {
            route_stream(child.id(), device, stream_name);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let writer = std::thread::Builder::new()
            .name(format!("pacat-{stream_name}"))
            .spawn(move || feed(stdin, mixer, flag))
            .map_err(|e| e.to_string())?;
        Ok(Self { child, stop, writer: Some(writer) })
    }
}

/// Vérifie que le flux du processus `pid` joue bien sur `sink`, et l'y déplace sinon : WirePlumber
/// peut ignorer `--device` (sortie mémorisée pour l'application, cible pas encore prête…).
fn route_stream(pid: u32, sink: &str, stream_name: &str) {
    let pid = pid.to_string();
    for _ in 0..20 {
        let Ok(json) = pactl(&["--format=json", "list", "sink-inputs"]) else { break };
        let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&json) else { break };
        let found = items.iter().find(|item| {
            item.pointer("/properties/application.process.id").and_then(|v| v.as_str()) == Some(pid.as_str())
        });
        if let Some(item) = found {
            let Some(index) = item.get("index").and_then(|v| v.as_u64()) else { return };
            match pactl(&["move-sink-input", &index.to_string(), sink]) {
                Ok(_) => applog::write(&format!("Flux « {stream_name} » (n° {index}) dirigé vers {sink}")),
                Err(e) => applog::write(&format!("Flux « {stream_name} » : impossible de le diriger vers {sink} : {e}")),
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    applog::write(&format!("Flux « {stream_name} » introuvable dans PipeWire : routage vers {sink} non vérifié"));
}

/// Écrit le mixage dans le tube ; l'écriture bloque quand pacat a assez de données, ce qui cale
/// naturellement le rythme sur l'horloge de la carte son.
fn feed(mut stdin: ChildStdin, mixer: Arc<Mixer>, stop: Arc<AtomicBool>) {
    let mut samples = [0f32; 256];
    let mut bytes = [0u8; 256 * 4];
    while !stop.load(Ordering::Relaxed) {
        mixer.read(&mut samples);
        for (chunk, s) in bytes.chunks_exact_mut(4).zip(samples) {
            chunk.copy_from_slice(&s.to_le_bytes());
        }
        if stdin.write_all(&bytes).is_err() {
            break; // pacat arrêté
        }
    }
}

/// Réduit le tampon du tube (64 Kio par défaut ≈ 340 ms de son) à 4 Kio ≈ 21 ms.
fn shrink_pipe(stdin: &ChildStdin) {
    use std::os::fd::AsRawFd;
    // SAFETY : descripteur valide possédé par `stdin` ; F_SETPIPE_SZ ne fait que changer la taille.
    unsafe {
        libc::fcntl(stdin.as_raw_fd(), libc::F_SETPIPE_SZ, 4096);
    }
}

impl Drop for PacatStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}
