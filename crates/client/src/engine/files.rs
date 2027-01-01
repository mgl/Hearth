//! Files: sent once the relay holds all of them, fetched when asked for, or
//! saved straight to disk.

use super::*;
use crate::content::Part;
use crate::photo;
use crate::store::Outgoing;
use std::path::PathBuf;
use tokio::sync::oneshot;
use transfer::{Context, Origin, OutFile, Source};

/// What this relay keeps of a file may go after a few days. An upload that
/// stopped for longer than this starts over.
const UPLOAD_AGE_MS: u64 = 2 * 24 * 3600 * 1000;

/// A file being uploaded; the state has the rest ([`Outgoing`]).
pub(super) struct Upload {
    pub(super) source: Source,
    _task: rt::Scoped,
}

/// A file being saved.
pub(super) struct Saving {
    pub(super) conv: ConvId,
    to: PathBuf,
    _task: rt::Scoped,
}

/// Where a file goes, and with what.
pub struct Sending {
    pub conv: ConvId,
    pub channel: Option<String>,
    pub caption: String,
    pub reply: Option<Reply>,
    /// Of a voice message.
    pub duration_ms: Option<u32>,
}

/// Files that are being read, to be sent in the order they were given.
#[derive(Default)]
pub(super) struct Opening {
    pub(super) files: usize,
    last: Option<oneshot::Receiver<()>>,
}

impl Opening {
    /// What to wait for, and what to drop once done.
    fn after_the_last(&mut self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (done, last) = oneshot::channel();
        let before = self.last.replace(last);
        (before.unwrap_or_else(|| oneshot::channel().1), done)
    }
}

/// `n` bytes, as people say it.
pub(super) fn size(n: u64) -> String {
    match n {
        1_000_000_000.. => format!("{} GB", (n / 100_000_000) as f64 / 10.),
        _ => format!("{} MB", (n / 100_000) as f64 / 10.),
    }
}

impl Engine {
    fn transfers(&self) -> Context {
        Context {
            wallet: self.wallet.clone(),
            events: self.events.clone(),
            tx: self.internal_tx.clone(),
            cache: self.files_dir.clone(),
        }
    }

    /// Go on with what a restart stopped.
    pub(super) fn resume_files(&mut self) {
        let tx = self.internal_tx.clone();
        for (id, u) in &self.st.uploads {
            let (id, tx, was, original) = (*id, tx.clone(), u.on_disk.clone(), u.original);
            // the others were given up as the engine started
            let Some(was) = was else { continue };
            rt::spawn(async move {
                let file = OutFile::again(was, original).await;
                let _ = tx.send(Internal::Reopened { id, file });
            });
        }
        for (id, (conv, to)) in self.st.saves.clone() {
            self.start_saving(conv, id, to.into(), false);
        }
    }

    /// Open files one after the other, and send them in that order.
    pub(super) fn send_paths(&mut self, mut to: Sending, paths: Vec<PathBuf>, original: bool) {
        self.opening.files += paths.len();
        self.emit(Event::Preparing(self.opening.files));
        let (before, done) = self.opening.after_the_last();
        let tx = self.internal_tx.clone();
        rt::spawn(async move {
            let _ = before.await;
            let _done = done;
            for path in paths {
                let next = Sending {
                    channel: to.channel.clone(),
                    caption: std::mem::take(&mut to.caption),
                    reply: to.reply.take(),
                    ..to
                };
                let file = OutFile::at(path, original).await;
                let _ = tx.send(Internal::Opened { to: next, file });
            }
        });
    }

    pub(super) fn opened(&mut self, to: Sending, file: Result<OutFile, Text>) {
        self.opening.files = self.opening.files.saturating_sub(1);
        match file {
            Ok(file) => self.send_file(to, file),
            Err(e) => self.error(e),
        }
        self.emit(Event::Preparing(self.opening.files));
    }

