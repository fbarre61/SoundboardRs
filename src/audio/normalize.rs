//! Normalisation du volume perçu des sons : un gain par son, calculé une fois au chargement.

/// Niveau RMS visé (−18 dBFS) et pic maximal autorisé (−1 dBFS).
const TARGET_RMS: f32 = 0.125_89;
const MAX_PEAK: f32 = 0.891;
/// En dessous de −50 dBFS, une fenêtre de 10 ms est du silence (ignorée du calcul).
const SILENCE_RMS: f32 = 0.003_16;
const WINDOW: usize = 480;
/// Bornes du gain : ne pas amplifier du bruit, ne pas écraser un son déjà fort.
const MIN_GAIN: f32 = 0.1;
const MAX_GAIN: f32 = 8.0;

/// Gain à appliquer pour amener le son au niveau cible (1.0 pour un son vide ou silencieux).
pub fn gain(pcm: &[f32]) -> f32 {
    let peak = pcm.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
    let (mut sum, mut windows) = (0.0_f64, 0u32);
    for w in pcm.chunks(WINDOW) {
        let ms = w.iter().map(|x| x * x).sum::<f32>() / w.len() as f32;
        if ms.sqrt() > SILENCE_RMS {
            sum += f64::from(ms);
            windows += 1;
        }
    }
    if windows == 0 || peak == 0.0 {
        return 1.0;
    }
    let rms = (sum / f64::from(windows)).sqrt() as f32;
    // Le plafond de pic l'emporte sur le gain minimal : jamais d'écrêtage.
    (TARGET_RMS / rms).clamp(MIN_GAIN, MAX_GAIN).min(MAX_PEAK / peak)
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
    fn quiet_sound_is_raised_to_target() {
        let s = sine(0.05, 48_000);
        let g = gain(&s);
        let out: Vec<f32> = s.iter().map(|x| x * g).collect();
        assert!((rms(&out) - TARGET_RMS).abs() < 0.01, "{}", rms(&out));
    }

    #[test]
    fn loud_sound_is_lowered() {
        assert!(gain(&sine(0.95, 48_000)) < 1.0);
    }

    #[test]
    fn peak_never_exceeds_limit() {
        // Rafale très forte et brève dans beaucoup de silence : le RMS actif est bas, le pic haut.
        let mut s = vec![0.0; 48_000];
        s[100] = 1.0;
        s[24_000..24_480].copy_from_slice(&sine(0.02, 480));
        let g = gain(&s);
        assert!(g * 1.0 <= MAX_PEAK + 1e-6, "{g}");
    }

    #[test]
    fn silence_and_empty_are_unchanged() {
        assert_eq!(gain(&[]), 1.0);
        assert_eq!(gain(&vec![0.0; 1000]), 1.0);
        assert_eq!(gain(&vec![0.0005; 1000]), 1.0, "sous le seuil de silence");
    }

    #[test]
    fn gain_is_bounded() {
        let g = gain(&sine(0.004, 48_000));
        assert!(g <= MAX_GAIN);
    }
}
