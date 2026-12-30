//! Minimal safe wrapper over libopus 1.6, built with DRED and OSCE: linked
//! from `opusic-sys` on desktop, compiled to wasm by `build.rs` in the browser.
//!
//! The `opus` crate exposes neither Deep Redundancy (DRED) nor the decoder
//! complexity that enables neural PLC / OSCE, so this module wraps just what
//! the real-time path needs. Every handle is owned, freed on drop, and only
//! used from one thread at a time (`Send`, not `Sync`).

#![expect(unsafe_code, reason = "calls libopus")]

use crate::ffi;
use std::ffi::{CStr, c_int};
use std::ptr::NonNull;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(c_int);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // SAFETY: opus_strerror always returns a valid static C string.
        let s = unsafe { CStr::from_ptr(ffi::opus_strerror(self.0)) };
        write!(f, "{} ({})", s.to_string_lossy(), self.0)
    }
}

impl std::error::Error for Error {}

fn check(rc: c_int) -> Result<c_int> {
    if rc < 0 { Err(Error(rc)) } else { Ok(rc) }
}

/// Version of the linked libopus, e.g. "libopus 1.6.1".
pub fn version() -> String {
    // SAFETY: static C string owned by libopus.
    unsafe { CStr::from_ptr(ffi::opus_get_version_string()) }
        .to_string_lossy()
        .into_owned()
}

/// Whether the packet carries in-band FEC (LBRR) for the previous frame.
pub fn packet_has_lbrr(packet: &[u8]) -> bool {
    let Ok(len) = i32::try_from(packet.len()) else {
        return false;
    };
    // SAFETY: pointer/length describe a live slice; libopus only reads it.
    unsafe { ffi::opus_packet_has_lbrr(packet.as_ptr(), len) > 0 }
}

/// Samples at 48 kHz in a packet (`None` if it is malformed).
pub fn packet_samples(packet: &[u8]) -> Option<usize> {
    let len = i32::try_from(packet.len()).ok()?;
    // SAFETY: pointer/length describe a live slice; libopus only reads it.
    let n = unsafe { ffi::opus_packet_get_nb_samples(packet.as_ptr(), len, crate::RATE as i32) };
    usize::try_from(n).ok()
}

/// Number of 20 ms frames in a packet (0 if it is malformed or not a whole
/// number of 20 ms frames).
pub fn packet_frames(packet: &[u8]) -> usize {
    let n = packet_samples(packet).unwrap_or(0);
    if n.is_multiple_of(crate::FRAME) {
        n / crate::FRAME
    } else {
        0
    }
}

pub struct Encoder(NonNull<ffi::OpusEncoder>);

// SAFETY: the encoder state is plain memory owned by this handle; it is moved
// between threads but never shared (no `Sync`).
unsafe impl Send for Encoder {}

impl Encoder {
    /// Mono VoIP encoder.
    pub fn new_voip(rate: i32) -> Result<Self> {
        Self::new(rate, ffi::OPUS_APPLICATION_VOIP)
    }

    /// Mono encoder for any sound, music above all.
    pub fn new_audio(rate: i32) -> Result<Self> {
        Self::new(rate, ffi::OPUS_APPLICATION_AUDIO)
    }

