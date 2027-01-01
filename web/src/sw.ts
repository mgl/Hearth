// Service worker, for what a page cannot do:
// - open without a network: the page comes from its host, and from the copy
//   that boot.ts keeps when the host does not answer;
// - show notifications on a phone. The app shows them
//   (crates/app/src/notify.rs), and hears here of a click on one. When the app
//   is closed, the push service wakes the worker: it shows that there is
//   something new, which only the app can read (crates/app/src/wake.rs).

/** What we use of the types of service workers, which exclude those of pages. */
interface Page {
  visibilityState: string;
  focus(): Promise<unknown>;
  postMessage(message: unknown): void;
}
interface Click extends Event {
  notification: Notification;
  action: string;
  waitUntil(done: Promise<unknown>): void;
}
interface Push extends Event {
  waitUntil(done: Promise<unknown>): void;
}
interface Fetch extends Event {
  request: Request;
  respondWith(answer: Promise<Response>): void;
}
interface Worker {
  registration: ServiceWorkerRegistration;
  clients: {
    matchAll(of: { type: 'window'; includeUncontrolled: true }): Promise<Page[]>;
    openWindow(url: string): Promise<unknown>;
  };
}
const worker = self as unknown as Worker;

/** Whether the page last opened is the copy. Its files then come from there
 * too: those of two versions do not go together. */
let copied = false;

async function open(request: Request): Promise<Response> {
  const host = fetch(request);
  // a network that is there but lets nothing through
  const late = new Promise<undefined>((r) => setTimeout(r, 5000));
  const answer = await Promise.race([host, late]).catch(() => undefined);
  const copy = answer ? undefined : await caches.match(request, { ignoreSearch: true });
  copied = copy !== undefined;
  if (!copy) return answer ?? host;
  host.catch(() => {});
  return copy;
}

self.addEventListener('fetch', (e) => {
  const event = e as Fetch;
  const { request } = event;
  if (request.mode === 'navigate') {
    event.respondWith(open(request));
  } else if (copied && request.cache !== 'no-cache' && request.url.startsWith(worker.registration.scope)) {
    // (`no-cache`: boot.ts makes a new copy)
    event.respondWith(caches.match(request).then((copy) => copy ?? fetch(request)));
  }
});

self.addEventListener('notificationclick', (e) => {
  const click = e as Click;
  const { notification, action } = click;
  notification.close();
  const show = async () => {
    const [page] = await worker.clients.matchAll({ type: 'window', includeUncontrolled: true });
    if (!page) return worker.clients.openWindow(new URL('./', self.location.href).href);
    page.postMessage({ tag: notification.tag, action });
    return page.focus();
  };
  click.waitUntil(show());
});

self.addEventListener('push', (e) => {
  const show = async () => {
    const pages = await worker.clients.matchAll({ type: 'window', includeUncontrolled: true });
    // (Safari no longer wakes a page that was woken without showing anything)
    const mayBeSilent = 'userAgentData' in navigator;
    if (mayBeSilent && pages.some((page) => page.visibilityState === 'visible')) return;
    const says = new URL(self.location.href).searchParams.get('says') ?? '';
    const options = { body: says, tag: 'wake', renotify: true, icon: 'icon-192.png' };
    await worker.registration.showNotification('Hearth', options);
  };
  (e as Push).waitUntil(show());
});
