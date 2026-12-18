// Hearth voice I/O on the audio rendering thread: cut the microphone into
// 20 ms frames for the voice worker and play the frames it returns, with a
// small playout buffer. No allocation besides one frame per 20 ms.
const FRAME = 960;
const START = FRAME + FRAME / 2; // 30 ms buffered before (re)starting playback
const MAX = 4 * FRAME; // above 80 ms queued, drop back to START

class HearthVoice extends AudioWorkletProcessor {
  constructor() {
    super();
    this.cap = new Float32Array(FRAME);
    this.capN = 0;
    this.queue = [];
    this.head = 0; // read position in queue[0]
    this.queued = 0; // samples left to play
    this.playing = false;
    this.worker = null;
    this.port.onmessage = (e) => {
      this.worker = e.data.port;
      this.worker.onmessage = (m) => this.enqueue(m.data);
    };
  }

  enqueue(frame) {
    this.queue.push(frame);
    this.queued += frame.length;
    while (this.queued > MAX) this.drop();
  }

  drop() {
    const first = this.queue.shift();
    this.queued -= first.length - this.head;
    this.head = 0;
  }

  process(inputs, outputs) {
    const input = inputs[0] && inputs[0][0];
    const n = outputs[0][0].length;
    if (this.worker) {
      for (let i = 0; i < n; i++) {
        this.cap[this.capN++] = input ? input[i] : 0;
        if (this.capN === FRAME) {
          this.worker.postMessage(this.cap, [this.cap.buffer]);
          this.cap = new Float32Array(FRAME);
          this.capN = 0;
        }
      }
    }
    const out = outputs[0][0];
    if (!this.playing && this.queued >= START) {
      while (this.queued > START) this.drop();
      this.playing = true;
    }
    let i = 0;
    if (this.playing) {
      while (i < n && this.queue.length) {
        const f = this.queue[0];
        const k = Math.min(n - i, f.length - this.head);
        out.set(f.subarray(this.head, this.head + k), i);
        i += k;
        this.head += k;
        this.queued -= k;
        if (this.head === f.length) {
          this.queue.shift();
          this.head = 0;
        }
      }
      if (i < n) this.playing = false; // underrun: rebuffer
    }
    out.fill(0, i);
    return true;
  }
}

registerProcessor('hearth-voice', HearthVoice);
