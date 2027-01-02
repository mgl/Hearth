//! Dialogs: one at a time, each made in a module of its own. A dialog keeps
//! what is typed in its [`Modal`], shows it, and applies it when it is
//! accepted.

use super::sending::ToSend;
use super::*;
use clos_client::caution::{Doubt, Program, Target};
use gpui_component::TITLE_BAR_HEIGHT;
use gpui_component::dialog::{Dialog, DialogFooter};
use std::cell::Cell;

mod devices;
mod form;
mod forward;
mod groups;
mod invite;
mod kept;
#[cfg(not(target_arch = "wasm32"))]
mod online;
mod people;
mod picker;
mod profile;
mod rights;
mod setup;
mod status;
mod warnings;

pub(super) use form::FormDialog;
use forward::ForwardDialog;
use groups::NewGroupDialog;
pub(super) use groups::fmt_lifetime;
pub(super) use invite::ShownLink;
use kept::KeptDialog;
pub(super) use kept::KeptPart;
#[cfg(not(target_arch = "wasm32"))]
use online::OnlineDialog;
use people::AddContactDialog;
pub(super) use people::verified_mark;
pub(super) use picker::Picker;
pub(super) use profile::Sealed;
use profile::{CheckDialog, PassphraseDialog};
pub(super) use rights::color_of_role;
use rights::{AccessDialog, PutOutDialog, RoleDialog};
use setup::SetupDialog;
pub(super) use setup::{relay_example, relay_help};
use status::StatusDialog;

/// The open dialog, and what was typed or chosen in it.
pub(super) enum Modal {
    AddContact(AddContactDialog),
    CreateGroup(NewGroupDialog),
    AddMembers {
        group: GroupId,
        selected: BTreeSet<IdentityKey>,
        among: Picker,
    },
    /// A text channel, or a voice room.
    AddChannel {
        group: GroupId,
        name: Entity<InputState>,
        voice: bool,
    },
    RenameGroup {
        group: GroupId,
        name: Entity<InputState>,
    },
    RenameContact {
        id: IdentityKey,
        name: Entity<InputState>,
    },
    /// Remove a channel, for everyone.
    RemoveChannel(GroupId, String),
    /// Leave the call we are in for what this enters.
    LeaveCall(Command),
    RemoveRoom(GroupId, String),
    Access(AccessDialog),
    Role(RoleDialog),
    MemberRoles(GroupId, IdentityKey),
    PutOut(PutOutDialog),
    /// Delete a message of someone else for the group.
    RemoveMessage(Box<MessageView>),
    /// The first questions: a name and a relay.
    Setup(SetupDialog),
    /// Choose the screen or the window to show.
    ShareScreen,
    /// The passphrase of a backup, to restore it.
    Restore {
        backup: Vec<u8>,
        passphrase: Entity<InputState>,
    },
    Passphrase(PassphraseDialog),
    Check(CheckDialog),
    /// The storage service of backups kept online.
    #[cfg(not(target_arch = "wasm32"))]
    Online(OnlineDialog),
    /// What we say of ourselves.
    Status(StatusDialog),
    RemoveDevice(IdentityKey, SharedString),
    /// Become a device of someone: the code, and the name of this one.
    Join([Entity<InputState>; 2]),
    ContactInfo(IdentityKey),
    /// What brings a friend here.
    Invite(ShownLink),
    GroupInfo(GroupId, Picker),
    /// The media, files and pins of the open conversation.
    Kept(KeptDialog),
    /// Refuse all these requests.
    RefuseAll(Vec<ConvId>),
    /// Take back a message we sent.
    DeleteMessage(ConvId, MsgId),
    ClearHistory(ConvId),
    /// Keep fewer messages in each conversation.
    KeepFewer(u32),
    /// Send files: photos, or what was pasted.
    Send(ToSend),
    /// Choose where a message goes too.
    Forward(ForwardDialog),
    /// Open a link that may not lead where it seems to.
    Link(Target),
    /// Save a file that is a program.
    Program(Box<MessageView>, Program),
    /// The questions of a bot.
    Form(FormDialog),
    /// Save a file that the antivirus refused, as this.
    Virus(Box<MessageView>, std::path::PathBuf),
}

