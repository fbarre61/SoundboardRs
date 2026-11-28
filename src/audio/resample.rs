//! Conversion de fréquence d'échantillonnage.
//!
//! - Hors ligne (fichiers) : sinc de haute qualité via `rubato`.
//! - En flux (sorties / micro) : interpolation linéaire, très légère, utilisée seulement quand
//!   le périphérique ne tourne pas à 48 kHz (backend Windows ; PipeWire convertit lui-même).

#![cfg_attr(not(windows), allow(dead_code))]

use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};

/// Source mono tirée par un callback de sortie audio.
pub trait MonoSource: Send {
    /// Remplit entièrement `out`.
    fn fill(&mut self, out: &mut [f32]);
}

const BLOCK: usize = 128;

/// Tire des échantillons d'une source à `src_rate` et les rend à `dst_rate`.
pub struct PullResampler {
    source: Box<dyn MonoSource>,
    step: f64,
    frac: f64,
    s0: f32,
    s1: f32,
    primed: bool,
    block: Vec<f32>,
    idx: usize,
}

impl PullResampler {
    pub fn new(source: Box<dyn MonoSource>, src_rate: u32, dst_rate: u32) -> Self {
        Self {
            source,
            step: src_rate as f64 / dst_rate as f64,
            frac: 0.0,
            s0: 0.0,
            s1: 0.0,
            primed: false,
            block: vec![0.0; BLOCK],
            idx: BLOCK,
        }
    }

    fn pull(&mut self) -> f32 {
        if self.idx >= self.block.len() {
            self.source.fill(&mut self.block);
            self.idx = 0;
        }
        let v = self.block[self.idx];
        self.idx += 1;
        v
    }

    pub fn next_sample(&mut self) -> f32 {
        if self.step == 1.0 {
            return self.pull();
        }
        if !self.primed {
            self.primed = true;
            self.s0 = self.pull();
            self.s1 = self.pull();
        }
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            self.s0 = self.s1;
            self.s1 = self.pull();
        }
        let v = self.s0 + (self.s1 - self.s0) * self.frac as f32;
        self.frac += self.step;
        v
    }
}

/// Reçoit des échantillons à `src_rate` (micro) et produit des échantillons à `dst_rate`.
pub struct PushResampler {
    step: f64,
    frac: f64,
    prev: f32,
}

impl PushResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self { step: src_rate as f64 / dst_rate as f64, frac: 0.0, prev: 0.0 }
    }

    pub fn push(&mut self, x: f32, out: &mut Vec<f32>) {
        if self.step == 1.0 {
            out.push(x);
            return;
        }
        while self.frac < 1.0 {
            out.push(self.prev + (x - self.prev) * self.frac as f32);
            self.frac += self.step;
        }
        self.frac -= 1.0;
        self.prev = x;
    }
}

/// Rééchantillonne un signal mono complet (qualité élevée).
pub fn resample_offline(input: &[f32], src_rate: u32, dst_rate: u32) -> Result<Vec<f32>, String> {
    if src_rate == dst_rate || input.is_empty() {
        return Ok(input.to_vec());
    }
    let ratio = dst_rate as f64 / src_rate as f64;
    let params = SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let mut r = SincFixedIn::<f32>::new(ratio, 1.0, params, 1024, 1).map_err(|e| e.to_string())?;
    let expected = (input.len() as f64 * ratio).round() as usize;
    let delay = r.output_delay();
    let mut out = Vec::with_capacity(expected + delay + 1024);

    let mut pos = 0;
    while pos + r.input_frames_next() <= input.len() {
        let n = r.input_frames_next();
        let chunk = r.process(&[&input[pos..pos + n]], None).map_err(|e| e.to_string())?;
        out.extend_from_slice(&chunk[0]);
        pos += n;
    }
    if pos < input.len() {
        let chunk = r.process_partial(Some(&[&input[pos..]]), None).map_err(|e| e.to_string())?;
        out.extend_from_slice(&chunk[0]);
    }
    // Vide le filtre jusqu'à obtenir toute la fin du signal.
    while out.len() < expected + delay {
        let chunk = r.process_partial::<&[f32]>(None, None).map_err(|e| e.to_string())?;
        if chunk[0].is_empty() {
            break;
        }
        out.extend_from_slice(&chunk[0]);
    }
    let end = (delay + expected).min(out.len());
    Ok(out[delay.min(end)..end].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ramp(f32);
    impl MonoSource for Ramp {
        fn fill(&mut self, out: &mut [f32]) {
            for o in out {
                *o = self.0;
                self.0 += 1.0;
            }
        }
    }

    #[test]
    fn pull_same_rate_is_passthrough() {
        let mut r = PullResampler::new(Box::new(Ramp(0.0)), 48_000, 48_000);
        let v: Vec<f32> = (0..300).map(|_| r.next_sample()).collect();
        assert_eq!(v[0], 0.0);
        assert_eq!(v[299], 299.0);
    }

    #[test]
    fn pull_interpolates_when_upsampling() {
        let mut r = PullResampler::new(Box::new(Ramp(0.0)), 24_000, 48_000);
        let v: Vec<f32> = (0..6).map(|_| r.next_sample()).collect();
        assert_eq!(v, [0.0, 0.5, 1.0, 1.5, 2.0, 2.5]);
    }

    #[test]
    fn push_produces_expected_count() {
        let mut r = PushResampler::new(44_100, 48_000);
        let mut out = Vec::new();
        for i in 0..44_100 {
            r.push((i as f32 * 0.01).sin(), &mut out);
        }
        assert!((out.len() as i64 - 48_000).abs() <= 1, "{}", out.len());

        let mut same = PushResampler::new(48_000, 48_000);
        let mut out = Vec::new();
        same.push(0.25, &mut out);
        assert_eq!(out, [0.25]);
    }

    #[test]
    fn offline_keeps_duration_and_signal() {
        let src: Vec<f32> = (0..44_100).map(|i| (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 44_100.0).sin() * 0.5).collect();
        let out = resample_offline(&src, 44_100, 48_000).unwrap();
        assert_eq!(out.len(), 48_000);
        let peak = out[1000..47_000].iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.02, "pic {peak}");
    }
}
