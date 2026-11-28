//! Backend audio Windows (WASAPI via `cpal`).
//!
//! Thread audio : possède les flux `cpal` (qui ne peuvent pas changer de thread) et exécute les
//! commandes envoyées par [`super::AudioEngine`].
//!
//! Le thread a son propre état COM, ce qui évite les conflits avec le glisser-déposer de la
//! fenêtre (qui initialise COM en mode STA sur le thread d'interface).

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, FromSample, Host, SampleFormat, SizedSample, Stream, StreamConfig};

use super::mixer::Mixer;
use super::resample::{MonoSource, PullResampler, PushResampler};
use super::{Command, DeviceInfo, DeviceLists, InjectionInfo, RATE};
use crate::applog;

// Les flux ne sont jamais lus : les garder en vie suffit à faire jouer le son, et les remplacer
// (ou les mettre à `None`) les ferme.
#[allow(unused_assignments)]
pub fn run(rx: Receiver<Command>, local: Arc<Mixer>) {
    let host = cpal::default_host();
    let mut local_stream: Option<Stream> = None;
    let mut injection: Option<(Stream, Stream)> = None;

    for cmd in rx {
        match cmd {
            Command::ListDevices(reply) => {
                let _ = reply.send(list_devices(&host));
            }
            Command::StartLocal { device, latency_ms, reply } => {
                local_stream = None;
                let result = find_output(&host, &device)
                    .or_else(|| host.default_output_device())
                    .ok_or_else(|| "Aucun périphérique de sortie audio.".to_string())
                    .and_then(|dev| {
                        let name = dev.name().unwrap_or_default();
                        let mixer = local.clone();
                        let stream = open_output(&dev, latency_ms, &move || Box::new(MixerSource(mixer.clone())))?;
                        local_stream = Some(stream);
                        Ok(name)
                    });
                let _ = reply.send(result);
            }
            Command::StartInjection { mic, cable, latency_ms, sounds, voice, reply } => {
                injection = None;
                let result = start_injection(&host, &mic, &cable, latency_ms, sounds, voice).map(|(streams, info)| {
                    injection = Some(streams);
                    info
                });
                let _ = reply.send(result);
            }
            // Lu directement par InjectionSource.
            Command::SetVoice(_) => {}
            Command::StopInjection(reply) => {
                injection = None;
                let _ = reply.send(());
            }
            Command::Shutdown(reply) => {
                drop(injection.take());
                drop(local_stream.take());
                let _ = reply.send(());
                return;
            }
        }
    }
}