    pub(super) fn send_bytes(&mut self, to: Sending, name: &str, data: Vec<u8>, original: bool) {
        if data.len() as u64 > MAX_IN_MEMORY {
            return self.too_large(name, MAX_IN_MEMORY);
        }
        let light = !original && photo::is_photo(&data);
        if !light && self.opening.files == 0 {
            return self.send_file(to, OutFile::from_bytes(name, data));
        }
        self.opening.files += 1;
        self.emit(Event::Preparing(self.opening.files));
        let (before, done) = self.opening.after_the_last();
        let (tx, name) = (self.internal_tx.clone(), name.to_owned());
        rt::spawn(async move {
            let _ = before.await;
            let _done = done;
            let file = match light {
                true => rt::blocking(move || OutFile::lighter(&name, data)).await,
                false => Ok(OutFile::from_bytes(&name, data)),
            };
            let _ = tx.send(Internal::Opened { to, file });
        });
    }

    fn too_large(&self, name: &str, max: u64) {
        self.error(text!(
            "%{name} is too large (at most %{max}).",
            name = name,
            max = size(max)
        ));
    }

    fn send_file(&mut self, to: Sending, file: OutFile) {
        if !self.sendable(&to.caption) || !self.quotable(to.reply.as_ref()) {
            return;
        }
        if file.source.size() > self.max_file {
            return self.too_large(&file.name, self.max_file);
        }
        let conv = to.conv;
        let Some(channel) = self.channel_for(&conv, to.channel) else {
            return;
        };
        let view = AttachmentView {
            name: file.name.clone(),
            mime: file.mime.clone(),
            size: file.source.size(),
            dims: file.dims,
            duration_ms: to.duration_ms,
        };
        let id: MsgId = random();
        let message = Message {
            reply: to.reply.map(messages::clean_reply),
            lifetime: self.lifetime(&conv),
            ..Message::text(id, now_millis(), messages::written(&to.caption))
        };
        self.show_outgoing(conv, channel.clone(), &message, Some(view.clone()), false);
        if !self.may_send(conv, 1.0) {
            return self.set_status(conv, id, MessageStatus::Failed);
        }
        let outgoing = Outgoing {
            conv,
            channel,
            message,
            view,
            on_disk: file.on_disk.clone(),
            original: file.original,
            parts: Vec::new(),
            started: now_millis(),
        };
        self.st.uploads.insert(id, outgoing);
        self.dirty = true;
        self.start_upload(id, file);
    }

    fn start_upload(&mut self, id: MsgId, file: OutFile) {
        let Some(u) = self.st.uploads.get_mut(&id) else {
            return; // given up meanwhile
        };
        if now_millis().saturating_sub(u.started) > UPLOAD_AGE_MS {
            u.parts.clear();
        }
        if u.parts.is_empty() {
            u.started = now_millis();
        }
        let (conv, parts, source) = (u.conv, u.parts.clone(), file.source.clone());
        let _task = self.transfers().upload((conv, id), file, parts);
        self.uploads.insert(id, Upload { source, _task });
    }

    pub(super) fn reopened(&mut self, id: MsgId, file: Result<OutFile, Text>) {
        let was = self.st.uploads.get(&id).map(|u| u.view.size);
        match file {
            // an update of Hearth may make another photo of the same one
            Ok(file) if was.is_some_and(|was| was != file.source.size()) => {
                self.uploaded(id, Err(text!("The file changed while it was being sent.")));
            }
            Ok(file) => self.start_upload(id, file),
            Err(e) => self.uploaded(id, Err(e)),
        }
    }

    /// The relay has one more part of a file.
    pub(super) fn part_sent(&mut self, id: MsgId, part: Part) {
        if let Some(u) = self.st.uploads.get_mut(&id) {
            u.parts.push(part);
            self.dirty = true;
        }
    }

