// Browser end-to-end check, driven by scripts/web-e2e.sh.
// Opens the web build, names the profile, adds the native test peer, sends a
// message, waits for its echo, reloads (IndexedDB persistence) and checks
// that a second tab on the same profile is refused. Then a call: voice both
// ways, and a voice setting and the devices changed mid-call (microphone
// reopened on the chosen device, output moved, the chosen microphone
// unplugged and plugged back, all kept across a reload). Screenshots go to OUT.
const { chromium } = require('playwright');

(async () => {
  const [url, peer, out] = process.argv.slice(2);
  // HiDPI at 2x. Playwright's deviceScaleFactor emulation makes headless
  // Chromium report devicePixelContentBoxSize in CSS pixels, which GPUI then
  // divides by the DPR (UI laid out at half size and stretched). A real 2x
  // compositor plus a matching devicePixelRatio behaves like a HiDPI screen.
  const browser = await chromium.launch({
    args: [
      '--force-device-scale-factor=2',
      // voice: auto-granted fake microphone (a beeping tone), no autoplay gate
      '--use-fake-ui-for-media-stream',
      '--use-fake-device-for-media-stream',
      '--autoplay-policy=no-user-gesture-required',
    ],
  });
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 760 } });
  await ctx.addInitScript(() => Object.defineProperty(window, 'devicePixelRatio', { get: () => 2 }));
  const shot = async (page, path) => {
    const cdp = await ctx.newCDPSession(page);
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
    require('fs').writeFileSync(path, Buffer.from(data, 'base64'));
    await cdp.detach();
  };
  const page = await ctx.newPage();
  // GPUI handles input and draws in animation frames. The main thread can be
  // busy for seconds (with CI's software GPU, shaders compile on first use),
  // so no fixed delay is enough: before a click, wait until the page has drawn
  // two frames, so the click lands on what is on screen and is handled at once.
  const settle = async () => {
    const drawn = await page.evaluate(
      () =>
        new Promise((r) => {
          const late = setTimeout(() => r(false), 10000);
          requestAnimationFrame(() => requestAnimationFrame(() => (clearTimeout(late), r(true))));
        }),
    );
    if (!drawn) console.log('warning: the page drew no frame in 10 s');
  };
  const click = async (x, y) => {
    await settle();
    await page.mouse.click(x, y);
  };
  // Playwright reports a file picker only if it turned on interception
  // (CDP Page.setInterceptFileChooserDialog) before the picker opened. It
  // does so when the first listener is added, asynchronously: a listener
  // added along with the click (waitForEvent) often loses that race, and the
  // picker opens unseen. Listen from the start instead.
  const choosers = [];
  page.on('filechooser', (c) => choosers.push(c));
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const voiceLog = [];
  const pageLog = [];
  page.on('console', (m) => {
    const t = m.text();
    // not the renderer's traces (whole shaders), which bury everything else
    if (!/\] (naga|wgpu)/.test(t)) pageLog.push(`${m.type()}: ${t}`);
    if (/panicked|\[ERROR\]/.test(t)) errors.push(t);
    if (/voice: |audio: |voice worker/.test(t)) voiceLog.push(t);
  });
  // Waits for a voice log line matching `re` logged after line `from`: a
  // call or a device change takes longer on a loaded machine, so the steps
  // that depend on one wait for it rather than for a fixed time.
  const waitLog = async (re, what, from = 0, ms = 30000) => {
    const end = Date.now() + ms;
    while (!voiceLog.slice(from).some((l) => re.test(l))) {
      if (Date.now() > end) {
        console.error(`timed out waiting for ${what}\n` + voiceLog.slice(-8).join('\n'));
        process.exit(1);
      }
      await page.waitForTimeout(200);
    }
  };
  const reopened = /microphone reopened/;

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
  await page.keyboard.type('Hello from the browser 👋', { delay: 15 });
  await page.keyboard.press('Enter');
  await page.waitForTimeout(5000);
  await shot(page, `${out}/web-chat.png`); // with the peer's picture inline

  // Files: send one with the attach button, through the browser's picker.
  // The peer downloads it and logs its size and FNV-1a checksum.
  const file = Buffer.from('Hearth file test\n'.repeat(6000)); // 2 chunks
  let fnv = 0xcbf29ce484222325n;
  for (const b of file) fnv = ((fnv ^ BigInt(b)) * 0x100000001b3n) & 0xffffffffffffffffn;
  require('fs').writeFileSync(`${out}/file.expected`, `${file.length} bytes, fnv ${fnv.toString(16).padStart(16, '0')}\n`);
  // Paperclip, left of the composer.
  await click(318, 716);
  for (let end = Date.now() + 10000; !choosers.length; await page.waitForTimeout(100)) {
    if (Date.now() > end) {
      await shot(page, `${out}/web-file-picker.png`);
      console.error('page log:\n' + pageLog.slice(-30).join('\n'));
      throw new Error('the file picker did not open in 10 s');
    }
  }
  const chooser = choosers.shift();
  await chooser.setFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: file });
  await page.waitForTimeout(3000);
  await shot(page, `${out}/web-file.png`);

  await page.reload();
  await page.waitForTimeout(6000);
  await click(100, 105); // first direct conversation
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-after-reload.png`);

  const second = await ctx.newPage();
  await second.goto(url);
  await second.waitForTimeout(5000);
  await shot(second, `${out}/web-second-tab.png`);
  await second.close();

  // Voice: call the native peer (it picks up, talks, and decodes us).
  await page.bringToFront();
  await click(1125, 27); // call button in the conversation header
  await waitLog(/audio_host: audio: microphone /, 'the call to open the microphone');
  await page.waitForTimeout(2000);
  // Settings during the call: turn noise suppression off, pick the second
  // fake microphone and speakers, save. The page must reopen the microphone
  // on that device with the new constraints and move the call's output,
  // without a gap in the call.
  await page.keyboard.press('Control+Comma');
  await page.waitForTimeout(1200);
  await click(795, 527); // "Noise suppression" switch
  await page.waitForTimeout(300);
  await click(708, 422); // "Speakers" list
  await page.waitForTimeout(600);
  await click(680, 506); // its third entry: "Fake Audio Output 2"
  await page.waitForTimeout(300);
  await click(490, 422); // "Microphone" list
  await page.waitForTimeout(600);
  await shot(page, `${out}/web-devices.png`);
  await click(453, 506); // "Fake Audio Input 2"
  await page.waitForTimeout(300);
  await shot(page, `${out}/web-settings.png`);
  let before = voiceLog.length;
  await click(787, 667); // "Save"
  await waitLog(reopened, 'the microphone to reopen with the new settings', before);
  await waitLog(/speakers set to/, 'the call to move to the chosen speakers', before);
  await page.waitForTimeout(2000);
  // Unplug the chosen microphone (Chromium's fake devices cannot be
  // unplugged: hide it from enumerateDevices and signal the change), then
  // plug it back. The call must move to the default microphone and back.
  before = voiceLog.length;
  await page.evaluate(() => {
    const md = navigator.mediaDevices;
    md.__enumerate = md.enumerateDevices.bind(md);
    md.enumerateDevices = async () => (await md.__enumerate()).filter((d) => d.label !== 'Fake Audio Input 2');
    md.dispatchEvent(new Event('devicechange'));
  });
  await waitLog(reopened, 'the call to move to the default microphone', before);
  await page.keyboard.press('Control+Comma');
  await page.waitForTimeout(1200);
  await click(490, 422); // "Microphone" list: the chosen one is "(absent)"
  await page.waitForTimeout(600);
  await shot(page, `${out}/web-unplugged.png`);
  // plugged back while the list is open: it redraws itself
  before = voiceLog.length;
  await page.evaluate(() => {
    const md = navigator.mediaDevices;
    md.enumerateDevices = md.__enumerate;
    md.dispatchEvent(new Event('devicechange'));
  });
  await waitLog(reopened, 'the call to move back to the chosen microphone', before);
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-replugged.png`);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(300);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(500);
  await shot(page, `${out}/web-call.png`);
  await page.keyboard.press('Escape');

  // the setting is part of the profile: still off after a reload
  await page.reload();
  await page.waitForTimeout(6000);
  require('fs').writeFileSync(`${out}/voice.log`, voiceLog.join('\n') + '\n');
  await browser.close();

  const lastReopen = voiceLog.filter((l) => reopened.test(l)).pop() || '';
  if (!/Fake Audio Input 2; .*noise suppression false/.test(lastReopen) || !/echo cancellation true/.test(lastReopen)) {
    console.error('settings check failed: chosen microphone not reopened without noise suppression\n' + voiceLog.slice(-8).join('\n'));
    process.exit(1);
  }
  const mics = voiceLog.filter((l) => /microphone reopened/.test(l)).map((l) => /\(([^;]*);/.exec(l)[1]);
  const n = mics.length;
  if (n < 3 || mics[n - 3] !== 'Fake Audio Input 2' || !/Default/.test(mics[n - 2]) || mics[n - 1] !== 'Fake Audio Input 2') {
    console.error('unplug check failed: microphones in turn: ' + mics.join(', '));
    process.exit(1);
  }
  const speakers = voiceLog.filter((l) => /speakers set to/.test(l)).pop() || '';
  if (!/Fake Audio Output 2/.test(speakers)) {
    console.error('settings check failed: call output not moved: ' + (speakers || 'nothing logged'));
    process.exit(1);
  }
  const saved = voiceLog.filter((l) => /voice settings:/.test(l)).pop() || '';
  const devices = voiceLog.filter((l) => /devices: microphone/.test(l)).pop() || '';
  if (!/noise suppression false/.test(saved) || !/Fake Audio Input 2, speakers Fake Audio Output 2/.test(devices)) {
    console.error('settings check failed: not kept across a reload: ' + saved + ' / ' + devices);
    process.exit(1);
  }
  console.log('settings: ' + lastReopen.replace(/^.*audio: /, '') + '; ' + speakers.replace(/^.*audio: /, '') + '; kept after reload');
  console.log('unplug: ' + mics.slice(-3).join(' -> '));

  // the browser must have decoded the peer (a talker with a clear level) and sent
  const last = voiceLog.filter((l) => /voice: mic/.test(l)).pop() || ''; // during the call
  const m = /talkers (\d+) \(loudest ([\d.]+) over 1 s\), sent (\d+), received (\d+)/.exec(last);
  if (!m || +m[1] < 1 || +m[2] < 0.05 || +m[3] < 100 || +m[4] < 300) {
    console.error('browser voice check failed: ' + (last || 'no voice stats') + '\n' + voiceLog.slice(-8).join('\n'));
    process.exit(1);
  }
  console.log('browser voice: ' + last);

  const unexpected = errors.filter((e) => !/already open in another tab/.test(e));
  if (unexpected.length) {
    console.error('page errors:\n' + unexpected.join('\n'));
    process.exit(1);
  }
})();
