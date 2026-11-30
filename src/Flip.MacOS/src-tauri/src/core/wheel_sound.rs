use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundEffect {
    WheelOpen,
    SectorTick,
    FaceFlip,
    ConvertSuccess,
    ErrorAlert,
}

impl SoundEffect {
    pub fn filename(self) -> &'static str {
        match self {
            SoundEffect::WheelOpen => "wheel-open.wav",
            SoundEffect::SectorTick => "sector-tick.wav",
            SoundEffect::FaceFlip => "face-flip.wav",
            SoundEffect::ConvertSuccess => "convert-success.wav",
            SoundEffect::ErrorAlert => "error-alert.wav",
        }
    }
}

/// Port of `WheelSound.CreateWave`: synthesizes 22050 Hz 16-bit mono PCM RIFF WAV in memory.
pub fn synthesize_wave_for(effect: SoundEffect) -> Vec<u8> {
    match effect {
        SoundEffect::WheelOpen => synthesize_sine_chirp(360.0, 540.0, 72, 0.18),
        SoundEffect::SectorTick => synthesize_sine_chirp(820.0, 760.0, 18, 0.11),
        SoundEffect::FaceFlip => synthesize_sine_chirp(480.0, 660.0, 58, 0.16),
        SoundEffect::ConvertSuccess => synthesize_two_tone(523.25, 783.99, 130, 0.18),
        SoundEffect::ErrorAlert => synthesize_sine_chirp(320.0, 210.0, 140, 0.20),
    }
}

fn synthesize_sine_chirp(f0: f64, f1: f64, duration_ms: usize, amplitude: f64) -> Vec<u8> {
    let sample_rate = 22_050usize;
    let total = (sample_rate * duration_ms) / 1000;
    let mut samples = Vec::with_capacity(total);
    let mut phase = 0.0_f64;
    for i in 0..total {
        let t = i as f64 / total.max(1) as f64;
        let freq = f0 + (f1 - f0) * t;
        phase += std::f64::consts::TAU * freq / sample_rate as f64;
        let env = (std::f64::consts::PI * t).sin();
        let val = (phase.sin() * env * amplitude * i16::MAX as f64) as i16;
        samples.push(val);
    }
    encode_pcm16_wav(&samples, sample_rate as u32)
}

fn synthesize_two_tone(f0: f64, f1: f64, duration_ms: usize, amplitude: f64) -> Vec<u8> {
    let sample_rate = 22_050usize;
    let total = (sample_rate * duration_ms) / 1000;
    let half = total / 2;
    let mut samples = Vec::with_capacity(total);
    let mut phase = 0.0_f64;
    for i in 0..total {
        let freq = if i < half { f0 } else { f1 };
        phase += std::f64::consts::TAU * freq / sample_rate as f64;
        let local_t = if i < half {
            i as f64 / half.max(1) as f64
        } else {
            (i - half) as f64 / (total - half).max(1) as f64
        };
        let env = (std::f64::consts::PI * local_t).sin().sqrt();
        let val = (phase.sin() * env * amplitude * i16::MAX as f64) as i16;
        samples.push(val);
    }
    encode_pcm16_wav(&samples, sample_rate as u32)
}

pub fn encode_pcm16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    wav
}

pub fn resolve_sound_path(resources_dir: Option<&Path>, effect: SoundEffect) -> Option<PathBuf> {
    if let Some(dir) = resources_dir {
        let candidate = dir.join(effect.filename());
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn play_wav_best_effort(path: &Path) {
    if !path.is_file() {
        return;
    }
    let afplay = Path::new("/usr/bin/afplay");
    if !afplay.is_file() {
        return;
    }
    let path_owned = path.to_path_buf();
    std::thread::spawn(move || {
        let _ = Command::new("/usr/bin/afplay")
            .arg(&path_owned)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_riff_wav_headers() {
        for effect in [
            SoundEffect::WheelOpen,
            SoundEffect::SectorTick,
            SoundEffect::FaceFlip,
            SoundEffect::ConvertSuccess,
            SoundEffect::ErrorAlert,
        ] {
            let wav = synthesize_wave_for(effect);
            assert!(wav.len() > 44);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");
        }
    }
}
