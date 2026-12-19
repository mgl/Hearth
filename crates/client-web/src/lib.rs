//! wasm module of `web/client-worker.js`: instantiating it starts the client
//! worker, which then waits for the page's `start` message.

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    hearth_client::worker_main();
}
