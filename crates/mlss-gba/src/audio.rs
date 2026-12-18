//! Audio output via cpal. Pulls stereo f32 samples from the APU's output
//! buffer and plays them on the default audio device. Includes a simple
//! linear-interpolation sample-rate converter from the APU's native rate
//! (32768 Hz) to the output device's rate.

#![forbid(unsafe_code)]

use crate::apu::{Apu, SAMPLE_RATE, StereoSample};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::FromSample;
use std::sync::Arc;
use std::sync::Mutex;

/// Audio output sink. Holds a cpal output stream and drains the APU's sample
/// buffer on the audio callback thread.
pub struct AudioOutput {
    _stream: cpal::Stream,
    apu_output: Arc<Mutex<Vec<StereoSample>>>,
}

impl AudioOutput {
    /// Open the default output device and start playing samples from `apu`.
    pub fn new(apu: &Apu) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default output device")?;

        let supported_config = device.default_output_config()?;
        let sample_format = supported_config.sample_format();
        let config: cpal::StreamConfig = supported_config.into();

        let apu_output = apu.output_handle();

        let stream = match sample_format {
            cpal::SampleFormat::F32 => {
                build_stream::<f32>(&device, &config, apu_output.clone())?
            }
            cpal::SampleFormat::F64 => {
                build_stream::<f64>(&device, &config, apu_output.clone())?
            }
            cpal::SampleFormat::U16 => {
                build_stream::<u16>(&device, &config, apu_output.clone())?
            }
            cpal::SampleFormat::I16 => {
                build_stream::<i16>(&device, &config, apu_output.clone())?
            }
            _ => return Err("unsupported sample format".into()),
        };

        stream.play()?;
        Ok(Self {
            _stream: stream,
            apu_output,
        })
    }
}

/// Resampler: linear interpolation from `in_rate` to `out_rate`.
struct Resampler {
    in_rate: f64,
    out_rate: f64,
    /// Phase accumulator in input-sample units.
    phase: f64,
    /// Previous input sample (for interpolation).
    prev: StereoSample,
    /// Have we seen at least one input sample?
    have_prev: bool,
}

impl Resampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Resampler {
            in_rate: in_rate as f64,
            out_rate: out_rate as f64,
            phase: 0.0,
            prev: StereoSample::default(),
            have_prev: false,
        }
    }

    /// Produce `out.len()` output samples from `input`. Returns the number of
    /// input samples consumed.
    fn process(&mut self, input: &[StereoSample], out: &mut [StereoSample]) -> usize {
        let ratio = self.in_rate / self.out_rate;
        let mut out_idx = 0;
        let mut in_consumed = 0;

        while out_idx < out.len() {
            self.phase += ratio;

            while self.phase >= 1.0 && in_consumed + 1 < input.len() {
                self.prev = input[in_consumed];
                self.have_prev = true;
                self.phase -= 1.0;
                in_consumed += 1;
            }

            if !self.have_prev {
                out[out_idx] = StereoSample::default();
            } else if in_consumed + 1 >= input.len() {
                out[out_idx] = self.prev;
            } else {
                let next = input[in_consumed + 1];
                let t = self.phase;
                out[out_idx] = StereoSample {
                    left: self.prev.left + (next.left - self.prev.left) * t as f32,
                    right: self.prev.right + (next.right - self.prev.right) * t as f32,
                };
            }
            out_idx += 1;
        }

        in_consumed
    }
}

fn build_stream<T: cpal::SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    apu_output: Arc<Mutex<Vec<StereoSample>>>,
) -> Result<cpal::Stream, Box<dyn std::error::Error + Send + Sync>> {
    let sample_rate = config.sample_rate.0;
    let channels = config.channels as usize;

    let mut resampler = Resampler::new(SAMPLE_RATE, sample_rate);
    let mut input_buf: Vec<StereoSample> = Vec::with_capacity(1024);

    let err_fn = move |err: cpal::StreamError| {
        eprintln!("audio stream error: {err}");
    };

    let stream = device.build_output_stream(
        config,
        move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut out_idx = 0;
            while out_idx < output.len() / channels {
                if input_buf.is_empty() {
                    let mut buf = apu_output.lock().unwrap();
                    let n = buf.len().min(1024);
                    for _ in 0..n {
                        input_buf.push(buf.remove(0));
                    }
                    drop(buf);
                }

                let frames_needed = (output.len() - out_idx) / channels;
                let mut out_frames = vec![StereoSample::default(); frames_needed];
                let consumed = resampler.process(&input_buf, &mut out_frames);

                if consumed > 0 {
                    input_buf.drain(0..consumed.min(input_buf.len()));
                }

                for frame in &out_frames {
                    let l = frame.left.clamp(-1.0, 1.0);
                    let r = frame.right.clamp(-1.0, 1.0);
                    for ch in 0..channels {
                        let idx = out_idx * channels + ch;
                        if idx < output.len() {
                            let val = if ch == 0 { l } else { r };
                            output[idx] = T::from_sample(val);
                        }
                    }
                    out_idx += 1;
                }
            }
        },
        err_fn,
        None,
    )?;

    Ok(stream)
}