    fn new(rate: i32, application: c_int) -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid out-pointer; result checked for null.
        let p = unsafe { ffi::opus_encoder_create(rate, 1, application, &mut err) };
        check(err)?;
        NonNull::new(p).map(Self).ok_or(Error(ffi::OPUS_ALLOC_FAIL))
    }

    /// Integer `OPUS_SET_*` request.
    pub fn set(&mut self, request: c_int, value: i32) -> Result<()> {
        // SAFETY: every SET request used here takes exactly one opus_int32.
        check(unsafe { ffi::encoder_set(self.0.as_ptr(), request, value) }).map(drop)
    }

    /// Integer `OPUS_GET_*` request (`OPUS_SET_*` + 1), to check settings.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub fn get(&mut self, request: c_int) -> Result<i32> {
        let mut v = 0;
        // SAFETY: GET requests write exactly one opus_int32.
        check(unsafe { ffi::encoder_get(self.0.as_ptr(), request, &mut v) }).map(|_| v)
    }

    pub fn encode_float(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize> {
        let frame = c_int::try_from(pcm.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?;
        let max = i32::try_from(out.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?;
        // SAFETY: input/output pointers and lengths come from live slices.
        let n = unsafe {
            ffi::opus_encode_float(self.0.as_ptr(), pcm.as_ptr(), frame, out.as_mut_ptr(), max)
        };
        check(n).map(|n| n as usize)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_encoder_create, destroyed exactly once.
        unsafe { ffi::opus_encoder_destroy(self.0.as_ptr()) }
    }
}

pub struct Decoder(NonNull<ffi::OpusDecoder>);

// SAFETY: see `Encoder`.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new_mono(rate: i32) -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid out-pointer; result checked for null.
        let p = unsafe { ffi::opus_decoder_create(rate, 1, &mut err) };
        check(err)?;
        NonNull::new(p).map(Self).ok_or(Error(ffi::OPUS_ALLOC_FAIL))
    }

    /// Integer `OPUS_SET_*` request.
    pub fn set(&mut self, request: c_int, value: i32) -> Result<()> {
        // SAFETY: every SET request used here takes exactly one opus_int32.
        check(unsafe { ffi::decoder_set(self.0.as_ptr(), request, value) }).map(drop)
    }

    pub fn reset(&mut self) {
        // SAFETY: OPUS_RESET_STATE takes no argument.
        unsafe { ffi::decoder_reset(self.0.as_ptr()) };
    }

    /// Decode `packet` (or conceal a loss when `None`) into `out`, whose
    /// length is the frame size. `fec` decodes the LBRR copy of the previous
    /// frame carried by `packet`.
    pub fn decode_float(
        &mut self,
        packet: Option<&[u8]>,
        out: &mut [f32],
        fec: bool,
    ) -> Result<usize> {
        let frame = c_int::try_from(out.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?;
        let (ptr, len) = match packet {
            Some(p) => (
                p.as_ptr(),
                i32::try_from(p.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?,
            ),
            None => (std::ptr::null(), 0),
        };
        // SAFETY: input (or null for PLC) and output come from live slices.
        let n = unsafe {
            ffi::opus_decode_float(
                self.0.as_ptr(),
                ptr,
                len,
                out.as_mut_ptr(),
                frame,
                c_int::from(fec),
            )
        };
        check(n).map(|n| n as usize)
    }

    /// Synthesize the frame that started `offset` samples before the packet
    /// `dred` was parsed from, using its Deep Redundancy data.
    pub fn decode_dred(&mut self, dred: &Dred, offset: i32, out: &mut [f32]) -> Result<usize> {
        let frame = i32::try_from(out.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?;
        // SAFETY: `dred` was filled by opus_dred_parse; output is a live slice.
        let n = unsafe {
            ffi::opus_decoder_dred_decode_float(
                self.0.as_ptr(),
                dred.0.as_ptr(),
                offset,
                out.as_mut_ptr(),
                frame,
            )
        };
        check(n).map(|n| n as usize)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_decoder_create, destroyed exactly once.
        unsafe { ffi::opus_decoder_destroy(self.0.as_ptr()) }
    }
}

/// Holds the DRED neural decoder model (shared by all streams of a thread).
pub struct DredDecoder(NonNull<ffi::OpusDREDDecoder>);

// SAFETY: see `Encoder`.
unsafe impl Send for DredDecoder {}

impl DredDecoder {
    pub fn new() -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid out-pointer; result checked for null.
        let p = unsafe { ffi::opus_dred_decoder_create(&mut err) };
        check(err)?;
        NonNull::new(p).map(Self).ok_or(Error(ffi::OPUS_ALLOC_FAIL))
    }

    /// Parse the redundancy carried by `packet` into `dred`, decoding at most
    /// `max_samples` (48 kHz) of history. Returns how many samples before the
    /// packet are covered (0 when it carries none).
    pub fn parse(
        &mut self,
        dred: &mut Dred,
        packet: &[u8],
        max_samples: i32,
        rate: i32,
    ) -> Result<i32> {
        let len = i32::try_from(packet.len()).map_err(|_| Error(ffi::OPUS_BAD_ARG))?;
        let mut end: c_int = 0;
        // SAFETY: all pointers are valid for the call; libopus only reads `packet`.
        let rc = unsafe {
            ffi::opus_dred_parse(
                self.0.as_ptr(),
                dred.0.as_ptr(),
                packet.as_ptr(),
                len,
                max_samples,
                rate,
                &mut end,
                0,
            )
        };
        check(rc)
    }
}

impl Drop for DredDecoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_dred_decoder_create, destroyed exactly once.
        unsafe { ffi::opus_dred_decoder_destroy(self.0.as_ptr()) }
    }
}

