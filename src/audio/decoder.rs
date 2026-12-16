//! Décodage d'un fichier audio (WAV, MP3, OGG, FLAC…) en PCM float mono 48 kHz.

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::{RATE, resample::resample_offline};

pub const AUDIO_EXTENSIONS: [&str; 5] = ["wav", "mp3", "ogg", "flac", "m4a"];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

pub fn decode(path: &Path) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("format non reconnu ({e})"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or("aucune piste audio")?;
    let track_id = track.id;
    let mut rate = track.codec_params.sample_rate.unwrap_or(RATE);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("codec non supporté ({e})"))?;

    let mut mono = Vec::new();
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(e.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(Error::DecodeError(_)) => continue, // trame corrompue : on saute
            Err(e) => return Err(e.to_string()),
        };
        let spec = *decoded.spec();
        rate = spec.rate;
        let channels = spec.channels.count().max(1);
        let sb = match &mut buf {
            Some(b) if b.capacity() >= decoded.capacity() * channels => b,
            _ => buf.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        sb.copy_interleaved_ref(decoded);
        let inv = 1.0 / channels as f32;
        mono.extend(sb.samples().chunks_exact(channels).map(|f| f.iter().sum::<f32>() * inv));
    }

    if mono.is_empty() {
        return Err("fichier vide".into());
    }
    resample_offline(&mono, rate, RATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Écrit un WAV PCM 16 bits stéréo minimal.
    fn write_wav(path: &Path, rate: u32, frames: &[(i16, i16)]) {
        let data_len = (frames.len() * 4) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&2u16.to_le_bytes()); // stéréo
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for (l, r) in frames {
            b.extend_from_slice(&l.to_le_bytes());
            b.extend_from_slice(&r.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn decodes_stereo_wav_to_mono_48k() {
        let path = std::env::temp_dir().join(format!("sb-test-{}.wav", uuid::Uuid::new_v4()));
        // 0,5 s à 48 kHz : gauche = 0,5, droite = 0 → mono = 0,25
        write_wav(&path, 48_000, &vec![(16_384, 0); 24_000]);
        let pcm = decode(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(pcm.len(), 24_000);
        assert!((pcm[100] - 0.25).abs() < 1e-3, "{}", pcm[100]);
    }

    #[test]
    fn resamples_other_rates() {
        let path = std::env::temp_dir().join(format!("sb-test-{}.wav", uuid::Uuid::new_v4()));
        write_wav(&path, 44_100, &vec![(1000, 1000); 44_100]);
        let pcm = decode(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(pcm.len(), 48_000);
    }

    #[test]
    fn rejects_non_audio() {
        let path = std::env::temp_dir().join(format!("sb-test-{}.mp3", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"pas du son").unwrap();
        assert!(decode(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(is_audio_file(Path::new("a.FLAC")));
        assert!(!is_audio_file(Path::new("a.txt")));
    }
}
