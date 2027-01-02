//! Linux desktops all run PipeWire: it has the cameras, and the desktop
//! portal hands a screen over through it once the user chose one.

mod programs;
mod sound;

pub use sound::{Sound, sound};

use super::{Device, Format, Layout, Raw, Screen, Slot};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{ResponseError, Session};
use futures_lite::future::block_on;
use pipewire as pw;
use pw::context::ContextRc;
use pw::main_loop::MainLoopRc;
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils::parse_format;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use pw::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes,
};
use pw::stream::{StreamFlags, StreamRc, StreamState};
use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Ends the thread of the stream.
struct Quit;

pub struct Capture {
    quit: pw::channel::Sender<Quit>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.quit.send(Quit);
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn screens() -> Result<Vec<Screen>, String> {
    Ok(Vec::new())
}

pub fn preview(_: &str, _: (u32, u32)) -> Option<super::Small> {
    None
}

pub fn cameras() -> Result<Vec<Device>, String> {
    // PipeWire's objects stay on one thread
    thread::spawn(list_cameras)
        .join()
        .unwrap_or_else(|_| Err("PipeWire failed".into()))
}

fn list_cameras() -> Result<Vec<Device>, String> {
    pw::init();
    let main = MainLoopRc::new(None).map_err(text)?;
    let context = ContextRc::new(&main, None);
    let Ok(core) = context.and_then(|c| c.connect_rc(None)) else {
        // opening one says it: the list alone is no reason to complain
        tracing::warn!("PipeWire is not running, and cameras need it");
        return Ok(Vec::new());
    };
    let registry = core.get_registry().map_err(text)?;
    let found = Rc::new(RefCell::new(Vec::new()));
    let _objects = {
        let found = found.clone();
        registry
            .add_listener_local()
            .global(move |g| {
                let Some(p) = g.props else { return };
                if p.get("media.class") != Some("Video/Source") {
                    return;
                }
                // a screen being shared is one too
                if p.get("media.role").is_some_and(|r| r != "Camera") {
                    return;
                }
                let Some(id) = p.get("node.name") else { return };
                let name = p.get("node.description").or(p.get("node.nick"));
                found.borrow_mut().push(Device {
                    id: id.into(),
                    name: name.unwrap_or(id).into(),
                });
            })
            .register()
    };
    // everything there is was announced once this is answered
    let pending = core.sync(0).map_err(text)?;
    let _done = {
        let main = main.clone();
        core.add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    main.quit();
                }
            })
            .register()
    };
    let quit = main.clone();
    let timeout = main.loop_().add_timer(move |_| quit.quit());
    let _ = timeout.update_timer(Some(Duration::from_secs(3)), None);
    main.run();
    let mut list = found.take();
    // the same camera, through two of PipeWire's plugins
    list.dedup_by(|a, b| a.id == b.id);
    Ok(list)
}

