//! What bots put around and under the text of their messages: a card, buttons
//! and menus; and what they answer to who uses them, seen by that person alone
//! until the app closes.

use super::dialogs::{FormDialog, color_of_role};
use super::*;
use clos_client::parts::{
    Act, ActOn, Answer, Button as Part, Card, Does, Field, Form, Look, Menu, Row,
};
use gpui::Anchor;
use gpui_component::popover::Popover;
use std::time::Duration;

/// A bot that is on says at once that it got what we did.
const ANSWERS_WITHIN: Duration = Duration::from_secs(10);
/// Answers kept under a message: the oldest goes.
const ASIDES: usize = 3;
/// Width of a menu, and of a field that fits beside others.
const MENU_W: f32 = 280.;
const SHORT_W: f32 = 180.;
/// Widest card and menu.
const CARD_W: f32 = 520.;
const ROW_W: f32 = 304.;

/// Under a message, for us alone.
#[derive(Clone)]
enum Aside {
    Said(String),
    Asks(ActOn, Form),
    /// The bot did not get it.
    Silent(ActOn),
}

/// What we do with the messages of bots.
#[derive(Default)]
pub(super) struct Acts {
    /// What their bot has yet to get, and the part it was done with.
    waiting: HashMap<ActOn, String>,
    asides: HashMap<MsgId, Vec<Aside>>,
    /// What is chosen in each menu.
    chosen: HashMap<(MsgId, String), BTreeSet<String>>,
    /// The open menu.
    menu: Option<(MsgId, String)>,
}

impl Acts {
    fn waits(&self, id: MsgId, key: &str) -> bool {
        let mut all = self.waiting.iter();
        all.any(|(on, k)| on.message == id && k == key)
    }

    fn put(&mut self, id: MsgId, aside: Aside) {
        let all = self.asides.entry(id).or_default();
        if all.len() == ASIDES {
            all.remove(0);
        }
        all.push(aside);
    }

    /// Forget what was said of this act, now that it is answered or done.
    fn settle(&mut self, on: &ActOn) {
        self.waiting.remove(on);
        if let Some(all) = self.asides.get_mut(&on.message) {
            all.retain(|a| !matches!(a, Aside::Asks(o, _) | Aside::Silent(o) if o == on));
        }
    }

    /// The parts of a message may be others now.
    pub(super) fn changed(&mut self, id: MsgId) {
        self.chosen.retain(|(m, _), _| *m != id);
    }
}

/// `chosen` once `value` was clicked in a menu that takes up to `most`.
fn turned(chosen: &BTreeSet<String>, value: &str, most: u8) -> BTreeSet<String> {
    let mut chosen = chosen.clone();
    if !chosen.remove(value) && chosen.len() < usize::from(most) {
        chosen.insert(value.into());
    }
    chosen
}

/// What a menu says while it is closed.
fn shown(menu: &Menu, chosen: &BTreeSet<String>) -> String {
    let options = menu.options.iter().filter(|o| chosen.contains(&o.value));
    let labels: Vec<_> = options.map(|o| o.label.as_str()).collect();
    match labels.is_empty() {
        false => labels.join(", "),
        true if menu.hint.is_empty() => t!("Choose…").into(),
        true => menu.hint.clone(),
    }
}

impl ClosApp {
    /// Do this with the parts of a message, or with a form that its bot asked
    /// for since.
    pub(super) fn act(
        &mut self,
        conv: ConvId,
        on: ActOn,
        key: String,
        act: Act,
        cx: &mut Context<Self>,
    ) {
        self.acts.settle(&on);
        self.acts.waiting.insert(on, key);
        self.client.send(Command::Act { conv, on, act });
        self.remeasure(on.message);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWERS_WITHIN).await;
            let _ = this.update(cx, |this, cx| {
                if this.acts.waiting.remove(&on).is_some() {
                    this.acts.put(on.message, Aside::Silent(on));
                    this.remeasure(on.message);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// A bot got what we did, or answers it.
    pub(super) fn on_answered(
        &mut self,
        (conv, bot): (ConvId, IdentityKey),
        on: ActOn,
        answer: Option<Answer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.acts.settle(&on);
        match answer {
            None => {}
            Some(Answer::Aside(text)) => self.acts.put(on.message, Aside::Said(text)),
            Some(Answer::Ask(form)) => {
                self.acts.put(on.message, Aside::Asks(on, form.clone()));
                // what we were doing comes first
                if self.modal.is_none() && self.current == Some(conv) {
                    self.open_form((conv, bot), on, form, window, cx);
                }
            }
        }
        self.remeasure(on.message);
    }

    fn open_form(
        &mut self,
        (conv, bot): (ConvId, IdentityKey),
        on: ActOn,
        form: Form,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = FormDialog::new(conv, on, bot, form, window, cx);
        self.open_modal(Modal::Form(dialog), window, cx);
    }

    /// The text of a message of a bot, in its card.
    pub(super) fn render_card(&self, card: &Card, text: Option<Div>, p: Pal) -> Div {
        let color = card.color.map_or(p.border, |c| color_of_role(c, p));
        let title = (!card.title.is_empty()).then(|| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(card.title.clone())
        });
        let field = |f: &Field| {
            let name = small(f.name.clone(), p).font_weight(FontWeight::MEDIUM);
            v_flex()
                .min_w_0()
                .map(|d| match f.short {
                    true => d.w(px(SHORT_W)),
                    false => d.w_full(),
                })
                .when(!f.name.is_empty(), |d| d.child(name))
                .when(!f.value.is_empty(), |d| {
                    d.child(div().text_sm().child(markup::plain(&f.value)))
                })
        };
        let fields = (!card.fields.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .items_start()
                .gap_x_4()
                .gap_y_2()
                .children(card.fields.iter().map(field))
        });
        // the color shows at the left of what covers the rest
        div()
            .max_w(px(CARD_W))
            .rounded(px(10.))
            .bg(color)
            .pl(px(4.))
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_r(px(10.))
                    .border_1()
                    .border_l_0()
                    .border_color(p.border)
                    .bg(p.popover)
                    .children(title)
                    .children(text)
                    .children(fields),
            )
    }