    /// This relay has nothing of what the last one was sent.
    pub(super) fn upload_again(&mut self) {
        self.st.uploads.values_mut().for_each(|u| u.parts.clear());
        for (id, was) in std::mem::take(&mut self.uploads) {
            let Some(u) = self.st.uploads.get(&id) else {
                continue;
            };
            let file = OutFile {
                name: u.view.name.clone(),
                mime: u.view.mime.clone(),
                dims: u.view.dims,
                source: was.source,
                on_disk: u.on_disk.clone(),
                original: u.original,
            };
            self.start_upload(id, file);
        }
    }

    /// The relay takes files of at most `max` bytes.
    pub(super) fn set_max_file(&mut self, max: u64) {
        self.max_file = max;
        self.emit(Event::MaxFile(max.min(MAX_FILE)));
        let uploads = self.st.uploads.iter();
        let larger = uploads.filter(|(_, u)| u.view.size > max);
        for id in larger.map(|(id, _)| *id).collect::<Vec<_>>() {
            let reason = text!("This relay takes files of at most %{max}.", max = size(max));
            self.uploaded(id, Err(reason));
        }
    }

    pub(super) fn uploaded(&mut self, id: MsgId, result: Result<Vec<Part>, Text>) {
        let source = self.uploads.remove(&id).map(|u| u.source);
        let Some(u) = self.st.uploads.remove(&id) else {
            return;
        };
        self.dirty = true;
        let still_there = self
            .st
            .history
            .get(&u.conv)
            .is_some_and(|h| h.iter().rev().any(|m| m.id == id));
        if !still_there {
            return; // the conversation was removed meanwhile
        }
        let parts = match result {
            Ok(parts) => parts,
            Err(reason) => {
                self.set_status(u.conv, id, MessageStatus::Failed);
                self.emit(Event::FileFailed {
                    conv: u.conv,
                    id,
                    reason,
                });
                return;
            }
        };
        let file = FileRef {
            parts,
            size: u.view.size,
            name: u.view.name,
            mime: u.view.mime,
            dims: u.view.dims,
            duration_ms: u.view.duration_ms,
        };
        self.st.files.insert(id, file.clone());
        if let Some(Source::Memory(data)) = source {
            self.files.put(file.id(), data.clone());
            transfer::disk::write(self.files_dir.clone(), file.clone(), data);
        }
        let message = Message {
            file: Some(file),
            ..u.message
        };
        self.send_message(u.conv, u.channel, message, false);
    }

    pub(super) fn fetch_file(&mut self, conv: ConvId, id: MsgId) {
        if let Some(u) = self.uploads.get(&id) {
            match &u.source {
                Source::Memory(data) => {
                    let data = data.clone();
                    self.emit(Event::File { conv, id, data });
                }
                Source::Disk { .. } => {
                    self.fetch_failed(conv, id, text!("This file is being sent."));
                }
            }
            return;
        }
        let Some(file) = self.st.files.get(&id).cloned() else {
            self.fetch_failed(conv, id, text!("This file is not available."));
            return;
        };
        if let Some(data) = self.files.get(&file.id()) {
            let data = data.clone();
            self.emit(Event::File { conv, id, data });
            return;
        }
        if file.size > MAX_IN_MEMORY {
            let reason = text!("Too large for a browser: open it in the app.");
            self.fetch_failed(conv, id, reason);
            return;
        }
        if self.downloads.contains_key(&id) {
            return;
        }
        let task = self.transfers().fetch((conv, id), file);
        self.downloads.insert(id, task);
    }

    /// A file was read from the cache or downloaded, or could not be.
    pub(super) fn fetched(
        &mut self,
        (conv, id): (ConvId, MsgId),
        blob: BlobId,
        result: Result<Vec<u8>, Text>,
        from_disk: bool,
    ) {
        self.downloads.remove(&id);
        let data = match result {
            Ok(data) => Arc::new(data),
            Err(reason) => {
                self.fetch_failed(conv, id, reason);
                return;
            }
        };
        if !from_disk && let Some(f) = self.st.files.get(&id) {
            transfer::disk::write(self.files_dir.clone(), f.clone(), data.clone());
        }
        self.files.put(blob, data.clone());
        if self.notes.fetching == Some((conv, id)) {
            self.notes.fetching = None;
            self.start_playing(conv, id, data.to_vec());
        }
        self.emit(Event::File { conv, id, data });
    }

