//! Files: sent, fetched, saved, and shown in the conversation.

use super::moving::Moving;
use super::sending::Chosen;
use super::*;
use gpui_component::spinner::Spinner;

/// Images up to this size are fetched and shown in the conversation.
const INLINE_IMAGE: u64 = 16 << 20;

/// The page of a file on VirusTotal, which its fingerprint names.
pub(super) enum Lookup {
    /// The file is downloaded, to know its fingerprint.
    Waits,
    Ready(String),
    Failed,
}

/// Largest preview of an image, in pixels.
const PREVIEW_W: f32 = 360.;

pub(super) const PREVIEW_H: f32 = 280.;

/// What the view knows of a message's file.
pub(super) enum FileSlot {
    /// Uploading or downloading.
    Transfer {
        done: u64,
        total: u64,
        /// When it started.
        since: u64,
    },
    Ready {
        /// To save it: a desktop app saves files from the client instead.
        #[cfg(target_arch = "wasm32")]
        data: Arc<Vec<u8>>,
        image: Option<Picture>,
    },
    /// Where the user wanted it.
    Saved,
    Failed(Text),
}

/// Largest picture that shows: 64 megapixels take 256 MiB.
const STILL_PIXELS: usize = 64 << 20;
const STILL_SIDE: usize = 16_384;
/// Most memory that the pictures of the conversations take together once
/// decoded: beyond that, those not shown for the longest are decoded again
/// when they come back.
const STILLS: usize = 1 << 30;
// the largest one has room
const _: () = assert!(STILLS >= STILL_PIXELS * 4);

/// A picture that does not move: the view of a relay, and the message.
type Still = (gpui::EntityId, MsgId);

/// The pictures that are decoded, of all the relays: GPUI keeps what it
/// decoded until it is told not to.
struct Stills {
    decoded: decoded::Decoded<Still>,
    images: HashMap<Still, Arc<gpui::Image>>,
    /// Those that had no room, with what they take: they show when asked
    /// for, or once there is room.
    aside: HashMap<Still, usize>,
    /// How many times a conversation was drawn: what it shows was last
    /// shown at this turn.
    turn: u64,
}

impl Default for Stills {
    fn default() -> Self {
        Self {
            decoded: decoded::Decoded::new(STILLS),
            images: HashMap::new(),
            aside: HashMap::new(),
            turn: 0,
        }
    }
}

impl gpui::Global for Stills {}

/// Which decoded pictures may give their room at this turn: not the one seen
/// `alone`, and of those that the conversation shows, only for one that was
/// `asked` for.
fn may_go(turn: u64, alone: Option<Still>, asked: bool) -> impl Fn(Still, u64) -> bool {
    move |other, last| Some(other) != alone && (asked || last < turn)
}

/// A picture of the conversation.
pub(super) enum Picture {
    Still(Arc<gpui::Image>),
    Moving(Entity<Moving>),
}

/// A picture that can show, as its file tells.
enum Found {
    /// With the bytes it takes once decoded.
    Still(gpui::ImageFormat, usize),
    Moving(Moving),
}

impl Found {
    fn new(a: &AttachmentView, data: &Arc<Vec<u8>>, scale: f32) -> Option<Self> {
        let format = image_format(&a.mime).filter(|_| a.is_image())?;
        let (w, h) = a.dims.map_or((PREVIEW_W, PREVIEW_H), preview_size);
        let size = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        Some(match Moving::new(format, data, size) {
            Some(moving) => Self::Moving(moving),
            None => Self::Still(format, decoded_size(data)?),
        })
    }
}

/// What a picture takes once decoded, if that does not take all the memory:
/// a small file can hold a huge one, whatever size its message says.
fn decoded_size(data: &[u8]) -> Option<usize> {
    let s = imagesize::blob_size(data).ok()?;
    let pixels = s.width.saturating_mul(s.height);
    let fits = s.width.max(s.height) <= STILL_SIDE && (1..=STILL_PIXELS).contains(&pixels);
    fits.then_some(pixels * 4)
}

pub(super) fn image_format(mime: &str) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat as F;
    Some(match mime {
        "image/png" => F::Png,
        "image/jpeg" => F::Jpeg,
        "image/gif" => F::Gif,
        "image/webp" => F::Webp,
        "image/bmp" => F::Bmp,
        _ => return None,
    })
}

