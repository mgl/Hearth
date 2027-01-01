// Browser end-to-end check of the page as GitHub Pages serves it, and of the
// WebSocket fallback, driven by scripts/web-e2e.sh. The page names no relay:
// it is typed at the first start, and kept. The relay has a CA certificate for localhost (trusted
// here by ignoring certificate errors) and the browser reaches it through a
// forwarder that passes TCP only, as on a network that blocks UDP. The page
// must fall back to a WebSocket, then message the native peer.
const { chromium } = require('playwright');
const net = require('net');

(async () => {
  const [base, relayPort, peer, out] = process.argv.slice(2);
  // TCP only: nothing answers WebTransport's UDP on this port
  const fwd = net.createServer((a) => {
    const b = net.connect(+relayPort, '127.0.0.1');
    a.pipe(b).pipe(a);
    a.on('error', () => b.destroy());
    b.on('error', () => a.destroy());
  });
  await new Promise((r) => fwd.listen(0, '127.0.0.1', r));
  const url = `${base}/?profile=ws&debug=1`;

  const browser = await chromium.launch();
  const ctx = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1200, height: 760 } });
  const page = await ctx.newPage();
  const log = [];
  const errors = [];
  const asked = new Set();
  ctx.on('request', (r) => r.url().startsWith(base) && asked.add(r.url().split(/[?#]/)[0]));
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => {
    const t = m.text();
    if (!/\] (naga|wgpu)/.test(t)) log.push(t);
    if (/panicked|\[ERROR\]/.test(t)) errors.push(t);
  });
  const settle = () =>
    page.evaluate(
      () =>
        new Promise((r) => {
          const late = setTimeout(r, 10000);
          requestAnimationFrame(() => requestAnimationFrame(() => (clearTimeout(late), r())));
        }),
    );
  const waitLog = async (re, what, from = 0, ms = 30000) => {
    for (const end = Date.now() + ms; !log.slice(from).some((l) => re.test(l)); await page.waitForTimeout(100)) {
      if (Date.now() > end) {
        await page.screenshot({ path: `${out}/web-ws-timeout.png` });
        console.error(`timed out waiting for ${what}\n` + log.slice(-12).join('\n'));
        process.exit(1);
      }
    }
    await settle();
  };
  const press = async (key) => (await settle(), page.keyboard.press(key));
  const type = async (text) => (await settle(), page.keyboard.type(text, { delay: 5 }));

  await page.goto(url);
  await waitLog(/ui: dialog open/, 'the first-run dialog', 0, 60000);
  await type('Carol (web, UDP blocked)');
  await press('Tab');
  await press('Tab');
  await press('Space'); // "I have no link"
  await type(`localhost:${fwd.address().port}`);
  await settle();
  await page.screenshot({ path: `${out}/web-pages-setup.png` });
  let at = log.length;
  await press('Enter');
  await waitLog(/ui: dialog done/, 'the first-run dialog to close', at);
  await waitLog(/connected over a WebSocket/, 'the WebSocket fallback');
  // the first save follows the last change
  await page.waitForTimeout(3000);
  at = log.length;
  await page.reload();
  await waitLog(/connected over a WebSocket/, 'the relay typed before the reload', at, 60000);
  if (log.slice(at).some((l) => /ui: dialog open/.test(l))) {
    console.error('the first-run dialog came back after a reload');
    process.exit(1);
  }
  at = log.length;
  await press('Control+n');
  await waitLog(/ui: dialog open/, 'the add-contact dialog', at);
  await type(peer);
  await press('Tab');
  await type('Dave');
  at = log.length;
  await press('Enter');
  await waitLog(/ui: conversation open/, 'the conversation with the peer', at);
  await type('Hello over a WebSocket');
  await press('Enter');
  await page.waitForTimeout(3000);
  await page.screenshot({ path: `${out}/web-ws.png` });

  // an app among others: the browser finds nothing that prevents installing
  // it, and it opens without a network, from the copy it keeps of itself
  const cdp = await ctx.newCDPSession(page);
  const { installabilityErrors } = await cdp.send('Page.getInstallabilityErrors');
  // (this context is like a private window, which installs nothing)
  const wrong = installabilityErrors.filter((e) => e.errorId !== 'in-incognito');
  if (wrong.length) errors.push(`cannot be installed: ${JSON.stringify(wrong)}`);
  await page.waitForFunction(() => caches.match('./'), null, { timeout: 30000 });
  const left = await page.evaluate(async (urls) => {
    const had = await Promise.all(urls.map((u) => caches.match(u)));
    return urls.filter((_, i) => !had[i]);
  }, [...asked].filter((u) => !u.endsWith('/sw.js')));
  if (left.length) errors.push(`not in the copy kept for when there is no network: ${left}`);
  at = log.length;
  await ctx.setOffline(true);
  await page.reload();
  await waitLog(/ui: conversation open/, 'the page without a network', at, 60000);
  await page.waitForTimeout(2000);
  await page.screenshot({ path: `${out}/web-offline.png` });
  at = log.length;
  await ctx.setOffline(false);
  await waitLog(/connected over a WebSocket/, 'the relay once the network is back', at, 60000);
  await browser.close();
  fwd.close();
  if (errors.length) {
    console.error('page errors:\n' + errors.join('\n'));
    process.exit(1);
  }
})();
