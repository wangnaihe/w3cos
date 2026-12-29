//! Compressed audio decoding for `BaseAudioContext.decodeAudioData`.
//!
//! `symphonia` is a pure-Rust decoder. Enabled formats are WAV/PCM, MP3,
//! OGG/Vorbis, and FLAC. Unsupported or corrupt bytes return an error; this
//! module never invents silence.

use std::io::Cursor;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Planar PCM produced by a successful decode.
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: Vec<Vec<f32>>,
}

impl DecodedAudio {
    pub fn length(&self) -> usize {
        self.channels.first().map(Vec::len).unwrap_or(0)
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }
}

/// Decodes `bytes` into planar `f32` PCM. Failures are encoding errors.
pub fn decode_audio_bytes(bytes: &[u8]) -> Result<DecodedAudio, String> {
    if bytes.is_empty() {
        return Err("audio data is empty".into());
    }
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let probed = symphonia::default::get_probe()
        .format(
            &hint_for(bytes),
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| format!("unsupported or corrupt audio: {error}"))?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .cloned()
        .ok_or_else(|| "no audio track".to_string())?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|error| format!("unsupported audio codec: {error}"))?;

    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut sample_rate = 0_u32;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(error) => return Err(format!("corrupt audio: {error}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(error) => return Err(format!("corrupt audio: {error}")),
        };
        let spec = *decoded.spec();
        sample_rate = spec.rate;
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buffer.copy_planar_ref(decoded);
        let channel_count = spec.channels.count();
        if channel_count == 0 {
            return Err("decoded audio has no channels".into());
        }
        if channels.len() != channel_count {
            channels.resize(channel_count, Vec::new());
        }
        let samples = buffer.samples();
        if !samples.is_empty() && samples.len() % channel_count != 0 {
            return Err("decoded audio is not a whole number of frames".into());
        }
        let frames = samples.len() / channel_count;
        for channel in 0..channel_count {
            channels[channel].extend_from_slice(&samples[channel * frames..(channel + 1) * frames]);
        }
    }
    if sample_rate == 0 || channels.is_empty() || channels[0].is_empty() {
        return Err("decoded audio contained no samples".into());
    }
    let length = channels[0].len();
    if channels.iter().any(|channel| channel.len() != length) {
        return Err("decoded audio channels have different lengths".into());
    }
    Ok(DecodedAudio {
        sample_rate,
        channels,
    })
}

fn hint_for(bytes: &[u8]) -> Hint {
    let mut hint = Hint::new();
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        hint.with_extension("wav");
    } else if bytes.starts_with(b"OggS") {
        hint.with_extension("ogg");
    } else if bytes.starts_with(b"fLaC") {
        hint.with_extension("flac");
    } else if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0)
    {
        hint.with_extension("mp3");
    }
    hint
}

/// Little-endian 16-bit PCM WAV, used by tests that need a valid container.
pub fn encode_wav_i16(sample_rate: u32, channel_count: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channel_count.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channel_count) * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channel_count * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_pcm_round_trip_preserves_rate_channels_and_nonzero_samples() {
        let encoded = encode_wav_i16(8_000, 1, &[16384, -16384, 8192, -8192]);
        let decoded = decode_audio_bytes(&encoded).expect("valid WAV must decode");
        assert_eq!(decoded.sample_rate, 8_000);
        assert_eq!(decoded.channel_count(), 1);
        assert_eq!(decoded.length(), 4);
        let samples = &decoded.channels[0];
        assert!((samples[0] - 0.5).abs() < 1e-4, "{}", samples[0]);
        assert!((samples[1] + 0.5).abs() < 1e-4, "{}", samples[1]);
        assert!((samples[2] - 0.25).abs() < 1e-4, "{}", samples[2]);
        assert!((samples[3] + 0.25).abs() < 1e-4, "{}", samples[3]);
        assert!(samples.iter().any(|sample| sample.abs() > 0.1));
    }

    #[test]
    fn stereo_wav_keeps_both_channels() {
        let encoded = encode_wav_i16(16_000, 2, &[16384, -16384, 8192, -8192]);
        let decoded = decode_audio_bytes(&encoded).expect("stereo WAV must decode");
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.channel_count(), 2);
        assert_eq!(decoded.length(), 2);
        assert!((decoded.channels[0][0] - 0.5).abs() < 1e-4);
        assert!((decoded.channels[1][0] + 0.5).abs() < 1e-4);
    }

    #[test]
    fn corrupt_and_empty_bytes_are_encoding_errors() {
        assert!(decode_audio_bytes(&[]).is_err());
        assert!(decode_audio_bytes(b"not-audio").is_err());
        assert!(decode_audio_bytes(&[0xff; 32]).is_err());
        let mut truncated = encode_wav_i16(8_000, 1, &[1000, 2000, 3000]);
        truncated.truncate(20);
        assert!(decode_audio_bytes(&truncated).is_err());
    }
}
