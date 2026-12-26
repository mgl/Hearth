//! What the other programs play. PipeWire can record all that goes to the
//! speakers, but the voices of the call are in it: here, the output of each
//! other program is linked to a stream of ours, which hears their sum.

use super::programs::{Programs, Wanted};
use super::{Quit, text};
use crate::capture::Listener;
use pipewire as pw;
use pw::context::ContextRc;
use pw::core::CoreRc;
use pw::link::Link;
use pw::main_loop::MainLoopRc;
use pw::node::{Node, NodeListener};
use pw::spa::param::ParamType;
use pw::spa::param::audio::{AudioFormat, AudioInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{Object, Pod, Value};
use pw::spa::sys::{SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR};
use pw::spa::utils::{Direction, SpaTypes};
use pw::stream::{StreamFlags, StreamRc, StreamState};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const RATE: u32 = 48_000;

pub struct Sound {
    quit: pw::channel::Sender<Quit>,
}

impl Drop for Sound {
    fn drop(&mut self) {
        let _ = self.quit.send(Quit);
    }
}

/// The portal does not tell which program a shared window belongs to.
pub fn sound(_: Option<&str>, to: Listener) -> Result<Sound, String> {
    let (quit, quit_rx) = pw::channel::channel();
    let (ready, ready_rx) = mpsc::channel();
    thread::Builder::new()
        .name("hearth-sound".into())
        .spawn(move || {
            if let Err(e) = stream(to, quit_rx, &ready) {
                let _ = ready.send(Err(e));
            }
        })
        .map_err(text)?;
    let sound = Sound { quit };
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r.map(|()| sound),
        Err(_) => Err("PipeWire does not answer.".into()),
    }
}

fn stream(
    to: Listener,
    quit: pw::channel::Receiver<Quit>,
    ready: &mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    pw::init();
    let main = MainLoopRc::new(None).map_err(text)?;
    let context = ContextRc::new(&main, None).map_err(text)?;
    let core = context.connect_rc(None).map_err(text)?;
    let properties = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        // else it would hear the microphone
        "node.autoconnect" => "false",
        "node.dont-reconnect" => "true",
    };
    let stream = StreamRc::new(core.clone(), "Hearth screen sound", properties).map_err(text)?;
    let ended = main.clone();
    let _listener = stream
        .add_local_listener_with_user_data((to, Vec::new()))
        .state_changed(move |_, _, old, new| {
            let lost = new == StreamState::Unconnected && old != StreamState::Unconnected;
            if lost || matches!(new, StreamState::Error(_)) {
                ended.quit();
            }
        })
        .process(|stream, (to, mono)| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let start = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data().and_then(|d| d.get(start..)) else {
                return;
            };
            mono.clear();
            mono.extend(to_mono(&bytes[..size.min(bytes.len())]));
            if !mono.is_empty() {
                to(mono);
            }
        })
        .register()
        .map_err(text)?;
    let format = stereo();
    let mut params: Vec<&Pod> = Pod::from_bytes(&format).into_iter().collect();
    stream
        .connect(
            Direction::Input,
            None,
            StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(text)?;

    let registry = core.get_registry_rc().map_err(text)?;
    let programs = Rc::new(RefCell::new(Programs::default()));
    let links = Rc::new(RefCell::new(HashMap::new()));
    let link = {
        let (core, stream, programs) = (core.clone(), stream.clone(), programs.clone());
        let links = links.clone();
        Rc::new(move || {
            let mut links = links.borrow_mut();
            let wanted = programs.borrow().links(stream.node_id());
            links.retain(|w, _| wanted.contains(w));
            for w in wanted {
                (links.entry(w)).or_insert_with(|| connect(&core, w));
            }
        })
    };
    let nodes = RefCell::new(HashMap::new());
    let _objects = {
        let (programs, gone) = (programs.clone(), programs.clone());
        let (relink, weak) = (link.clone(), registry.downgrade());
        let nodes = Rc::new(nodes);
        let gone_nodes = nodes.clone();
        registry
            .add_listener_local()
            .global(move |g| {
                if let Some(p) = g.props {
                    programs.borrow_mut().add(g.id, &g.type_, |key| p.get(key));
                }
                if programs.borrow().nodes.contains_key(&g.id)
                    && let Some(registry) = weak.upgrade()
                    && let Ok(node) = registry.bind::<Node, _>(g)
                {
                    let listener = look(&node, g.id, programs.clone(), link.clone());
                    nodes.borrow_mut().insert(g.id, (listener, node));
                }
                link();
            })
            .global_remove(move |id| {
                gone.borrow_mut().remove(id);
                gone_nodes.borrow_mut().remove(&id);
                relink();
            })
            .register()
    };
    let ended = main.clone();
    let _quit = quit.attach(main.loop_(), move |Quit| ended.quit());
    let _ = ready.send(Ok(()));
    main.run();
    let _ = stream.disconnect();
    Ok(())
}

/// Learns what only the node itself tells.
fn look(
    node: &Node,
    id: u32,
    programs: Rc<RefCell<Programs>>,
    link: Rc<impl Fn() + 'static>,
) -> NodeListener {
    node.add_listener_local()
        .info(move |info| {
            let Some(p) = info.props() else { return };
            if let Some(n) = programs.borrow_mut().nodes.get_mut(&id) {
                n.look(|key| p.get(key));
            }
            link();
        })
        .register()
}

/// `None` if it could not be: tried again only once the ports changed.
fn connect(core: &CoreRc, w: Wanted) -> Option<Link> {
    let properties = pw::properties::properties! {
        "link.output.node" => w.from.0.to_string(),
        "link.output.port" => w.from.1.to_string(),
        "link.input.node" => w.to.0.to_string(),
        "link.input.port" => w.to.1.to_string(),
        // does not keep a silent program, or the speakers, awake
        "link.passive" => "true",
        "object.linger" => "false",
    };
    core.create_object("link-factory", &properties)
        .inspect_err(|e| tracing::warn!("no link to the sound of a program: {e}"))
        .ok()
}

/// Both channels one after the other, 32-bit floats.
fn to_mono(bytes: &[u8]) -> impl Iterator<Item = f32> {
    let sample = |b: &[u8; 4]| f32::from_ne_bytes(*b);
    let (frames, _) = bytes.as_chunks::<8>();
    frames.iter().map(move |f| {
        let (channels, _) = f.as_chunks::<4>();
        channels.iter().map(sample).sum::<f32>() / 2.0
    })
}

fn stereo() -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(2);
    let mut position = [0; _];
    position[0] = SPA_AUDIO_CHANNEL_FL;
    position[1] = SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let object = Value::Object(Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    });
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &object)
        .map(|(c, _)| c.into_inner())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_channels_become_one() {
        let bytes: Vec<u8> = [0.5f32, 0.25, -1.0, 1.0, 0.7]
            .iter()
            .flat_map(|s| s.to_ne_bytes())
            .collect();
        assert_eq!(to_mono(&bytes).collect::<Vec<_>>(), [0.375, 0.0]);
    }
}