/// The size of an image's preview: at most [`PREVIEW_W`] x [`PREVIEW_H`],
/// never enlarged.
pub(super) fn preview_size((w, h): (u32, u32)) -> (f32, f32) {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let k = (PREVIEW_W / w).min(PREVIEW_H / h).min(1.);
    ((w * k).max(24.), (h * k).max(24.))
}

/// Where to save files, unless the user says otherwise.
#[cfg(not(target_arch = "wasm32"))]
fn downloads() -> std::path::PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let mut dirs = [home.join("Downloads"), home].into_iter();
    dirs.find(|d| d.is_dir()).unwrap_or_default()
}

/// Where a file goes in a folder without taking the place of another.
#[cfg(not(target_arch = "wasm32"))]
fn free_path(
    folder: &std::path::Path,
    name: &str,
    taken: impl Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    let (stem, end) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let mut to = folder.join(name);
    let mut n = 1;
    while taken(&to) {
        n += 1;
        to = folder.join(format!("{stem} ({n}){end}"));
    }
    to
}

impl HearthApp {
    /// What the button that sends files says.
    pub(super) fn attach_tip(&self) -> Cow<'static, str> {
        let web = cfg!(target_arch = "wasm32");
        match self.max_file {
            Some(max) if web && max > MAX_IN_MEMORY => t!(
                "Send files (up to %{size} here, %{more} from the desktop app)",
                size = fmt_size(MAX_IN_MEMORY),
                more = fmt_size(max)
            ),
            Some(max) => t!("Send files (up to %{size})", size = fmt_size(max)),
            None => t!("Send files"),
        }
    }

    pub(super) fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current.is_none() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(t!("Send").into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(Ok(Some(paths))) = rx.await {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.send_chosen(Chosen::Paths(paths), false, window, cx)
                    });
                }
            })
            .detach();
        }
        #[cfg(target_arch = "wasm32")]
        {
            // opened here, during the click: the task below may run too late
            // for the browser to still count it as the user's
            tracing::debug!("ui: file picker");
            let picked = crate::web::pick_files();
            cx.spawn_in(window, async move |this, cx| {
                let picked = picked.await;
                let _ = this.update_in(cx, |this, window, cx| match picked {
                    Ok(files) => this.send_chosen(Chosen::Files(files), false, window, cx),
                    Err(e) => window.push_notification(
                        Notification::error(t!("Could not open the files: %{error}", error = e)),
                        cx,
                    ),
                });
            })
            .detach();
        }
    }

    /// Have the user choose a file, and read it. In the browser, call this in
    /// a click handler.
    pub(super) fn pick_file(
        #[cfg_attr(target_arch = "wasm32", allow(unused))] prompt: Cow<'static, str>,
        #[cfg_attr(target_arch = "wasm32", allow(unused))] cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, String>> + use<> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(prompt.into()),
            });
            // the disk may be slow, or on the network
            let background = cx.background_executor().clone();
            async move {
                let Ok(Ok(Some(paths))) = rx.await else {
                    return Ok(None);
                };
                let read = move || paths.first().map(std::fs::read).transpose();
                let read = background.spawn(async move { read() }).await;
                read.map_err(|e| e.to_string())
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let picked = crate::web::pick_files();
            async move { Ok::<_, String>(picked.await?.pop().map(|(_, data)| data)) }
        }
    }

    /// Save a message's file, once the user knows that it is a program if it
    /// is one from someone else.
    pub(super) fn save(&mut self, m: &MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let name = m.attachment.as_ref().map_or("", |a| &a.name);
        if let Some(Scan::Virus(to)) = self.scans.get(&m.id) {
            let asked = Modal::Virus(Box::new(m.clone()), to.clone());
            return self.open_modal(asked, window, cx);
        }
        match caution::program(name).filter(|_| !m.outgoing) {
            Some(program) => {
                let asked = Modal::Program(Box::new(m.clone()), program);
                self.open_modal(asked, window, cx)
            }
            None => self.save_now(m, window, cx),
        }
    }

    /// Save a message's file where the user chooses.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn save_now(
        &mut self,
        m: &MessageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(a) = &m.attachment else { return };
        // a folder on a disk that is gone, for one, is asked again
        let folder = self.preferences.downloads.as_ref().filter(|d| d.is_dir());
        if let Some(folder) = folder {
            let taken = |to: &std::path::Path| {
                to.exists() || self.saving.values().any(|saving| saving == to)
            };
            let to = free_path(folder, &a.name, taken);
            self.saving.insert(m.id, to.clone());
            self.save_as(m, to, false, cx);
            return;
        }
        let m = m.clone();
        let to = cx.prompt_for_new_path(&downloads(), Some(&a.name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(to))) = to.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&m.id);
                this.save_as(&m, to, false, cx)
            });
        })
        .detach();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_as(
        &mut self,
        m: &MessageView,
        to: std::path::PathBuf,
        anyway: bool,
        cx: &mut Context<Self>,
    ) {
        let (conv, id) = (m.conv, m.id);
        self.scans.remove(&id);
        if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
            let total = m.attachment.as_ref().map_or(0, |a| a.size);
            self.transfer(id, 0, total, cx);
            self.remeasure(id);
        }
        self.client.send(Command::SaveFile {
            conv,
            id,
            to,
            anyway,
        });
        cx.notify();
    }

    /// Save a file that the antivirus refused, as `to`.
    pub(super) fn save_anyway(
        &mut self,
        m: &MessageView,
        to: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut to = to.to_path_buf();
            let name = m.attachment.as_ref().map_or("", |a| &a.name);
            // something may have taken its name since
            let folder = self.preferences.downloads.as_deref();
            if let Some(folder) = folder.filter(|f| to.parent() == Some(f)) {
                to = free_path(folder, name, |to| to.exists());
                self.saving.insert(m.id, to.clone());
            }
            self.save_as(m, to, true, cx);
        }
        // the browser looks at what it downloads by itself
        #[cfg(target_arch = "wasm32")]
        let _ = (m, to, cx);
    }

    /// The antivirus looks at a file, or said what it thinks of it.
    pub(super) fn on_scan(
        &mut self,
        conv: ConvId,
        id: MsgId,
        scan: Scan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        tracing::debug!("ui: file scan {scan:?}");
        let messages = self.history.get(&conv);
        let m = messages.and_then(|h| h.iter().rev().find(|m| m.id == id));
        let m = m.cloned();
        let name = (m.as_ref().and_then(|m| m.attachment.as_ref())).map_or("", |a| &a.name);
        let said = match &scan {
            Scan::Started | Scan::Clean => None,
            Scan::Missed(antivirus::Why::Large) => Some(Notification::warning(t!(
                "“%{name}” is saved, but not scanned: it is larger than %{max}.",
                name = name,
                max = fmt_size(antivirus::MAX_SCAN)
            ))),
            Scan::Missed(antivirus::Why::Unsure) => Some(Notification::warning(t!(
                "“%{name}” is saved. Your antivirus found no virus, but it may not read all of a \
                 file larger than %{max}.",
                name = name,
                max = fmt_size(antivirus::MAX_SURE)
            ))),
            Scan::Missed(antivirus::Why::NoAnswer) => Some(Notification::warning(t!(
                "“%{name}” is saved, but not scanned: no antivirus answered.",
                name = name
            ))),
            Scan::Virus(_) => Some(Notification::error(t!(
                "Your antivirus found a virus in “%{name}”. It is not saved.",
                name = name
            ))),
        };
        if let Scan::Virus(to) = &scan {
            self.saving.remove(&id);
            if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
                self.files.remove(&id);
            }
            // where the user still looks, all is said at once
            if let Some(m) = m.clone()
                && self.current == Some(conv)
                && self.modal.is_none()
                && !self.lock.on()
            {
                self.open_modal(Modal::Virus(Box::new(m), to.clone()), window, cx);
            } else if let Some(said) = said {
                self.tell(said, window, cx);
            }
        } else if let Some(said) = said {
            // one notice says all: a second one would cover it
            self.saving.remove(&id);
            self.tell(said, window, cx);
        }
        self.scans.insert(id, scan);
        self.remeasure(id);
        cx.notify();
    }

    /// Open the page of a file on VirusTotal, once its fingerprint is known.
    pub(super) fn look_up(&mut self, m: &MessageView, cx: &mut Context<Self>) {
        match &self.lookup {
            Some((id, Lookup::Ready(url))) if *id == m.id => cx.open_url(url),
            Some((id, Lookup::Waits)) if *id == m.id => {}
            _ => {
                self.lookup = Some((m.id, Lookup::Waits));
                self.fetch(m, cx);
            }
        }
        cx.notify();
    }

    /// The file whose page was asked for is here.
    fn looks_up(&self, id: MsgId, data: Arc<Vec<u8>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let page = cx.background_spawn(async move { antivirus::virus_total(&data) });
            let url = page.await;
            let _ = this.update(cx, |this, cx| {
                if this.lookup.as_ref().is_none_or(|(of, _)| *of != id) {
                    return;
                }
                let shown = match &this.modal {
                    Some(Modal::Program(m, _) | Modal::Virus(m, _)) => m.id == id,
                    _ => false,
                };
                // a browser only opens a page for a click
                if shown && cfg!(not(target_arch = "wasm32")) {
                    cx.open_url(&url);
                }
                this.lookup = Some((id, Lookup::Ready(url)));
                cx.notify();
            });
        })
        .detach();
    }

    /// Hand a message's file to the browser's downloads; fetches it first
    /// when needed.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn save_now(
        &mut self,
        m: &MessageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(a) = m.attachment.clone() else {
            return;
        };
        match self.files.get(&m.id) {
            Some(FileSlot::Ready { data, .. }) => {
                let data = data.clone();
                self.write_file(&a.name, &a.mime, data, |_, _, _| {}, window, cx);
            }
            Some(FileSlot::Transfer { .. }) => {
                self.save_when_ready.insert(m.id);
            }
            _ => {
                self.save_when_ready.insert(m.id);
                self.fetch(m, cx);
            }
        }
    }

    /// The picture of a message, once it is there.
    pub(super) fn picture_of(&self, id: &MsgId) -> Option<&Picture> {
        match self.files.get(id)? {
            FileSlot::Ready { image, .. } => image.as_ref(),
            _ => None,
        }
    }

    /// Whether the clipboard takes it: one that moves would lose that.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn copies_picture(&self, id: &MsgId) -> bool {
        matches!(self.picture_of(id), Some(Picture::Still(_)))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn copy_picture(&self, id: &MsgId, cx: &mut App) {
        if let Some(Picture::Still(image)) = self.picture_of(id) {
            tracing::debug!("ui: picture copied");
            cx.write_to_clipboard(ClipboardItem::new_image(image));
        }
    }

    /// A file comes or leaves. How far it is shows once it is slow.
    pub(super) fn transfer(&mut self, id: MsgId, done: u64, total: u64, cx: &mut Context<Self>) {
        let since = match self.files.get(&id) {
            Some(FileSlot::Transfer { since, .. }) => *since,
            _ => {
                self.draw_once_slow(cx);
                now_ms()
            }
        };
        self.files
            .insert(id, FileSlot::Transfer { done, total, since });
    }

    pub(super) fn fetch(&mut self, m: &MessageView, cx: &mut Context<Self>) {
        let total = m.attachment.as_ref().map_or(0, |a| a.size);
        self.transfer(m.id, 0, total, cx);
        self.client.send(Command::FetchFile {
            conv: m.conv,
            id: m.id,
        });
    }

    /// Show a picture that was asked for: the others give it their room.
    fn show_picture(&mut self, m: &MessageView, cx: &mut Context<Self>) {
        let still = (cx.entity_id(), m.id);
        cx.default_global::<Stills>().aside.remove(&still);
        self.asked.insert(m.id);
        self.fetch(m, cx);
    }

    /// The picture seen on its own.
    fn alone(&self, cx: &Context<Self>) -> Option<Still> {
        self.viewer.as_ref().map(|v| (cx.entity_id(), v.id))
    }

    /// The conversation is drawn: the pictures of its messages show at a new
    /// turn. What showed at the last one is known now, so those set aside
    /// that have room are no more, and are fetched again when they are drawn.
    pub(super) fn next_turn(&self, cx: &mut Context<Self>) {
        let alone = self.alone(cx);
        let stills = cx.default_global::<Stills>();
        if !stills.aside.is_empty() {
            let room = stills.decoded.room(may_go(stills.turn, alone, false));
            stills.aside.retain(|_, size| *size > room);
        }
        stills.turn += 1;
    }

    /// Room among the decoded pictures for one that takes `size` bytes. Those
    /// that do not show give theirs, and are decoded again when they come
    /// back. `false`: there is none, and it is set aside.
    fn make_room(&mut self, id: MsgId, size: usize, cx: &mut Context<Self>) -> bool {
        let asked = self.asked.remove(&id);
        let (still, alone) = ((cx.entity_id(), id), self.alone(cx));
        let stills = cx.default_global::<Stills>();
        let turn = stills.turn;
        let may_go = may_go(turn, alone, asked);
        let Some(gone) = stills.decoded.admit(still, size, turn, may_go) else {
            stills.aside.insert(still, size);
            return false;
        };
        stills.aside.remove(&still);
        let mut images = Vec::new();
        for (other, took, last) in &gone {
            // it was showing: by itself, it would take its room back
            if *last == turn {
                stills.aside.insert(*other, *took);
            }
            images.extend(stills.images.remove(other));
        }
        for image in images {
            image.remove_asset(cx);
        }
        // those of another relay are seen gone when they are drawn
        for ((view, other), ..) in gone {
            if view == still.0 {
                self.files.remove(&other);
                self.remeasure(other);
            }
        }
        true
    }

    /// What the view had of a message's file goes, and what was decoded of it.
    pub(super) fn forget_file(&mut self, id: &MsgId, cx: &mut Context<Self>) {
        let still = (cx.entity_id(), *id);
        let stills = cx.default_global::<Stills>();
        stills.decoded.remove(still);
        stills.aside.remove(&still);
        if let Some(image) = stills.images.remove(&still) {
            image.remove_asset(cx);
        }
        self.files.remove(id);
        self.unplayable.remove(id);
        if self.media_of(id, cx).is_some() {
            self.stop_media(cx);
        }
    }

    fn cancel_transfer(&mut self, m: &MessageView) {
        self.save_when_ready.remove(&m.id);
        self.to_play.take_if(|id| *id == m.id);
        self.client.send(Command::CancelFile {
            conv: m.conv,
            id: m.id,
        });
    }

    /// A file arrived: show it if it is a picture, and in a browser, save it
    /// if it was asked.
    pub(super) fn on_file(
        &mut self,
        conv: ConvId,
        id: MsgId,
        data: Arc<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let messages = self.history.get(&conv);
        let message = messages.and_then(|h| h.iter().rev().find(|m| m.id == id));
        let att = message.and_then(|m| m.attachment.clone());
        let found = (att.as_ref()).and_then(|a| Found::new(a, &data, window.scale_factor()));
        self.forget_file(&id, cx);
        if matches!(self.lookup, Some((of, Lookup::Waits)) if of == id) {
            self.looks_up(id, data.clone(), cx);
        }
        // without room, its card offers to show it
        let mut room = true;
        let image = match found {
            Some(Found::Moving(moving)) => Some(Picture::Moving(cx.new(|_| moving))),
            Some(Found::Still(format, size)) => {
                room = self.make_room(id, size, cx);
                room.then(|| {
                    let image = Arc::new(gpui::Image::from_bytes(format, data.to_vec()));
                    let still = (cx.entity_id(), id);
                    let stills = cx.default_global::<Stills>();
                    stills.images.insert(still, image.clone());
                    Picture::Still(image)
                })
            }
            None => None,
        };
        #[cfg(target_arch = "wasm32")]
        if self.save_when_ready.remove(&id)
            && let Some(a) = &att
        {
            self.write_file(&a.name, &a.mime, data.clone(), |_, _, _| {}, window, cx);
        }
        if image.is_some() {
            tracing::debug!("ui: picture shown");
        }
        if self.to_play == Some(id) {
            let name = att.map_or_default(|a| a.name);
            self.play_media(id, name, data.clone(), window, cx);
        }
        if room {
            let slot = FileSlot::Ready {
                #[cfg(target_arch = "wasm32")]
                data,
                image,
            };
            self.files.insert(id, slot);
        }
        self.remeasure(id);
    }

    pub(super) fn write_file(
        &mut self,
        name: &str,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))] mime: &str,
        data: Arc<Vec<u8>>,
        then: fn(&mut Self, &mut Window, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let rx = cx.prompt_for_new_path(&downloads(), Some(name));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Ok(Some(path))) = rx.await else {
                    return;
                };
                let written = cx
                    .background_spawn(async move { std::fs::write(&path, &*data) })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| match written {
                    Ok(()) => then(this, window, cx),
                    Err(e) => window.push_notification(
                        Notification::error(t!("Could not save the file: %{error}", error = e)),
                        cx,
                    ),
                });
            })
            .detach();
        }
        #[cfg(target_arch = "wasm32")]
        match crate::web::download(name, &data, mime) {
            Ok(()) => then(self, window, cx),
            Err(e) => window.push_notification(
                Notification::error(t!("Could not save the file: %{error}", error = e)),
                cx,
            ),
        }
    }

    /// Whether the picture of a message shows without being asked for: one from
    /// a stranger does not, nor is it downloaded or decoded before.
    pub(super) fn shows_picture(&self, m: &MessageView, a: &AttachmentView) -> bool {
        shows_inline(a)
            && m.status != MessageStatus::Failed
            && !self.is_request(m.conv)
            && (self.preferences.show_pictures || m.outgoing)
    }

    pub(super) fn render_attachment(
        &mut self,
        m: &MessageView,
        a: &AttachmentView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(total) = a.duration_ms.filter(|_| a.is_voice()) {
            return self.render_voice(m, total, p);
        }
        if let Some(media) = self.media_of(&m.id, cx) {
            return self.render_media(media, p, cx);
        }
        let inline = shows_inline(a);
        let still = (cx.entity_id(), m.id);
        let stills = cx.default_global::<Stills>();
        let decoded = stills.decoded.shown(still, stills.turn);
        let aside = stills.aside.contains_key(&still);
        // its room went to a picture of another relay
        if !decoded && matches!(self.picture_of(&m.id), Some(Picture::Still(_))) {
            self.files.remove(&m.id);
        }
        let wanted = self.shows_picture(m, a) && !aside;
        if wanted && !self.files.contains_key(&m.id) {
            self.fetch(m, cx);
        }
        let slot = self.files.get(&m.id);
        // not over a menu, nor over the picture itself
        let named = self.menu.is_none() && self.viewer.is_none();
        if inline && let Some(size) = a.dims.map(preview_size) {
            let frame = picture_frame(size, p);
            match slot {
                Some(FileSlot::Ready {
                    image: Some(image), ..
                }) => return picture(m, a, image, frame, named, cx),
                Some(FileSlot::Transfer { done, total, since }) => {
                    let part = is_slow(*since).then(|| format!("{}%", percent(*done, *total)));
                    return frame
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(p.muted_fg)
                        .children(part)
                        .into_any_element();
                }
                // failed, or not displayable: the file card
                _ => {}
            }
        }
        let expired = self.expired(m);
        let offered = inline
            && !wanted
            && slot.is_none()
            && expired.is_none()
            && m.status != MessageStatus::Failed;
        let failed = m.status == MessageStatus::Failed || expired.is_some();
        if self.graphics_card && a.mime.starts_with("video/") && media::plays(a) {
            hearth_client::player::prepare();
        }
        let offers = match media::plays(a) && !failed {
            true => Offers::Play(self.unplayable.get(&m.id).cloned()),
            false if offered => Offers::Show,
            false => Offers::Nothing,
        };
        let scan = self.scans.get(&m.id).cloned();
        file_card(m, a, (slot, scan.as_ref()), expired, offers, p, cx)
    }

    /// When the relay deleted the file of a message, unless it is here.
    pub(super) fn expired(&self, m: &MessageView) -> Option<u64> {
        let slot = self.files.get(&m.id);
        let there = matches!(slot, Some(FileSlot::Ready { .. } | FileSlot::Saved));
        expiry(m.ts, self.keep_files).filter(|_| !there)
    }
}

