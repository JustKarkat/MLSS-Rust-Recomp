//! m4a direct-sound sample ripping. Each sample in the game's sound bank is
//! a 16-byte header followed by signed 8-bit PCM at 32.768 kHz-ish (the
//! rate field is `Hz * 1024` when played through the m4a mixer).
//!
//! Header layout (verified against sample_000 at ROM 0x08A80A68):
//!
//! ```text
//! u32 flags      — 0x40000000 for plain PCM
//! u32 rate       — (sample_rate_hz * 1024) rounded
//! u32 loop_start — offset of the loop point (0 = one-shot)
//! u32 length     — PCM data length in bytes
//! ```

/// One ripped PCM sample.
#[derive(Clone, Debug)]
pub struct Sample {
    pub flags: u32,
    /// Playback rate field as stored (`Hz * 1024`).
    pub rate: u32,
    /// Effective sample rate in Hz (`rate / 1024`).
    pub rate_hz: f64,
    pub loop_start: u32,
    pub data: Vec<i8>,
}

impl Sample {
    /// Parse a sample header + PCM from `rom` at `off`.
    pub fn parse(rom: &[u8], off: usize) -> Option<Sample> {
        let h = rom.get(off..off + 16)?;
        let flags = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let rate = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        let loop_start = u32::from_le_bytes([h[8], h[9], h[10], h[11]]);
        let length = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
        // Sanity: known bank samples carry this flag and sane lengths.
        if flags & 0xC000_0000 != 0x4000_0000 || length == 0 || length > 0x10_0000 {
            return None;
        }
        let data = rom.get(off + 16..off + 16 + length)?;
        Some(Sample {
            flags,
            rate,
            rate_hz: rate as f64 / 1024.0,
            loop_start,
            data: data.iter().map(|&b| b as i8).collect(),
        })
    }
}

/// Write a sample as an 8-bit WAV file (unsigned PCM8, mono).
pub fn write_wav(sample: &Sample, out: &mut Vec<u8>) {
    let sample_rate = sample.rate_hz.round() as u32;
    let data_len = sample.data.len() as u32;
    // RIFF header for 8-bit mono PCM.
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes()); // byte rate (1 byte/sample)
    out.extend_from_slice(&1u16.to_le_bytes()); // block align
    out.extend_from_slice(&8u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &b in &sample.data {
        out.push((b as u8) ^ 0x80); // signed → unsigned PCM8
    }
}

/// Heuristic scan for sample headers in a ROM region: a plausible flags/rate
/// pair followed by in-bounds PCM. Returns candidate offsets in order.
pub fn scan_samples(rom: &[u8]) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut off = 0usize;
    while off + 16 <= rom.len() {
        if Sample::parse(rom, off).is_some() {
            let s = Sample::parse(rom, off).unwrap();
            hits.push(off);
            off += 16 + s.data.len();
        } else {
            off += 4;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_shape() {
        let s = Sample {
            flags: 0x4000_0000,
            rate: 0x8000, // 32768*1024*? → rate/1024 = 32 Hz? use 0x8000 → 32.0
            rate_hz: 32.0,
            loop_start: 0,
            data: vec![0, 127, -128],
        };
        let mut wav = Vec::new();
        write_wav(&s, &mut wav);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 3);
        assert_eq!(wav.len(), 44 + 3);
        assert_eq!(wav[44], 0x80); // 0 signed → 128 unsigned
    }
}
