//! `log` output for the client and video workers (tracing forwards to `log`):
//! the console, like the page's own logger.

use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = debug)]
    fn console_debug(s: &str);
    #[wasm_bindgen(js_namespace = console, js_name = log)]
    fn console_log(s: &str);
    #[wasm_bindgen(js_namespace = console, js_name = warn)]
    fn console_warn(s: &str);
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    pub(super) fn console_error(s: &str);
}

struct Console;

impl ::log::Log for Console {
    fn enabled(&self, m: &::log::Metadata) -> bool {
        m.level() <= ::log::max_level()
    }

    fn log(&self, r: &::log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("[{}] {}: {}", r.level(), r.target(), r.args());
        match r.level() {
            ::log::Level::Error => console_error(&line),
            ::log::Level::Warn => console_warn(&line),
            ::log::Level::Info => console_log(&line),
            _ => console_debug(&line),
        }
    }

    fn flush(&self) {}
}

/// Install once in worker `name`; `debug` lowers the level from info to debug.
pub(super) fn init(name: &'static str, debug: bool) {
    let _ = ::log::set_logger(&Console);
    ::log::set_max_level(if debug {
        ::log::LevelFilter::Debug
    } else {
        ::log::LevelFilter::Info
    });
    std::panic::set_hook(Box::new(move |info| {
        console_error(&format!("[ERROR] {name} worker panicked: {info}"));
    }));
}
