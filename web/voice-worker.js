// Hearth voice worker: libopus 1.6 (wasm) between the AudioWorklet and the
// client worker (which holds the keys and the connection).
//
//   worklet --20 ms mic frame--> here --Opus packet--> client worker (seal, send)
//   client worker --decrypted frames--> here --20 ms mix--> worklet (play)
//
// One mixed frame goes out per captured frame, so playback runs on the sound
// card's own clock and never drifts. The page only created the two channels.
// Voice messages are recorded from the same frames and played over the mix.
import init, { Voice } from './pkg/hearth_voice.js';

let voice = null;
let worklet = null;
let client = null;
let send = false;
let deaf = false;
let lastReport = 0;
let announced = false;
let playing = 0; // the client's number for the voice message being played
const early = []; // frames that arrived before the codec was ready

function toClient(m, transfer) {
  if (client) client.postMessage(m, transfer || []);
}

function announce() {
  if (voice && client && !announced) {
    announced = true;
    toClient({ t: 'ready', version: Voice.version() });
  }
}

function report(now) {
  lastReport = now;
  toClient({
    t: 'levels',
    mic: voice.mic_level(),
    keys: voice.talker_keys(),
    levels: voice.talker_levels(),
    stats: voice.stats(),
    recorded: voice.recorded_ms(),
    full: voice.recording_full(),
    playing,
    played: voice.played_ms(),
    total: voice.played_total(),
  });
}

// Voice messages: the client's requests, before or after the codec loaded.
function note(m) {
  switch (m.t) {
    case 'record':
      voice.record();
      break;
    case 'finish': {
      // the recording: sent back if kept, else dropped
      const ms = voice.recorded_ms();
      const data = voice.finish();
      if (m.keep) toClient({ t: 'note', data, ms }, data ? [data.buffer] : []);
      break;
    }
    case 'play':
      playing = m.id;
      try {
        voice.play(m.data);
      } catch (e) {
        toClient({ t: 'note-error', message: String(e) });
      }
      break;
    case 'stop-play':
      voice.stop_playing();
      break;
  }
}

function onCapture(pcm) {
  if (!voice) return;
  try {
    const packet = voice.capture(pcm, send);
    if (packet) toClient({ t: 'packet', data: packet, frames: voice.packet_frames() }, [packet.buffer]);
    const out = voice.mix(deaf);
    worklet.postMessage(out, [out.buffer]);
    const now = performance.now();
    if (now - lastReport >= 100) report(now);
  } catch (e) {
    toClient({ t: 'error', message: String(e) });
  }
}

function fromClient(m) {
  switch (m.t) {
    case 'frames':
      // [sender (32 bytes), counter (BigInt), payload] triples
      if (!voice) { early.push(m.frames); break; }
      for (let i = 0; i < m.frames.length; i += 3) voice.push(m.frames[i], m.frames[i + 1], m.frames[i + 2]);
      break;
    case 'flags':
      send = m.send;
      deaf = m.deaf;
      break;
    case 'gains':
      if (voice) voice.set_gains(m.ids, m.gains);
      else early.push(m);
      break;
    case 'tune':
      // rate adaptation: bitrate (b/s), 20 ms frames per packet, path loss (%)
      if (voice) voice.tune(m.bitrate, m.frames, m.loss);
      else early.push(m);
      break;
    case 'record':
    case 'finish':
    case 'play':
    case 'stop-play':
      if (voice) note(m);
      else early.push(m);
      break;
  }
}

self.onmessage = (e) => {
  const m = e.data;
  switch (m.t) {
    case 'init':
      worklet = m.port;
      worklet.onmessage = (ev) => onCapture(ev.data);
      client = m.client;
      client.onmessage = (ev) => fromClient(ev.data);
      announce();
      break;
    case 'stop':
      worklet?.close();
      client?.close();
      voice?.free();
      voice = null;
      close();
      break;
  }
};

try {
  await init();
  voice = new Voice();
  for (const f of early.splice(0)) fromClient(f.t ? f : { t: 'frames', frames: f });
  announce();
} catch (e) {
  toClient({ t: 'error', message: 'codec: ' + e });
}
