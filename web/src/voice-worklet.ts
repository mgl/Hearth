// Hearth voice I/O on the audio rendering thread: cut the microphone into
// 20 ms frames for the voice worker and play the frames it returns, with a
// small playout buffer. No allocation besides one frame per 20 ms.
//
// Not in Rust: a worklet can neither fetch a wasm module nor decode text, and
// there is nothing to compute here.

// what a worklet has, which TypeScript's DOM library lacks
declare abstract class AudioWorkletProcessor {
  readonly port: MessagePort;
}
declare function registerProcessor(name: string, processor: new () => AudioWorkletProcessor): void;

const FRAME = 960;
const START = FRAME + FRAME / 2; // 30 ms buffered before (re)starting playback
const MAX = 4 * FRAME; // above 80 ms queued, drop back to START

class HearthVoice extends AudioWorkletProcessor {
  private captured = new Float32Array(FRAME);
  private capturedLength = 0;
  private queue: Float32Array[] = [];
  private head = 0; // read position in queue[0]
  private queued = 0; // samples left to play
  private playing = false;
  /** The voice worker, once its codec is ready: it says so with a first message. */
  private worker: MessagePort | null = null;

  constructor() {
    super();
    this.port.onmessage = (e: MessageEvent<{ port: MessagePort }>) => {
      const { port } = e.data;
      port.onmessage = (m: MessageEvent<Float32Array | null>) => {
        this.worker = port;
        if (m.data) this.enqueue(m.data);
      };
    };
  }

  private enqueue(frame: Float32Array) {
    this.queue.push(frame);
    this.queued += frame.length;
    while (this.queued > MAX) this.drop();
  }

  private drop() {
    this.queued -= this.queue.shift()!.length - this.head;
    this.head = 0;
  }

  private capture(worker: MessagePort, input: Float32Array | undefined, n: number) {
    for (let i = 0; i < n; i++) {
      this.captured[this.capturedLength++] = input?.[i] ?? 0;
      if (this.capturedLength === FRAME) {
        worker.postMessage(this.captured, [this.captured.buffer]);
        this.captured = new Float32Array(FRAME);
        this.capturedLength = 0;
      }
    }
  }

  private play(out: Float32Array) {
    if (!this.playing && this.queued >= START) {
      while (this.queued > START) this.drop();
      this.playing = true;
    }
    let i = 0;
    while (this.playing && i < out.length) {
      const frame = this.queue[0];
      if (!frame) {
        this.playing = false; // underrun: rebuffer
        break;
      }
      const n = Math.min(out.length - i, frame.length - this.head);
      out.set(frame.subarray(this.head, this.head + n), i);
      i += n;
      this.head += n;
      this.queued -= n;
      if (this.head === frame.length) {
        this.queue.shift();
        this.head = 0;
      }
    }
    out.fill(0, i);
  }

  process(inputs: Float32Array[][], outputs: Float32Array[][]) {
    const out = outputs[0]![0]!;
    if (this.worker) this.capture(this.worker, inputs[0]?.[0], out.length);
    this.play(out);
    return true;
  }
}

registerProcessor('hearth-voice', HearthVoice);
