//! Mixeur de sons déjà décodés (mono, 48 kHz).

use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

struct Voice {
    id: Arc<str>,
    data: Arc<[f32]>,
    gain: f32,
    pos: usize,
    /// Position (exclue) où la voix s'arrête.
    end: usize,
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

    /// Joue tout le son.
    #[cfg(test)]
    pub fn add(&self, id: &str, data: Arc<[f32]>, gain: f32) {
        let len = data.len();
        self.add_range(id, data, gain, 0..len);
    }

    /// Joue `data[range]` (bornée à la longueur du son).
    pub fn add_range(&self, id: &str, data: Arc<[f32]>, gain: f32, range: Range<usize>) {
        let end = range.end.min(data.len());
        let pos = range.start.min(end);
        if pos < end {
            self.lock().push(Voice { id: id.into(), data, gain, pos, end });
        }
    }

    /// Retire toutes les voix `id` ; retourne la position de la plus récente.
    pub fn remove(&self, id: &str) -> Option<usize> {
        let mut voices = self.lock();
        let pos = voices.iter().rev().find(|v| &*v.id == id).map(|v| v.pos);
        voices.retain(|v| &*v.id != id);
        pos
    }

    /// Retire toutes les voix ; retourne la position de la plus récente de chaque son.
    pub fn clear(&self) -> Vec<(Arc<str>, usize)> {
        let mut voices = self.lock();
        let mut out: Vec<(Arc<str>, usize)> = Vec::new();
        for v in voices.drain(..).rev() {
            if !out.iter().any(|(id, _)| *id == v.id) {
                out.push((v.id, v.pos));
            }
        }
        out
    }

    /// Change le gain des voix `id` en cours de lecture.
    pub fn set_gain(&self, id: &str, gain: f32) {
        for v in self.lock().iter_mut().filter(|v| &*v.id == id) {
            v.gain = gain;
        }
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
            let n = out.len().min(voice.end - voice.pos);
            let gain = voice.gain * master;
            for (o, s) in out[..n].iter_mut().zip(&voice.data[voice.pos..voice.pos + n]) {
                *o += s * gain;
            }
            voice.pos += n;
            voice.pos < voice.end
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
        assert_eq!(m.remove("a"), Some(0));
        assert_eq!(m.remove("a"), None);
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

    #[test]
    fn plays_only_the_range_and_reports_position() {
        let m = Mixer::new();
        m.add_range("a", data(&[0.1, 0.2, 0.3, 0.4, 0.5]), 1.0, 1..4);
        let mut out = [0.0; 2];
        m.read(&mut out);
        assert_eq!(out, [0.2, 0.3]);
        assert_eq!(m.clear(), vec![(Arc::from("a"), 3)]);

        m.add_range("a", data(&[0.1, 0.2, 0.3, 0.4, 0.5]), 1.0, 3..99);
        let mut out = [0.0; 3];
        m.read(&mut out);
        assert_eq!(out, [0.4, 0.5, 0.0]);
        assert!(!m.has_voices());

        m.add_range("a", data(&[0.1]), 1.0, 5..9);
        assert!(!m.has_voices(), "plage vide : rien ne joue");
    }
}