pub fn camera(id: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Capture, String> {
    let list = cameras()?;
    let chosen = list.iter().find(|d| Some(d.id.as_str()) == id);
    let camera = chosen.or(list.first()).ok_or("No camera was found.")?;
    start(Target::Camera(camera.id.clone()), format, to, None)
}

pub fn screen(_: Option<&str>, format: Format, to: Arc<Slot>) -> Result<Option<Capture>, String> {
    let Some((session, node, remote)) = block_on(ask())? else {
        return Ok(None);
    };
    let end = move || {
        let _ = block_on(session.close());
    };
    start(
        Target::Screen(node, remote),
        format,
        to,
        Some(Box::new(end)),
    )
    .map(Some)
}

type Granted = (Session<Screencast>, u32, OwnedFd);

/// The portal's dialog.
async fn ask() -> Result<Option<Granted>, String> {
    let no_portal = |e: ashpd::Error| {
        format!("This desktop cannot share the screen: its portal does not answer ({e}).")
    };
    let proxy = Screencast::new().await.map_err(no_portal)?;
    let session = proxy
        .create_session(Default::default())
        .await
        .map_err(no_portal)?;
    let cursor = proxy.available_cursor_modes().await;
    let mut options =
        SelectSourcesOptions::default().set_sources(SourceType::MONITOR | SourceType::WINDOW);
    if cursor.is_ok_and(|c| c.contains(CursorMode::EMBEDDED)) {
        options = options.set_cursor_mode(CursorMode::EMBEDDED);
    }
    proxy
        .select_sources(&session, options)
        .await
        .and_then(|r| r.response())
        .map_err(text)?;
    let answer = proxy
        .start(&session, None, Default::default())
        .await
        .and_then(|r| r.response());
    let streams = match answer {
        Ok(s) => s,
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(None),
        Err(e) => return Err(text(e)),
    };
    let Some(stream) = streams.streams().first() else {
        return Ok(None);
    };
    let node = stream.pipe_wire_node_id();
    let remote = proxy
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(text)?;
    Ok(Some((session, node, remote)))
}

enum Target {
    /// By name.
    Camera(String),
    /// A node of the portal's own connection.
    Screen(u32, OwnedFd),
}

type Ready = mpsc::Sender<Result<(), String>>;

fn start(
    target: Target,
    format: Format,
    to: Arc<Slot>,
    end: Option<Box<dyn FnOnce() + Send>>,
) -> Result<Capture, String> {
    let (quit, quit_rx) = pw::channel::channel();
    let (ready, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("clos-capture".into())
        .spawn(move || {
            if let Err(e) = stream(target, format, &to, quit_rx, &ready) {
                let _ = ready.send(Err(e));
            }
            to.end("The capture was stopped.");
            if let Some(end) = end {
                end();
            }
        })
        .map_err(text)?;
    let capture = Capture { quit };
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r.map(|()| capture),
        Err(_) => Err("PipeWire does not send any picture.".into()),
    }
}

/// What the stream delivers.
#[derive(Clone, Copy)]
struct Negotiated {
    layout: Layout,
    width: u32,
    height: u32,
}

struct Data {
    format: Option<Negotiated>,
    to: Arc<Slot>,
    ready: Ready,
    main: MainLoopRc,
}

fn stream(
    target: Target,
    format: Format,
    to: &Arc<Slot>,
    quit: pw::channel::Receiver<Quit>,
    ready: &Ready,
) -> Result<(), String> {
    pw::init();
    let main = MainLoopRc::new(None).map_err(text)?;
    let context = ContextRc::new(&main, None).map_err(text)?;
    let mut properties = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
    };
    let is_camera = matches!(target, Target::Camera(_));
    properties.insert("media.role", if is_camera { "Camera" } else { "Screen" });
    // another picture than the one chosen must never be sent
    properties.insert("node.dont-reconnect", "true");
    properties.insert("node.dont-fallback", "true");
    properties.insert("node.dont-move", "true");
    let (core, node) = match target {
        Target::Camera(name) => {
            properties.insert("target.object", name);
            (context.connect_rc(None).map_err(text)?, None)
        }
        Target::Screen(node, fd) => (context.connect_fd_rc(fd, None).map_err(text)?, Some(node)),
    };
    let stream = StreamRc::new(core, "Clos", properties).map_err(text)?;
    let _listener = stream
        .add_local_listener_with_user_data(Data {
            format: None,
            to: to.clone(),
            ready: ready.clone(),
            main: main.clone(),
        })
        .state_changed(|_, d, old, new| match new {
            StreamState::Error(e) => {
                let _ = d.ready.send(Err(e));
                d.main.quit();
            }
            StreamState::Unconnected if old != StreamState::Unconnected => d.main.quit(),
            _ => {}
        })
        .param_changed(|_, d, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            d.format = param.and_then(negotiated);
            if let Some(f) = d.format {
                tracing::info!("capture: {}x{} {:?}", f.width, f.height, f.layout);
            }
        })
        .process(|stream, d| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            if d.format.is_some_and(|f| put(&d.to, f, buffer.datas_mut())) {
                let _ = d.ready.send(Ok(()));
            }
        })
        .register()
        .map_err(text)?;
    let formats = [
        offer(format, is_camera, false),
        offer(format, is_camera, true),
    ];
    let mut params: Vec<&Pod> = formats[..if is_camera { 2 } else { 1 }]
        .iter()
        .filter_map(|b| Pod::from_bytes(b))
        .collect();
    let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS;
    stream
        .connect(Direction::Input, node, flags, &mut params)
        .map_err(text)?;
    let ended = main.clone();
    let _quit = quit.attach(main.loop_(), move |Quit| ended.quit());
    main.run();
    let _ = stream.disconnect();
    Ok(())
}

fn negotiated(param: &Pod) -> Option<Negotiated> {
    let (media, subtype) = parse_format(param).ok()?;
    if media != MediaType::Video {
        return None;
    }
    let mut info = VideoInfoRaw::default();
    if subtype == MediaSubtype::Mjpg {
        // the size is in each picture
        return Some(Negotiated {
            layout: Layout::Jpeg,
            width: 0,
            height: 0,
        });
    }
    info.parse(param).ok()?;
    let layout = LAYOUTS.iter().find(|(f, _)| *f == info.format())?.1;
    Some(Negotiated {
        layout,
        width: info.size().width,
        height: info.size().height,
    })
}

