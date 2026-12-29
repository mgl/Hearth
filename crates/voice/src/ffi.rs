//! The libopus symbols Hearth uses. Desktop: `opusic-sys`. Browser: the same
//! libopus compiled by `build.rs`, declared here, with the variadic
//! `opus_*_ctl` calls wrapped in C (`csrc/shim.c`).

#![expect(unsafe_code, reason = "declares libopus")]

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    pub use opusic_sys::{
        OPUS_ALLOC_FAIL, OPUS_APPLICATION_AUDIO, OPUS_APPLICATION_VOIP, OPUS_BAD_ARG, OpusDRED,
        OpusDREDDecoder, OpusDecoder, OpusEncoder, opus_decode_float, opus_decoder_create,
        opus_decoder_destroy, opus_decoder_dred_decode_float, opus_dred_alloc,
        opus_dred_decoder_create, opus_dred_decoder_destroy, opus_dred_free, opus_dred_parse,
        opus_encode_float, opus_encoder_create, opus_encoder_destroy, opus_get_version_string,
        opus_packet_get_nb_samples, opus_packet_has_lbrr, opus_strerror,
    };
    use std::ffi::c_int;

    /// # Safety
    /// `st` is a live encoder; `request` takes one `opus_int32`.
    pub unsafe fn encoder_set(st: *mut OpusEncoder, request: c_int, value: i32) -> c_int {
        // SAFETY: as the caller promises.
        unsafe { opusic_sys::opus_encoder_ctl(st, request, value) }
    }
    /// # Safety
    /// `st` is a live decoder; `request` takes one `opus_int32`.
    pub unsafe fn decoder_set(st: *mut OpusDecoder, request: c_int, value: i32) -> c_int {
        // SAFETY: as the caller promises.
        unsafe { opusic_sys::opus_decoder_ctl(st, request, value) }
    }
    /// # Safety
    /// `st` is a live encoder; `request` writes one `opus_int32` to `value`.
    #[cfg(test)]
    pub unsafe fn encoder_get(st: *mut OpusEncoder, request: c_int, value: *mut i32) -> c_int {
        // SAFETY: as the caller promises.
        unsafe { opusic_sys::opus_encoder_ctl(st, request, value) }
    }
    /// # Safety
    /// `st` is a live decoder.
    pub unsafe fn decoder_reset(st: *mut OpusDecoder) -> c_int {
        // SAFETY: as the caller promises.
        unsafe { opusic_sys::opus_decoder_ctl(st, opusic_sys::OPUS_RESET_STATE) }
    }
}

#[cfg(target_arch = "wasm32")]
#[path = "ffi_wasm.rs"]
mod imp;

pub use imp::*;
