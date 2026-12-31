// Starts every worker of the page: its name says which one it is, and the
// rest is Rust. An error here goes to the worker's `onerror` on the page.
const start: Record<string, () => Promise<void>> = {
  // the client core (crates/client/src/web/worker.rs)
  async client() {
    const module = await import('./pkg/hearth_client_web.js');
    await module.default();
    module.client_worker();
  },
  // the browser's video codec (crates/client/src/web/video_worker.rs)
  async video() {
    const module = await import('./pkg/hearth_client_web.js');
    await module.default();
    module.video_worker();
  },
  // photos made small (crates/client/src/web/picture_worker.rs)
  async picture() {
    const module = await import('./pkg/hearth_client_web.js');
    await module.default();
    module.picture_worker();
  },
  // libopus (crates/voice/src/web.rs)
  async voice() {
    const module = await import('./pkg/hearth_voice.js');
    await module.default();
    module.voice_worker();
  },
};

// what the page says before the module has set its own `onmessage`
const early: MessageEvent[] = [];
self.onmessage = (e) => early.push(e);
await start[self.name]!();
for (const e of early) self.onmessage(e);
