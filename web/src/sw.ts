// Service worker: the browsers of phones show notifications only through one.
// It answers no request, so the page always comes from its host. The app shows
// them (crates/app/src/notify.rs), and hears here of a click on one. When the
// app is closed, the push service wakes the worker: it shows that there is
// something new, which only the app can read (crates/app/src/wake.rs).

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
interface Worker {
  registration: ServiceWorkerRegistration;
  clients: {
    matchAll(of: { type: 'window'; includeUncontrolled: true }): Promise<Page[]>;
    openWindow(url: string): Promise<unknown>;
  };
}
const worker = self as unknown as Worker;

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
    if (pages.some((page) => page.visibilityState === 'visible')) return;
    const says = new URL(self.location.href).searchParams.get('says') ?? '';
    const options = { body: says, tag: 'wake', renotify: true, icon: 'icon-192.png' };
    await worker.registration.showNotification('Hearth', options);
  };
  (e as Push).waitUntil(show());
});