impl Modal {
    /// The field that has the focus when the dialog opens.
    fn first_field(&self) -> Option<&Entity<InputState>> {
        match self {
            Self::AddContact(d) => Some(&d.id),
            Self::CreateGroup(d) => Some(&d.name),
            Self::AddChannel { name, .. }
            | Self::RenameGroup { name, .. }
            | Self::RenameContact { name, .. } => Some(name),
            Self::Setup(d) => Some(&d.name),
            Self::Role(d) => Some(&d.name),
            Self::Restore { passphrase, .. } => Some(passphrase),
            Self::Passphrase(d) => Some(&d.new[0]),
            Self::Check(d) => Some(&d.typed),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Online(d) => Some(d.first_field()),
            Self::Status(d) => Some(&d.text),
            Self::Join([code, _]) => Some(code),
            Self::Forward(d) => Some(&d.search),
            Self::Form(d) => d.first_field(),
            Self::AddMembers { .. }
            | Self::RemoveChannel(..)
            | Self::LeaveCall(_)
            | Self::RemoveRoom(..)
            | Self::Access(_)
            | Self::MemberRoles(..)
            | Self::PutOut(_)
            | Self::RemoveMessage(_)
            | Self::ShareScreen
            | Self::RemoveDevice(..)
            | Self::ContactInfo(_)
            | Self::Invite(_)
            | Self::GroupInfo(..)
            | Self::Kept(_)
            | Self::RefuseAll(_)
            | Self::DeleteMessage(..)
            | Self::ClearHistory(_)
            | Self::KeepFewer(_)
            | Self::Send(_)
            | Self::Link(_)
            | Self::Program(..)
            | Self::Virus(..) => None,
        }
    }

    /// The people being chosen for a group.
    fn selected(&mut self) -> Option<&mut BTreeSet<IdentityKey>> {
        match self {
            Self::CreateGroup(d) => Some(&mut d.selected),
            Self::AddMembers { selected, .. } => Some(selected),
            _ => None,
        }
    }

    /// Whether it shows how linking a device goes.
    fn links(&self) -> bool {
        matches!(self, Self::Join(_))
    }
}

/// What a text field holds, without the spaces around it.
pub(super) fn typed(field: &Entity<InputState>, cx: &App) -> String {
    field.read(cx).value().trim().to_string()
}

/// Whether `text` has at most `max` characters; says so if it has more.
pub(super) fn fits(text: &str, max: usize, window: &mut Window, cx: &mut App) -> bool {
    let count = text.chars().count();
    if count > max {
        let told = t!(
            "Too long: %{n} characters, and at most %{max} fit.",
            n = count,
            max = max
        );
        window.push_notification(Notification::warning(told), cx);
    }
    count <= max
}

/// Whether a group can have `count` members; says so if not.
fn members_fit(count: usize, window: &mut Window, cx: &mut App) -> bool {
    if count > MAX_MEMBERS {
        let told = t!(
            "A group has at most %{max} members, and that would be %{n}.",
            max = MAX_MEMBERS,
            n = count
        );
        window.push_notification(Notification::warning(told), cx);
    }
    count <= MAX_MEMBERS
}

/// A dialog's explanation.
pub(super) fn note(text: impl Into<SharedString>, p: Pal) -> Div {
    div().text_sm().text_color(p.muted_fg).child(said(text))
}

/// Why what was typed is refused.
pub(super) fn refusal(error: Option<SharedString>, p: Pal) -> Option<Div> {
    error.map(|e| div().text_sm().text_color(p.danger).child(said(e)))
}

/// What a dialog has around its content: its margins, its title and its
/// buttons.
const AROUND_BODY: f32 = 190.;

/// The content of a dialog, which scrolls when the window is too low for it.
/// The dialog would do it, but its top would go under the title bar.
#[derive(IntoElement)]
struct Body(AnyElement);

impl RenderOnce for Body {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let around = window_paddings(window);
        let seen = window.fully_visible_bounds();
        let mut height = seen.size.height - around.top - around.bottom;
        if crate::frame::has_title_bar(window) {
            height -= TITLE_BAR_HEIGHT;
        }
        // the scroll bar goes in the margin of the dialog, and the ring
        // around a focused field needs room
        div().mx(px(-16.)).mt(px(3.)).mb(px(3.)).child(
            v_flex()
                .max_h((height - px(AROUND_BODY)).max(px(120.)))
                .overflow_y_scrollbar()
                .child(div().px_4().py(px(3.)).child(self.0)),
        )
    }
}