    fn fetch_failed(&mut self, conv: ConvId, id: MsgId, reason: Text) {
        if self.notes.fetching == Some((conv, id)) {
            self.notes.fetching = None;
            self.emit(Event::Playing(None));
            self.release_note_audio();
        }
        self.emit(Event::FileFailed { conv, id, reason });
    }

    /// `anyway`, without asking the antivirus.
    pub(super) fn save_file(&mut self, conv: ConvId, id: MsgId, to: PathBuf, anyway: bool) {
        self.stop_saving(id); // it goes elsewhere now
        if let Some(to) = to.to_str() {
            // or a restart stops it: the state only has names in Unicode
            self.st.saves.insert(id, (conv, to.into()));
            self.dirty = true;
        }
        self.start_saving(conv, id, to, anyway);
    }

    fn start_saving(&mut self, conv: ConvId, id: MsgId, to: PathBuf, anyway: bool) {
        let origin = match (self.uploads.get(&id), self.st.files.get(&id)) {
            (Some(u), _) => Origin::Here(u.source.clone()),
            (None, Some(f)) => match self.files.get(&f.id()) {
                Some(data) => Origin::Here(Source::Memory(data)),
                None => Origin::Relay(f.clone()),
            },
            (None, None) => {
                self.st.saves.remove(&id);
                self.fetch_failed(conv, id, text!("This file is not available."));
                return;
            }
        };
        // what we are sending is ours
        let scanner = (self.st.file_scan && !anyway && !self.uploads.contains_key(&id))
            .then_some(self.scanner);
        let _task = (self.transfers()).save((conv, id), origin, to.clone(), scanner);
        self.saves.insert(id, Saving { conv, to, _task });
    }

    pub(super) fn file_saved(
        &mut self,
        conv: ConvId,
        id: MsgId,
        result: Result<Option<Scan>, Text>,
    ) {
        self.saves.remove(&id);
        self.st.saves.remove(&id);
        self.dirty = true;
        let scan = match result {
            Ok(scan) => scan,
            Err(reason) => return self.emit(Event::FileFailed { conv, id, reason }),
        };
        let refused = matches!(scan, Some(Scan::Virus(_)));
        if let Some(scan) = scan {
            self.emit(Event::FileScan { conv, id, scan });
        }
        if !refused {
            self.emit(Event::FileSaved { conv, id });
        }
    }

    /// Whether a file was being saved.
    pub(super) fn stop_saving(&mut self, id: MsgId) -> bool {
        self.dirty |= self.st.saves.remove(&id).is_some();
        let Some(s) = self.saves.remove(&id) else {
            return false;
        };
        let part = transfer::partial(&s.to, &id);
        drop(s); // stops it first
        rt::spawn(rt::blocking(move || drop(std::fs::remove_file(part))));
        true
    }

    /// Forget what is under way for a message.
    pub(super) fn stop_transfers(&mut self, id: MsgId) {
        self.dirty |= self.st.uploads.remove(&id).is_some();
        self.uploads.remove(&id);
        self.downloads.remove(&id);
        self.stop_saving(id);
    }

    pub(super) fn cancel_file(&mut self, conv: ConvId, id: MsgId) {
        let reason = text!("Cancelled.");
        if self.st.uploads.contains_key(&id) {
            self.uploaded(id, Err(reason));
        } else if self.stop_saving(id) {
            self.emit(Event::FileFailed { conv, id, reason });
        } else if self.downloads.remove(&id).is_some() {
            self.fetch_failed(conv, id, reason);
        }
    }
}
