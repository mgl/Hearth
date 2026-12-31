//! Files to send: chosen, dropped or pasted. A photo is not sent as it is,
//! unless the user wants it so.

use super::dialogs::{DialogExt, Modal, note};
use super::files::PREVIEW_H;
use super::*;
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::Dialog;
#[cfg(not(target_arch = "wasm32"))]
use std::{io::Read, path::Path};

/// Pixels on the longest side of a picture beside the name of its file.
const SMALL: u32 = 400;
/// Files that show one, at most.
const SMALL_MAX: usize = 10;

pub(super) enum Chosen {
    /// From the clipboard.
    Image(Arc<gpui::Image>),
    #[cfg(not(target_arch = "wasm32"))]
    Paths(Vec<std::path::PathBuf>),
    /// Names and contents.
    #[cfg(target_arch = "wasm32")]
    Files(Vec<(String, Vec<u8>)>),
}

impl Chosen {
    fn names(&self) -> Vec<String> {
        match self {
            Self::Image(i) => vec![image_name(i)],
            #[cfg(not(target_arch = "wasm32"))]
            Self::Paths(paths) => {
                let names = paths.iter().map(|p| p.file_name().unwrap_or_default());
                names.map(|n| n.to_string_lossy().into_owned()).collect()
            }
            #[cfg(target_arch = "wasm32")]
            Self::Files(files) => files.iter().map(|(name, _)| name.clone()).collect(),
        }
    }

    /// Small pictures of the first ones that are images. It takes a moment.
    #[cfg(not(target_arch = "wasm32"))]
    fn small(&self) -> Vec<Option<Arc<gpui::Image>>> {
        let Self::Paths(paths) = self else {
            return Vec::new();
        };
        let light = |p: &std::path::PathBuf| {
            // nor what only comes as it is read, a pipe for one
            let about = std::fs::metadata(p);
            about.is_ok_and(|a| a.is_file() && a.len() <= MAX_IN_MEMORY)
        };
        let read = |p: &std::path::PathBuf| {
            light(p).then_some(())?;
            imagesize::size(p).ok()?;
            preview(&std::fs::read(p).ok()?, SMALL).map(shown)
        };
        paths.iter().take(SMALL_MAX).map(read).collect()
    }

    /// The same, made by a worker: the page would not answer meanwhile.
    #[cfg(target_arch = "wasm32")]
    async fn small(&self) -> Vec<Option<Arc<gpui::Image>>> {
        let Self::Files(files) = self else {
            return Vec::new();
        };
        let first = || files.iter().take(SMALL_MAX).map(|(_, data)| data);
        let image = |data: &&Vec<u8>| imagesize::blob_size(data).is_ok();
        let images: Vec<_> = first().filter(image).cloned().collect();
        if images.is_empty() {
            return Vec::new();
        }
        let made = hearth_client::make_aside(Make::Preview(SMALL), images).await;
        let mut made = made.unwrap_or_default().into_iter();
        let small = |data| image(&data).then(|| made.next()?.ok().map(shown))?;
        first().map(small).collect()
    }

    /// What sending each does to it. It may wait for the disk.
    fn looks(&self) -> Vec<Look> {
        match self {
            Self::Image(i) => vec![look(&i.bytes, i.bytes.len() as u64)],
            #[cfg(not(target_arch = "wasm32"))]
            Self::Paths(paths) => paths.iter().map(|p| look_at(p)).collect(),
            #[cfg(target_arch = "wasm32")]
            Self::Files(files) => {
                let looks = files.iter().map(|(_, data)| look(data, data.len() as u64));
                looks.collect()
            }
        }
    }
}

fn shown(jpeg: Vec<u8>) -> Arc<gpui::Image> {
    Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, jpeg))
}

fn image_name(i: &gpui::Image) -> String {
    let kind = i.format.mime_type().trim_start_matches("image/");
    format!("image.{}", kind.trim_end_matches("+xml"))
}

/// [`look`], at a file on disk. Sending one that cannot be read says why.
#[cfg(not(target_arch = "wasm32"))]
fn look_at(path: &Path) -> Look {
    let read = || {
        let file = std::fs::File::open(path)?;
        let (size, mut head) = (file.metadata()?.len(), Vec::new());
        file.take(1 << 20).read_to_end(&mut head)?;
        std::io::Result::Ok(look(&head, size))
    };
    read().unwrap_or(Look::Same)
}

