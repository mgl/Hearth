//! The settings.

use super::*;
use gpui_component::{
    searchable_list::SearchableListItem,
    select::{Select, SelectState},
    switch::Switch,
};

/// Whether this build looks for updates.
#[cfg(not(target_arch = "wasm32"))]
const UPDATES: bool = hearth_client::update::ENABLED;
#[cfg(target_arch = "wasm32")]
const UPDATES: bool = false;

/// The browser decides for itself what the graphics card does, and does not
/// share the sound of a screen.
const DESKTOP: bool = cfg!(not(target_arch = "wasm32"));

/// Edited copies of the settings, applied on save.
pub(in crate::app) struct SettingsDialog {
    pub(super) name: Entity<InputState>,
    relay: Entity<InputState>,
    voice: VoiceSettings,
    pub(in crate::app) talk: PushToTalk,
    /// Notifications show the text of messages.
    preview: bool,
    updates: bool,
    graphics_card: bool,
    screen_sound: bool,
    mic: Entity<DeviceSelect>,
    speakers: Entity<DeviceSelect>,
    camera: Entity<DeviceSelect>,
    /// What the lists show, to redraw them only when something was plugged
    /// or unplugged.
    sound: Option<(Vec<AudioDevice>, Vec<AudioDevice>)>,
    cameras: Option<Vec<AudioDevice>>,
}

/// An entry of a list of devices; `None` is the system default.
#[derive(Clone)]
struct DeviceItem {
    title: SharedString,
    value: Option<AudioDevice>,
}

impl SearchableListItem for DeviceItem {
    type Value = Option<AudioDevice>;
    fn title(&self) -> SharedString {
        self.title.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.value
    }
}

type DeviceSelect = SelectState<Vec<DeviceItem>>;

/// "System default", the devices present, and the chosen one if it is not
/// plugged in right now (kept, so that saving does not lose it).
fn device_items(list: &[AudioDevice], chosen: Option<&AudioDevice>) -> Vec<DeviceItem> {
    let mut items = vec![DeviceItem {
        title: "System default".into(),
        value: None,
    }];
    items.extend(list.iter().map(|d| DeviceItem {
        title: d.name.clone().into(),
        value: Some(d.clone()),
    }));
    if let Some(c) = chosen
        && !list.contains(c)
    {
        items.push(DeviceItem {
            title: format!("{} (absent)", c.name).into(),
            value: Some(c.clone()),
        });
    }
    items
}