    /// The buttons and the menus of a message.
    pub(super) fn render_rows(
        &self,
        m: &MessageView,
        rows: &[Row],
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Div {
        // nothing goes to a stranger before we accept to talk, nor to oneself
        let dead = m.outgoing || self.is_request(m.conv);
        v_flex()
            .gap_1p5()
            .py_1()
            .children(rows.iter().enumerate().map(|(r, row)| {
                match row {
                    Row::Buttons(all) => {
                        h_flex()
                            .flex_wrap()
                            .gap_1p5()
                            .children(all.iter().enumerate().map(|(i, b)| {
                                let id = format!("part-{}-{r}-{i}", hex(&m.id));
                                self.render_button(id, m, b, dead, cx)
                            }))
                    }
                    Row::Menu(menu) => div()
                        .max_w(px(ROW_W))
                        .child(self.render_choices(m, menu, dead, p, cx)),
                }
            }))
    }

    fn render_button(
        &self,
        id: String,
        m: &MessageView,
        part: &Part,
        dead: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        let (conv, message) = (m.conv, m.id);
        let b = Button::new(id).small();
        let b = match part.look {
            Look::Plain => b.outline(),
            Look::Primary => b.primary(),
            Look::Danger => b.danger(),
        };
        match part.does.clone() {
            // where it leads shows before it is followed
            Does::Open(link) => b
                .label(part.label.clone())
                .icon(I::ExternalLink)
                .tooltip(link.clone())
                .disabled(part.off)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_link(&link, window, cx)
                })),
            Does::Tell(key) => {
                let waits = self.acts.waits(message, &key);
                b.waits(part.label.clone(), waits)
                    .disabled(part.off || dead)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let act = Act::Press(key.clone());
                        this.act(conv, ActOn::new(message), key.clone(), act, cx)
                    }))
            }
        }
    }

    fn render_choices(
        &self,
        m: &MessageView,
        menu: &Menu,
        dead: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (conv, id) = (m.conv, m.id);
        let place = (id, menu.key.clone());
        let chosen = self.acts.chosen.get(&place).cloned().unwrap_or_default();
        let open = self.acts.menu.as_ref() == Some(&place);
        let trigger = Button::new(format!("menu-{}-{}", hex(&id), menu.key))
            .waits(shown(menu, &chosen), self.acts.waits(id, &menu.key))
            .dropdown_caret(true)
            .outline()
            .small()
            .disabled(menu.off || dead);
        let (view, menu) = (cx.entity(), menu.clone());
        Popover::new(format!("choices-{}-{}", hex(&id), menu.key))
            .anchor(Anchor::TopLeft)
            .open(open)
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                this.acts.menu = open.then(|| place.clone());
                cx.notify();
            }))
            .trigger(trigger)
            .content(move |_, _, _| {
                let one = (menu.least, menu.most) == (1, 1);
                let key = menu.key.clone();
                let rows = menu.options.iter().enumerate().map(|(i, o)| {
                    let (view, key, value) = (view.clone(), key.clone(), o.value.clone());
                    let on = chosen.contains(&o.value);
                    let then = match one {
                        true => BTreeSet::from([value]),
                        false => turned(&chosen, &value, menu.most),
                    };
                    let told = format!("{}, {}", o.label, o.about);
                    nav_row(("choice", i), told, on, p)
                        .h_auto()
                        .py_1()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(o.label.clone()))
                                .when(!o.about.is_empty(), |d| {
                                    d.child(small(o.about.clone(), p).truncate())
                                }),
                        )
                        .when(on, |d| d.child(icon(I::Check, 16., p.fg)))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                let place = (id, key.clone());
                                this.acts.chosen.insert(place, then.clone());
                                match one {
                                    true => this.choose(conv, id, &key, cx),
                                    false => cx.notify(),
                                }
                            })
                        })
                });
                let enough = chosen.len() >= usize::from(menu.least);
                let (view, key) = (view.clone(), menu.key.clone());
                v_flex()
                    .w(px(MENU_W))
                    .gap_1()
                    .child(
                        v_flex()
                            .id("choices")
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .children(rows),
                    )
                    .when(!one, |d| {
                        d.child(
                            Button::new("chosen")
                                .label(t!("Send"))
                                .primary()
                                .small()
                                .disabled(!enough)
                                .on_click(move |_, _, cx| {
                                    view.update(cx, |this, cx| this.choose(conv, id, &key, cx))
                                }),
                        )
                    })
            })
    }

    /// Tell the bot what is chosen in its menu.
    fn choose(&mut self, conv: ConvId, id: MsgId, key: &str, cx: &mut Context<Self>) {
        let chosen = self.acts.chosen.get(&(id, key.to_string()));
        let act = Act::Choose {
            key: key.into(),
            values: chosen.into_iter().flatten().cloned().collect(),
        };
        self.acts.menu = None;
        self.act(conv, ActOn::new(id), key.into(), act, cx);
    }

    /// What its bot told us alone about a message.
    pub(super) fn render_asides(
        &self,
        ix: usize,
        m: &MessageView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let all = self.acts.asides.get(&m.id).filter(|all| !all.is_empty())?;
        let (of, id) = ((m.conv, m.from), m.id);
        let rows = all.iter().enumerate().map(|(i, aside)| {
            let said = match aside {
                Aside::Said(text) => {
                    let said = MessageView {
                        // its own, for what is unfolded or uncovered
                        id: std::array::from_fn(|n| id[n] ^ (i as u8 + 1)),
                        body: text.clone(),
                        ..m.clone()
                    };
                    let text = self.render_text(ix, &said, p, cx);
                    v_flex()
                        .child(small(t!("Only you see this"), p))
                        .child(text)
                }
                Aside::Silent(_) => div()
                    .text_sm()
                    .text_color(p.muted_fg)
                    .child(t!("The bot did not answer: it may be off.")),
                Aside::Asks(on, form) => {
                    let (on, asked) = (*on, form.clone());
                    let answer = Button::new(format!("answer-{}-{i}", hex(&id)))
                        .label(t!("Reply"))
                        .outline()
                        .small()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open_form(of, on, asked.clone(), window, cx)
                        }));
                    let title = match form.title.is_empty() {
                        true => t!("The bot asks you something.").into(),
                        false => form.title.clone(),
                    };
                    h_flex()
                        .gap_3()
                        .child(div().min_w_0().truncate().text_sm().child(title))
                        .child(answer)
                }
            };
            h_flex()
                .items_start()
                .gap_2()
                .pl_3()
                .border_l_2()
                .border_color(p.primary.opacity(0.6))
                .child(said.flex_1().min_w_0())
                .child(
                    Button::new(format!("dismiss-{}-{i}", hex(&id)))
                        .icon(I::X)
                        .quiet(p)
                        .xsmall()
                        .tooltip(t!("Dismiss"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Some(all) = this.acts.asides.get_mut(&id)
                                && i < all.len()
                            {
                                all.remove(i);
                            }
                            this.remeasure(id);
                            cx.notify();
                        })),
                )
        });
        Some(v_flex().gap_1p5().py_1().children(rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_client::parts::Choice;

    #[test]
    fn a_menu_takes_no_more_than_it_may() {
        let set = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(turned(&set(&[]), "a", 2), set(&["a"]));
        assert_eq!(turned(&set(&["a", "b"]), "c", 2), set(&["a", "b"]));
        assert_eq!(turned(&set(&["a", "b"]), "a", 2), set(&["b"]));
        let option = |v: &str| Choice {
            value: v.into(),
            label: v.to_uppercase(),
            about: String::new(),
        };
        let menu = Menu {
            key: "k".into(),
            hint: "Which?".into(),
            options: vec![option("b"), option("a")],
            least: 0,
            most: 2,
            off: false,
        };
        assert_eq!(shown(&menu, &set(&[])), "Which?");
        assert_eq!(shown(&menu, &set(&["a", "b", "gone"])), "B, A");
    }

    #[test]
    fn answers_go_under_their_message() {
        let mut acts = Acts::default();
        let on = |n| ActOn {
            message: [1; 16],
            act: [n; 16],
        };
        acts.waiting.insert(on(1), "go".into());
        assert!(acts.waits([1; 16], "go") && !acts.waits([1; 16], "no"));
        assert!(!acts.waits([2; 16], "go"));
        acts.put([1; 16], Aside::Silent(on(1)));
        acts.put([1; 16], Aside::Silent(on(2)));
        acts.settle(&on(1));
        assert!(acts.waiting.is_empty() && acts.asides[&[1; 16]].len() == 1);
        for n in 0..5 {
            acts.put([1; 16], Aside::Said(n.to_string()));
        }
        assert_eq!(acts.asides[&[1; 16]].len(), ASIDES);
    }
}
