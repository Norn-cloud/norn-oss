use std::io::Cursor;

use serde::{Deserialize, Serialize};
use symphonia::core::{
    codecs::audio::AudioDecoderOptions,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::{MediaSourceStream, MediaSourceStreamOptions},
    meta::MetadataOptions,
};

use crate::{
    Artifact, LossKind, Parsed, Result, ResultExt as _, WorkerError, invalid, limit_input, loss,
};

const MAX_SAMPLES: usize = 16_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AudioInfo {
    pub channels: u16,
    pub sample_rate_hz: u32,
    pub frames: usize,
    /// Duration as a floored integer number of microseconds.
    pub duration_us: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleRate {
    Source,
    Hertz(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioOutput {
    PcmS16Le,
    WavS16Le,
}

/// Inspect the selected audio track by counting decoded frames.
pub fn inspect(bytes: &[u8]) -> Result<Parsed<AudioInfo>> {
    let (info, _) = decode(bytes, DecodeMode::Inspect)?;
    Ok(Parsed::new(bytes, info, Vec::new()))
}

/// Decode audio to interleaved signed 16-bit PCM or PCM/WAV. Resampling uses
/// deterministic linear interpolation and preserves the source channel count.
pub fn normalize(bytes: &[u8], rate: SampleRate, format: AudioOutput) -> Result<Artifact> {
    let (info, samples) = decode(bytes, DecodeMode::Samples)?;
    let target = match rate {
        SampleRate::Source => info.sample_rate_hz,
        SampleRate::Hertz(rate) if (8000..=192_000).contains(&rate) => rate,
        SampleRate::Hertz(_) => {
            return Err(invalid("audio sample rate", "expected 8000–192000 Hz"));
        }
    };
    let mut losses = vec![
        loss(
            LossKind::Metadata,
            "audio",
            "only the primary audio track is emitted; source metadata is omitted",
        ),
        loss(
            LossKind::Precision,
            "audio",
            "samples normalized to signed 16-bit PCM",
        ),
    ];
    let samples = if target == info.sample_rate_hz {
        samples
    } else {
        losses.push(loss(
            LossKind::Resampled,
            "audio",
            format!(
                "linear interpolation from {} Hz to {target} Hz",
                info.sample_rate_hz
            ),
        ));
        resample(&samples, info, target)?
    };
    let payload_bytes = samples.len().saturating_mul(2);
    let mut output = match format {
        AudioOutput::PcmS16Le => Vec::with_capacity(payload_bytes),
        AudioOutput::WavS16Le => wav_header(info.channels, target, samples.len(), payload_bytes)?,
    };
    for sample in samples {
        output.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(Artifact::new(bytes, output, losses))
}

#[derive(Clone, Copy, PartialEq)]
enum DecodeMode {
    Inspect,
    Samples,
}

fn decode(bytes: &[u8], mode: DecodeMode) -> Result<(AudioInfo, Vec<i16>)> {
    limit_input(bytes)?;
    let stream = MediaSourceStream::new(
        Box::new(Cursor::new(bytes.to_vec())),
        MediaSourceStreamOptions::default(),
    );
    let mut format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .or_invalid("audio container")?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| invalid("audio", "no audio track"))?;
    let id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| invalid("audio", "missing audio codec parameters"))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .or_invalid("audio codec")?;
    let mut shape = None;
    let mut count = 0_usize;
    let mut frames = 0_usize;
    let mut samples = Vec::new();
    while let Some(packet) = format.next_packet().or_invalid("audio packet")? {
        if packet.track_id != id {
            continue;
        }
        let audio = decoder.decode(&packet).or_invalid("audio samples")?;
        let spec = audio.spec();
        let channels = u16::try_from(spec.channels().count()).or_invalid("audio channels")?;
        let rate = spec.rate();
        if channels == 0 || channels > 32 || rate == 0 || rate > 384_000 {
            return Err(invalid("audio", "unsupported channel count or sample rate"));
        }
        if *shape.get_or_insert((channels, rate)) != (channels, rate) {
            return Err(invalid(
                "audio",
                "channel layout or sample rate changed during decoding",
            ));
        }
        let next = count.saturating_add(audio.samples_interleaved());
        if next > MAX_SAMPLES {
            return Err(WorkerError::Limit("decoded audio samples"));
        }
        if mode == DecodeMode::Samples {
            samples.resize(next, 0_i16);
            let output = samples
                .get_mut(count..next)
                .ok_or_else(|| invalid("audio", "invalid sample extent"))?;
            audio.copy_to_slice_interleaved(output);
        }
        count = next;
        frames = frames.saturating_add(audio.frames());
    }
    let (channels, sample_rate_hz) =
        shape.ok_or_else(|| invalid("audio", "no decoded audio frames"))?;
    let duration_us = u64::try_from(frames)
        .unwrap_or(u64::MAX)
        .saturating_mul(1_000_000)
        .checked_div(u64::from(sample_rate_hz))
        .unwrap_or_default();
    Ok((
        AudioInfo {
            channels,
            sample_rate_hz,
            frames,
            duration_us,
        },
        samples,
    ))
}

fn resample(samples: &[i16], info: AudioInfo, target: u32) -> Result<Vec<i16>> {
    let denominator = i64::from(target);
    let target = u64::from(target);
    let source = u64::from(info.sample_rate_hz);
    let channels = usize::from(info.channels);
    let frames = u64::try_from(info.frames).or_invalid("audio frames")?;
    let output_frames = frames
        .checked_mul(target)
        .ok_or(WorkerError::Limit("resampled audio frames"))?
        .div_ceil(source);
    let output_samples = output_frames
        .checked_mul(u64::from(info.channels))
        .filter(|&count| count <= u64::try_from(MAX_SAMPLES).unwrap_or(u64::MAX))
        .and_then(|count| usize::try_from(count).ok())
        .ok_or(WorkerError::Limit("resampled audio samples"))?;
    let mut output = Vec::with_capacity(output_samples);
    for frame in 0..output_frames {
        let position = frame
            .checked_mul(source)
            .ok_or(WorkerError::Limit("audio source position"))?;
        let index = usize::try_from(position.checked_div(target).unwrap_or_default())
            .or_invalid("audio frame index")?;
        let weight =
            i64::try_from(position.checked_rem(target).unwrap_or_default()).unwrap_or_default();
        let left = index.saturating_mul(channels);
        let right = index
            .saturating_add(1)
            .min(info.frames.saturating_sub(1))
            .saturating_mul(channels);
        for channel in 0..channels {
            let at = |offset: usize| {
                samples
                    .get(offset.saturating_add(channel))
                    .map(|&sample| i64::from(sample))
                    .ok_or_else(|| invalid("audio", "invalid interleaved sample index"))
            };
            let value = at(left)?
                .saturating_mul(denominator.saturating_sub(weight))
                .saturating_add(at(right)?.saturating_mul(weight));
            let scaled = value
                .checked_div(denominator)
                .ok_or_else(|| invalid("audio", "zero target sample rate"))?;
            output.push(i16::try_from(scaled).or_invalid("audio sample")?);
        }
    }
    Ok(output)
}

fn wav_header(
    channels: u16,
    rate: u32,
    sample_count: usize,
    payload_bytes: usize,
) -> Result<Vec<u8>> {
    let data_size = u32::try_from(sample_count.saturating_mul(2)).or_invalid("WAV")?;
    let block = channels.saturating_mul(2);
    let mut bytes = Vec::with_capacity(payload_bytes.saturating_add(44));
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&data_size.saturating_add(36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&rate.saturating_mul(u32::from(block)).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_size.to_le_bytes());
    Ok(bytes)
}
