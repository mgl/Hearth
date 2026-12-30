//! Files: sent, fetched, saved, and shown in the conversation.

use super::moving::Moving;
use super::*;

/// Images up to this size are fetched and shown in the conversation.
const INLINE_IMAGE: u64 = 16 << 20;

/// Largest preview of an image, in pixels.
const PREVIEW_W: f32 = 360.;

pub(super) const PREVIEW_H: f32 = 280.;

/// What the view knows of a message's file.
pub(super) enum FileSlot {
    /// Uploading or downloading.
    Transfer {
        done: u64,
        total: u64,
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

/// A picture of the conversation.
pub(super) enum Picture {
    Still(Arc<gpui::Image>),
    Moving(Entity<Moving>),
}

impl Picture {
    fn new(a: &AttachmentView, data: &Arc<Vec<u8>>, scale: f32, cx: &mut App) -> Option<Self> {
        let format = image_format(&a.mime).filter(|_| a.is_image())?;
        let (w, h) = a.dims.map_or((PREVIEW_W, PREVIEW_H), preview_size);
        let size = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        Some(match Moving::new(format, data, size) {
            Some(moving) => Self::Moving(cx.new(|_| moving)),
            None if !decodable(data) => return None,
            None => Self::Still(Arc::new(gpui::Image::from_bytes(format, data.to_vec()))),
        })
    }
}

/// Whether a picture can be decoded without taking all the memory: a small
/// file can hold a huge one, whatever size its message says.
fn decodable(data: &[u8]) -> bool {
    imagesize::blob_size(data).is_ok_and(|s| {
        let pixels = s.width.saturating_mul(s.height);
        s.width.max(s.height) <= STILL_SIDE && (1..=STILL_PIXELS).contains(&pixels)
    })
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
fn preview_size((w, h): (u32, u32)) -> (f32, f32) {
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
    /// Send files to the open conversation; the composer's text becomes the
    /// caption of the first one.
    pub(super) fn send_files(
        &mut self,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let Some((conv, mut caption, mut reply)) = self.take_composed(window, cx) else {
            return;
        };
        for (name, data) in files {
            self.client.send(Command::SendFile {
                conv,
                channel: self.channel.clone(),
                name,
                data,
                caption: std::mem::take(&mut caption),
                reply: reply.take(),
            });
        }
    }

    /// The conversation that files go to, with what the composer says and
    /// answers.
    fn take_composed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(ConvId, String, Option<MsgId>)> {
        let conv = self.current.filter(|c| !self.is_request(*c))?;
        let caption = self.composer.read(cx).value();
        if !fits(caption.trim(), MAX_MESSAGE, window, cx) {
            return None;
        }
        // the text being edited is another message's
        if matches!(self.composing, Some(Composing::Edit(_))) {
            self.stop_composing(window, cx);
        }
        let caption = self.composer.read(cx).value().trim().to_string();
        let reply = self.reply_to();
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        Some((conv, caption, reply))
    }

    /// Send files from disk, as [`Self::send_files`] does.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn send_paths(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some((conv, caption, reply)) = self.take_composed(window, cx) else {
            return;
        };
        self.client.send(Command::SendPaths {
            conv,
            channel: self.channel.clone(),
            paths,
            caption,
            reply,
        });
    }

    /// What the button that sends files says.
    pub(super) fn attach_tip(&self) -> Cow<'static, str> {
        let max = self.max_file.map(|max| match cfg!(target_arch = "wasm32") {
            true => max.min(MAX_IN_MEMORY),
            false => max,
        });
        max.map_or(t!("Send files"), |max| {
            t!("Send files (up to %{size})", size = fmt_size(max))
        })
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
                    let _ =
                        this.update_in(cx, |this, window, cx| this.send_paths(paths, window, cx));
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
                    Ok(files) => this.send_files(files, window, cx),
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

    /// Save a message's file where the user chooses.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn save(&mut self, m: &MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = &m.attachment else { return };
        // a folder on a disk that is gone, for one, is asked again
        let folder = self.preferences.downloads.as_ref().filter(|d| d.is_dir());
        if let Some(folder) = folder {
            let taken = |to: &std::path::Path| {
                to.exists() || self.saving.values().any(|saving| saving == to)
            };
            let to = free_path(folder, &a.name, taken);
            self.saving.insert(m.id, to.clone());
            self.save_as(m, to, cx);
            return;
        }
        let m = m.clone();
        let to = cx.prompt_for_new_path(&downloads(), Some(&a.name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(to))) = to.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&m.id);
                this.save_as(&m, to, cx)
            });
        })
        .detach();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_as(&mut self, m: &MessageView, to: std::path::PathBuf, cx: &mut Context<Self>) {
        let (conv, id) = (m.conv, m.id);
        if !matches!(self.files.get(&id), Some(FileSlot::Ready { .. })) {
            let total = m.attachment.as_ref().map_or(0, |a| a.size);
            self.files.insert(id, FileSlot::Transfer { done: 0, total });
            self.remeasure(id);
        }
        self.client.send(Command::SaveFile { conv, id, to });
        cx.notify();
    }

    /// Hand a message's file to the browser's downloads; fetches it first
    /// when needed.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn save(&mut self, m: &MessageView, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = m.attachment.clone() else {
            return;
        };
        match self.files.get(&m.id) {
            Some(FileSlot::Ready { data, .. }) => {
                let data = data.clone();
                self.write_file(&a.name, &a.mime, data, window, cx);
            }
            Some(FileSlot::Transfer { .. }) => {
                self.save_when_ready.insert(m.id);
            }
            _ => {
                self.save_when_ready.insert(m.id);
                self.fetch(m);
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

    fn fetch(&mut self, m: &MessageView) {
        let total = m.attachment.as_ref().map_or(0, |a| a.size);
        self.files
            .insert(m.id, FileSlot::Transfer { done: 0, total });
        self.client.send(Command::FetchFile {
            conv: m.conv,
            id: m.id,
        });
    }

    fn cancel_transfer(&mut self, m: &MessageView) {
        self.save_when_ready.remove(&m.id);
        self.client.send(Command::CancelFile {
            conv: m.conv,
            id: m.id,
        });
    }

    pub(super) fn send_pasted(
        &mut self,
        pasted: &Pasted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match pasted {
            Pasted::Image(i) => {
                let kind = i.format.mime_type().trim_start_matches("image/");
                let name = format!("image.{}", kind.trim_end_matches("+xml"));
                self.send_files(vec![(name, i.bytes.clone())], window, cx);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Pasted::Files(paths) => self.send_paths(paths.clone(), window, cx),
            #[cfg(target_arch = "wasm32")]
            Pasted::Files(_) => {}
        }
    }

    /// A file arrived: show it if it is a picture, and in a browser, save it
    /// if it was asked.
    pub(super) fn on_file(
        &mut self,
        conv: ConvId,
        id: MsgId,
        data: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let messages = self.history.get(&conv);
        let message = messages.and_then(|h| h.iter().rev().find(|m| m.id == id));
        let att = message.and_then(|m| m.attachment.clone());
        let data = Arc::new(data);
        let image = (att.as_ref()).and_then(|a| Picture::new(a, &data, window.scale_factor(), cx));
        #[cfg(target_arch = "wasm32")]
        if self.save_when_ready.remove(&id)
            && let Some(a) = &att
        {
            self.write_file(&a.name, &a.mime, data.clone(), window, cx);
        }
        if image.is_some() {
            tracing::debug!("ui: picture shown");
        }
        let slot = FileSlot::Ready {
            #[cfg(target_arch = "wasm32")]
            data,
            image,
        };
        self.files.insert(id, slot);
        self.remeasure(id);
    }

    pub(super) fn write_file(
        &mut self,
        name: &str,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))] mime: &str,
        data: Arc<Vec<u8>>,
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
                if let Err(e) = written {
                    let _ = this.update_in(cx, |_, window, cx| {
                        window.push_notification(
                            Notification::error(t!("Could not save the file: %{error}", error = e)),
                            cx,
                        )
                    });
                }
            })
            .detach();
        }
        #[cfg(target_arch = "wasm32")]
        if let Err(e) = crate::web::download(name, &data, mime) {
            window.push_notification(
                Notification::error(t!("Could not save the file: %{error}", error = e)),
                cx,
            );
        }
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
        let inline = a.is_image() && a.size <= INLINE_IMAGE && image_format(&a.mime).is_some();
        // a stranger's picture is downloaded and decoded only once asked for
        let wanted = inline
            && m.status != MessageStatus::Failed
            && !self.is_request(m.conv)
            && (self.preferences.show_pictures || m.outgoing);
        if wanted && !self.files.contains_key(&m.id) {
            self.fetch(m);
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
                Some(FileSlot::Transfer { done, total }) => {
                    let pct = percent(*done, *total);
                    return frame
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(p.muted_fg)
                        .child(format!("{pct}%"))
                        .into_any_element();
                }
                // failed, or not displayable: the file card
                _ => {}
            }
        }
        let offered = inline && !wanted && slot.is_none() && m.status != MessageStatus::Failed;
        file_card(m, a, slot, offered, p, cx)
    }
}