/// Decoded Deep Redundancy of one packet.
pub struct Dred(NonNull<ffi::OpusDRED>);

// SAFETY: see `Encoder`.
unsafe impl Send for Dred {}

impl Dred {
    pub fn new() -> Result<Self> {
        let mut err = 0;
        // SAFETY: valid out-pointer; result checked for null.
        let p = unsafe { ffi::opus_dred_alloc(&mut err) };
        check(err)?;
        NonNull::new(p).map(Self).ok_or(Error(ffi::OPUS_ALLOC_FAIL))
    }
}

impl Drop for Dred {
    fn drop(&mut self) {
        // SAFETY: created by opus_dred_alloc, freed exactly once.
        unsafe { ffi::opus_dred_free(self.0.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctl;

    const RATE: i32 = 48_000;
    const FRAME: usize = 960;

    fn voice_like(n: usize, t0: usize) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = (t0 + i) as f32 / RATE as f32;
                // harmonic-rich, amplitude-modulated tone (vowel-ish)
                let env = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.0 * t).sin();
                env * (0..6)
                    .map(|h| {
                        (2.0 * std::f32::consts::PI * 140.0 * (h + 1) as f32 * t).sin()
                            / (h + 1) as f32
                    })
                    .sum::<f32>()
                    * 0.2
            })
            .collect()
    }

    #[test]
    fn links_libopus_1_6() {
        assert!(version().contains("1.6"), "{}", version());
    }

    #[test]
    fn dred_recovers_a_burst() {
        let mut enc = Encoder::new_voip(RATE).unwrap();
        enc.set(ctl::BITRATE, 48_000).unwrap();
        enc.set(ctl::INBAND_FEC, 1).unwrap();
        enc.set(ctl::PACKET_LOSS_PERC, 20).unwrap();
        enc.set(ctl::DRED_DURATION, 100).unwrap();
        let mut packets = Vec::new();
        let mut out = [0u8; 1500];
        for i in 0..100 {
            let n = enc
                .encode_float(&voice_like(FRAME, i * FRAME), &mut out)
                .unwrap();
            packets.push(out[..n].to_vec());
        }
        let mut dec = Decoder::new_mono(RATE).unwrap();
        dec.set(ctl::COMPLEXITY, 7).unwrap();
        let mut dred_dec = DredDecoder::new().unwrap();
        let mut dred = Dred::new().unwrap();
        let mut pcm = [0f32; FRAME];
        for p in &packets[..90] {
            dec.decode_float(Some(p), &mut pcm, false).unwrap();
        }
        // packets 90..94 lost; 94 arrives and must carry >= 80 ms of history
        let covered = dred_dec
            .parse(&mut dred, &packets[94], 4 * FRAME as i32, RATE)
            .unwrap();
        assert!(
            covered >= 4 * FRAME as i32,
            "DRED covered only {covered} samples"
        );
        for k in (1..=4).rev() {
            assert_eq!(
                dec.decode_dred(&dred, k * FRAME as i32, &mut pcm).unwrap(),
                FRAME
            );
            assert!(pcm.iter().all(|x| x.is_finite()));
        }
        assert_eq!(
            dec.decode_float(Some(&packets[94]), &mut pcm, false)
                .unwrap(),
            FRAME
        );
        // PLC (neural at complexity >= 5) still works without any packet
        assert_eq!(dec.decode_float(None, &mut pcm, false).unwrap(), FRAME);
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Over a 200 ms burst, DRED keeps the speech energy where plain
    /// concealment fades out.
    #[test]
    fn dred_beats_concealment_on_long_bursts() {
        let mut enc = Encoder::new_voip(RATE).unwrap();
        enc.set(ctl::BITRATE, 48_000).unwrap();
        enc.set(ctl::INBAND_FEC, 1).unwrap();
        enc.set(ctl::PACKET_LOSS_PERC, 20).unwrap();
        enc.set(ctl::DRED_DURATION, 100).unwrap();
        let mut out = [0u8; 1500];
        let packets: Vec<Vec<u8>> = (0..120)
            .map(|i| {
                let n = enc
                    .encode_float(&voice_like(FRAME, i * FRAME), &mut out)
                    .unwrap();
                out[..n].to_vec()
            })
            .collect();
        let (lost, next) = (100..110, 110);
        let run = |use_dred: bool| -> (f32, f32) {
            let mut dec = Decoder::new_mono(RATE).unwrap();
            dec.set(ctl::COMPLEXITY, 7).unwrap();
            let mut reference = Decoder::new_mono(RATE).unwrap();
            let mut dred_dec = DredDecoder::new().unwrap();
            let mut dred = Dred::new().unwrap();
            let (mut pcm, mut refpcm) = ([0f32; FRAME], [0f32; FRAME]);
            for p in &packets[..lost.start] {
                dec.decode_float(Some(p), &mut pcm, false).unwrap();
                reference.decode_float(Some(p), &mut refpcm, false).unwrap();
            }
            let gap = (next - lost.start) as i32;
            let covered = dred_dec
                .parse(&mut dred, &packets[next], gap * FRAME as i32, RATE)
                .unwrap();
            let (mut got, mut want) = (0f32, 0f32);
            for i in lost.clone() {
                let offset = (next - i) as i32 * FRAME as i32;
                if use_dred && covered >= offset {
                    dec.decode_dred(&dred, offset, &mut pcm).unwrap();
                } else {
                    dec.decode_float(None, &mut pcm, false).unwrap();
                }
                reference
                    .decode_float(Some(&packets[i]), &mut refpcm, false)
                    .unwrap();
                // energy of the second half of the burst, where PLC has faded
                if i >= lost.start + 5 {
                    got += rms(&pcm);
                    want += rms(&refpcm);
                }
            }
            (got, want)
        };
        let (plc, want) = run(false);
        let (dred, _) = run(true);
        eprintln!("burst 100-200 ms energy: reference {want:.3}, DRED {dred:.3}, PLC {plc:.3}");
        assert!(dred > 0.5 * want, "DRED kept {dred:.3} of {want:.3}");
        assert!(dred > 2.0 * plc, "DRED {dred:.3} vs PLC {plc:.3}");
    }

    #[test]
    fn decoder_refuses_bad_settings() {
        let mut dec = Decoder::new_mono(RATE).unwrap();
        assert!(dec.set(ctl::COMPLEXITY, 10).is_ok());
        assert_eq!(dec.set(ctl::COMPLEXITY, 11), Err(Error(ffi::OPUS_BAD_ARG)));
    }

    /// After a reset, concealment has no history to extend: silence.
    #[test]
    fn decoder_reset_forgets_the_talker() {
        let mut enc = Encoder::new_voip(RATE).unwrap();
        let mut dec = Decoder::new_mono(RATE).unwrap();
        let mut out = [0u8; 1500];
        let mut pcm = [0f32; FRAME];
        for i in 0..10 {
            let n = enc
                .encode_float(&voice_like(FRAME, i * FRAME), &mut out)
                .unwrap();
            dec.decode_float(Some(&out[..n]), &mut pcm, false).unwrap();
        }
        let level = |p: &[f32]| p.iter().map(|v| v * v).sum::<f32>();
        dec.decode_float(None, &mut pcm, false).unwrap();
        assert!(
            level(&pcm) > 0.1,
            "concealment extends the speech: {}",
            level(&pcm)
        );
        dec.reset();
        dec.decode_float(None, &mut pcm, false).unwrap();
        assert!(level(&pcm) < 1e-6, "{}", level(&pcm));
    }
}
