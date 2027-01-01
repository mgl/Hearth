// Starts the app (a file of its own, not inline: the page's
// Content-Security-Policy allows scripts from this origin only).
import init from './pkg/hearth_app.js';
import { advise, missing, tell } from './unsupported.js';

// notifications on a phone, and the page without a network
navigator.serviceWorker?.register('sw.js', { type: 'module' }).catch(console.warn);

/** All that the app loads from its host. */
const files = [
  './', 'boot.css', 'boot.js', 'unsupported.js', 'worker.js', 'voice-worklet.js',
  'hearth.webmanifest', 'icon-192.png', 'icon-512.png',
  ...['hearth_app', 'hearth_client_web', 'hearth_voice'].flatMap((m) => [`pkg/${m}.js`, `pkg/${m}_bg.wasm`]),
];

/** Keep a copy of this version, which just started, for when the host does not
 * answer (sw.ts). All of it or nothing: `addAll` changes the copy at once. */
async function keep(): Promise<void> {
  const copy = await caches.open('page');
  const same = async (file: string) => {
    const [had, now] = await Promise.all([copy.match(file), fetch(file, { method: 'HEAD', cache: 'no-cache' })]);
    const tag = now.headers.get('etag') ?? now.headers.get('last-modified');
    return tag !== null && tag === (had?.headers.get('etag') ?? had?.headers.get('last-modified'));
  };
  if ((await Promise.all(files.map(same))).every(Boolean)) return;
  await copy.addAll(files.map((file) => new Request(file, { cache: 'no-cache' })));
}

const boot = document.getElementById('boot')!;
if (window.top !== window) {
  // a page around this one could have its buttons clicked unseen; a host
  // that sends headers says so with `frame-ancestors`
  boot.textContent = 'Hearth does not run inside another page.';
} else if (missing()) {
  tell(boot);
} else {
  try {
    await advise(boot);
    await init();
    // once the interface is up, not competing with its download; the voice
    // module (4 MB) is then in the HTTP cache too, for the first call
    setTimeout(() => keep().catch(console.warn), 4000);
  } catch (e) {
    console.error(e);
    boot.textContent = `Startup error: ${e}`;
  }
}