fn percent(done: u64, total: u64) -> u64 {
    (done * 100).checked_div(total).unwrap_or(0)
}

/// Where a picture shows, once it is there.
fn picture_frame((w, h): (f32, f32), p: Pal) -> Div {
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
        .cursor_pointer()
        .on_click(
            cx.listener(move |this, _: &ClickEvent, window, cx| this.open_viewer(id, window, cx)),
        )
        .when(named, |d| {
            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(image)
        .into_any_element()
}

/// A file in the conversation: its name, its size or how its transfer goes,
/// and a button that saves it, after one that shows it if it is a picture
/// `offered` to be.
fn file_card(
    m: &MessageView,
    a: &AttachmentView,
    slot: Option<&FileSlot>,
    offered: bool,
    p: Pal,
    cx: &mut Context<HearthApp>,
) -> AnyElement {
    let mut moving = false;
    let (status, status_color) = match slot {
        Some(FileSlot::Transfer { done, total }) if done < total => {
            moving = true;
            let pct = percent(*done, *total);
            let size = fmt_size(a.size);
            let how = match m.outgoing && m.status == MessageStatus::Pending {
                true => t!("%{size} · Uploading %{pct}%", size = size, pct = pct),
                false => t!("%{size} · Downloading %{pct}%", size = size, pct = pct),
            };
            (how.into(), p.muted_fg)
        }
        Some(FileSlot::Failed(r)) => (crate::i18n::say(r), p.danger),
        Some(FileSlot::Ready { image: None, .. }) if image_format(&a.mime).is_some() => (
            t!("%{size} · Cannot be shown here", size = fmt_size(a.size)).into(),
            p.muted_fg,
        ),
        Some(FileSlot::Saved) => (
            t!("%{size} · Saved", size = fmt_size(a.size)).into(),
            p.muted_fg,
        ),
        _ => (fmt_size(a.size).into(), p.muted_fg),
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
        .border_color(p.border)
        .bg(p.muted.opacity(0.3))
        .child(icon(
            if a.mime.starts_with("image/") {
                I::FileImage
            } else {
                I::FileText
            },
            26.,
            p.muted_fg,
        ))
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
                        .child(a.name.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(status_color)
                        .truncate()
                        .child(status),
                ),
        )
        .when(offered, |d| {
            let msg = m.clone();
            d.child(
                Button::new(SharedString::from(format!("show-{}", hex(&m.id))))
                    .icon(I::Eye)
                    .quiet(p)
                    .tooltip(t!("Show the picture"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.fetch(&msg);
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
                .disabled(m.status == MessageStatus::Failed)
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
        assert!(decodable(&bmp(8192, 8192)));
        assert!(!decodable(&bmp(8193, 8192)));
        assert!(!decodable(&bmp(16_385, 1)));
        assert!(!decodable(&bmp(0, 5)));
        assert!(!decodable(b"not a picture"));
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
