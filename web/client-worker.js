// Hearth client worker: the client core (end-to-end crypto, WebTransport,
// IndexedDB, call state) off the thread that draws the interface. The page
// talks to it with postMessage (crates/client/src/web).
const queued = [];
self.onmessage = (e) => queued.push(e); // until the module is ready

import init from './pkg/hearth_client_web.js';

try {
  await init(); // runs worker_main(), which installs the real onmessage
  for (const e of queued.splice(0)) self.onmessage(e);
} catch (e) {
  self.postMessage({ t: 'start-error', message: 'client worker: ' + e });
}
