//! The client core for phone apps.
//!
//! The app shows what [`Client::home`] and [`Client::messages`] return, and
//! asks again when [`Client::next`] says that they changed: what there is to
//! show, and in which order, is decided here once for every phone system.
//!
//! A phone is a linked device: it joins the identity of a computer with the
//! QR code that one shows ([`Client::join`]).

mod state;
mod view;

pub use view::*;

use hearth_client::{
    ClientConfig, ClientHandle, Command, ConvId, DeviceLink, Event, Locked, Text, WakeAddress,
    WakeKey, lent,
};
use parking_lot::Mutex;
use state::State;
use std::sync::Arc;
use std::time::Duration;

uniffi::setup_scaffolding!();
// those of the desktop app, for the texts that both show
rust_i18n::i18n!("../app/locales", fallback = "en");

/// How long [`Client::stop`] waits for the last save.
const STOP: Duration = Duration::from_secs(5);

/// A second of sound.
const MOST_PLAYED: u32 = 96_000;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum OpenError {
    /// The key is not the one the profile was made with.
    #[error("this key does not open the profile")]
    WrongKey,
    #[error("{reason}")]
    Other { reason: String },
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum JoinError {
    #[error("this is not the code of a Hearth device")]
    NotACode,
}

/// The language of the texts written here: the tag of a file in
/// `crates/app/locales`, or `en`. The app says it before it opens a profile,
/// and when it changes.
#[uniffi::export]
pub fn speak(language: String) {
    rust_i18n::set_locale(&language);
}

/// What the microphone heard in a call: 48 kHz, one channel, 16 bits, the
/// lowest byte first.
#[uniffi::export]
pub fn heard(pcm: Vec<u8>) {
    lent::heard(&pcm);
}

/// What the speaker plays next in a call, as many bytes of it: as [`heard`].
#[uniffi::export]
pub fn play(bytes: u32) -> Vec<u8> {
    let mut pcm = vec![0; bytes.min(MOST_PLAYED) as usize];
    lent::play(&mut pcm);
    pcm
}

/// A text of the core, in the language.
fn say(text: &Text) -> String {
    say_in(&rust_i18n::locale(), text)
}

fn say_in(tag: &str, text: &Text) -> String {
    text.said(tag, |key| _rust_i18n_try_translate(tag, key))
}

/// A profile, open and connected.
#[derive(uniffi::Object)]
pub struct Client {
    handle: ClientHandle,
    state: Mutex<State>,
}

#[uniffi::export]
impl Client {
    /// Open the profile in `dir`, or make one there. `key` seals it: the app
    /// keeps it in the phone's key store.
    #[uniffi::constructor]
    pub fn open(dir: String, key: String) -> Result<Arc<Self>, OpenError> {
        let config = ClientConfig {
            server: None,
            data_dir: dir.into(),
            passphrase: Some(key),
            audio: true,
        };
        lent::lend();
        let handle = hearth_client::start(config).map_err(|e| match e.downcast_ref() {
            Some(Locked::NeedsPassphrase | Locked::WrongPassphrase) => OpenError::WrongKey,
            None => OpenError::Other {
                reason: format!("{e:#}"),
            },
        })?;
        let state = Mutex::new(State::new(handle.me));
        Ok(Arc::new(Self { handle, state }))
    }

    /// Wait for the next change; `None` once the client has stopped.
    pub async fn next(&self) -> Option<Change> {
        while let Ok(event) = self.handle.events.recv().await {
            if matches!(event, Event::Restored) {
                return Some(Change::Joined);
            }
            if let Some(change) = self.state.lock().apply(event) {
                return Some(change);
            }
        }
        None
    }

    pub fn home(&self) -> Home {
        self.state.lock().home()
    }

    /// The messages of a conversation, oldest first; of one channel in a
    /// group.
    pub fn messages(&self, conversation: String, channel: Option<String>) -> Vec<Message> {
        match parse_conv(&conversation) {
            Some(c) => self.state.lock().messages(&c, channel.as_deref()),
            None => Vec::new(),
        }
    }

    /// The picture of a conversation, as an image file.
    pub fn picture(&self, conversation: String) -> Option<Vec<u8>> {
        let state = self.state.lock();
        Some(state.picture(&parse_conv(&conversation)?)?.to_vec())
    }

    /// Send a text; `reply` is the message it answers.
    pub fn send_text(
        &self,
        conversation: String,
        channel: Option<String>,
        body: String,
        reply: Option<String>,
    ) {
        if let Some(conv) = parse_conv(&conversation)
            && !body.trim().is_empty()
        {
            let reply = reply
                .as_deref()
                .and_then(unhex)
                .map(hearth_client::Reply::from);
            self.handle.send(Command::SendText {
                conv,
                channel,
                body,
                reply,
            });
        }
    }

    pub fn mark_read(&self, conversation: String) {
        if let Some(c) = parse_conv(&conversation) {
            self.handle.send(Command::MarkRead(c));
        }
    }

    /// Become a device of the identity whose main device shows the QR code
    /// that reads `code`, under this `name`. Once both devices show the same
    /// digits and their user said so on each ([`Client::confirm_join`] here),
    /// [`Change::Joined`] says to stop this client and open the profile again.
    pub fn join(&self, code: String, name: String) -> Result<(), JoinError> {
        let DeviceLink { code, relay } = DeviceLink::parse(&code).ok_or(JoinError::NotACode)?;
        self.handle.send(Command::SetRelay(relay.to_string()));
        self.handle.send(Command::JoinIdentity { code, name });
        Ok(())
    }

    /// The main device shows the digits of [`Home::check`] too.
    pub fn confirm_join(&self) {
        self.handle.send(Command::ConfirmDevice);
    }

    pub fn cancel_join(&self) {
        self.handle.send(Command::CancelLinking);
    }

    /// Connect now rather than at the next try: the app is back on screen,
    /// and the phone may have cut the connection meanwhile.
    pub fn reconnect(&self) {
        self.handle.reconnect_now();
    }

    /// The key that the relay signs with when it asks a push service to wake
    /// this phone: it wants an address made for that key. None before the
    /// first connection, or when the relay wakes nobody.
    pub fn wake_key(&self) -> Option<Vec<u8>> {
        self.state.lock().wake_key().map(|k| k.0.to_vec())
    }

    /// Have the relay wake this phone at `url`, an address of its push
    /// service, with the key and the secret that seal what it sends there
    /// (RFC 8291). Whether they have the right sizes.
    pub fn wake_at(&self, url: String, key: Vec<u8>, auth: Vec<u8>) -> bool {
        let (Ok(key), Ok(auth)) = (key.try_into(), auth.try_into()) else {
            return false;
        };
        let key = WakeKey(key);
        let at = WakeAddress { url, key, auth };
        self.handle.send(Command::WakeAt(Some(Box::new(at))));
        true
    }

    /// Have the relay no longer wake this phone.
    pub fn never_wake(&self) {
        self.handle.send(Command::WakeAt(None));
    }

    /// Call the person of a conversation. The app then opens the microphone and the speaker, for as long as
    /// [`Home::in_call`]: see [`heard`] and [`play`].
    pub fn call(&self, conversation: String) {
        if let Some(ConvId::Direct(id)) = parse_conv(&conversation) {
            self.handle.send(Command::StartCall(id));
        }
    }

    /// Enter a voice room of a group, as a call.
    pub fn enter(&self, conversation: String, room: String) {
        if let Some(ConvId::Group(group)) = parse_conv(&conversation) {
            self.handle.send(Command::JoinRoom { group, room });
        }
    }

    /// Answer the call of a [`Ringing`]; the one in progress ends.
    pub fn answer(&self, call: String) {
        if let Some(call) = parse_call(&call) {
            self.state.lock().no_longer_rings(&call);
            self.handle.send(Command::AcceptCall(call));
        }
    }

    pub fn decline(&self, call: String) {
        if let Some(call) = parse_call(&call) {
            self.state.lock().no_longer_rings(&call);
            self.handle.send(Command::DeclineCall(call));
        }
    }

    pub fn hang_up(&self) {
        self.handle.send(Command::LeaveCall);
    }

    pub fn mute(&self, muted: bool) {
        self.handle.send(Command::SetMuted(muted));
    }

    /// Save and stop; the profile can then be opened again. This waits for
    /// the disk: not for the thread that draws.
    pub fn stop(&self) {
        self.handle.stop(STOP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_of_the_core_are_translated() {
        let text = |key: &str, n: Option<u64>| Text {
            key: key.into(),
            values: vec![("count".into(), n.unwrap_or(0).to_string())],
            count: n.map(|n| (n, "%{count} minute".into())),
        };
        let missed = text("Missed call", None);
        assert_eq!(say_in("fr", &missed), "Appel manqué");
        assert_eq!(say_in("en", &missed), "Missed call");
        let minutes = text("%{count} minutes", Some(2));
        assert_eq!(say_in("de", &minutes), "2 Minuten");
        assert_eq!(say_in("en", &minutes), "2 minutes");
    }
}