const LAYOUTS: [(VideoFormat, Layout); 9] = [
    (VideoFormat::BGRx, Layout::Bgrx),
    (VideoFormat::BGRA, Layout::Bgrx),
    (VideoFormat::RGBx, Layout::Rgbx),
    (VideoFormat::RGBA, Layout::Rgbx),
    (VideoFormat::NV12, Layout::Nv12),
    (VideoFormat::YUY2, Layout::Yuyv),
    (VideoFormat::I420, Layout::I420),
    (VideoFormat::RGB, Layout::Rgb),
    (VideoFormat::BGR, Layout::Bgr),
];

/// What we take, best first.
fn offer(f: Format, camera: bool, jpeg: bool) -> Vec<u8> {
    let property = |key: FormatProperties, value: Value| Property {
        key: key.as_raw(),
        flags: PropertyFlags::empty(),
        value,
    };
    let subtype = if jpeg {
        MediaSubtype::Mjpg
    } else {
        MediaSubtype::Raw
    };
    let mut properties = vec![
        property(
            FormatProperties::MediaType,
            Value::Id(Id(MediaType::Video.as_raw())),
        ),
        property(
            FormatProperties::MediaSubtype,
            Value::Id(Id(subtype.as_raw())),
        ),
    ];
    if !jpeg {
        let ids: Vec<Id> = LAYOUTS.iter().map(|(f, _)| Id(f.as_raw())).collect();
        let choice = ChoiceEnum::Enum {
            default: ids[0],
            alternatives: ids,
        };
        properties.push(property(
            FormatProperties::VideoFormat,
            Value::Choice(ChoiceValue::Id(Choice(ChoiceFlags::empty(), choice))),
        ));
    }
    let size = |width, height| Rectangle { width, height };
    let sizes = ChoiceEnum::Range {
        // a camera gives the closest it has; a screen its own size
        default: size(f.width, f.height),
        min: size(16, 16),
        max: if camera {
            size(1920, 1080)
        } else {
            size(16384, 16384)
        },
    };
    let rate = |num| Fraction { num, denom: 1 };
    let rates = ChoiceEnum::Range {
        default: rate(f.fps),
        // 0: when something changes
        min: rate(0),
        max: rate(if camera { 60 } else { f.fps }),
    };
    properties.extend([
        property(
            FormatProperties::VideoSize,
            Value::Choice(ChoiceValue::Rectangle(Choice(ChoiceFlags::empty(), sizes))),
        ),
        property(
            FormatProperties::VideoFramerate,
            Value::Choice(ChoiceValue::Fraction(Choice(ChoiceFlags::empty(), rates))),
        ),
    ]);
    let object = Value::Object(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties,
    });
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object)
        .map_or_default(|(c, _)| c.into_inner())
}

/// False if there was no picture in the buffer.
fn put(to: &Slot, f: Negotiated, datas: &mut [pw::spa::buffer::Data]) -> bool {
    let Some((first, others)) = datas.split_first_mut() else {
        return false;
    };
    let chunk = first.chunk();
    let (offset, size) = (chunk.offset() as usize, chunk.size() as usize);
    let stride = usize::try_from(chunk.stride()).unwrap_or(0);
    let Some(data) = first.data().and_then(|d| d.get(offset..)) else {
        return false;
    };
    if size == 0 {
        return false; // only the cursor moved, or nothing was drawn
    }
    let raw = Raw {
        layout: f.layout,
        data: &data[..size.min(data.len())],
        width: f.width,
        height: f.height,
        stride: match (stride, f.layout) {
            (0, Layout::Bgrx | Layout::Rgbx) => f.width as usize * 4,
            (0, Layout::Rgb | Layout::Bgr) => (f.width as usize * 3).next_multiple_of(4),
            (0, Layout::Yuyv) => f.width as usize * 2,
            (0, _) => f.width as usize,
            (s, _) => s,
        },
    };
    if !matches!(f.layout, Layout::Nv12 | Layout::I420) || others.is_empty() {
        return to.put_raw(raw);
    }
    // planes in buffers of their own: one after the other
    let mut whole = raw.data.to_vec();
    whole.resize(raw.stride * f.height as usize, 0);
    for d in others {
        let (offset, size) = (d.chunk().offset() as usize, d.chunk().size() as usize);
        if let Some(plane) = d.data().and_then(|b| b.get(offset..)) {
            whole.extend_from_slice(&plane[..size.min(plane.len())]);
        }
    }
    to.put_raw(Raw {
        data: &whole,
        ..raw
    })
}