fn list_devices(host: &Host) -> DeviceLists {
    let infos = |names: Vec<String>| names.into_iter().map(DeviceInfo::same).collect();
    DeviceLists {
        inputs: infos(host.input_devices().map(|it| it.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()),
        outputs: infos(host.output_devices().map(|it| it.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()),
    }
}

/// Premier périphérique dont le nom contient `partial` (insensible à la casse).
fn find_by_name(devices: impl Iterator<Item = Device>, partial: &str) -> Option<Device> {
    let p = partial.trim().to_lowercase();
    if p.is_empty() {
        return None;
    }
    devices.into_iter().find(|d| d.name().map(|n| n.to_lowercase().contains(&p)).unwrap_or(false))
}

fn find_output(host: &Host, name: &str) -> Option<Device> {
    find_by_name(host.output_devices().ok()?, name)
}

fn find_input(host: &Host, name: &str) -> Option<Device> {
    find_by_name(host.input_devices().ok()?, name)
}

// ── Sources ─────────────────────────────────────────────────────────────────

struct MixerSource(Arc<Mixer>);

impl MonoSource for MixerSource {
    fn fill(&mut self, out: &mut [f32]) {
        self.0.read(out);
    }
}

/// Tampon entre le callback micro et le callback de sortie. Les deux horloges ne sont pas
/// synchronisées : au-delà de `max` échantillons, on jette les plus anciens pour que la
/// latence ne dérive jamais.
struct MicQueue {
    buf: Mutex<VecDeque<f32>>,
    max: usize,
}

impl MicQueue {
    fn push(&self, samples: &[f32]) {
        let mut q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        q.extend(samples);
        let excess = q.len().saturating_sub(self.max);
        q.drain(..excess);
    }

    fn read(&self, out: &mut [f32]) -> usize {
        let mut q = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let n = out.len().min(q.len());
        for (o, s) in out.iter_mut().zip(q.drain(..n)) {
            *o = s;
        }
        n
    }
}

/// Voix du micro (si `voice`) + sons de la soundboard, écrêtés à [-1, 1].
struct InjectionSource {
    mic: Arc<MicQueue>,
    sounds: Arc<Mixer>,
    voice: Arc<AtomicBool>,
    scratch: Vec<f32>,
}

impl MonoSource for InjectionSource {
    fn fill(&mut self, out: &mut [f32]) {
        // Le micro est toujours lu (sinon sa file prendrait du retard), mais jeté si la voix est coupée.
        let n = self.mic.read(out);
        let n = if self.voice.load(Ordering::Relaxed) { n } else { 0 };
        out[n..].fill(0.0);
        if self.sounds.has_voices() {
            self.scratch.resize(out.len(), 0.0);
            self.sounds.read(&mut self.scratch);
            for (o, s) in out.iter_mut().zip(&self.scratch) {
                *o += s;
            }
        }
        for o in out.iter_mut() {
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

fn start_injection(
    host: &Host,
    mic: &str,
    cable: &str,
    latency_ms: u32,
    sounds: Arc<Mixer>,
    voice: Arc<AtomicBool>,
) -> Result<((Stream, Stream), InjectionInfo), String> {
    let mic_dev = find_input(host, mic).ok_or_else(|| format!("Micro introuvable : {mic}"))?;
    let cable_dev = find_output(host, cable).ok_or_else(|| format!("Câble virtuel introuvable : {cable}"))?;

    let max = (RATE * (latency_ms * 3 + 20) / 1000) as usize;
    let queue = Arc::new(MicQueue { buf: Mutex::new(VecDeque::with_capacity(max * 2)), max });

    let input = open_input(&mic_dev, latency_ms, queue.clone())?;
    let q = queue.clone();
    let output = open_output(&cable_dev, latency_ms, &move || {
        Box::new(InjectionSource { mic: q.clone(), sounds: sounds.clone(), voice: voice.clone(), scratch: Vec::new() })
    })?;

    // Avec VB-CABLE, le son envoyé dans « CABLE Input » ressort comme micro « CABLE Output ».
    let cable_name = cable_dev.name().unwrap_or_default();
    let info = InjectionInfo {
        mic_name: mic_dev.name().unwrap_or_default(),
        virtual_mic: cable_name.replacen("Input", "Output", 1),
        // Tampon de capture + tampon de rendu + période du moteur partagé Windows (~10 ms).
        estimated_latency_ms: latency_ms * 2 + 10,
    };
    Ok(((input, output), info))
}

// ── Ouverture des flux ──────────────────────────────────────────────────────

fn frames_for(rate: u32, latency_ms: u32) -> u32 {
    (rate * latency_ms / 1000).max(64)
}

/// Ouvre une sortie au format natif du périphérique. Essaie d'abord la taille de tampon demandée,
/// puis celle par défaut si le pilote la refuse.
fn open_output(device: &Device, latency_ms: u32, make: &dyn Fn() -> Box<dyn MonoSource>) -> Result<Stream, String> {
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let mut config: StreamConfig = supported.config();
    let fixed = BufferSize::Fixed(frames_for(config.sample_rate.0, latency_ms));

    let mut last_err = String::new();
    for size in [fixed, BufferSize::Default] {
        config.buffer_size = size;
        let built = match format {
            SampleFormat::F32 => build_output::<f32>(device, &config, make()),
            SampleFormat::I16 => build_output::<i16>(device, &config, make()),
            SampleFormat::U16 => build_output::<u16>(device, &config, make()),
            SampleFormat::I32 => build_output::<i32>(device, &config, make()),
            other => return Err(format!("Format de sortie non supporté : {other}")),
        };
        match built {
            Ok(stream) => {
                stream.play().map_err(|e| e.to_string())?;
                return Ok(stream);
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

fn build_output<T>(device: &Device, config: &StreamConfig, source: Box<dyn MonoSource>) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut res = PullResampler::new(source, RATE, config.sample_rate.0);
    device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            // Mono → avant gauche/droite ; les autres canaux (5.1, 7.1) restent silencieux.
            for frame in data.chunks_mut(channels) {
                let v = res.next_sample();
                for (c, s) in frame.iter_mut().enumerate() {
                    *s = T::from_sample(if c < 2 { v } else { 0.0 });
                }
            }
        },
        |e| applog::write(&format!("Erreur du flux de sortie : {e}")),
        None,
    )
}

fn open_input(device: &Device, latency_ms: u32, queue: Arc<MicQueue>) -> Result<Stream, String> {
    let supported = device.default_input_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let mut config: StreamConfig = supported.config();
    let fixed = BufferSize::Fixed(frames_for(config.sample_rate.0, latency_ms));

    let mut last_err = String::new();
    for size in [fixed, BufferSize::Default] {
        config.buffer_size = size;
        let built = match format {
            SampleFormat::F32 => build_input::<f32>(device, &config, queue.clone()),
            SampleFormat::I16 => build_input::<i16>(device, &config, queue.clone()),
            SampleFormat::U16 => build_input::<u16>(device, &config, queue.clone()),
            SampleFormat::I32 => build_input::<i32>(device, &config, queue.clone()),
            other => return Err(format!("Format de micro non supporté : {other}")),
        };
        match built {
            Ok(stream) => {
                stream.play().map_err(|e| e.to_string())?;
                return Ok(stream);
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(last_err)
}

fn build_input<T>(device: &Device, config: &StreamConfig, queue: Arc<MicQueue>) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let inv = 1.0 / channels as f32;
    let mut push = PushResampler::new(config.sample_rate.0, RATE);
    let mut scratch = Vec::with_capacity(8192);
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            scratch.clear();
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| <f32 as FromSample<T>>::from_sample_(*s)).sum();
                push.push(sum * inv, &mut scratch);
            }
            queue.push(&scratch);
        },
        |e| applog::write(&format!("Erreur du flux micro : {e}")),
        None,
    )
}
