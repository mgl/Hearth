//! Sound device check: `cargo run -p hearth-client --example devices -- <server> <scratch-dir>`.
//! Lists microphones and speakers, joins a voice channel alone with real
//! audio, then switches to each listed microphone and speaker in turn,
//! three seconds each (printing `step <n> input <id> output <id>`), and ends
//! back on the system default. Watch which device the call is linked to
//! with the platform's tools (e.g. `pw-link -l` under PipeWire).

use hearth_client::*;
use std::time::Duration;

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            let e = h.events.recv().await.expect("event channel closed");
            match &e {
                Event::Notice(n) => println!("notice: {n}"),
                Event::Call(Some(c)) if c.audio_error.is_some() => {
                    println!("audio error: {}", c.audio_error.as_deref().unwrap_or(""))
                }
                _ => {}
            }
            if let Some(t) = f(&e) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn choose(h: &ClientHandle, step: usize, d: DeviceChoice) {
    let show = |d: &Option<AudioDevice>| d.as_ref().map_or("default".to_string(), |d| d.id.clone());
    println!(
        "step {step} input {} output {}",
        show(&d.input),
        show(&d.output)
    );
    h.send(Command::SetAudioDevices(d.clone()));
    wait(h, "device choice", |e| {
        matches!(e, Event::DeviceChoice(c) if *c == d).then_some(())
    })
    .await;
    // let events (notices, audio errors) through while the devices run
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match h.events.recv().await {
                Ok(Event::Notice(n)) => println!("notice: {n}"),
                Ok(Event::Call(Some(c))) if c.audio_error.is_some() => {
                    println!("audio error: {}", c.audio_error.unwrap_or_default())
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    })
    .await;
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "hearth_client=info".into()),
        )
        .init();
    let args: Vec<String> = std::env::args().collect();
    let h = start_in_runtime(ClientConfig {
        server: Some(args[1].clone()),
        data_dir: std::path::PathBuf::from(&args[2]),
        passphrase: None,
        audio: true,
    })?;
    wait(&h, "ready", |e| matches!(e, Event::Ready(_)).then_some(())).await;
    wait(&h, "connection", |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
    })
    .await;

    h.send(Command::ListAudioDevices);
    let (inputs, outputs) = wait(&h, "device list", |e| match e {
        Event::AudioDevices { inputs, outputs } => Some((inputs.clone(), outputs.clone())),
        _ => None,
    })
    .await;
    for d in &inputs {
        println!("input {} = {}", d.id, d.name);
    }
    for d in &outputs {
        println!("output {} = {}", d.id, d.name);
    }

    h.send(Command::CreateGroup {
        name: "devices".into(),
        members: Vec::new(),
    });
    let g = wait(&h, "group", |e| match e {
        Event::Group(g) => Some(g.id),
        _ => None,
    })
    .await;
    h.send(Command::JoinVoice(g));
    wait(&h, "call", |e| {
        matches!(e, Event::Call(Some(_))).then_some(())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    println!("step 0 input default output default");

    let mut step = 1;
    for i in &inputs {
        choose(
            &h,
            step,
            DeviceChoice {
                input: Some(i.clone()),
                output: None,
                ..DeviceChoice::default()
            },
        )
        .await;
        step += 1;
    }
    for o in &outputs {
        choose(
            &h,
            step,
            DeviceChoice {
                input: None,
                output: Some(o.clone()),
                ..DeviceChoice::default()
            },
        )
        .await;
        step += 1;
    }
    // a device that is not plugged in: the call falls back to the default,
    // then returns to it when it shows up (plug `pipewire:hearth_test_late`
    // in within 8 s to see it)
    let late = AudioDevice {
        id: "pipewire:hearth_test_late".into(),
        name: "Late microphone".into(),
    };
    choose(
        &h,
        step,
        DeviceChoice {
            input: Some(late),
            output: None,
            ..DeviceChoice::default()
        },
    )
    .await;
    println!("waiting for the late microphone");
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            match h.events.recv().await {
                Ok(Event::Notice(n)) => println!("notice: {n}"),
                Ok(_) => {}
                Err(_) => break,
            }
        }
    })
    .await;
    choose(&h, step + 1, DeviceChoice::default()).await;
    h.send(Command::LeaveCall);
    h.send(Command::Shutdown);
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("done");
    Ok(())
}
