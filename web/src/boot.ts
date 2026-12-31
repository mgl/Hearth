// Starts the app (a file of its own, not inline: the page's
// Content-Security-Policy allows scripts from this origin only).
import init from './pkg/hearth_app.js';

// notifications on a phone; it keeps nothing of the page
navigator.serviceWorker?.register('sw.js', { type: 'module' }).catch(console.warn);

const boot = document.getElementById('boot')!;
if (window.top !== window) {
  // a page around this one could have its buttons clicked unseen; a host
  // that sends headers says so with `frame-ancestors`
  boot.textContent = 'Hearth does not run inside another page.';
} else if (!('WebTransport' in window)) {
  boot.textContent =
    'Hearth needs a recent Chrome, Edge or other Chromium: this browser has no WebTransport.';
} else {
  try {
    await init();
    // the voice module (4 MB), into the HTTP cache for the first call,
    // once the interface is up: not competing with its download
    setTimeout(() => fetch('pkg/hearth_voice_bg.wasm', { priority: 'low' }).catch(() => {}), 4000);
  } catch (e) {
    console.error(e);
    boot.textContent = `Startup error: ${e}`;
  }
}
