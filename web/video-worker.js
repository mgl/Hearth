// Hearth video worker: the browser's AV1 codec (WebCodecs) between the page,
// which opens cameras and screens and shows pictures, and the client worker,
// which holds the keys and the connection.
//
//   page --pictures of a camera or a screen--> here --AV1 frames--> client worker
//   client worker --decrypted AV1 frames--> here --BGRA pictures--> page
//
// What to send, and when, is the client worker's to say ('go', many times a
// second): the bit rate, the size, the frame rate, a key frame.

const CODEC = 'av01.0.12M.08'; // main profile, up to 2560 x 1440, 8 bits
const AGAIN = 'Update your browser.';
// A screen that does not change is sent again this often, this many times:
// what was made in haste gets sharp.
const SHARPEN_MS = 150;
const SHARPEN = 10;

let client = null;
const sending = new Map(); // 'camera' or 'screen' -> Sending
const decoding = new Map(); // member and source -> Decoding

// The size that fits in what is allowed, never larger, in even numbers.
function fit(w, h, maxW, maxH) {
  const k = Math.min(1, maxW / w, maxH / h);
  const even = (n) => Math.max(2, Math.floor(n * k + 1e-6) & ~1);
  return [even(w), even(h)];
}

// BGRA, mirrored if asked. Takes the frame.
async function toPicture(frame, mirror) {
  try {
    const { width, height } = frame.visibleRect;
    const data = new Uint8Array(width * height * 4);
    const layout = [{ offset: 0, stride: width * 4 }];
    await frame.copyTo(data, { format: 'BGRA', colorSpace: 'srgb', layout });
    if (mirror) {
      const px = new Uint32Array(data.buffer);
      for (let y = 0; y < height; y++) px.subarray(y * width, (y + 1) * width).reverse();
    }
    return { width, height, data };
  } finally {
    frame.close();
  }
}

function toPage(m) {
  self.postMessage({ t: 'picture', ...m }, [m.data.buffer]);
}

// One of our videos.
class Sending {
  constructor(source, run, stream) {
    this.source = source;
    this.run = run;
    this.latest = null; // the last picture captured
    this.fresh = false; // and not encoded yet
    this.go = null;
    this.key = false;
    this.sharpen = 0;
    this.last = 0;
    this.due = 0;
    this.encoder = null;
    this.config = '';
    this.canvas = null;
    this.previewing = false;
    this.stopped = false;
    this.timer = setInterval(() => this.encode(), 20);
    this.stats = this.noStats();
    this.started = new Map(); // when each picture in the encoder got there
    this.telling = setInterval(() => {
      client.postMessage({ t: 'stats', source, ...this.stats });
      this.stats = this.noStats();
    }, 1000);
    this.reader = stream ? stream.getReader() : null;
    if (this.reader) this.read();
  }

  // Of the last second, for the log.
  noStats() {
    return { captured: 0, encoded: 0, skipped: 0, done: 0, slowest: 0 };
  }

  async read() {
    try {
      for (;;) {
        const { done, value } = await this.reader.read();
        if (done) break;
        this.capture(value);
      }
    } catch (e) {
      this.fail(e);
    }
  }

  capture(frame) {
    if (this.stopped) return frame.close();
    this.stats.captured++;
    this.latest?.close();
    this.latest = frame;
    this.fresh = true;
    if (this.source === 'camera' && !this.previewing) {
      this.previewing = true;
      toPicture(frame.clone(), true)
        .then((p) => toPage({ source: this.source, ...p }), () => {})
        .finally(() => (this.previewing = false));
    }
    this.encode();
  }

  // `frame` with a time of its own: a picture may be sent more than once. The
  // encoder scales it: a canvas goes through the GPU and back, which takes ten
  // times as long. But it knows nothing of a phone held sideways.
  timed(frame, width, height, timestamp) {
    if (!frame.rotation && !frame.flip) return new VideoFrame(frame, { timestamp });
    this.canvas ??= new OffscreenCanvas(width, height);
    if (this.canvas.width !== width) this.canvas.width = width;
    if (this.canvas.height !== height) this.canvas.height = height;
    const c = this.canvas.getContext('2d', { alpha: false });
    c.imageSmoothingQuality = 'medium';
    c.drawImage(frame, 0, 0, width, height);
    return new VideoFrame(this.canvas, { timestamp });
  }

  encode() {
    const { go, latest } = this;
    const now = performance.now();
    if (this.stopped || !go || !go.bps || !latest || now < this.due) return;
    const still = !this.fresh && !this.key;
    if (still && (!this.sharpen || now < this.last + SHARPEN_MS)) return;
    if (this.encoder?.encodeQueueSize > 1) {
      this.stats.skipped++;
      if (this.fresh) client.postMessage({ t: 'late', source: this.source });
      this.due = now + 1000 / go.fps;
      return;
    }
    try {
      const [width, height] = fit(latest.displayWidth, latest.displayHeight, go.width, go.height);
      this.configure(width, height);
      const frame = this.timed(latest, width, height, Math.round(now * 1000));
      this.started.set(frame.timestamp, now);
      this.stats.encoded++;
      this.encoder.encode(frame, { keyFrame: this.key });
      frame.close();
    } catch (e) {
      return this.fail(e);
    }
    const interval = 1000 / go.fps;
    // a quarter early will do: pictures do not come at even times
    this.due = Math.min(now, Math.max(this.due, now - interval)) + interval * 0.75;
    this.last = now;
    if (this.source === 'screen') this.sharpen = this.fresh ? SHARPEN : Math.max(0, this.sharpen - 1);
    this.fresh = false;
    this.key = false;
  }

