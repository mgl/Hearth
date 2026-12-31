// Service worker: the browsers of phones show notifications only through one.
// It answers no request, so the page always comes from its host. The app shows
// them (crates/app/src/notify.rs), and hears here of a click on one.

/** What we use of the types of service workers, which exclude those of pages. */
interface Page {
  focus(): Promise<unknown>;
  postMessage(message: unknown): void;
}
interface Click extends Event {
  notification: Notification;
  action: string;
  waitUntil(done: Promise<unknown>): void;
}
interface Worker {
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
    if (!page) return worker.clients.openWindow('./');
    page.postMessage({ tag: notification.tag, action });
    return page.focus();
  };
  click.waitUntil(show());
});
