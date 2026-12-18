// Hearth voice worker: libopus 1.6 (wasm) between the AudioWorklet and the page.
//
//   worklet --20 ms mic frame--> worker --Opus packet--> page (seal, send)
//   page --decrypted frames--> worker --20 ms mix--> worklet (play)
//
// One mixed frame goes out per captured frame, so playback runs on the sound
// card's own clock and never drifts.
import init, { Voice } from './pkg/hearth_voice.js';

let voice = null;
let worklet = null;
let send = false;
let deaf = false;
let lastReport = 0;
const early = []; // frames that arrived before the codec was ready

function report(now) {
  lastReport = now;
  postMessage({
    t: 'levels',
    mic: voice.mic_level(),
    keys: voice.talker_keys(),
    levels: voice.talker_levels(),
    stats: voice.stats(),
  });
}

function onCapture(pcm) {
  if (!voice) return;
  try {
    const packet = voice.capture(pcm, send);
    if (packet) postMessage({ t: 'packet', data: packet }, [packet.buffer]);
    const out = voice.mix(deaf);
    worklet.postMessage(out, [out.buffer]);
    const now = performance.now();
    if (now - lastReport >= 100) report(now);
  } catch (e) {
    postMessage({ t: 'error', message: String(e) });
  }
}

self.onmessage = (e) => {
  const m = e.data;
  switch (m.t) {
    case 'init':
      worklet = m.port;
      worklet.onmessage = (ev) => onCapture(ev.data);
      break;
    case 'frames':
      // [sender (32 bytes), counter (BigInt), payload] triples
      if (!voice) { early.push(m.frames); break; }
      for (let i = 0; i < m.frames.length; i += 3) voice.push(m.frames[i], m.frames[i + 1], m.frames[i + 2]);
      break;
    case 'flags':
      send = m.send;
      deaf = m.deaf;
      break;
    case 'stop':
      if (worklet) worklet.close();
      voice?.free();
      voice = null;
      close();
      break;
  }
};

try {
  await init();
  voice = new Voice();
  for (const f of early.splice(0)) self.onmessage({ data: { t: 'frames', frames: f } });
  postMessage({ t: 'ready', version: Voice.version() });
} catch (e) {
  postMessage({ t: 'error', message: 'codec: ' + e });
}
