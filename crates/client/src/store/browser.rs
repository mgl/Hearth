//! Profiles in IndexedDB, for the browser.

use super::history::{Changes, PageId, Pages};
use super::*;
use crate::engine::Internal;
use crate::profiles;
use anyhow::bail;
use js_sys::{Promise, Uint8Array};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbOpenDbRequest, IdbRequest, IdbTransaction, IdbTransactionMode};
use zeroize::Zeroizing;

type Database = IdbDatabase;

const DB: &str = "hearth";
const STORE: &str = "profiles";

pub struct Storage {
    db: Rc<Database>,
    profile: String,
    pub sealer: Sealer,
    /// The pages that go with the state last saved.
    pages: Pages,
    /// Those that go with the state being saved.
    saving: Pages,
}

fn js_err(e: impl std::fmt::Debug) -> anyhow::Error {
    anyhow::anyhow!("IndexedDB: {e:?}")
}

/// Resolve when `target` fires `ok`, reject on `error`/`abort`.
async fn event(target: &web_sys::EventTarget, ok: &str) -> Result<()> {
    let target = target.clone();
    let ok = ok.to_string();
    let p = Promise::new(&mut |resolve, reject| {
        let on_ok = Closure::once_into_js(move |_: JsValue| {
            let _ = resolve.call0(&JsValue::NULL);
        });
        let r2 = reject.clone();
        let on_err = Closure::once_into_js(move |e: JsValue| {
            let _ = reject.call1(&JsValue::NULL, &e);
        });
        let on_abort = Closure::once_into_js(move |e: JsValue| {
            let _ = r2.call1(&JsValue::NULL, &e);
        });
        let _ = target.add_event_listener_with_callback(&ok, on_ok.unchecked_ref());
        let _ = target.add_event_listener_with_callback("error", on_err.unchecked_ref());
        let _ = target.add_event_listener_with_callback("abort", on_abort.unchecked_ref());
    });
    JsFuture::from(p).await.map_err(js_err)?;
    Ok(())
}

/// A property of the global scope: the page's `window` or, for the
/// client worker, its `self`.
fn global(name: &str) -> Result<JsValue> {
    let v = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str(name)).map_err(js_err)?;
    if v.is_undefined() {
        bail!("{name} unavailable");
    }
    Ok(v)
}

async fn open_db() -> Result<Database> {
    let factory: web_sys::IdbFactory = global("indexedDB")?.dyn_into().map_err(js_err)?;
    let req: IdbOpenDbRequest = factory.open_with_u32(DB, 1).map_err(js_err)?;
    let upgrade = Closure::<dyn FnMut(JsValue)>::new({
        let req = req.clone();
        move |_| {
            if let Ok(db) = req.result().and_then(|r| r.dyn_into::<IdbDatabase>())
                && !db.object_store_names().contains(STORE)
            {
                let _ = db.create_object_store(STORE);
            }
        }
    });
    req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    event(&req, "success").await?;
    drop(upgrade);
    req.result().map_err(js_err)?.dyn_into().map_err(js_err)
}

async fn get(db: &Database, key: &str) -> Result<Option<Vec<u8>>> {
    let tx = db.transaction_with_str(STORE).map_err(js_err)?;
    let req: IdbRequest = tx
        .object_store(STORE)
        .map_err(js_err)?
        .get(&JsValue::from_str(key))
        .map_err(js_err)?;
    event(&req, "success").await?;
    let v = req.result().map_err(js_err)?;
    Ok(v.dyn_into::<Uint8Array>().ok().map(|a| a.to_vec()))
}

/// Everything of a profile has a key that starts with one of these.
fn keys_of(profile: &str) -> Result<[web_sys::IdbKeyRange; 3]> {
    let range = |from: String, to: String| {
        web_sys::IdbKeyRange::bound(&JsValue::from_str(&from), &JsValue::from_str(&to))
            .map_err(js_err)
    };
    let one = |what| range(format!("{profile}/{what}"), format!("{profile}/{what}"));
    // `0` follows `/`
    let pages = range(format!("{profile}/history/"), format!("{profile}/history0"));
    Ok([one("state")?, one("key")?, pages?])
}

fn order_key(root: &Path) -> JsValue {
    JsValue::from_str(&format!("{}/relays.list", root.display()))
}

fn profile_name(root: &Path, name: &str) -> String {
    let path = profiles::path(root, name);
    path.to_string_lossy().into_owned()
}

