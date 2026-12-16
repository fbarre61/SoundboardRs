//! Flux envoyé au micro virtuel : voix du micro (avec AGC) + sons, identique sous Windows et Linux.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use super::RATE;
use super::agc::{Agc, LIMIT, Limiter};
use super::mixer::Mixer;
use super::resample::MonoSource;

/// Tampon anti-gigue entre la capture du micro et la sortie. Le micro arrive par paquets d'un
/// tampon entier, et la sortie consomme aussi un tampon entier d'un coup (par blocs de 128) :
/// sans réserve, la file se vide au milieu d'une rafale et la voix est hachée.
///
/// - La voix ne part qu'une fois `prime` échantillons accumulés (un tampon de sortie + un paquet
///   micro + une marge).
/// - Si la file ne suffit plus pour un bloc, on rend du silence et on réaccumule : une coupure
///   franche plutôt qu'une voix en morceaux.
/// - Au-delà de `max`, on jette les plus anciens jusqu'à `prime` pour que la latence ne dérive pas.
///
/// shortcut: pas de rééchantillonnage adaptatif entre les deux horloges ; une dérive se traduit par
/// une coupure ou un saut toutes les quelques minutes. À ajouter si cela s'entend.
pub struct MicQueue {
    buf: Mutex<Inner>,
    prime: usize,
    max: usize,
    pub stats: Stats,
}

/// Mesures du flux micro, journalisées toutes les 5 s par [`MicQueue::spawn_monitor`].
#[derive(Default)]
pub struct Stats {
    /// La file s'est vidée : coupure de la voix puis réaccumulation.
    underruns: AtomicU32,
    /// La file a débordé : des échantillons ont été jetés (saut).
    overflows: AtomicU32,
    /// Échantillons de voix transmis, et ceux que le limiteur a dû réduire (> −1 dBFS).
    voice_samples: AtomicU32,
    limited: AtomicU32,
    /// Pic du micro avant tout traitement (même codage que `voice_peak`).
    raw_peak: AtomicU32,
    /// Pic de la voix après le gain (f32 positif en bits : l'ordre des bits suit celui des valeurs).
    voice_peak: AtomicU32,
    /// Plus gros paquet reçu du micro, en échantillons à 48 kHz.
    pub max_packet: AtomicU32,
}

struct Inner {
    q: VecDeque<f32>,
    /// La réserve est constituée : la voix est transmise.
    primed: bool,
}

impl MicQueue {
    pub fn new(latency_ms: u32) -> Arc<Self> {
        let samples = |ms: u32| (RATE * ms / 1000) as usize;
        Self::with_levels(samples(latency_ms * 2 + 10), samples(latency_ms * 3 + 20))
    }

    fn with_levels(prime: usize, max: usize) -> Arc<Self> {
        Arc::new(Self {
            buf: Mutex::new(Inner { q: VecDeque::with_capacity(max * 2), primed: false }),
            prime,
            max,
            stats: Stats::default(),
        })
    }

