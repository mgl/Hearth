//! Which programs to listen to, from what PipeWire says of its objects.

use pipewire::types::ObjectType;
use std::collections::HashMap;

/// The programs that play, as PipeWire announces them.
#[derive(Default)]
pub struct Programs {
    /// The process of each client, as PipeWire sees it: in a sandbox, not
    /// the number that the program itself knows.
    clients: HashMap<u32, String>,
    pub nodes: HashMap<u32, Player>,
    ports: HashMap<u32, Port>,
}

/// The output of a program, or our own stream.
#[derive(Default)]
pub struct Player {
    client: Option<u32>,
    plays: bool,
    /// Once it told what it is: whether to listen to it.
    heard: Option<bool>,
}

impl Player {
    pub fn look<'a>(&mut self, get: impl Fn(&str) -> Option<&'a str>) {
        // a filter plays again what programs play, ours included
        let filter = get("node.link-group").is_some();
        // through a server of its own, such as PulseAudio's
        let ours = get("application.process.id") == Some(&std::process::id().to_string());
        self.heard = Some(!filter && !ours);
    }
}

struct Port {
    node: u32,
    output: bool,
    left: bool,
    right: bool,
}

/// From the port of a node to one of ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Wanted {
    pub from: (u32, u32),
    pub to: (u32, u32),
}