pub(super) trait DialogExt {
    fn body(self, content: impl IntoElement) -> Self;
}

impl DialogExt for Dialog {
    fn body(self, content: impl IntoElement) -> Self {
        self.child(Body(content.into_any_element()))
    }
}

impl ClosApp {
    pub(super) fn text_input(
        placeholder: impl Into<SharedString>,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let placeholder = placeholder.into();
        cx.new(|cx| {
            let s = InputState::new(window, cx).placeholder(placeholder);
            match value {
                Some(v) => s.default_value(v),
                None => s,
            }
        })
    }

    /// Show a dialog in place of the one open, if any.
    pub(super) fn open_modal(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        window.close_all_dialogs(cx);
        self.screen_chosen(false, window, cx);
        (self.choosing_key, self.choosing_shortcut) = (None, None);
        self.talk(Held::Here, false); // the dialog takes the keys
        // the browser end-to-end test waits for these `ui:` lines
        tracing::debug!("ui: dialog open");
        let first_focus = Cell::new(modal.first_field().cloned());
        (self.modal, self.waits.dialog) = (Some(modal), None);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            if let Some(input) = first_focus.take() {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            let (ok_view, cancel_view) = (view.clone(), view.clone());
            let dialog = dialog.on_ok(move |_, window, cx| {
                ok_view
                    .update(cx, |this, cx| this.submit_modal(window, cx))
                    .unwrap_or(true)
            });
            // Escape, which keeps `modal` as it is
            let dialog = dialog.on_cancel(move |_, window, cx| {
                let _ = cancel_view.update(cx, |this, cx| {
                    this.waits.dialog = None;
                    this.screen_chosen(false, window, cx);
                    if this.modal.as_ref().is_some_and(Modal::links) {
                        this.stop_linking();
                    }
                });
                true
            });
            match view.upgrade() {
                Some(v) => v.update(cx, |this, cx| this.show_modal(dialog, cx)),
                None => dialog,
            }
        });
        cx.notify();
    }

    pub(super) fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal.take().is_some_and(|m| m.links()) {
            self.stop_linking();
        }
        (self.choosing_key, self.waits.dialog) = (None, None);
        self.screen_chosen(false, window, cx);
        window.close_dialog(cx);
        cx.notify();
    }

    /// Validate and apply the open dialog. Returns whether it should close.
    pub(super) fn submit_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.waits.dialog.is_some() {
            return false; // it was asked
        }
        let Some(mut modal) = self.modal.take() else {
            return true;
        };
        let close = self.apply_modal(&mut modal, window, cx);
        if close {
            tracing::debug!("ui: dialog done");
            self.choosing_key = None;
            // The dialog gives the focus back only once it has faded out:
            // until then, nothing would take the shortcuts.
            if self.start.shown && !self.focus.contains_focused(window, cx) {
                window.focus(&self.focus, cx);
            }
        } else {
            self.modal = Some(modal);
        }
        cx.notify();
        close
    }

    /// Do `command` with the name typed. Whether there was one, short enough.
    fn with_name(
        &self,
        name: &Entity<InputState>,
        max: usize,
        window: &mut Window,
        cx: &mut App,
        command: impl FnOnce(String) -> Command,
    ) -> bool {
        let name = typed(name, cx);
        let given = !name.is_empty() && fits(&name, max, window, cx);
        if given {
            self.client.send(command(name));
        }
        given
    }

    /// Do what the dialog asks. Returns whether it is over.
    fn apply_modal(
        &mut self,
        modal: &mut Modal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match modal {
            Modal::AddContact(d) => return self.apply_add_contact(d, window, cx),
            Modal::Setup(d) => return self.apply_setup(d, window, cx),
            Modal::Passphrase(d) => return self.apply_passphrase(d, window, cx),
            Modal::Status(d) => return self.apply_status(d, window, cx),
            Modal::Check(d) => {
                self.apply_check(d, window, cx);
                return false; // until it was tried
            }
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Online(d) => {
                self.apply_online(d, window, cx);
                return false; // until the service answered
            }
            Modal::CreateGroup(d) => {
                if !members_fit(1 + d.selected.len(), window, cx) {
                    return false;
                }
                let create = |name| Command::CreateGroup {
                    name,
                    members: d.selected.iter().copied().collect(),
                };
                self.waits.creates = self.with_name(&d.name, MAX_GROUP_NAME, window, cx, create);
                return self.waits.creates;
            }
            Modal::Role(d) => return self.apply_role(d, window, cx),
            Modal::AddChannel { group, name, voice } => {
                let (group, voice) = (*group, *voice);
                return self.with_name(name, MAX_CHANNEL_NAME, window, cx, |name| match voice {
                    true => Command::AddRoom { group, name },
                    false => Command::AddChannel { group, name },
                });
            }
            Modal::RenameGroup { group, name } => {
                let group = *group;
                return self.with_name(name, MAX_GROUP_NAME, window, cx, |name| {
                    Command::RenameGroup { group, name }
                });
            }
            Modal::RenameContact { id, name } => {
                let id = *id;
                return self.with_name(name, MAX_PERSON_NAME, window, cx, |name| {
                    Command::RenameContact { id, name }
                });
            }
            Modal::Restore { backup, passphrase } => {
                let passphrase = Passphrase(passphrase.read(cx).value().to_string());
                self.dialog_waits(cx);
                cx.emit(Asked::Restore(backup.clone(), passphrase));
                return false; // until it opened
            }
            Modal::Join(fields) => {
                self.client.send(match self.linking {
                    // the user saw the same number on both devices
                    LinkStep::Compare { .. } => Command::ConfirmDevice,
                    _ => {
                        let [code, name] =
                            fields.each_ref().map(|i| i.read(cx).value().to_string());
                        Command::JoinIdentity { code, name }
                    }
                });
                return false; // until the profile is there
            }
            Modal::AddMembers {
                group, selected, ..
            } => {
                let there = self.groups.get(group).map_or(0, |g| g.members.len());
                if !members_fit(there + selected.len(), window, cx) {
                    return false;
                }
                if !selected.is_empty() {
                    self.client.send(Command::AddGroupMembers {
                        group: *group,
                        members: selected.iter().copied().collect(),
                    });
                }
            }
            Modal::RemoveChannel(group, name) => self.client.send(Command::RemoveChannel {
                group: *group,
                name: name.clone(),
            }),
            // which leaves the other
            Modal::LeaveCall(next) => self.client.send(next.clone()),
            Modal::RemoveRoom(group, name) => self.client.send(Command::RemoveRoom {
                group: *group,
                name: name.clone(),
            }),
            Modal::Access(d) => self.apply_access(d),
            Modal::PutOut(d) => self.apply_put_out(d),
            Modal::RemoveMessage(m) => {
                if let ConvId::Group(group) = m.conv {
                    self.client.send(Command::RemoveMessage { group, id: m.id });
                }
            }
            Modal::RemoveDevice(key, _) => self.client.send(Command::RemoveDevice(*key)),
            Modal::DeleteMessage(conv, id) => self.client.send(Command::DeleteMessage {
                conv: *conv,
                id: *id,
            }),
            Modal::ClearHistory(conv) => self.client.send(Command::ClearHistory(*conv)),
            Modal::KeepFewer(max) => self.keep_history(*max, window, cx),
            Modal::Send(to) => return self.send_files(to, window, cx),
            Modal::Forward(d) => return self.apply_forward(d, window, cx),
            Modal::Link(to) => cx.open_url(&to.url),
            Modal::Program(m, _) => self.save_now(m, window, cx),
            Modal::Form(d) => return self.apply_form(d, window, cx),
            Modal::Virus(m, to) => self.save_anyway(m, to, cx),
            Modal::RefuseAll(all) => {
                // but those answered since
                for conv in all.iter().filter(|c| self.is_request(**c)) {
                    self.client.send(match *conv {
                        ConvId::Direct(id) => Command::RemoveContact(id),
                        ConvId::Group(g) => Command::LeaveGroup(g),
                    });
                }
            }
            Modal::ContactInfo(_)
            | Modal::Invite(_)
            | Modal::GroupInfo(..)
            | Modal::MemberRoles(..)
            | Modal::Kept(_) => {}
            Modal::ShareScreen => {
                let shared = self.share_chosen();
                if shared {
                    self.screen_chosen(true, window, cx);
                }
                return shared;
            }
        }
        true
    }

    /// Draw the open dialog.
    fn show_modal(&mut self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let p = Pal::of(cx);
        // its title on the line of the button that closes it
        let dialog = dialog.w(px(480.)).pt(px(10.));
        // put back below: drawing it needs the rest of the view
        let Some(modal) = self.modal.take() else {
            return dialog;
        };
        let dialog = match &modal {
            Modal::AddContact(d) => self.add_contact_dialog(dialog, d, p, cx),
            Modal::CreateGroup(d) => self.new_group_dialog(dialog, d, p, cx),
            Modal::AddMembers {
                group,
                selected,
                among,
            } => self.add_members_dialog(dialog, group, selected, among, p, cx),
            Modal::AddChannel { name, voice, .. } => {
                self.new_channel_dialog(dialog, name, *voice, p, cx)
            }
            Modal::Access(d) => self.access_dialog(dialog, d, p, cx),
            Modal::Role(d) => self.role_dialog(dialog, d, p, cx),
            Modal::Form(d) => self.form_dialog(dialog, d, p, cx),
            Modal::MemberRoles(g, who) => self.member_roles_dialog(dialog, *g, *who, p, cx),
            Modal::PutOut(d) => self.put_out_dialog(dialog, d, p, cx),
            Modal::RemoveMessage(m) => dialog
                .titled(t!("Delete this message for everyone?"))
                .body(note(
                    t!(
                        "The group sees that you deleted a message of %{name}, but not what it \
                         said. Those who have read it may have kept a copy.",
                        name = self.name_of(&m.from)
                    ),
                    p,
                ))
                .footer(self.danger_footer(t!("Delete"), cx)),
            Modal::RemoveRoom(_, name) => dialog
                .titled(t!("Remove “%{room}”?", room = name))
                .body(note(t!("Those who are in it leave it."), p))
                .footer(self.danger_footer(t!("Remove"), cx)),
            Modal::RenameGroup { name, .. } => dialog
                .titled(t!("Rename the group"))
                .body(entry(t!("Group name"), Input::new(name), p))
                .footer(self.footer(Some(t!("Rename")), cx)),
            Modal::RenameContact { name, .. } => dialog
                .titled(t!("Rename the contact"))
                .body(entry(t!("Name (only you see it)"), Input::new(name), p))
                .footer(self.footer(Some(t!("Rename")), cx)),
            Modal::RemoveChannel(_, name) => dialog
                .titled(t!("Remove #%{channel}?", channel = name))
                .body(note(
                    t!("Its messages go with it, for every member of the group."),
                    p,
                ))
                .footer(self.danger_footer(t!("Remove"), cx)),
            Modal::LeaveCall(_) => dialog
                .titled(t!("Leave the call you are in?"))
                .body(note(
                    match &self.call {
                        Some(c) => t!(
                            "You are in a call: %{name}. You can be in one at a time.",
                            name = self.conv_title(&c.conv)
                        ),
                        None => t!("That call has ended."),
                    },
                    p,
                ))
                .footer(self.footer(Some(t!("Leave and join the other")), cx)),
            Modal::Setup(d) => self.setup_dialog(dialog, d, p, cx),
            Modal::ShareScreen => self.share_dialog(dialog, p, cx),
            Modal::Restore { passphrase, .. } => self.restore_dialog(dialog, passphrase, p, cx),
            Modal::Passphrase(d) => self.passphrase_dialog(dialog, d, p, cx),
            Modal::Status(d) => self.status_dialog(dialog, d, p, cx),
            Modal::Check(d) => self.check_dialog(dialog, d, p, cx),
            #[cfg(not(target_arch = "wasm32"))]
            Modal::Online(d) => self.online_dialog(dialog, d, p, cx),
            Modal::RemoveDevice(_, name) => dialog
                .titled(t!("Remove this device?"))
                .body(div().text_sm().child(t!(
                    "“%{name}” gets nothing more and stays offline. What it had received stays on \
                     it. To use it again, start it with a new profile and link it again.",
                    name = name
                )))
                .footer(self.danger_footer(t!("Remove"), cx)),
            Modal::Join(fields) => self.join_dialog(dialog, fields, p, cx),
            Modal::ContactInfo(id) => self.contact_dialog(dialog, *id, p, cx),
            Modal::Invite(link) => self.invite_dialog(dialog, link, p, cx),
            Modal::GroupInfo(g, among) => self.group_dialog(dialog, *g, among, p, cx),
            Modal::Kept(d) => self.kept_dialog(dialog, d, p, cx),
            Modal::RefuseAll(all) => dialog
                .titled(counted(
                    "Refuse 1 request?",
                    "Refuse %{count} requests?",
                    all.len() as u64,
                ))
                .body(note(
                    t!(
                        "Their messages and invitations go. Nobody is told, and they may ask \
                         again: to hear nothing more from someone, block them."
                    ),
                    p,
                ))
                .footer(self.danger_footer(t!("Refuse all"), cx)),
            Modal::DeleteMessage(..) => dialog
                .titled(t!("Delete this message?"))
                .body(note(
                    t!("It goes from everyone's conversation. Those who have read it may have kept a \
                     copy."),
                    p,
                ))
                .footer(self.danger_footer(t!("Delete"), cx)),
            Modal::ClearHistory(conv) => dialog
                .titled(t!("Clear this conversation?"))
                .body(note(
                    t!(
                        "Every message with %{name} goes from this device, and only from it.",
                        name = self.conv_title(conv)
                    ),
                    p,
                ))
                .footer(self.danger_footer(t!("Clear"), cx)),
            Modal::KeepFewer(max) => self.keep_fewer_dialog(dialog, *max, p, cx),
            Modal::Send(to) => self.send_dialog(dialog, to, p, cx),
            Modal::Forward(d) => self.forward_dialog(dialog, d, p, cx),
            Modal::Link(to) => self.link_dialog(dialog, to, p, cx),
            Modal::Program(m, program) => self.program_dialog(dialog, m, program, p, cx),
            Modal::Virus(m, _) => self.virus_dialog(dialog, m, p, cx),
        };
        self.modal = Some(modal);
        dialog
    }

    /// The buttons of a dialog: `accept` applies it, if there is something to.
    pub(super) fn footer(
        &self,
        accept: Option<Cow<'static, str>>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        self.footer_after(None, accept, cx)
    }

    /// [`Self::footer`], after a button of the dialog's own.
    fn footer_after(
        &self,
        first: Option<Button>,
        accept: Option<Cow<'static, str>>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        // Enter does what was asked for
        let cancel = if accept.is_some() {
            t!("Cancel")
        } else {
            t!("Close")
        };
        let cancel = Self::cancel_button(cancel, cx).tab_index(accept.is_some().into());
        DialogFooter::new()
            .children(first)
            .child(cancel)
            .children(accept.map(|label| {
                let slow = self.waits.dialog.is_some_and(is_slow);
                Self::accept(cx).primary().waits(label, slow)
            }))
    }

    /// The buttons of a dialog that destroys something: Enter does not.
    pub(super) fn danger_footer(
        &self,
        accept: Cow<'static, str>,
        cx: &mut Context<Self>,
    ) -> DialogFooter {
        DialogFooter::new()
            .child(Self::cancel_button(t!("Cancel"), cx))
            .child(Self::accept_button(accept, cx).danger())
    }

    pub(super) fn cancel_button(label: Cow<'static, str>, cx: &mut Context<Self>) -> Button {
        Button::new("dlg-cancel")
            .label(label)
            .outline()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.close_modal(window, cx)))
    }

    pub(super) fn accept_button(label: Cow<'static, str>, cx: &mut Context<Self>) -> Button {
        Self::accept(cx).label(label)
    }

    /// Without its label.
    fn accept(cx: &mut Context<Self>) -> Button {
        Button::new("dlg-ok").on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            if this.submit_modal(window, cx) {
                window.close_dialog(cx);
            }
        }))
    }
}
