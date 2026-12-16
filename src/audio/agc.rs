//! Contrôle automatique du gain de la voix et limiteur doux du mixage final.

use super::RATE;

const TARGET_RMS: f32 = 0.1; // −20 dBFS
/// Sous −55 dBFS, c'est du bruit de fond : le gain est maintenu, pas relevé.
const GATE: f32 = 0.001_78;
const MIN_GAIN: f32 = 0.1;
const MAX_GAIN: f32 = 10.0; // +20 dB

/// Coefficient de lissage à un pôle pour une constante de temps de `seconds`.
fn coef(seconds: f32) -> f32 {
    1.0 - (-1.0 / (seconds * RATE as f32)).exp()
}

pub struct Agc {
    gain: f32,
    /// Énergie moyenne lissée (carré du niveau).
    power: f32,
    level: f32,
    attack: f32,
    release: f32,
}

impl Default for Agc {
    fn default() -> Self {
        Self { gain: 1.0, power: 0.0, level: coef(0.05), attack: coef(0.01), release: coef(0.5) }
    }
}

impl Agc {
    pub fn reset(&mut self) {
        self.gain = 1.0;
        self.power = 0.0;
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            self.power += self.level * (*x * *x - self.power);
            let rms = self.power.sqrt();
            if rms > GATE {
                let wanted = (TARGET_RMS / rms).clamp(MIN_GAIN, MAX_GAIN);
                let c = if wanted < self.gain { self.attack } else { self.release };
                self.gain += c * (wanted - self.gain);
            }
            *x *= self.gain;
        }
    }
}

/// Niveau maximal en sortie du limiteur (−1 dBFS).
pub const LIMIT: f32 = 0.891;

/// Limiteur à enveloppe : baisse le volume autour d'un pic au lieu de déformer l'onde (un écrêteur,
/// même doux, ajoute des harmoniques qui s'entendent comme un grésillement).
///
/// L'enveloppe saute sur chaque pic (attaque immédiate) puis redescend en ~80 ms ; le gain vaut
/// `LIMIT / enveloppe`. Comme l'enveloppe est toujours ≥ l'échantillon courant, la sortie ne
/// dépasse jamais `LIMIT`.
pub struct Limiter {
    env: f32,
    release: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { env: 0.0, release: coef(0.08) }
    }
}

impl Limiter {
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            let a = x.abs();
            self.env = if a > self.env { a } else { self.env + self.release * (a - self.env) };
            if self.env > LIMIT {
                *x *= LIMIT / self.env;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 * 0.1).sin()).collect()
    }

    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }

    #[test]
    fn quiet_voice_is_raised_and_loud_is_lowered() {
        let mut agc = Agc::default();
        let mut quiet = sine(0.02, 48_000 * 4);
        agc.process(&mut quiet);
        assert!((rms(&quiet[48_000 * 3..]) - TARGET_RMS).abs() < 0.03, "{}", rms(&quiet[48_000 * 3..]));

        let mut agc = Agc::default();
        let mut loud = sine(0.9, 48_000 * 2);
        agc.process(&mut loud);
        assert!(rms(&loud[48_000..]) < 0.2);
    }

    #[test]
    fn background_noise_is_not_amplified() {
        let mut agc = Agc::default();
        let mut noise = sine(0.001, 48_000);
        agc.process(&mut noise);
        assert!(noise.iter().all(|x| x.abs() <= 0.001 + 1e-6));
    }

    #[test]
    fn output_is_finite_and_reset_restores_unity() {
        let mut agc = Agc::default();
        let mut v = vec![0.0; 1000];
        agc.process(&mut v);
        assert!(v.iter().all(|x| x.is_finite()));
        agc.gain = 5.0;
        agc.reset();
        assert_eq!(agc.gain, 1.0);
    }

    #[test]
    fn limiter_is_transparent_below_limit() {
        let mut l = Limiter::default();
        let src = sine(0.5, 4800);
        let mut out = src.clone();
        l.process(&mut out);
        assert_eq!(out, src);
    }

    #[test]
    fn limiter_never_exceeds_limit_and_keeps_shape() {
        let mut l = Limiter::default();
        let mut loud = sine(1.75, 48_000);
        l.process(&mut loud);
        assert!(loud.iter().all(|x| x.abs() <= LIMIT + 1e-6));
        // Gain quasi constant sur un signal stable : l'onde est réduite, pas écrêtée.
        let peak = loud[24_000..].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.85, "{peak}");
    }

    #[test]
    fn limiter_recovers_after_a_peak() {
        let mut l = Limiter::default();
        let mut v = vec![1.5];
        v.extend(sine(0.5, 48_000));
        l.process(&mut v);
        let tail = v[24_000..].iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!((tail - 0.5).abs() < 0.01, "{tail}");
    }
}
