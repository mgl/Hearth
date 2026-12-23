//! The answer of an HTTP proxy, and the NTLM challenge in it.
#![no_main]

use hearth_client::fuzz::proxy_answer;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|head: &[u8]| proxy_answer(head));
