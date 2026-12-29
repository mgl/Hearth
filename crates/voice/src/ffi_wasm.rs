//! libopus declarations for the browser build: the same libopus compiled by
//! `build.rs`, with the variadic `opus_*_ctl` calls wrapped in C
//! (`csrc/shim.c`).

use std::ffi::{c_char, c_int, c_uchar};

pub const OPUS_BAD_ARG: c_int = -1;
pub const OPUS_ALLOC_FAIL: c_int = -7;
pub const OPUS_APPLICATION_VOIP: c_int = 2048;
pub const OPUS_APPLICATION_AUDIO: c_int = 2049;

#[repr(C)]
pub struct OpusEncoder {
    _p: [u8; 0],
}
#[repr(C)]
pub struct OpusDecoder {
    _p: [u8; 0],
}
#[repr(C)]
pub struct OpusDREDDecoder {
    _p: [u8; 0],
}
#[repr(C)]
pub struct OpusDRED {
    _p: [u8; 0],
}

// SAFETY: the signatures are those of opus.h and of `csrc/shim.c`.
unsafe extern "C" {
    pub fn opus_strerror(error: c_int) -> *const c_char;
    pub fn opus_get_version_string() -> *const c_char;
    pub fn opus_packet_has_lbrr(packet: *const c_uchar, len: i32) -> c_int;
    pub fn opus_packet_get_nb_samples(packet: *const c_uchar, len: i32, fs: i32) -> c_int;
    pub fn opus_encoder_create(
        fs: i32,
        channels: c_int,
        application: c_int,
        error: *mut c_int,
    ) -> *mut OpusEncoder;
    pub fn opus_encoder_destroy(st: *mut OpusEncoder);
    pub fn opus_encode_float(
        st: *mut OpusEncoder,
        pcm: *const f32,
        frame_size: c_int,
        data: *mut c_uchar,
        max_data_bytes: i32,
    ) -> i32;
    pub fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut OpusDecoder;
    pub fn opus_decoder_destroy(st: *mut OpusDecoder);
    pub fn opus_decode_float(
        st: *mut OpusDecoder,
        data: *const c_uchar,
        len: i32,
        pcm: *mut f32,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;
    pub fn opus_decoder_dred_decode_float(
        st: *mut OpusDecoder,
        dred: *const OpusDRED,
        dred_offset: i32,
        pcm: *mut f32,
        frame_size: i32,
    ) -> c_int;
    pub fn opus_dred_decoder_create(error: *mut c_int) -> *mut OpusDREDDecoder;
    pub fn opus_dred_decoder_destroy(dec: *mut OpusDREDDecoder);
    pub fn opus_dred_alloc(error: *mut c_int) -> *mut OpusDRED;
    pub fn opus_dred_free(dec: *mut OpusDRED);
    pub fn opus_dred_parse(
        dred_dec: *mut OpusDREDDecoder,
        dred: *mut OpusDRED,
        data: *const c_uchar,
        len: i32,
        max_dred_samples: i32,
        sampling_rate: i32,
        dred_end: *mut c_int,
        defer_processing: c_int,
    ) -> c_int;

    #[link_name = "hearth_opus_encoder_set"]
    pub fn encoder_set(st: *mut OpusEncoder, request: c_int, value: c_int) -> c_int;
    #[link_name = "hearth_opus_decoder_set"]
    pub fn decoder_set(st: *mut OpusDecoder, request: c_int, value: c_int) -> c_int;
    #[link_name = "hearth_opus_decoder_reset"]
    pub fn decoder_reset(st: *mut OpusDecoder) -> c_int;
}
