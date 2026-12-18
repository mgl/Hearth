/* Non-variadic wrappers around the opus_*_ctl() calls, so the Rust side
   never calls a C variadic function on wasm32. */
#include "opus.h"

int hearth_opus_encoder_set(OpusEncoder *st, int request, int value) {
    return opus_encoder_ctl(st, request, value);
}

int hearth_opus_decoder_set(OpusDecoder *st, int request, int value) {
    return opus_decoder_ctl(st, request, value);
}

int hearth_opus_decoder_reset(OpusDecoder *st) {
    return opus_decoder_ctl(st, OPUS_RESET_STATE);
}
