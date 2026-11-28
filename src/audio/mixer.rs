//! Mixeur de sons déjà décodés (mono, 48 kHz).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

struct Voice {
    id: Arc<str>,
    data: Arc<[f32]>,
    gain: f32,
    pos: usize,
}

/// Plusieurs voix peuvent partager le même identifiant : [`Mixer::remove`] les retire toutes.
pub struct Mixer {
    voices: Mutex<Vec<Voice>>,
    master: AtomicU32,
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

impl Mixer {
    pub fn new() -> Self {
        Self { voices: Mutex::new(Vec::new()), master: AtomicU32::new(1f32.to_bits()) }
    }

    /// Gain appliqué à toutes les voix (modifiable en cours de lecture).
    pub fn master_gain(&self) -> f32 {
        f32::from_bits(self.master.load(Ordering::Relaxed))
    }

    pub fn set_master_gain(&self, gain: f32) {
        self.master.store(gain.max(0.0).to_bits(), Ordering::Relaxed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Voice>> {
        // Un panic dans un callback audio ne doit pas bloquer le mixeur pour toujours.
        self.voices.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add(&self, id: &str, data: Arc<[f32]>, gain: f32) {
        self.lock().push(Voice { id: id.into(), data, gain, pos: 0 });
    }

    pub fn remove(&self, id: &str) {
        self.lock().retain(|v| &*v.id != id);
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    pub fn is_playing(&self, id: &str) -> bool {
        self.lock().iter().any(|v| &*v.id == id)
    }

    pub fn has_voices(&self) -> bool {
        !self.lock().is_empty()
    }

    /// Remplit `out` avec le mixage (silence quand rien ne joue).
    pub fn read(&self, out: &mut [f32]) {
        out.fill(0.0);
        let master = self.master_gain();
        let mut voices = self.lock();
        voices.retain_mut(|voice| {
            let n = out.len().min(voice.data.len() - voice.pos);
            let gain = voice.gain * master;
            for (o, s) in out[..n].iter_mut().zip(&voice.data[voice.pos..voice.pos + n]) {
                *o += s * gain;
            }
            voice.pos += n;
            voice.pos < voice.data.len()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(v: &[f32]) -> Arc<[f32]> {
        v.into()
    }

    #[test]
    fn mixes_voices_with_gain() {
        let m = Mixer::new();
        m.set_master_gain(0.5);
        m.add("a", data(&[1.0, 1.0, 1.0]), 1.0);
        m.add("b", data(&[0.5, 0.5]), 2.0);
        let mut out = [9.0; 4];
        m.read(&mut out);
        assert_eq!(out, [1.0, 1.0, 0.5, 0.0]);
        assert!(!m.has_voices(), "les voix terminées sont retirées");
    }

    #[test]
    fn remove_stops_every_voice_with_id() {
        let m = Mixer::new();
        m.add("a", data(&[1.0; 10]), 1.0);
        m.add("a", data(&[1.0; 10]), 1.0);
        m.add("b", data(&[1.0; 10]), 1.0);
        assert!(m.is_playing("a"));
        m.remove("a");
        assert!(!m.is_playing("a"));
        assert!(m.is_playing("b"));
        m.clear();
        assert!(!m.has_voices());
    }

    #[test]
    fn continues_across_reads() {
        let m = Mixer::new();
        m.add("a", data(&[0.1, 0.2, 0.3]), 1.0);
        let mut out = [0.0; 2];
        m.read(&mut out);
        assert_eq!(out, [0.1, 0.2]);
        m.read(&mut out);
        assert_eq!(out, [0.3, 0.0]);
    }
}
