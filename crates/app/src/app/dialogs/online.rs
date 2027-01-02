//! Backups kept online by the app itself, in a bucket of a storage service:
//! where it is and the keys that open it, to send the backup of each day
//! there, or to bring one back.

use super::*;
use crate::i18n::say;
use clos_client::Bucket;
use clos_client::bucket::Found;

pub(in crate::app) struct OnlineDialog {
    /// Bring a backup back; if not, send one there each day.
    restores: bool,
    /// The address of the service, its region, the bucket, and the two keys.
    fields: [Entity<InputState>; 5],
    error: Option<SharedString>,
    /// There are several backups there: which one?
    found: Vec<Found>,
}

impl OnlineDialog {
    pub(super) fn first_field(&self) -> &Entity<InputState> {
        &self.fields[0]
    }

    /// What is typed, if nothing is missing. The backup gets a name of its
    /// own.
    fn typed(&self, cx: &App) -> Option<Bucket> {
        let [endpoint, region, name, access_key, secret_key] =
            self.fields.each_ref().map(|f| typed(f, cx));
        if [&endpoint, &name, &access_key, &secret_key]
            .iter()
            .any(|t| t.is_empty())
        {
            return None;
        }
        Some(Bucket {
            endpoint: with_scheme(&endpoint),
            region,
            name,
            access_key,
            secret_key,
            object: Bucket::fresh_name(),
        })
    }
}

/// People copy the name of the service without what comes before.
fn with_scheme(endpoint: &str) -> String {
    match endpoint.contains("://") {
        true => endpoint.to_string(),
        false => format!("https://{endpoint}"),
    }
}

/// The day and hour that a service gives, as we write them.
fn changed(found: &Found) -> String {
    let at: Option<jiff::Timestamp> = found.changed.parse().ok();
    let ms = at.and_then(|t| u64::try_from(t.as_millisecond()).ok());
    ms.map_or_else(|| found.changed.clone(), fmt_time)
}

impl ClosApp {
    pub(in crate::app) fn open_online(
        &mut self,
        restores: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut field = |example: &str, masked| {
            let example = example.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(example)
                    .masked(masked)
            })
        };
        let fields = [
            field("s3.fr-par.scw.cloud", false),
            field("fr-par", false),
            field("", false),
            field("", false),
            field("", true),
        ];
        let dialog = OnlineDialog {
            restores,
            fields,
            error: None,
            found: Vec::new(),
        };
        self.open_modal(Modal::Online(dialog), window, cx);
    }

    /// A button that brings a backup back from a storage service.
    pub(in crate::app) fn restore_online(id: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .label(t!("Restore from online storage…"))
            .outline()
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.open_online(true, window, cx)),
            )
    }

    /// See what is in the bucket: it tells whether the keys open it. The
    /// dialog stays until the service answered.
    pub(super) fn apply_online(
        &mut self,
        d: &mut OnlineDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = d.typed(cx) else {
            d.error = Some(t!("Only the region can stay empty.").into());
            return;
        };
        d.error = None;
        d.found.clear();
        self.dialog_waits(cx);
        let proxy = self.proxy.clone();
        let asked = bucket.clone();
        let listed = cx.background_spawn(async move { asked.list(&proxy) });
        cx.spawn_in(window, async move |this, cx| {
            let listed = listed.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // it may have been closed since
                let Some(Modal::Online(d)) = &mut this.modal else {
                    return;
                };
                this.waits.dialog = None;
                cx.notify();
                let found = match listed {
                    Ok(found) => found,
                    Err(e) => return d.error = Some(say(&e)),
                };
                if !d.restores {
                    return this.open_passphrase(Sealed::Online(bucket), window, cx);
                }
                match &found[..] {
                    [] => d.error = Some(t!("There is no backup of Clos in this bucket.").into()),
                    [one] => this.fetch_online(bucket, one.object.clone(), window, cx),
                    _ => d.found = found,
                }
            });
        })
        .detach();
    }

    /// Bring this backup here, then ask for its passphrase.
    fn fetch_online(
        &mut self,
        mut bucket: Bucket,
        object: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        bucket.object = object;
        self.dialog_waits(cx);
        let proxy = self.proxy.clone();
        let fetched = cx.background_spawn(async move { bucket.get(&proxy) });
        cx.spawn_in(window, async move |this, cx| {
            let fetched = fetched.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(Modal::Online(d)) = &mut this.modal else {
                    return;
                };
                this.waits.dialog = None;
                cx.notify();
                match fetched {
                    Ok(backup) => this.ask_to_restore(backup, window, cx),
                    Err(e) => d.error = Some(say(&e)),
                }
            });
        })
        .detach();
    }

    pub(super) fn online_dialog(
        &self,
        dialog: Dialog,
        d: &OnlineDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let help = t!(
            "For any storage that speaks the S3 protocol: Amazon S3, Backblaze B2, Cloudflare R2, \
             Scaleway, OVH, a MinIO of your own… It only gets a sealed file, that nothing opens \
             without your passphrase."
        );
        let keys = t!(
            "Make keys that open this bucket only. They stay in your profile, on this computer."
        );
        let [endpoint, region, name, access, secret] = d.fields.each_ref();
        let waits = self.waits.dialog.is_some();
        let found = d.found.iter().enumerate().map(|(i, f)| {
            let label = format!("{} · {}", changed(f), fmt_size(f.bytes));
            let object = f.object.clone();
            Button::new(("online-found", i))
                .label(label)
                .outline()
                .disabled(waits)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let Some(Modal::Online(d)) = &this.modal else {
                        return;
                    };
                    if let Some(bucket) = d.typed(cx) {
                        this.fetch_online(bucket, object.clone(), window, cx);
                    }
                }))
        });
        let found: Vec<_> = found.collect();
        let which = (!found.is_empty()).then(|| {
            v_flex()
                .gap_2()
                .child(note(t!("Several backups are there. Which one?"), p))
                .children(found)
        });
        dialog
            .titled(match d.restores {
                true => t!("Restore from online storage"),
                false => t!("Back up to online storage"),
            })
            .body(
                v_flex()
                    .gap_4()
                    .child(note(help, p))
                    .child(entry(t!("Address of the service"), Input::new(endpoint), p))
                    .child(entry(t!("Region, if it has some"), Input::new(region), p))
                    .child(entry(t!("Bucket"), Input::new(name), p))
                    .child(entry(t!("Access key"), Input::new(access), p))
                    .child(
                        entry(t!("Secret key"), Input::new(secret).mask_toggle(), p)
                            .child(small(keys, p)),
                    )
                    .children(refusal(d.error.clone(), p))
                    .children(which),
            )
            .footer(self.footer(Some(t!("Continue")), cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_service_says_reads_as_we_write() {
        assert_eq!(with_scheme("s3.example.com"), "https://s3.example.com");
        assert_eq!(
            with_scheme("https://s3.example.com"),
            "https://s3.example.com"
        );
        assert_eq!(
            with_scheme("http://localhost:9000"),
            "http://localhost:9000"
        );
        let found = |changed: &str| Found {
            object: String::new(),
            changed: changed.into(),
            bytes: 0,
        };
        let day = changed(&found("2020-03-04T05:06:07.000Z"));
        assert!(day.contains("2020"), "{day}");
        assert_eq!(changed(&found("someday")), "someday");
        assert_eq!(
            changed(&found("1960-03-04T05:06:07Z")),
            "1960-03-04T05:06:07Z"
        );
    }
}
