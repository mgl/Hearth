//! wasm module of three of the page's workers, each with its own copy:
//! `web/src/worker.ts` calls the function of the one it is, which then waits
//! for the page's messages.

#[cfg(target_arch = "wasm32")]
mod workers {
    use wasm_bindgen::prelude::wasm_bindgen;

    /// The client core.
    #[wasm_bindgen]
    pub fn client_worker() {
        hearth_client::worker_main();
    }

    /// The browser's video codec.
    #[wasm_bindgen]
    pub fn video_worker() {
        hearth_client::video_worker_main();
    }

    /// Photos made small.
    #[wasm_bindgen]
    pub fn picture_worker() {
        hearth_client::picture_worker_main();
    }
}