/// The profiles of [`crate::profiles`] that exist.
pub(crate) async fn profiles(root: &Path) -> Result<Vec<String>> {
    let db = open_db().await?;
    let tx = db.transaction_with_str(STORE).map_err(js_err)?;
    let store = tx.object_store(STORE).map_err(js_err)?;
    let req = store.get_all_keys().map_err(js_err)?;
    event(&req, "success").await?;
    let keys: js_sys::Array = req.result().map_err(js_err)?.dyn_into().map_err(js_err)?;
    let states: Vec<String> = keys.iter().filter_map(|k| k.as_string()).collect();
    let mut there = Vec::new();
    let inside = format!("{}/{}/", root.display(), profiles::RELAYS);
    for key in states {
        let Some(profile) = key.strip_suffix("/state") else {
            continue;
        };
        if profile == root.to_string_lossy() {
            there.push(String::new());
        } else if let Some(name) = profile.strip_prefix(&inside)
            && profiles::is_name(name)
        {
            there.push(name.into());
        }
    }
    Ok(there)
}

pub(crate) async fn order(root: &Path) -> String {
    let read = async {
        let db = open_db().await?;
        let tx = db.transaction_with_str(STORE).map_err(js_err)?;
        let store = tx.object_store(STORE).map_err(js_err)?;
        let req = store.get(&order_key(root)).map_err(js_err)?;
        event(&req, "success").await?;
        Ok(req.result().map_err(js_err)?.as_string())
    };
    let read: Result<Option<String>> = read.await;
    read.ok().flatten().unwrap_or_default()
}

pub(crate) async fn set_order(root: &Path, order: &str) -> Result<()> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
        .map_err(js_err)?;
    let store = tx.object_store(STORE).map_err(js_err)?;
    store
        .put_with_key(&JsValue::from_str(order), &order_key(root))
        .map_err(js_err)?;
    event(&tx, "complete").await
}

/// All of it, or nothing.
pub(crate) async fn erase(root: &Path, name: &str) -> Result<()> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
        .map_err(js_err)?;
    let store = tx.object_store(STORE).map_err(js_err)?;
    for range in keys_of(&profile_name(root, name))? {
        store.delete(&range).map_err(js_err)?;
    }
    event(&tx, "complete").await
}

fn page_key(profile: &str, id: &PageId) -> String {
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    format!("{profile}/history/{id}")
}

/// Write the sealed state and, in the same transaction, the pages of
/// messages that changed, and its key, or delete the key when a
/// passphrase gives it; resolves once durable.
async fn put(
    db: &Database,
    profile: &str,
    state: &[u8],
    changes: &Changes,
    key: Option<&[u8; 32]>,
) -> Result<()> {
    let tx: IdbTransaction = db
        .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
        .map_err(js_err)?;
    let store = tx.object_store(STORE).map_err(js_err)?;
    let k_key = JsValue::from_str(&format!("{profile}/key"));
    match key {
        Some(k) => store.put_with_key(&Uint8Array::from(&k[..]), &k_key),
        None => store.delete(&k_key),
    }
    .map_err(js_err)?;
    for (id, sealed) in &changes.new {
        let page = JsValue::from_str(&page_key(profile, id));
        store
            .put_with_key(&Uint8Array::from(&sealed[..]), &page)
            .map_err(js_err)?;
    }
    for id in &changes.old {
        store
            .delete(&JsValue::from_str(&page_key(profile, id)))
            .map_err(js_err)?;
    }
    store
        .put_with_key(
            &Uint8Array::from(state),
            &JsValue::from_str(&format!("{profile}/state")),
        )
        .map_err(js_err)?;
    event(&tx, "complete").await
}

