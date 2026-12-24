//! Files: sent once the relay holds all of them, fetched when asked for.

use super::*;

/// A file being uploaded; announced once the relay holds all of it.
pub(super) struct Upload {
    pub(super) conv: ConvId,
    pub(super) channel: Option<String>,
    /// Without its file.
    pub(super) message: Message,
    pub(super) key: [u8; 32],
    pub(super) data: Arc<Vec<u8>>,
    pub(super) view: AttachmentView,
    _task: rt::Task,
}

impl Engine {
    pub(super) fn send_file(
        &mut self,
        (conv, channel): (ConvId, Option<String>),
        name: String,
        data: Vec<u8>,
        caption: String,
        reply: Option<MsgId>,
        duration_ms: Option<u32>,
    ) {
        if data.len() as u64 > MAX_FILE {
            self.error(format!("Files are limited to {} MB.", MAX_FILE >> 20));
            return;
        }
        let Some(channel) = self.channel_for(&conv, channel) else {
            return;
        };
        let name = transfer::clean_name(&name);
        let (mime, dims) = transfer::sniff(&name, &data);
        let view = AttachmentView {
            name,
            mime,
            size: data.len() as u64,
            dims,
            duration_ms,
        };
        let (id, key): (MsgId, [u8; 32]) = (random(), random());
        let message = Message {
            reply,
            lifetime: self.lifetime(&conv),
            ..Message::text(id, now_millis(), clean(&caption, MAX_BODY, true))
        };
        self.show_outgoing(conv, channel.clone(), &message, Some(view.clone()));
        let data = Arc::new(data);
        let task = transfer::spawn_upload(
            self.wallet.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            conv,
            id,
            key,
            data.clone(),
        );
        self.uploads.insert(
            id,
            Upload {
                conv,
                channel,
                message,
                key,
                data,
                view,
                _task: task,
            },
        );
    }

    pub(super) fn uploaded(&mut self, id: MsgId, result: Result<BlobId, String>) {
        let Some(u) = self.uploads.remove(&id) else {
            return;
        };
        let still_there = self
            .st
            .history
            .get(&u.conv)
            .is_some_and(|h| h.iter().rev().any(|m| m.id == id));
        if !still_there {
            return; // the conversation was removed meanwhile
        }
        let blob = match result {
            Ok(b) => b,
            Err(reason) => {
                self.dirty = true;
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
            blob,
            key: u.key,
            size: u.view.size,
            name: u.view.name,
            mime: u.view.mime,
            dims: u.view.dims,
            duration_ms: u.view.duration_ms,
        };
        self.st.files.insert(id, file.clone());
        self.dirty = true;
        self.files.put(blob, u.data.clone());
        transfer::disk::write(self.files_dir.clone(), file.clone(), u.data);
        let message = Message {
            file: Some(file),
            ..u.message
        };
        self.send_message(u.conv, u.channel, message);
    }

    pub(super) fn fetch_file(&mut self, conv: ConvId, id: MsgId) {
        if let Some(u) = self.uploads.get(&id) {
            let data = u.data.to_vec();
            self.emit(Event::File { conv, id, data });
            return;
        }
        let Some(file) = self.st.files.get(&id).cloned() else {
            self.fetch_failed(conv, id, "This file is not available.".into());
            return;
        };
        if let Some(data) = self.files.get(&file.blob) {
            let data = data.to_vec();
            self.emit(Event::File { conv, id, data });
            return;
        }
        if self.downloads.contains_key(&id) {
            return;
        }
        let task = transfer::spawn_download(
            self.anon.clone(),
            self.events.clone(),
            self.internal_tx.clone(),
            self.files_dir.clone(),
            conv,
            id,
            file,
        );
        self.downloads.insert(id, task);
    }

    /// A file was read from the cache or downloaded, or could not be.
    pub(super) fn fetched(
        &mut self,
        (conv, id): (ConvId, MsgId),
        blob: BlobId,
        result: Result<Vec<u8>, String>,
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
        let data = data.to_vec();
        self.emit(Event::File { conv, id, data });
    }

    fn fetch_failed(&mut self, conv: ConvId, id: MsgId, reason: String) {
        if self.notes.fetching == Some((conv, id)) {
            self.notes.fetching = None;
            self.emit(Event::Playing(None));
            self.release_note_audio();
        }
        self.emit(Event::FileFailed { conv, id, reason });
    }
}