  configure(width, height) {
    const { bps, fps } = this.go;
    // small changes of the rate are not worth telling
    const rate = Math.round(bps / 20000) * 20000 || bps;
    const config = `${width}x${height} ${fps} ${rate}`;
    if (this.config === config) return;
    this.config = config;
    if (!this.encoder) {
      this.encoder = new VideoEncoder({
        output: (chunk) => this.output(chunk),
        error: (e) => this.fail(e),
      });
    }
    this.encoder.configure({
      codec: CODEC,
      width,
      height,
      bitrate: rate,
      framerate: fps,
      latencyMode: 'realtime',
      contentHint: this.source === 'screen' ? 'text' : 'motion',
    });
  }

  output(chunk) {
    if (this.stopped) return;
    const took = performance.now() - this.started.get(chunk.timestamp);
    for (const t of this.started.keys()) if (t <= chunk.timestamp) this.started.delete(t);
    this.stats.done++;
    this.stats.slowest = Math.max(this.stats.slowest, took);
    const data = new Uint8Array(chunk.byteLength);
    chunk.copyTo(data);
    client.postMessage(
      { t: 'chunk', source: this.source, key: chunk.type === 'key', data },
      [data.buffer],
    );
  }

  fail(e) {
    if (this.stopped) return;
    const message = e.name === 'NotSupportedError' ? `this browser cannot encode AV1. ${AGAIN}` : String(e.message ?? e);
    client.postMessage({ t: 'ended', source: this.source, run: this.run, message });
    this.stop();
  }

  stop() {
    this.stopped = true;
    clearInterval(this.timer);
    clearInterval(this.telling);
    this.reader?.cancel().catch(() => {});
    this.latest?.close();
    this.latest = null;
    if (this.encoder && this.encoder.state !== 'closed') this.encoder.close();
  }
}

// A video of someone else.
class Decoding {
  constructor(who, source) {
    this.who = who;
    this.source = source;
    this.decoder = null;
    this.copying = false;
    this.next = null;
  }

  frame(m) {
    if (!this.decoder || this.decoder.state === 'closed') {
      if (!m.key) return this.broken();
      this.decoder = new VideoDecoder({ output: (f) => this.show(f), error: (e) => this.broken(e) });
      this.decoder.configure({ codec: CODEC, optimizeForLatency: true });
    }
    try {
      this.decoder.decode(
        new EncodedVideoChunk({ type: m.key ? 'key' : 'delta', timestamp: m.time * 1000, data: m.data }),
      );
    } catch (e) {
      this.broken(e);
    }
  }

  broken(e) {
    if (e) console.debug(`video: ${this.source}: ${e}`);
    if (this.decoder && this.decoder.state !== 'closed') this.decoder.close();
    this.decoder = null;
    client.postMessage({ t: 'broken', who: this.who, source: this.source });
  }

  // One picture at a time; of those that come meanwhile, the last one.
  async show(frame) {
    this.next?.close();
    this.next = frame;
    if (this.copying) return;
    this.copying = true;
    while (this.next) {
      const f = this.next;
      this.next = null;
      try {
        toPage({ who: this.who, source: this.source, ...(await toPicture(f, false)) });
      } catch (e) {
        console.debug(`video: ${e}`);
      }
    }
    this.copying = false;
  }

  stop() {
    if (this.decoder && this.decoder.state !== 'closed') this.decoder.close();
    this.next?.close();
    this.next = null;
  }
}

function stop(source) {
  sending.get(source)?.stop();
  sending.delete(source);
}

function fromClient(m) {
  switch (m.t) {
    case 'go': {
      const s = sending.get(m.source);
      if (!s) break;
      s.go = m;
      s.key ||= m.key;
      s.encode();
      break;
    }
    case 'frame': {
      const of = `${m.who} ${m.source}`;
      if (!decoding.has(of)) decoding.set(of, new Decoding(m.who, m.source));
      decoding.get(of).frame(m);
      break;
    }
    case 'gone': {
      const of = `${m.who} ${m.source}`;
      decoding.get(of)?.stop();
      decoding.delete(of);
      break;
    }
  }
}

self.onmessage = (e) => {
  const m = e.data;
  switch (m.t) {
    case 'init':
      client = m.client;
      client.onmessage = (ev) => fromClient(ev.data);
      break;
    // a stream of pictures, or pictures one by one ('picture')
    case 'capture':
      stop(m.source);
      sending.set(m.source, new Sending(m.source, m.run, m.stream));
      break;
    case 'picture': {
      const s = sending.get(m.source);
      if (s) s.capture(m.frame);
      else m.frame.close();
      break;
    }
    case 'stop':
      stop(m.source);
      break;
  }
};