    pub fn push(&self, samples: &[f32]) {
        self.stats.max_packet.fetch_max(samples.len() as u32, Ordering::Relaxed);
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.q.extend(samples);
        if b.q.len() > self.max {
            let excess = b.q.len() - self.prime;
            b.q.drain(..excess);
            self.stats.overflows.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Journalise les mesures toutes les 5 s tant que la file existe (diagnostic du grésillement).
    pub fn spawn_monitor(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("micro-stats".into()).spawn(move || {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                let Some(q) = weak.upgrade() else { break };
                let s = &q.stats;
                let take = |a: &AtomicU32| a.swap(0, Ordering::Relaxed);
                let (under, over, voice, limited) = (take(&s.underruns), take(&s.overflows), take(&s.voice_samples), take(&s.limited));
                let peak = f32::from_bits(take(&s.voice_peak));
                let raw = f32::from_bits(take(&s.raw_peak));
                let packet = take(&s.max_packet);
                if voice == 0 && under == 0 && over == 0 {
                    continue; // personne ne parle, rien d'anormal
                }
                let level = q.buf.lock().unwrap_or_else(|e| e.into_inner()).q.len();
                let ms = |n: usize| n * 1000 / RATE as usize;
                crate::applog::write(&format!(
                    "Micro (5 s) : {under} coupure(s), {over} débordement(s), voix limitée {:.1} %, pic micro brut {raw:.2}, \
                     pic voix après gain {peak:.2}, \
                     paquet micro max {} ms, file {} ms (réserve {} ms, max {} ms)",
                    if voice > 0 { f64::from(limited) * 100.0 / f64::from(voice) } else { 0.0 },
                    ms(packet as usize),
                    ms(level),
                    ms(q.prime),
                    ms(q.max),
                ));
            }
        });
    }

    /// Remplit tout `out` et renvoie sa longueur, ou renvoie 0 (silence) tant que la réserve manque.
    fn read(&self, out: &mut [f32]) -> usize {
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let need = out.len();
        if !b.primed && b.q.len() < self.prime.max(need) {
            return 0;
        }
        if b.q.len() < need {
            b.primed = false; // sous-alimentation : on réaccumule
            self.stats.underruns.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        b.primed = true;
        for (o, s) in out.iter_mut().zip(b.q.drain(..need)) {
            *o = s;
        }
        need
    }
}

/// Voix du micro (si `voice`, avec AGC si `agc_on`) + sons de la soundboard, passés dans un limiteur.
pub struct InjectionSource {
    pub mic: Arc<MicQueue>,
    pub sounds: Arc<Mixer>,
    pub voice: Arc<AtomicBool>,
    pub agc_on: Arc<AtomicBool>,
    pub mic_gain: Arc<AtomicU32>,
    pub agc: Agc,
    pub limiter: Limiter,
    pub scratch: Vec<f32>,
}

impl MonoSource for InjectionSource {
    fn fill(&mut self, out: &mut [f32]) {
        // Le micro est toujours lu (sinon sa file prendrait du retard), mais jeté si la voix est coupée.
        let n = self.mic.read(out);
        let n = if self.voice.load(Ordering::Relaxed) { n } else { 0 };
        out[n..].fill(0.0);
        if n > 0 {
            // Pic du micro tel qu'il arrive : 1,0 = le micro sature avant même l'application.
            let raw = out[..n].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            self.mic.stats.raw_peak.fetch_max(raw.to_bits(), Ordering::Relaxed);
        }
        if n > 0 && self.agc_on.load(Ordering::Relaxed) {
            self.agc.process(&mut out[..n]);
        } else {
            self.agc.reset();
        }
        // Après l'AGC : sinon il compenserait le réglage.
        let gain = f32::from_bits(self.mic_gain.load(Ordering::Relaxed));
        if gain != 1.0 {
            out[..n].iter_mut().for_each(|o| *o *= gain);
        }
        if n > 0 {
            let stats = &self.mic.stats;
            let peak = out[..n].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
            stats.voice_peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
            stats.voice_samples.fetch_add(n as u32, Ordering::Relaxed);
            stats.limited.fetch_add(out[..n].iter().filter(|x| x.abs() > LIMIT).count() as u32, Ordering::Relaxed);
        }
        if self.sounds.has_voices() {
            self.scratch.resize(out.len(), 0.0);
            self.sounds.read(&mut self.scratch);
            for (o, s) in out.iter_mut().zip(&self.scratch) {
                *o += s;
            }
        }
        self.limiter.process(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(voice: bool) -> (InjectionSource, Arc<MicQueue>) {
        // Sans réserve : la voix part dès qu'un bloc entier est disponible.
        let mic = MicQueue::with_levels(0, 1000);
        let src = InjectionSource {
            mic: mic.clone(),
            sounds: Arc::new(Mixer::new()),
            voice: Arc::new(AtomicBool::new(voice)),
            agc_on: Arc::new(AtomicBool::new(false)),
            mic_gain: Arc::new(AtomicU32::new(1f32.to_bits())),
            agc: Agc::default(),
            limiter: Limiter::default(),
            scratch: Vec::new(),
        };
        (src, mic)
    }

    #[test]
    fn voice_passes_only_when_enabled() {
        let (mut src, mic) = source(true);
        mic.push(&[0.25; 6]);
        let mut out = [9.0; 6];
        src.fill(&mut out);
        assert_eq!(out, [0.25; 6]);

        let (mut src, mic) = source(false);
        mic.push(&[0.25; 6]);
        src.fill(&mut out);
        assert_eq!(out, [0.0; 6], "voix coupée : le micro est lu mais jeté");
        assert_eq!(mic.read(&mut out), 0, "la file ne prend pas de retard");
    }

    #[test]
    fn mic_gain_scales_voice_only() {
        let (mut src, mic) = source(true);
        src.mic_gain.store(0.5f32.to_bits(), Ordering::Relaxed);
        src.sounds.add("a", vec![0.2; 2].into(), 1.0);
        mic.push(&[0.4; 2]);
        let mut out = [0.0; 2];
        src.fill(&mut out);
        assert_eq!(out, [0.4, 0.4], "0,4 × 0,5 de voix + 0,2 de son");
    }

    #[test]
    fn mix_never_exceeds_full_scale() {
        let (mut src, mic) = source(true);
        src.sounds.add("a", vec![0.9; 8].into(), 1.0);
        mic.push(&[0.9; 8]);
        let mut out = [0.0; 8];
        src.fill(&mut out);
        assert!(out.iter().all(|x| (*x - LIMIT).abs() < 1e-6), "voix + son = 1,8 → ramené à la limite, sans écrêtage");
    }

    #[test]
    fn waits_for_reserve_then_never_chops_a_block() {
        let q = MicQueue::with_levels(300, 1000);
        let mut out = [0.0; 128];
        q.push(&[1.0; 200]);
        assert_eq!(q.read(&mut out), 0, "réserve pas encore constituée");
        q.push(&[1.0; 100]);
        assert_eq!(q.read(&mut out), 128);
        assert_eq!(q.read(&mut out), 128);
        // Reste 44 échantillons : jamais un bloc à moitié voix, à moitié silence.
        assert_eq!(q.read(&mut out), 0);
        q.push(&[1.0; 200]);
        assert_eq!(q.read(&mut out), 0, "après une coupure, on réaccumule toute la réserve");
        q.push(&[1.0; 100]);
        assert_eq!(q.read(&mut out), 128);
    }

    /// Rafales de sortie de 100 ms (par blocs de 128) et paquets micro de 100 ms, déphasés :
    /// une fois la réserve constituée, la voix n'est plus jamais interrompue.
    #[test]
    fn bursty_capture_and_output_stay_continuous() {
        let q = MicQueue::new(100);
        let chunk = (RATE / 10) as usize;
        let mut out = [0.0; 128];
        let mut gaps_after_start = 0;
        let mut started = false;
        for period in 0..50 {
            q.push(&vec![1.0; chunk]);
            if period == 0 {
                continue; // la sortie démarre en décalé
            }
            for _ in 0..chunk / 128 {
                let n = q.read(&mut out);
                started |= n > 0;
                if started && n == 0 {
                    gaps_after_start += 1;
                }
            }
        }
        assert!(started);
        assert_eq!(gaps_after_start, 0);
    }

    #[test]
    fn overflow_drops_back_to_reserve() {
        let q = MicQueue::with_levels(300, 1000);
        q.push(&[1.0; 1200]);
        assert_eq!(q.buf.lock().unwrap().q.len(), 300);
    }
}
