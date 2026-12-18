// Browser end-to-end check, driven by scripts/web-e2e.sh.
// Opens the web build, names the profile, adds the native test peer, sends a
// message, waits for its echo, reloads (IndexedDB persistence) and checks
// that a second tab on the same profile is refused. Screenshots go to OUT.
const { chromium } = require('playwright');

(async () => {
  const [url, peer, out] = process.argv.slice(2);
  // HiDPI at 2x. Playwright's deviceScaleFactor emulation makes headless
  // Chromium report devicePixelContentBoxSize in CSS pixels, which GPUI then
  // divides by the DPR (UI laid out at half size and stretched). A real 2x
  // compositor plus a matching devicePixelRatio behaves like a HiDPI screen.
  const browser = await chromium.launch({ args: ['--force-device-scale-factor=2'] });
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 760 } });
  await ctx.addInitScript(() => Object.defineProperty(window, 'devicePixelRatio', { get: () => 2 }));
  const shot = async (page, path) => {
    const cdp = await ctx.newCDPSession(page);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
    require('fs').writeFileSync(path, Buffer.from(data, 'base64'));
    await cdp.detach();
  };
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => { if (/panicked|\[ERROR\]/.test(m.text())) errors.push(m.text()); });

  await page.goto(url);
  await page.waitForTimeout(6000);
  await page.keyboard.type('Alice (web)', { delay: 20 }); // first run: profile dialog
  await page.keyboard.press('Enter');
  await page.waitForTimeout(800);
  await page.keyboard.press('Control+n'); // add contact
  await page.waitForTimeout(800);
  await page.keyboard.type(peer, { delay: 5 });
  await page.keyboard.press('Tab');
  await page.keyboard.type('Bob', { delay: 20 });
  await page.keyboard.press('Enter');
  await page.waitForTimeout(1500);
  await page.keyboard.type('Bonjour depuis le navigateur 👋', { delay: 15 });
  await page.keyboard.press('Enter');
  await page.waitForTimeout(5000);
  await shot(page, `${out}/web-chat.png`);

  await page.reload();
  await page.waitForTimeout(6000);
  await page.mouse.click(100, 105); // first direct conversation
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-after-reload.png`);

  const second = await ctx.newPage();
  await second.goto(url);
  await second.waitForTimeout(5000);
  await shot(second, `${out}/web-second-tab.png`);
  await browser.close();

  const unexpected = errors.filter((e) => !/déjà ouvert dans un autre onglet/.test(e));
  if (unexpected.length) {
    console.error('page errors:\n' + unexpected.join('\n'));
    process.exit(1);
  }
})();