/// When the relay dropped a file sent at `ts`, if it did by now.
fn expiry(ts: u64, keep: Option<u64>) -> Option<u64> {
    let at = ts.saturating_add(keep?.saturating_mul(1000));
    (at < now_ms()).then_some(at)
}

/// Whether it is a picture that can show in the conversation.
fn shows_inline(a: &AttachmentView) -> bool {
    a.is_image() && a.size <= INLINE_IMAGE && image_format(&a.mime).is_some()
}

fn percent(done: u64, total: u64) -> u64 {
    (done * 100).checked_div(total).unwrap_or(0)
}

/// Where a picture shows, once it is there.
pub(super) fn picture_frame((w, h): (f32, f32), p: Pal) -> Div {
    div()
        .w(px(w))
        .max_w_full()
        .aspect_ratio(w / h)
        .rounded(px(8.))
        .overflow_hidden()
        .bg(p.muted.opacity(0.5))
}

/// A picture in the conversation: a click makes it larger. `named`, its name
/// shows under the pointer.
fn picture(
    m: &MessageView,
    a: &AttachmentView,
    image: &Picture,
    frame: Div,
    named: bool,
    cx: &mut Context<HearthApp>,
) -> AnyElement {
    let (id, p) = (m.id, Pal::of(cx));
    let tip = SharedString::from(format!("{} · {}", a.name, fmt_size(a.size)));
    let broken = move || {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(icon(I::ImageOff, 24., p.muted_fg))
            .into_any_element()
    };
    let image = match image {
        Picture::Still(image) => gpui::img(image.clone())
            .size_full()
            .with_fallback(broken)
            .into_any_element(),
        Picture::Moving(moving) if moving.read(cx).broken() => broken(),
        Picture::Moving(moving) => moving.clone().into_any_element(),
    };
    frame
        .id(SharedString::from(format!("img-{}", hex(&m.id))))
        .pressable(Role::Button, tip.clone(), p)
        .ringed(p)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.open_viewer(id, window, cx)
        }))
        .when(named, |d| {
            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(image)
        .into_any_element()
}

/// What a file can do in the conversation, besides being saved.
pub(super) enum Offers {
    Nothing,
    /// Its picture, which waits to be asked for.
    Show,
    /// A video or a sound, unless this is why it cannot.
    Play(Option<Cow<'static, str>>),
}

/// A file in the conversation: its name, its size or how its transfer goes,
/// and a button that saves it, after one that shows it if it is a picture
/// `offered` to be.
pub(super) fn file_card(
    m: &MessageView,
    a: &AttachmentView,
    (slot, scan): (Option<&FileSlot>, Option<&Scan>),
    expired: Option<u64>,
    offers: Offers,
    p: Pal,
    cx: &mut Context<HearthApp>,
) -> AnyElement {
    let mut moving = false;
    let scans = scan == Some(&Scan::Started);
    let (status, status_color) = match slot {
        _ if let Some(scan) = scan => {
            moving = scans;
            match scan {
                Scan::Started => (t!("Antivirus scan in progress…").into(), p.fg),
                Scan::Clean => (t!("Saved · No virus found").into(), p.muted_fg),
                Scan::Missed(antivirus::Why::Unsure) => {
                    (t!("Saved · Scan uncertain").into(), p.muted_fg)
                }
                Scan::Missed(_) => (t!("Saved · Not scanned").into(), p.muted_fg),
                Scan::Virus(_) => (t!("Virus found, not saved").into(), p.danger),
            }
        }
        Some(FileSlot::Transfer { done, total, since }) if done < total => {
            moving = true;
            let pct = percent(*done, *total);
            let size = fmt_size(a.size);
            let how = match m.outgoing && m.status == MessageStatus::Pending {
                _ if !is_slow(*since) => size.into(),
                true => t!("%{size} · Uploading %{pct}%", size = size, pct = pct),
                false => t!("%{size} · Downloading %{pct}%", size = size, pct = pct),
            };
            (how.into(), p.muted_fg)
        }
        _ if let Some(at) = expired => (
            t!("Expired (%{date})", date = fmt_day(at)).into(),
            p.muted_fg,
        ),
        Some(FileSlot::Failed(r)) => (crate::i18n::say(r), p.danger),
        Some(FileSlot::Ready { image: None, .. }) if image_format(&a.mime).is_some() => (
            t!("%{size} · Cannot be shown here", size = fmt_size(a.size)).into(),
            p.muted_fg,
        ),
        Some(FileSlot::Saved) => (
            t!("%{size} · Saved", size = fmt_size(a.size)).into(),
            p.muted_fg,
        ),
        _ if let Offers::Play(Some(why)) = &offers => {
            (format!("{} · {why}", fmt_size(a.size)).into(), p.muted_fg)
        }
        // the end of a long name does not show
        _ if let Some(program) = caution::program(&a.name) => (
            t!(
                "%{size} · Program (.%{end})",
                size = fmt_size(a.size),
                end = program.end
            )
            .into(),
            p.muted_fg,
        ),
        _ => (fmt_size(a.size).into(), p.muted_fg),
    };
    let refused = matches!(offers, Offers::Play(Some(_)));
    // for a screen reader too
    let line = |part: &str, text| {
        let id = SharedString::from(format!("{part}-{}", hex(&m.id)));
        gpui::Text::new(id.into(), text)
    };
    let msg = m.clone();
    h_flex()
        .w(px(340.))
        .max_w_full()
        .max_w_full()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(10.))
        .border_1()
        .when(expired.is_some(), |d| d.opacity(0.7))
        .border_color(p.border)
        .bg(p.muted.opacity(0.3))
        .child(match scans {
            true => div().w(px(26.)).child(Spinner::new()).into_any_element(),
            false => icon(
                if a.mime.starts_with("image/") {
                    I::FileImage
                } else if a.mime.starts_with("video/") {
                    I::Film
                } else if a.mime.starts_with("audio/") {
                    I::Music
                } else {
                    I::FileText
                },
                26.,
                p.muted_fg,
            )
            .into_any_element(),
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.fg)
                        .truncate()
                        .child(line("file-name", a.name.clone().into())),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(status_color)
                        // why it is not played is to be read whole
                        .when(!refused, |d| d.truncate())
                        .child(line("file-status", status)),
                ),
        )
        .when(matches!(offers, Offers::Play(None)) && !moving, |d| {
            let msg = m.clone();
            d.child(
                Button::new(SharedString::from(format!("play-{}", hex(&m.id))))
                    .icon(I::Play)
                    .quiet(p)
                    .tooltip(t!("Play"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.start_media(&msg, window, cx);
                        this.remeasure(msg.id);
                        cx.notify();
                    })),
            )
        })
        .when(matches!(offers, Offers::Show), |d| {
            let msg = m.clone();
            d.child(
                Button::new(SharedString::from(format!("show-{}", hex(&m.id))))
                    .icon(I::Eye)
                    .quiet(p)
                    .tooltip(t!("Show the picture"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show_picture(&msg, cx);
                        this.remeasure(msg.id);
                        cx.notify();
                    })),
            )
        })
        .child(
            Button::new(SharedString::from(format!("save-{}", hex(&m.id))))
                .icon(if moving { I::X } else { I::Download })
                .quiet(p)
                .tooltip(if moving { t!("Cancel") } else { t!("Save") })
                .disabled(m.status == MessageStatus::Failed || expired.is_some())
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| match moving {
                        true => this.cancel_transfer(&msg),
                        false => this.save(&msg, window, cx),
                    }),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_too_large_to_decode_does_not_show() {
        let bmp = |w: u32, h: u32| {
            let mut data = b"BM".to_vec();
            data.resize(14, 0);
            data.extend([40, w, h].map(u32::to_le_bytes).concat());
            data.resize(54, 0);
            data
        };
        assert_eq!(decoded_size(&bmp(8192, 8192)), Some(256 << 20));
        assert_eq!(decoded_size(&bmp(3, 5)), Some(60));
        assert_eq!(decoded_size(&bmp(8193, 8192)), None);
        assert_eq!(decoded_size(&bmp(16_385, 1)), None);
        assert_eq!(decoded_size(&bmp(0, 5)), None);
        assert_eq!(decoded_size(b"not a picture"), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_saved_file_takes_the_place_of_no_other() {
        let to = |name: &str, there: &[&str]| {
            let taken = |p: &std::path::Path| {
                there
                    .iter()
                    .any(|t| p == std::path::Path::new("in").join(t))
            };
            let to = free_path(std::path::Path::new("in"), name, taken);
            to.file_name().unwrap().to_str().unwrap().to_string()
        };
        assert_eq!(to("a.txt", &[]), "a.txt");
        assert_eq!(to("a.txt", &["a.txt"]), "a (2).txt");
        assert_eq!(to("a.txt", &["a.txt", "a (2).txt"]), "a (3).txt");
        assert_eq!(to("a", &["a"]), "a (2)");
        assert_eq!(to(".a", &[".a"]), ".a (2)");
    }
}