impl Programs {
    pub fn add<'a>(&mut self, id: u32, kind: &ObjectType, get: impl Fn(&str) -> Option<&'a str>) {
        let number = |key| get(key).and_then(|v| v.parse().ok());
        match kind {
            ObjectType::Client => {
                if let Some(process) = get("pipewire.sec.pid") {
                    self.clients.insert(id, process.into());
                }
            }
            ObjectType::Node => {
                let class = get("media.class").unwrap_or_default();
                if class.starts_with("Stream/") && class.ends_with("/Audio") {
                    let player = Player {
                        client: number("client.id"),
                        plays: class == "Stream/Output/Audio",
                        heard: None,
                    };
                    self.nodes.insert(id, player);
                }
            }
            ObjectType::Port => {
                let Some(node) = number("node.id") else {
                    return;
                };
                if get("port.monitor") == Some("true") {
                    return;
                }
                let (left, right) = match get("audio.channel").unwrap_or_default() {
                    "LFE" => return,
                    "FR" | "RR" | "SR" | "FRC" | "RRC" => (false, true),
                    "FL" | "RL" | "SL" | "FLC" | "RLC" => (true, false),
                    _ => (true, true),
                };
                let port = Port {
                    node,
                    output: get("port.direction") == Some("out"),
                    left,
                    right,
                };
                self.ports.insert(id, port);
            }
            _ => {}
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.clients.remove(&id);
        self.nodes.remove(&id);
        self.ports.remove(&id);
    }

    fn process(&self, node: u32) -> Option<&str> {
        let client = self.nodes.get(&node)?.client?;
        self.clients.get(&client).map(String::as_str)
    }

    /// Those to have, once our stream is `us`. A program whose process is not
    /// known is not heard: it could be this one.
    pub fn links(&self, us: u32) -> Vec<Wanted> {
        let Some(ours) = self.process(us) else {
            return Vec::new();
        };
        let heard = |node: &u32| {
            let n = self.nodes.get(node);
            n.is_some_and(|n| n.plays && n.heard == Some(true))
                && self.process(*node).is_some_and(|p| p != ours)
        };
        let mut links = Vec::new();
        for (&to, input) in self.ports.iter().filter(|(_, p)| p.node == us && !p.output) {
            for (&from, output) in self.ports.iter().filter(|(_, p)| p.output) {
                let same = output.left && input.left || output.right && input.right;
                if same && heard(&output.node) {
                    links.push(Wanted {
                        from: (output.node, from),
                        to: (us, to),
                    });
                }
            }
        }
        links
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Properties<'a> = &'a [(&'a str, &'a str)];

    fn of<'a>(p: Properties<'a>) -> impl Fn(&str) -> Option<&'a str> {
        move |key| p.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    impl Programs {
        fn with(&mut self, id: u32, kind: ObjectType, p: Properties) {
            self.add(id, &kind, of(p));
        }

        /// A client, its node, and a port per channel from `id + 2`.
        fn program(&mut self, id: u32, process: &str, class: &str, channels: &[&str]) {
            self.with(id, ObjectType::Client, &[("pipewire.sec.pid", process)]);
            let client = [("client.id", &*id.to_string()), ("media.class", class)];
            self.with(id + 1, ObjectType::Node, &client);
            let node = (id + 1).to_string();
            let way = if class.contains("Output") {
                "out"
            } else {
                "in"
            };
            for (n, c) in (id + 2..).zip(channels) {
                let port = [
                    ("node.id", &*node),
                    ("port.direction", way),
                    ("audio.channel", c),
                ];
                self.with(n, ObjectType::Port, &port);
            }
        }

        fn told(&mut self, node: u32, p: Properties) {
            self.nodes.get_mut(&node).unwrap().look(of(p));
        }

        fn pairs(&self) -> Vec<(u32, u32)> {
            let mut l: Vec<_> = (self.links(11).iter())
                .map(|w| (w.from.1, w.to.1))
                .collect();
            l.sort_unstable();
            l
        }
    }

    const INPUT: &str = "Stream/Input/Audio";
    const OUTPUT: &str = "Stream/Output/Audio";

    /// Our stream is 11, its ports 12 and 13.
    fn us() -> Programs {
        let mut p = Programs::default();
        p.program(10, "7", INPUT, &["FL", "FR"]);
        p
    }

    #[test]
    fn other_programs_are_heard_and_the_call_is_not() {
        let mut p = us();
        p.program(20, "8", OUTPUT, &["FL", "FR"]);
        assert_eq!(p.pairs(), [], "not before it told what it is");
        p.told(21, &[]);
        assert_eq!(p.pairs(), [(22, 12), (23, 13)]);
        assert_eq!(p.links(11)[0].to.0, 11);
        assert_eq!(p.links(11)[0].from.0, 21);
        assert_eq!(p.links(99), [], "our stream is not there yet");
        // the voices: this process, by the number PipeWire knows
        p.program(30, "7", OUTPUT, &["FL", "FR"]);
        p.told(31, &[]);
        // by the number we know
        p.program(40, "9", OUTPUT, &["FL", "FR"]);
        p.told(
            41,
            &[("application.process.id", &std::process::id().to_string())],
        );
        // a filter, through which the voices may go
        p.program(50, "9", OUTPUT, &["FL", "FR"]);
        p.told(51, &[("node.link-group", "echo-cancel")]);
        // nobody's
        p.program(60, "9", OUTPUT, &["FL", "FR"]);
        p.told(61, &[]);
        p.remove(60);
        // speakers, and a program that records
        p.program(70, "9", "Audio/Sink", &["FL", "FR"]);
        p.program(80, "9", INPUT, &["FL", "FR"]);
        // and a picture
        p.program(90, "9", "Stream/Output/Video", &["FL"]);
        assert!([71, 91].iter().all(|n| !p.nodes.contains_key(n)));
        p.told(81, &[]);
        assert_eq!(p.pairs(), [(22, 12), (23, 13)]);
        p.remove(22);
        assert_eq!(p.pairs(), [(23, 13)]);
        p.remove(21);
        assert_eq!(p.pairs(), []);
    }

    #[test]
    fn each_channel_goes_to_its_side() {
        let mut p = us();
        let channels = ["FL", "FR", "FC", "LFE", "RL", "RR"];
        p.program(20, "8", OUTPUT, &channels);
        p.told(21, &[]);
        let expected = [(22, 12), (23, 13), (24, 12), (24, 13), (26, 12), (27, 13)];
        assert_eq!(p.pairs(), expected);
        let mut p = us();
        p.program(20, "8", OUTPUT, &["MONO"]);
        p.told(21, &[]);
        assert_eq!(p.pairs(), [(22, 12), (22, 13)]);
        let monitor = [
            ("node.id", "21"),
            ("port.direction", "out"),
            ("port.monitor", "true"),
        ];
        p.with(25, ObjectType::Port, &monitor);
        assert_eq!(p.pairs(), [(22, 12), (22, 13)]);
    }
}
