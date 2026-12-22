//! An invite pasted from anywhere: what is understood of it makes a link
//! that says the same.
#![no_main]

use hearth_client::Invite;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    if let Some(invite) = Invite::parse(text) {
        assert_eq!(Invite::parse(&invite.link()), Some(invite));
    }
});
