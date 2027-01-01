//! Pictures of people and groups, and how to choose ours.

use super::*;

/// A picture as it is drawn, kept as long as it does not change.
struct Face {
    data: Arc<Vec<u8>>,
    image: Arc<gpui::Image>,
}

type Picture = Option<Arc<Vec<u8>>>;

#[derive(Default)]
pub(super) struct Faces {
    me: Option<Face>,
    contacts: HashMap<IdentityKey, Face>,
    /// Members of our groups, as they show themselves there.
    members: HashMap<IdentityKey, Face>,
    groups: HashMap<GroupId, Face>,
}

fn face(old: Option<Face>, picture: Picture) -> Option<Face> {
    let data = picture?;
    if old.as_ref().is_some_and(|f| f.data == data) {
        return old;
    }
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, data.to_vec());
    let image = Arc::new(image);
    Some(Face { data, image })
}

fn set<K: std::hash::Hash + Eq>(all: &mut HashMap<K, Face>, key: K, picture: Picture) {
    if let Some(f) = face(all.remove(&key), picture) {
        all.insert(key, f);
    }
}

impl Faces {
    pub(super) fn set_me(&mut self, picture: Picture) {
        self.me = face(self.me.take(), picture);
    }

    pub(super) fn mine(&self) -> Picture {
        self.me.as_ref().map(|f| f.data.clone())
    }

    pub(super) fn contact(&mut self, c: &ContactView) {
        set(&mut self.contacts, c.id, c.picture.clone());
    }

    pub(super) fn group(&mut self, g: &GroupView) {
        set(&mut self.groups, g.id, g.picture.clone());
        for (id, person) in &g.people {
            set(&mut self.members, *id, person.picture.clone());
        }
    }
}

impl HearthApp {
    /// Someone's picture, or their initials.
    pub(super) fn face(&self, id: &IdentityKey, size: f32) -> Div {
        let shown = match *id == self.me {
            true => self.faces.me.as_ref(),
            // they are not to be seen any more
            false if self.blocked.contains_key(id) => None,
            false => {
                let contact = self.faces.contacts.get(id);
                contact.or_else(|| self.faces.members.get(id))
            }
        };
        match shown {
            Some(f) => portrait(f.image.clone(), size),
            None => avatar(&self.name_of(id), size),
        }
    }

    pub(super) fn voice_face(&self, id: &IdentityKey, size: f32, speaking: bool, p: Pal) -> Div {
        voice_ring(self.face(id, size), speaking, p)
    }

    /// A group's picture, or an icon for all of those without.
    pub(super) fn group_face(&self, g: &GroupId, size: f32, p: Pal) -> AnyElement {
        match self.faces.groups.get(g) {
            Some(f) => portrait(f.image.clone(), size).into_any_element(),
            // as wide as a picture, for the names to line up
            None => h_flex()
                .flex_none()
                .size(px(size))
                .justify_center()
                .rounded_full()
                .bg(p.muted_fg.opacity(0.18))
                .child(icon(I::Users, (size * 0.5).round(), p.muted_fg))
                .into_any_element(),
        }
    }

    /// Have the user choose the picture of a group, or theirs.
    pub(super) fn pick_picture(
        &mut self,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.waits.picture.is_some() {
            return;
        }
        let picked = Self::pick_file(t!("Choose"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let made = match picked.await {
                Ok(Some(image)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.waits.picture = Some(now_ms());
                        this.draw_once_slow(cx);
                    });
                    let on = cx.background_executor().clone();
                    waits::picture_of(image, on).await
                }
                Ok(None) => return,
                Err(e) => Err(e),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.waits.picture = None;
                cx.notify();
                match made {
                    Ok(picture) => {
                        tracing::debug!("ui: picture chosen");
                        this.client.send(set_picture(group, Some(picture)));
                    }
                    Err(e) => window.push_notification(
                        Notification::error(t!("Could not use this picture: %{error}", error = e)),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Buttons to choose a picture, and to do without.
    pub(super) fn picture_buttons(&self, group: Option<GroupId>, cx: &mut Context<Self>) -> Div {
        let has = match &group {
            Some(g) => self.faces.groups.contains_key(g),
            None => self.faces.me.is_some(),
        };
        h_flex()
            .gap_2()
            .child(
                Button::new("picture-pick")
                    .label(if has {
                        t!("Change picture…")
                    } else {
                        t!("Add a picture…")
                    })
                    .icon(I::Image)
                    .outline()
                    .loading(self.waits.picture.is_some_and(is_slow))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.pick_picture(group, window, cx)
                    })),
            )
            .when(has, |d| {
                d.child(
                    Button::new("picture-remove")
                        .icon(I::Trash)
                        .quiet(Pal::of(cx))
                        .tooltip(t!("Remove the picture"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                            this.client.send(set_picture(group, None))
                        })),
                )
            })
    }
}

fn set_picture(group: Option<GroupId>, picture: Option<Vec<u8>>) -> Command {
    match group {
        Some(group) => Command::SetGroupPicture { group, picture },
        None => Command::SetPicture(picture),
    }
}
