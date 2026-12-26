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
        data: Arc<Vec<u8>>,
        image: Option<Picture>,
    },
    Failed(String),
}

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
            None => Self::Still(Arc::new(gpui::Image::from_bytes(format, data.to_vec()))),
        })
    }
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

impl HearthApp {
    /// Send files to the open conversation; the composer's text becomes the
    /// caption of the first one.
    pub(super) fn send_files(
        &mut self,
        files: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conv) = self.current.filter(|c| !self.is_request(*c)) else {
            return;
        };
        if files.is_empty() {
            return;
        }
        // the text being edited is another message's
        if matches!(self.composing, Some(Composing::Edit(_))) {
            self.stop_composing(window, cx);
        }
        let mut caption = self.composer.read(cx).value().trim().to_string();
        let mut reply = self.reply_to();
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        for (name, data) in files {
            if data.len() as u64 > MAX_FILE {
                window.push_notification(
                    Notification::warning(format!(
                        "{name} is too large (at most {}).",
                        fmt_size(MAX_FILE)
                    )),
                    cx,
                );
                continue;
            }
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

    /// Read files from disk off the UI thread, then send them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn send_paths(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_spawn(async move {
            paths
                .into_iter()
                .filter(|p| p.is_file())
                .map(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file".into());
                    let too_big = std::fs::metadata(&p).is_ok_and(|m| m.len() > MAX_FILE);
                    let data = if too_big {
                        Ok(Vec::new())
                    } else {
                        std::fs::read(&p)
                    };
                    (name, too_big, data)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let mut ok = Vec::new();
                for (name, too_big, data) in files {
                    match data {
                        _ if too_big => window.push_notification(
                            Notification::warning(format!(
                                "{name} is too large (at most {}).",
                                fmt_size(MAX_FILE)
                            )),
                            cx,
                        ),
                        Ok(d) => ok.push((name, d)),
                        Err(e) => window.push_notification(
                            Notification::error(format!("Could not read {name}: {e}")),
                            cx,
                        ),
                    }
                }
                if !ok.is_empty() {
                    this.send_files(ok, window, cx);
                }
            });
        })
        .detach();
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
                prompt: Some("Send".into()),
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
                        Notification::error(format!("Could not open the files: {e}")),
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
        #[cfg_attr(target_arch = "wasm32", allow(unused))] prompt: &'static str,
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
            async move {
                match rx.await {
                    Ok(Ok(Some(paths))) => {
                        let read = paths.first().map(std::fs::read).transpose();
                        read.map_err(|e| e.to_string())
                    }
                    _ => Ok(None),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let picked = crate::web::pick_files();
            async move { Ok::<_, String>(picked.await?.pop().map(|(_, data)| data)) }
        }
    }

    /// Save a message's file where the user chooses (desktop) or to the
    /// browser's downloads; fetches it first when needed.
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

    fn fetch(&mut self, m: &MessageView) {
        let total = m.attachment.as_ref().map_or(0, |a| a.size);
        self.files
            .insert(m.id, FileSlot::Transfer { done: 0, total });
        self.client.send(Command::FetchFile {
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

    /// A file arrived: show it if it is a picture, save it if it was asked.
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
        if self.save_when_ready.remove(&id)
            && let Some(a) = &att
        {
            self.write_file(&a.name, &a.mime, data.clone(), window, cx);
        }
        if image.is_some() {
            tracing::debug!("ui: picture shown");
        }
        self.files.insert(id, FileSlot::Ready { data, image });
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
            let home = std::env::home_dir().unwrap_or_default();
            let dir = [home.join("Downloads"), home]
                .into_iter()
                .find(|d| d.is_dir())
                .unwrap_or_default();
            let rx = cx.prompt_for_new_path(&dir, Some(name));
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
                            Notification::error(format!("Could not save the file: {e}")),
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
                Notification::error(format!("Could not save the file: {e}")),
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
        let wanted = inline && m.status != MessageStatus::Failed && !self.is_request(m.conv);
        if wanted && !self.files.contains_key(&m.id) {
            self.fetch(m);
        }
        let slot = self.files.get(&m.id);
        if inline && let Some(size) = a.dims.map(preview_size) {
            let frame = picture_frame(size, p);
            match slot {
                Some(FileSlot::Ready {
                    image: Some(image), ..
                }) => return picture(m, a, image, frame, p, cx),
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
        file_card(m, a, slot, p, cx)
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

/// A picture in the conversation: a click saves it.
fn picture(
    m: &MessageView,
    a: &AttachmentView,
    image: &Picture,
    frame: Div,
    p: Pal,
    cx: &mut Context<HearthApp>,
) -> AnyElement {
    let msg = m.clone();
    let tip = format!("{} · {} · click to save", a.name, fmt_size(a.size));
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
    div()
        .id(SharedString::from(format!("img-{}", hex(&m.id))))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.save(&msg, window, cx)))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(frame.child(image))
        .into_any_element()
}

/// A file in the conversation: its name, its size or how its transfer goes,
/// and a button that saves it.
fn file_card(
    m: &MessageView,
    a: &AttachmentView,
    slot: Option<&FileSlot>,
    p: Pal,
    cx: &mut Context<HearthApp>,
) -> AnyElement {
    let (status, status_color) = match slot {
        Some(FileSlot::Transfer { done, total }) if done < total => {
            let pct = percent(*done, *total);
            // the sender's own file never downloads: it is kept locally
            let verb = if m.outgoing {
                "Uploading"
            } else {
                "Downloading"
            };
            (format!("{} · {verb} {pct}%", fmt_size(a.size)), p.muted_fg)
        }
        Some(FileSlot::Failed(r)) => (r.clone(), p.danger),
        _ => (fmt_size(a.size), p.muted_fg),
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
        .child(
            Button::new(SharedString::from(format!("save-{}", hex(&m.id))))
                .icon(I::Download)
                .ghost()
                .tooltip("Save")
                .disabled(m.status == MessageStatus::Failed)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.save(&msg, window, cx)
                    }),
                ),
        )
        .into_any_element()
}