/// Hold an exclusive Web Lock for the profile for the lifetime of the
/// page (or of the worker that runs the client).
async fn lock(profile: &str) -> Result<()> {
    let locks =
        js_sys::Reflect::get(&global("navigator")?, &JsValue::from_str("locks")).map_err(js_err)?;
    let opts = js_sys::Object::new();
    js_sys::Reflect::set(&opts, &JsValue::from_str("ifAvailable"), &JsValue::TRUE)
        .map_err(js_err)?;
    let (tx, rx) = futures_channel::oneshot::channel::<bool>();
    let tx = std::cell::RefCell::new(Some(tx));
    let cb =
        wasm_bindgen::closure::Closure::once_into_js(move |lock: JsValue| -> js_sys::Promise {
            let got = !lock.is_null();
            if let Some(tx) = tx.borrow_mut().take() {
                let _ = tx.send(got);
            }
            // never resolves: the lock is held until the page goes away
            js_sys::Promise::new(&mut |_, _| {})
        });
    // called untyped: the typed binding of this unstable API keeps changing
    let request: js_sys::Function = js_sys::Reflect::get(&locks, &JsValue::from_str("request"))
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    request
        .call3(
            &locks,
            &JsValue::from_str(&format!("hearth:{profile}")),
            &opts,
            &cb,
        )
        .map_err(js_err)?;
    if !rx.await.unwrap_or(false) {
        bail!("this profile is already open in another tab");
    }
    Ok(())
}

impl Storage {
    pub async fn open(
        profile: &str,
        passphrase: Option<&str>,
        now: u64,
    ) -> Result<(Storage, State)> {
        lock(profile).await?;
        tracing::debug!("storage: profile lock acquired");
        let db = open_db().await?;
        tracing::debug!("storage: database open");
        let (k_state, k_key) = (format!("{profile}/state"), format!("{profile}/key"));
        if let Some(bytes) = get(&db, &k_state).await? {
            let key_file = get(&db, &k_key).await?;
            let (sealer, saved) = Sealer::open(&bytes, passphrase, |_| key_file)?;
            let mut sealed = HashMap::new();
            for id in saved.pages.ids() {
                let page = get(&db, &page_key(profile, id)).await?;
                sealed.insert(*id, page.unwrap_or_default());
            }
            let (pages, st) = saved.read(|id| Ok(sealed.remove(id).unwrap_or_default()))?;
            Ok((
                Storage {
                    db: Rc::new(db),
                    profile: profile.to_string(),
                    sealer,
                    pages,
                    saving: Pages::default(),
                },
                st,
            ))
        } else {
            let sealer = Sealer::create(passphrase)?;
            let mut st = State::new(now);
            let (bytes, changes) = sealer.save(&Pages::default(), &mut st)?;
            tracing::debug!("storage: new profile created, saving");
            put(&db, profile, &bytes, &changes, sealer.stored_key()).await?;
            Ok((
                Storage {
                    db: Rc::new(db),
                    profile: profile.to_string(),
                    sealer,
                    pages: changes.pages,
                    saving: Pages::default(),
                },
                st,
            ))
        }
    }

    /// The profile of a backup, which replaces this one at the next save. Not
    /// if its identity is one of those that are `here`.
    pub fn restore(
        &mut self,
        backup: &[u8],
        passphrase: &str,
        here: &[IdentityKey],
    ) -> Result<State> {
        let (sealer, st) = Sealer::open_backup(backup, passphrase, here)?;
        self.sealer = sealer;
        Ok(st)
    }

    /// No file cache in the browser.
    pub fn files_dir(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// Seal the profile with `passphrase` from the next save on, or
    /// without one with a random key kept beside it.
    pub fn set_passphrase(&mut self, passphrase: Option<&str>) -> Result<()> {
        self.sealer = Sealer::create(passphrase)?;
        Ok(())
    }

    /// Start an asynchronous write of what changed; completion is reported
    /// as `Internal::Saved`, to pass on to [`Storage::save_ended`]. The key goes with every state (32 bytes), so
    /// a state never lands without the key that opens it.
    pub fn persist(
        &mut self,
        st: &mut State,
        notify: &tokio::sync::mpsc::UnboundedSender<Internal>,
    ) -> Persist {
        let (data, changes) = match self.sealer.save(&self.pages, st) {
            Ok(s) => s,
            Err(e) => return Persist::Failed(e),
        };
        self.saving = changes.pages.clone();
        let (db, profile, notify) = (self.db.clone(), self.profile.clone(), notify.clone());
        let key = self.sealer.stored_key().copied().map(Zeroizing::new);
        crate::rt::spawn(async move {
            let r = put(&db, &profile, &data, &changes, key.as_deref())
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = notify.send(Internal::Saved(r));
        });
        Persist::Pending
    }

    /// The write ended. One that failed changed nothing.
    pub fn save_ended(&mut self, ok: bool) {
        let saved = std::mem::take(&mut self.saving);
        if ok {
            self.pages = saved;
        }
    }
}