/// The list of one kind of device: the saved choice until they are known.
fn device_select(
    chosen: &Option<AudioDevice>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<DeviceSelect> {
    cx.new(|cx| {
        let items = device_items(&[], chosen.as_ref());
        let mut s = SelectState::new(items, None, window, cx);
        s.set_selected_value(chosen, window, cx);
        s
    })
}

/// Offer the devices present.
fn fill(select: &Entity<DeviceSelect>, list: &[AudioDevice], window: &mut Window, cx: &mut App) {
    select.update(cx, |s, cx| {
        // keep what the user picked while the list was loading
        let picked = s.selected_value().cloned().flatten();
        s.set_items(device_items(list, picked.as_ref()), window, cx);
        s.set_selected_value(&picked, window, cx);
    });
}

fn separator(p: Pal) -> Div {
    div().h_px().bg(p.border)
}

/// A part of the dialog.
fn part(title: &str, p: Pal) -> Div {
    v_flex().gap_3().child(section_title(title, p))
}

impl HearthApp {
    pub(in crate::app) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let relay = self.relay.as_ref().map(|r| r.addr.clone());
        let dialog = SettingsDialog {
            name: Self::text_input("Your name", Some(self.display_name.clone()), window, cx),
            relay: Self::text_input(
                "relay.example.org:7443, or an invite link",
                relay,
                window,
                cx,
            ),
            voice: self.voice,
            talk: self.push_to_talk.clone(),
            preview: self.alerts.preview,
            updates: self.updates,
            graphics_card: self.graphics_card,
            screen_sound: self.screen_sound,
            mic: device_select(&self.devices.input, window, cx),
            speakers: device_select(&self.devices.output, window, cx),
            camera: device_select(&self.devices.camera, window, cx),
            sound: None,
            cameras: None,
        };
        self.list_devices();
        #[cfg(not(target_arch = "wasm32"))]
        self.keep_listing_devices(dialog.name.entity_id(), window, cx);
        self.open_modal(Modal::Settings(Box::new(dialog)), window, cx);
    }

    fn list_devices(&self) {
        self.client.send(Command::ListAudioDevices);
        self.client.send(Command::ListCameras);
    }

    /// The desktop has no plug notification common to all backends: list the
    /// devices again every 2 s while the dialog with this name field is open.
    /// The browser reports changes itself (`devicechange`), and listing there
    /// may ask for the microphone permission.
    #[cfg(not(target_arch = "wasm32"))]
    fn keep_listing_devices(
        &self,
        opened: gpui::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let open = this.update(cx, |this, _| {
                    let open = matches!(
                        &this.modal,
                        Some(Modal::Settings(d)) if d.name.entity_id() == opened
                    );
                    if open {
                        this.list_devices();
                    }
                    open
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(in crate::app) fn on_sound_devices(
        &mut self,
        inputs: Vec<AudioDevice>,
        outputs: Vec<AudioDevice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Modal::Settings(d)) = &mut self.modal else {
            return;
        };
        let lists = Some((inputs, outputs));
        if lists == d.sound {
            return;
        }
        d.sound = lists;
        if let Some((inputs, outputs)) = &d.sound {
            tracing::debug!(
                "ui: device lists ({} inputs, {} outputs)",
                inputs.len(),
                outputs.len()
            );
            fill(&d.mic, inputs, window, cx);
            fill(&d.speakers, outputs, window, cx);
        }
    }

    pub(in crate::app) fn on_cameras(
        &mut self,
        list: Vec<AudioDevice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Modal::Settings(d)) = &mut self.modal
            && d.cameras.as_ref() != Some(&list)
        {
            fill(&d.camera, &list, window, cx);
            d.cameras = Some(list);
        }
    }

    /// Send what changed.
    pub(super) fn apply_settings(&mut self, d: &SettingsDialog, cx: &mut Context<Self>) -> bool {
        let (name, relay) = (typed(&d.name, cx), typed(&d.relay, cx));
        if name.is_empty() || (relay.is_empty() && self.relay.is_none()) {
            return false;
        }
        if name != self.display_name {
            self.client.send(Command::SetDisplayName(name));
        }
        self.apply_relay(relay);
        if d.voice != self.voice {
            self.client.send(Command::SetVoiceSettings(d.voice));
        }
        if d.talk != self.push_to_talk {
            self.client.send(Command::SetPushToTalk(d.talk.clone()));
        }
        if d.preview != self.alerts.preview {
            self.client.send(Command::SetAlerts(AlertSettings {
                preview: d.preview,
                ..self.alerts
            }));
        }
        if d.updates != self.updates {
            self.updates = d.updates;
            self.client.send(Command::SetUpdates(d.updates));
            #[cfg(not(target_arch = "wasm32"))]
            if !d.updates {
                hearth_client::update::forget();
            }
        }
        if d.graphics_card != self.graphics_card {
            self.graphics_card = d.graphics_card;
            self.client.send(Command::SetGraphicsCard(d.graphics_card));
        }
        if d.screen_sound != self.screen_sound {
            self.screen_sound = d.screen_sound;
            self.client.send(Command::SetScreenSound(d.screen_sound));
        }
        let picked = |s: &Entity<DeviceSelect>, current: &Option<AudioDevice>| {
            let picked = s.read(cx).selected_value().cloned();
            picked.unwrap_or_else(|| current.clone())
        };
        let devices = DeviceChoice {
            input: picked(&d.mic, &self.devices.input),
            output: picked(&d.speakers, &self.devices.output),
            camera: picked(&d.camera, &self.devices.camera),
        };
        if devices != self.devices {
            self.client.send(Command::SetAudioDevices(devices));
        }
        true
    }

    /// Use the relay typed: its address, or the invite of a friend, for their
    /// relay and to add them or join their group.
    fn apply_relay(&self, relay: String) {
        let current = self.relay.as_ref().map(|r| &r.addr);
        let link = Link::parse(&relay);
        let theirs = match &link {
            Some(Link::Contact(i)) => i.relay.as_ref(),
            Some(Link::Group(i)) => i.relay.as_ref(),
            None => None,
        };
        if let Some(theirs) = theirs {
            if current != Some(&theirs.addr) {
                self.client.send(Command::SetRelay(theirs.to_string()));
            }
            self.client.send(link.unwrap().open());
        } else if !relay.is_empty() && current != Some(&relay) {
            self.client.send(Command::SetRelay(relay));
        }
    }

    /// An option: title, explanation and its switch, editing the dialog's
    /// copy of the settings.
    pub(in crate::app) fn setting(
        &self,
        id: &'static str,
        (title, help): (&'static str, &'static str),
        on: bool,
        set: fn(&mut SettingsDialog, bool),
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        h_flex()
            .gap_4()
            .items_start()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg)
                            .child(title),
                    )
                    .child(small(help, p).w_full()),
            )
            .child(
                div().flex_none().pt_0p5().child(
                    Switch::new(id)
                        .checked(on)
                        .accessibility_label(title)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(Modal::Settings(d)) = &mut this.modal {
                                set(d, *checked);
                            }
                            cx.notify();
                        })),
                ),
            )
    }

    pub(super) fn settings_dialog(
        &self,
        dialog: Dialog,
        d: &SettingsDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        dialog
            .title("Settings")
            .child(
                v_flex()
                    .gap_5()
                    .child(self.profile_settings(d, p, cx))
                    .child(separator(p))
                    .child(self.call_settings(d, p, cx))
                    .child(separator(p))
                    .child(part("Notifications", p).child(self.setting(
                        "alert-preview",
                        ("Show messages", "Off, notifications only say who wrote."),
                        d.preview,
                        |d, on| d.preview = on,
                        p,
                        cx,
                    )))
                    .when(UPDATES, |v| {
                        v.child(separator(p)).child(self.setting(
                            "updates",
                            (
                                "Keep Hearth up to date",
                                "Downloads new versions, and installs them when Hearth starts. \
                                 Asks GitHub once a day, which shows it your IP address.",
                            ),
                            d.updates,
                            |d, on| d.updates = on,
                            p,
                            cx,
                        ))
                    }),
            )
            .footer(self.footer(Some("Save"), cx))
    }

    fn profile_settings(&self, d: &SettingsDialog, p: Pal, cx: &mut Context<Self>) -> Div {
        part("Profile", p)
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .child(self.face(&self.me, 48.))
                    .child(self.picture_buttons(None, cx)),
            )
            .child(field("Display name", Input::new(&d.name), p))
            // the browser uses the relay of the page it was served from
            .when(cfg!(not(target_arch = "wasm32")), |v| {
                let help = "The server that carries your encrypted messages and calls. Use the \
                            same one as your contacts: ask the friend who invited you, or run \
                            your own.";
                let relay = v_flex()
                    .gap_1()
                    .child(Input::new(&d.relay))
                    .child(small(help, p));
                v.child(field("Relay", relay, p))
            })
            .child(field(
                "Your ID",
                h_flex()
                    .gap_2()
                    .child(mono_box(self.me_str.clone(), p).flex_1().min_w_0())
                    .child(
                        Button::new("copy-me-dlg")
                            .icon(I::Copy)
                            .outline()
                            .tooltip("Copy my invite link")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.copy_invite(window, cx)
                            })),
                    ),
                p,
            ))
            .child(self.profile_links(p, cx))
    }

    /// What this device is, and the dialogs about the profile.
    fn profile_links(&self, p: Pal, cx: &mut Context<Self>) -> Div {
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .cursor_pointer()
                .text_color(p.fg)
                .underline()
                .child(label)
        };
        h_flex()
            .gap_2()
            .text_xs()
            .text_color(p.muted_fg)
            .child(icon(I::KeyRound, 14., p.muted_fg))
            .child(div().flex_1().min_w_0().child(self.role()))
            .when(!self.blocked.is_empty(), |v| {
                v.child(link("blocked-open", "Blocked…").on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.open_modal(Modal::Blocked, window, cx),
                )))
            })
            .child(link("devices-open", "Devices…").on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.open_modal(Modal::Devices, window, cx),
            )))
            .child(if self.is_new() {
                link("backup-open", "Restore a backup…").on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.pick_backup(window, cx)),
                )
            } else {
                link("backup-open", "Back up…").on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| this.open_passphrase(true, window, cx),
                ))
            })
            .child(
                link(
                    "passphrase-open",
                    match self.passphrase {
                        true => "Passphrase…",
                        false => "Set a passphrase…",
                    },
                )
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_passphrase(false, window, cx)
                })),
            )
    }

    fn call_settings(&self, d: &SettingsDialog, p: Pal, cx: &mut Context<Self>) -> Div {
        let list = |label, select| field(label, Select::new(select).small(), p);
        part("Voice and video", p)
            .child(
                h_flex()
                    .gap_3()
                    .child(list("Microphone", &d.mic).flex_1().min_w_0())
                    .child(list("Speakers", &d.speakers).flex_1().min_w_0()),
            )
            .child(self.setting(
                "voice-echo",
                (
                    "Echo cancellation",
                    "Removes your speakers' sound from the microphone. Not needed with a headset.",
                ),
                d.voice.echo_cancellation,
                |d, on| d.voice.echo_cancellation = on,
                p,
                cx,
            ))
            .child(self.setting(
                "voice-noise",
                (
                    "Noise suppression",
                    "Neural denoising: keyboard, fans, street. Turn off to share music.",
                ),
                d.voice.noise_suppression,
                |d, on| d.voice.noise_suppression = on,
                p,
                cx,
            ))
            .child(self.setting(
                "voice-gain",
                (
                    "Automatic gain",
                    "Keeps your voice at a steady level, near or far from the microphone.",
                ),
                d.voice.auto_gain,
                |d, on| d.voice.auto_gain = on,
                p,
                cx,
            ))
            .child(self.talk_setting(&d.talk, p, cx))
            .child(list("Camera", &d.camera))
            .when(DESKTOP, |v| {
                v.child(self.setting(
                    "graphics-card",
                    (
                        "Hardware acceleration for video (recommended)",
                        "The graphics card encodes and decodes videos when it can, which spares \
                         the processor. Turn off only if videos look broken.",
                    ),
                    d.graphics_card,
                    |d, on| d.graphics_card = on,
                    p,
                    cx,
                ))
                .child(self.setting(
                    "screen-sound",
                    (
                        "Share the sound of your screen",
                        "With a screen you share, the others also hear what your other programs \
                         play.",
                    ),
                    d.screen_sound,
                    |d, on| d.screen_sound = on,
                    p,
                    cx,
                ))
            })
            .child(small("Also applies to the current call.", p))
    }
}