/// What was chosen, and where it goes.
pub(super) struct ToSend {
    conv: ConvId,
    channel: Option<String>,
    chosen: Chosen,
    /// Whether some photos are to change.
    changes: bool,
    /// Those that may tell more than they show, and cannot be changed.
    kept: Vec<String>,
    /// Whether they stay as they are.
    original: bool,
    /// Pictures of the first files, those that are images.
    small: Vec<Option<Arc<gpui::Image>>>,
    /// What to say with them, asked in the window.
    caption: Option<Entity<TextareaState>>,
}

impl ToSend {
    /// Whether the user has to agree, even if we are not to `ask`.
    fn asks(&self, ask: bool) -> bool {
        ask || self.changes || !self.kept.is_empty()
    }

    fn looked(&mut self, looks: Vec<Look>) {
        self.changes = looks.contains(&Look::Changes);
        let names = self.chosen.names().into_iter().zip(looks);
        self.kept = (names.filter(|(_, l)| *l == Look::Kept))
            .map(|(name, _)| name)
            .collect();
    }
}

impl HearthApp {
    /// Send files to the open conversation, once the user agreed if they are
    /// photos or videos, or if we are to `ask`.
    pub(super) fn send_chosen(
        &mut self,
        chosen: Chosen,
        ask: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conv = self.current.filter(|c| !self.is_request(*c));
        let (Some(conv), false) = (conv, chosen.names().is_empty()) else {
            return;
        };
        // it goes with them: better said now than once they are chosen
        if !self.caption_fits(window, cx) {
            return;
        }
        let files = chosen.names().len();
        let mut to = ToSend {
            conv,
            channel: self.channel.clone(),
            chosen,
            changes: false,
            kept: Vec::new(),
            original: false,
            small: Vec::new(),
            caption: None,
        };
        let look = cx.background_spawn(async move {
            let looks = to.chosen.looks();
            to.looked(looks);
            #[cfg(not(target_arch = "wasm32"))]
            if to.asks(ask) {
                to.small = to.chosen.small();
            }
            to
        });
        self.looks_at(Some(files), cx);
        cx.spawn_in(window, async move |this, cx| {
            let mut to = look.await;
            #[cfg(target_arch = "wasm32")]
            if to.asks(ask) {
                to.small = to.chosen.small().await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.looks_at(None, cx);
                match to.asks(ask) {
                    true => {
                        tracing::debug!("ui: asked before sending");
                        let caption = this.caption_field(&to, window, cx);
                        to.caption = Some(caption.clone());
                        this.open_modal(Modal::Send(to), window, cx);
                        caption.update(cx, |s, cx| s.focus(window, cx));
                    }
                    false => {
                        this.send_files(&to, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Where to say something with files: first what the composer has.
    fn caption_field(
        &mut self,
        to: &ToSend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let written = match self.is_here(to) && !self.editing() {
            true => self.composer.read(cx).value(),
            false => SharedString::default(),
        };
        let enter_sends = self.preferences.enter_sends;
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .submit_on_enter(enter_sends)
                .placeholder(t!("Say something with it"))
                .default_value(written)
        });
        cx.subscribe_in(&field, window, |this, _, ev, window, cx| {
            if let InputEvent::PressEnter { shift, secondary } = ev
                && this.enter_sends(*shift, *secondary)
                && matches!(this.modal, Some(Modal::Send(_)))
                && this.submit_modal(window, cx)
            {
                window.close_dialog(cx);
            }
        })
        .detach();
        field
    }

    fn is_here(&self, to: &ToSend) -> bool {
        self.current == Some(to.conv) && self.channel == to.channel
    }

    /// Send files; the composer's text becomes the caption of the
    /// first one, unless there is another. Whether they went.
    pub(super) fn send_files(
        &mut self,
        to: &ToSend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // another conversation may be open by now
        let here = self.is_here(to);
        let said = to
            .caption
            .as_ref()
            .map(|c| c.read(cx).value().trim().to_string());
        let fit = match &said {
            Some(said) => fits(said, MAX_MESSAGE, window, cx),
            None => !here || self.caption_fits(window, cx),
        };
        if !fit {
            return false;
        }
        let composed = here.then(|| self.take_composed(window, cx));
        let (composed, reply) = composed.unwrap_or_default();
        let caption = said.unwrap_or(composed);
        let (conv, channel, original) = (to.conv, to.channel.clone(), to.original);
        #[cfg(target_arch = "wasm32")]
        let (mut caption, mut reply) = (caption, reply);
        match &to.chosen {
            Chosen::Image(i) => self.client.send(Command::SendFile {
                conv,
                channel,
                name: image_name(i),
                data: i.bytes.clone(),
                caption,
                reply,
                original,
            }),
            #[cfg(not(target_arch = "wasm32"))]
            Chosen::Paths(paths) => self.client.send(Command::SendPaths {
                conv,
                channel,
                paths: paths.clone(),
                caption,
                reply,
                original,
            }),
            #[cfg(target_arch = "wasm32")]
            Chosen::Files(files) => {
                for (name, data) in files {
                    self.client.send(Command::SendFile {
                        conv,
                        channel: channel.clone(),
                        name: name.clone(),
                        data: data.clone(),
                        caption: std::mem::take(&mut caption),
                        reply: reply.take(),
                        original,
                    });
                }
            }
        }
        true
    }

    /// Whether the composer's text can go with files. If not, it is said.
    fn caption_fits(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let caption = self.composer.read(cx).value();
        fits(caption.trim(), MAX_MESSAGE, window, cx)
    }

    /// What the composer says and answers.
    fn take_composed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (String, Option<Reply>) {
        // the text being edited is another message's
        if matches!(self.composing, Some(Composing::Edit(_))) {
            self.stop_composing(window, cx);
        }
        let caption = self.composer.read(cx).value().trim().to_string();
        let reply = self.reply_to();
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        (caption, reply)
    }

    pub(super) fn send_dialog(
        &self,
        dialog: Dialog,
        to: &ToSend,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let (title, what) = match &to.chosen {
            Chosen::Image(i) => (
                SharedString::from(t!("Send this picture?")),
                gpui::img(i.clone())
                    .max_w_full()
                    .max_h(px(PREVIEW_H))
                    .object_fit(gpui::ObjectFit::Contain)
                    .into_any_element(),
            ),
            files => {
                let names = files.names();
                let n = names.len() as u64;
                let title = counted("Send this file?", "Send these %{count} files?", n);
                let list = v_flex()
                    .id("to-send")
                    .max_h(px(PREVIEW_H))
                    .overflow_y_scrollbar()
                    .text_sm()
                    .gap_2()
                    .children(names.into_iter().enumerate().map(|(i, name)| {
                        let small = to.small.get(i).cloned().flatten();
                        let small = small.map(|image| {
                            gpui::img(image)
                                .max_w_full()
                                .max_h(px(if n == 1 { PREVIEW_H - 40. } else { 96. }))
                                .rounded(p.radius)
                                .object_fit(gpui::ObjectFit::Contain)
                        });
                        v_flex()
                            .items_start()
                            .gap_1()
                            .children(small)
                            .child(said(name))
                    }));
                (title, list.into_any_element())
            }
        };
        let body = v_flex()
            .gap_4()
            .child(what)
            .children(
                to.caption
                    .as_ref()
                    .map(|caption| Textarea::new(caption).aria_label(t!("Say something with it"))),
            )
            .when(to.changes, |d| {
                d.child(self.original_choice(to.original, p, cx))
            })
            .when(!to.kept.is_empty(), |d| {
                d.child(note(
                    t!(
                        "Hearth cannot remove the hidden information of %{names}, such as the \
                         place where it was taken: it is sent as it is.",
                        names = to.kept.join(", ")
                    ),
                    p,
                ))
            });
        dialog
            .titled(title)
            .body(body)
            .footer(self.footer(Some(t!("Send")), cx))
    }

    /// Whether photos stay as they are, and what it means.
    fn original_choice(&self, original: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let help = match original {
            true => t!(
                "Full size, with the hidden information: the place, the date and the camera, if \
                 the photo has them."
            ),
            false => t!(
                "Large photos are made smaller, and hidden information is removed, such as the \
                 place where a photo was taken."
            ),
        };
        v_flex()
            .gap_1()
            .child(
                Checkbox::new("original")
                    // Enter sends
                    .tab_index(1)
                    .label(SharedString::from(t!("Send the original")))
                    .checked(original)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        if let Some(Modal::Send(to)) = &mut this.modal {
                            to.original = *on;
                        }
                        cx.notify();
                    })),
            )
            .child(note(help, p))
    }
}
