//! Pure-Rust MP3 -> WAV conversion.
//!
//! Edge TTS returns MP3 chunks. The reply viewer contract expects 16-bit mono
//! PCM WAV at 24 kHz by default, so we decode MP3 with Symphonia and write the
//! WAV container with Hound, entirely in memory (no temp files, no ffmpeg).

use std::io::Cursor;

use anyhow::{Context, Result, anyhow, bail};
use hound::{SampleFormat, WavSpec, WavWriter};
use symphonia::core::audio::sample::Sample;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::config;

/// Decode MP3 bytes and encode a 16-bit mono 24 kHz PCM WAV in memory.
pub fn mp3_to_wav(mp3: &[u8]) -> Result<Vec<u8>> {
    if mp3.is_empty() {
        bail!("empty MP3 input");
    }

    let source = Cursor::new(mp3.to_vec());
    let mss = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");

    let format_opts = FormatOptions::default();
    let meta_opts = MetadataOptions::default();
    let dec_opts = AudioDecoderOptions::default();

    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, format_opts, meta_opts)
        .context("probing MP3 stream failed")?;

    let (track_id, mut decoder) = {
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| anyhow!("MP3 stream has no audio track"))?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| anyhow!("MP3 track has no audio codec parameters"))?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &dec_opts)
            .context("creating MP3 decoder failed")?;
        (track.id, decoder)
    };

    let mut mono: Vec<f32> = Vec::new();
    let mut source_rate: u32 = 0;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                bail!("MP3 decoder requested reset");
            }
            Err(error) => return Err(anyhow!("reading MP3 packet failed: {error}")),
        };
        if packet.track_id != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(buffer) => {
                let spec = buffer.spec();
                let rate = spec.rate();
                let channels = spec.channels().count().max(1);
                let sample_count = buffer.samples_interleaved();
                if sample_count == 0 || buffer.frames() == 0 {
                    continue;
                }
                if source_rate == 0 {
                    source_rate = rate;
                } else if source_rate != rate {
                    bail!("MP3 sample rate changed mid-stream ({source_rate} -> {rate})");
                }

                let mut samples = vec![0f32; sample_count];
                buffer.copy_to_slice_interleaved(&mut samples);

                if channels == 1 {
                    mono.extend_from_slice(&samples);
                } else {
                    mono.reserve(buffer.frames());
                    for frame in samples.chunks_exact(channels) {
                        let sum: f32 = frame.iter().copied().sum();
                        mono.push(sum / channels as f32);
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(anyhow!("decoding MP3 packet failed: {error}")),
        }
    }

    if mono.is_empty() || source_rate == 0 {
        bail!("MP3 stream decoded no audio");
    }

    let mono = if source_rate == config::EDGE_SAMPLE_RATE {
        mono
    } else {
        resample_linear(&mono, source_rate, config::EDGE_SAMPLE_RATE)
    };

    validate_samples(&mono)?;

    let spec = WavSpec {
        channels: 1,
        sample_rate: config::EDGE_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = WavWriter::new(&mut cursor, spec).context("creating WAV writer failed")?;
        for &sample in &mono {
            let value = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            writer
                .write_sample(value)
                .context("writing WAV sample failed")?;
        }
        writer.finalize().context("finalizing WAV failed")?;
    }

    let bytes = cursor.into_inner();
    if bytes.is_empty() {
        bail!("WAV encoder produced no audio");
    }
    Ok(bytes)
}

fn validate_samples(samples: &[f32]) -> Result<()> {
    let mut peak = 0f32;
    for &sample in samples {
        if !sample.is_finite() {
            bail!("decoded audio contains non-finite samples");
        }
        peak = peak.max(sample.abs());
    }
    if peak <= config::SILENCE_PEAK {
        bail!("decoded audio is silent");
    }
    Ok(())
}

/// Linear-interpolation resampler used only if Edge ever returns a rate other
/// than 24 kHz (the requested format is always 24 kHz MP3 today).
fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == to_rate {
        return input.to_vec();
    }
    let out_len = ((input.len() as u64 * u64::from(to_rate)) as f64 / f64::from(from_rate))
        .round()
        .max(1.0) as usize;
    let last = input.len() - 1;
    let step = f64::from(from_rate) / f64::from(to_rate);
    let mut output = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as f64 * step;
        let left = position.floor() as usize;
        if left >= last {
            output.push(input[last]);
        } else {
            let fraction = (position - left as f64) as f32;
            let a = input[left];
            let b = input[left + 1];
            output.push(a + (b - a) * fraction);
        }
    }
    output
}

/// Read a 16-bit mono WAV's key properties (used by tests and admin helpers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_bytes: usize,
    pub frames: u32,
}

pub fn inspect_wav(bytes: &[u8]) -> Result<WavInfo> {
    let mut reader = hound::WavReader::new(Cursor::new(bytes)).context("reading WAV failed")?;
    let spec = reader.spec();
    let frames = reader.duration();
    // Drain to make sure samples are readable.
    let mut samples = 0usize;
    for sample in reader.samples::<i16>() {
        sample.context("invalid WAV sample")?;
        samples += 1;
    }
    Ok(WavInfo {
        channels: spec.channels,
        sample_rate: spec.sample_rate,
        bits_per_sample: spec.bits_per_sample,
        data_bytes: samples * 2,
        frames,
    })
}

/// Build a tiny 16-bit mono WAV from float samples (test helper).
pub fn samples_to_wav(samples: &[f32], sample_rate: u32) -> Result<Vec<u8>> {
    validate_samples(samples)?;
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = WavWriter::new(&mut cursor, spec)?;
        for &sample in samples {
            writer.write_sample((sample.clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
        }
        writer.finalize()?;
    }
    Ok(cursor.into_inner())
}

// Silence unused-import warning on platforms/builds where the trait bound is
// inferred without naming it.
#[allow(dead_code)]
fn _assert_sample_trait<T: Sample>() {}
