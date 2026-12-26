// Browser end-to-end check, driven by scripts/web-e2e.sh.
// Opens the web build, names the profile, adds the native test peer, sends a
// message, waits for its echo, plays the peer's voice message and records
// one, sends a file, reloads (IndexedDB persistence) and checks that a
// second tab on the same profile is refused. Then a call: voice both
// ways, a camera and a screen both ways, and a voice setting and the devices
// changed mid-call (microphone reopened on the chosen device, output moved,
// the chosen microphone unplugged and plugged back, all kept across a
// reload), then push-to-talk, a picture and a group with an invite link.
// Last, a passphrase set in the settings, asked for after a reload, and a
// backup restored in another profile, then other languages. Screenshots go to
// OUT.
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
  const picker = async () => {
    for (let end = Date.now() + 10000; !choosers.length; await page.waitForTimeout(100)) {
      if (Date.now() > end) {
        await shot(page, `${out}/web-file-picker.png`);
        console.error('page log:\n' + pageLog.slice(-30).join('\n'));
        throw new Error('the file picker did not open in 10 s');
      }
    }
    return choosers.shift();
  };
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const voiceLog = [];
  const pageLog = [];
  process.on('exit', () => require('fs').writeFileSync(`${out}/page.log`, pageLog.join('\n')));
  page.on('console', (m) => {
    const t = m.text();
    // not the renderer's traces (whole shaders), which bury everything else
    if (!/\] (naga|wgpu)/.test(t)) pageLog.push(`${m.type()}: ${t}`);
    if (/panicked|\[ERROR\]/.test(t)) errors.push(t);
    if (/voice: |audio: |voice worker/.test(t)) voiceLog.push(t);
  });
  // Waits for a page log line matching `re` logged after line `from` (see
  // `mark`): everything takes longer on a loaded machine, so each step waits
  // for what the previous one did rather than for a fixed time. The app logs
  // `ui: ...` lines for this when it opens or closes a dialog, opens a
  // conversation or the file picker.
  const mark = () => pageLog.length;
  const waitLog = async (re, what, from = 0, ms = 30000) => {
    const end = Date.now() + ms;
    while (!pageLog.slice(from).some((l) => re.test(l))) {
      if (Date.now() > end) {
        await shot(page, `${out}/web-timeout.png`);
        console.error(`timed out waiting for ${what}\n` + pageLog.slice(-12).join('\n'));
        process.exit(1);
      }
      await page.waitForTimeout(100);
    }
    await settle();
  };
  // Presses keys once the page has drawn what the last step changed.
  const press = async (key) => {
    await settle();
    await page.keyboard.press(key);
  };
  const type = async (text, delay = 10) => {
    await settle();
    await page.keyboard.type(text, { delay });
  };
  const reopened = /microphone reopened/;

  await page.goto(url);
  await waitLog(/ui: dialog open/, 'the first-run dialog', 0, 60000);
  await type('Alice (web)');
  let at = mark();
  await press('Enter');
  await waitLog(/ui: dialog done/, 'the first-run dialog to close', at);
  at = mark();
  await press('Control+n'); // add contact
  await waitLog(/ui: dialog open/, 'the add-contact dialog', at);
  await type(peer, 5);
  await press('Tab');
  await type('Bob');
  at = mark();
  await press('Enter');
  await waitLog(/ui: conversation open/, 'the conversation with the peer', at);
  await type('Hello from the browser 👋');
  at = mark();
  await press('Enter');
  // the peer answers with a picture and a voice message: the play button is
  // where the click below expects it once both are shown
  await waitLog(/ui: voice message received/, "the peer's voice message", at);
  await waitLog(/ui: picture shown/, "the peer's picture", at);
  await shot(page, `${out}/web-chat.png`); // with the peer's picture inline

  // Voice messages: play the peer's (a 2.5 s tone), then record one from the
  // fake microphone and send it. The peer decodes it and logs its length.
  at = mark();
  await click(349, 664); // play, on the peer's voice message
  await waitLog(/ui: voice message playing, 2500 ms/, 'the voice message to play', at);
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-voice-playing.png`);
  at = mark();
  await click(1127, 716); // microphone, left of send
  await waitLog(/ui: recording/, 'the recording to start', at);
  await page.waitForTimeout(3000);
  await shot(page, `${out}/web-recording.png`);
  await click(1161, 716); // send it
  await page.waitForTimeout(2000);

  // Files: send one with the attach button, through the browser's picker.
  // The peer downloads it and logs its size and FNV-1a checksum.
  const file = Buffer.from('Hearth file test\n'.repeat(6000)); // 2 chunks
  let fnv = 0xcbf29ce484222325n;
  for (const b of file) fnv = ((fnv ^ BigInt(b)) * 0x100000001b3n) & 0xffffffffffffffffn;
  require('fs').writeFileSync(`${out}/file.expected`, `${file.length} bytes, fnv ${fnv.toString(16).padStart(16, '0')}\n`);
  // Paperclip, left of the composer.
  at = mark();
  await click(318, 716);
  await waitLog(/ui: file picker/, 'the attach button to open the file picker', at);
  await (await picker()).setFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: file });
  await page.waitForTimeout(3000);
  await shot(page, `${out}/web-file.png`);

  at = mark();
  await page.reload();
  await waitLog(/ui: ready/, 'the page to reload', at, 60000);
  at = mark();
  await click(100, 133); // first direct conversation
  await waitLog(/ui: conversation open/, 'the conversation to reopen', at);
  await shot(page, `${out}/web-after-reload.png`);

  const second = await ctx.newPage();
  await second.goto(url);
  await second.waitForTimeout(5000);
  await shot(second, `${out}/web-second-tab.png`);
  await second.close();

  // Voice: call the native peer (it picks up, talks, and decodes us).
  await page.bringToFront();
  at = mark();
  await click(1043, 27); // call button in the conversation header
  await waitLog(/audio_host: audio: microphone /, 'the call to open the microphone', at);
  // Video: the peer shows a camera and a screen, and we show ours. The peer
  // decodes them and counts the pictures.
  await waitLog(/ui: Camera of theirs/, "the peer's camera", at);
  await waitLog(/ui: Screen of theirs/, "the peer's screen", at);
  // However slow the machine, what fails is 90 s without a new picture: with
  // no GPU and few cores, the browser takes up to 20 s to encode one.
  const received = async (source, what) => {
    let last = 0;
    for (let end = Date.now() + 90000; last < 10; ) {
      const log = require('fs').readFileSync(`${out}/peer.log`, 'utf8');
      const seen = [...log.matchAll(new RegExp(`webpeer ${source}: \\d+ x \\d+, (\\d+) pictures`, 'g'))];
      const n = Number(seen.at(-1)?.[1] ?? 0);
      if (n > last) {
        last = n;
        end = Date.now() + 90000;
      }
      if (Date.now() > end) {
        await shot(page, `${out}/web-timeout.png`);
        console.error(`the peer received ${last} pictures of ${what}, then none for 90 s\n` + pageLog.slice(-12).join('\n'));
        process.exit(1);
      }
      await page.waitForTimeout(100);
    }
  };
  at = mark();
  await press('Control+Shift+KeyE');
  await waitLog(/ui: Camera of ours/, 'our camera', at);
  await received('Camera', 'our camera');
  await click(183, 673); // "Share the screen", in the call bar
  await received('Screen', 'our screen');
  await shot(page, `${out}/web-video.png`);
  await press('Control+Shift+KeyE');
  await click(183, 673); // "Stop sharing the screen"
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-video-watching.png`);
  // Settings during the call: turn noise suppression off, pick the second
  // fake microphone and speakers, save. The page must reopen the microphone
  // on that device with the new constraints and move the call's output,
  // without a gap in the call.
  // The lists of devices arrive after the dialog opens: wait for them, or
  // the entries clicked below are not there yet.
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: device lists \(2 inputs, 2 outputs\)/, 'the lists of devices', at);
  await click(795, 530); // "Noise suppression" switch
  await page.waitForTimeout(300);
  await click(708, 426); // "Speakers" list
  await page.waitForTimeout(600);
  await click(680, 510); // its third entry: "Fake Audio Output 2"
  await page.waitForTimeout(300);
  await click(490, 426); // "Microphone" list
  await page.waitForTimeout(600);
  await shot(page, `${out}/web-devices.png`);
  await click(453, 510); // "Fake Audio Input 2"
  await page.waitForTimeout(300);
  await shot(page, `${out}/web-settings.png`);
  let before = mark();
  await click(787, 711); // "Save"
  await waitLog(/ui: dialog done/, 'the settings to be saved', before);
  await waitLog(reopened, 'the microphone to reopen with the new settings', before);
  await waitLog(/speakers set to/, 'the call to move to the chosen speakers', before);
  await page.waitForTimeout(2000);
  // Unplug the chosen microphone (Chromium's fake devices cannot be
  // unplugged: hide it from enumerateDevices and signal the change), then
  // plug it back. The call must move to the default microphone and back.
  before = mark();
  await page.evaluate(() => {
    const md = navigator.mediaDevices;
    md.__enumerate = md.enumerateDevices.bind(md);
    md.enumerateDevices = async () => (await md.__enumerate()).filter((d) => d.label !== 'Fake Audio Input 2');
    md.dispatchEvent(new Event('devicechange'));
  });
  await waitLog(reopened, 'the call to move to the default microphone', before);
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: device lists \(1 inputs, 2 outputs\)/, 'the lists of devices', at);
  await click(490, 426); // "Microphone" list: the chosen one is "(absent)"
  await page.waitForTimeout(600);
  await shot(page, `${out}/web-unplugged.png`);
  // plugged back while the list is open: it redraws itself
  before = mark();
  await page.evaluate(() => {
    const md = navigator.mediaDevices;
    md.enumerateDevices = md.__enumerate;
    md.dispatchEvent(new Event('devicechange'));
  });
  await waitLog(reopened, 'the call to move back to the chosen microphone', before);
  await page.waitForTimeout(1000);
  await shot(page, `${out}/web-replugged.png`);
  await press('Escape');
  await page.waitForTimeout(300);
  await press('Escape');
  await page.waitForTimeout(500);
  await shot(page, `${out}/web-call.png`);
  await press('Escape');

  // Push-to-talk: once it is on, nothing is sent until its key is held.
  const sent = async () => {
    const from = mark();
    await waitLog(/voice: mic .*, sent \d+/, 'the voice statistics', from);
    return +/, sent (\d+)/.exec(pageLog.slice(from).filter((l) => /voice: mic/.test(l)).pop())[1];
  };
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: dialog open/, 'the settings', at);
  await click(795, 634); // "Push to talk" switch
  at = mark();
  await click(787, 711); // "Save"
  await waitLog(/ui: dialog done/, 'the settings to be saved', at);
  await page.waitForTimeout(1000);
  const silent = await sent();
  if ((await sent()) !== silent) {
    console.error('push-to-talk check failed: the microphone is heard with no key held');
    process.exit(1);
  }
  await page.keyboard.down('F8');
  await page.waitForTimeout(1500);
  await shot(page, `${out}/web-push-to-talk.png`);
  const spoken = await sent();
  await page.keyboard.up('F8');
  if (spoken <= silent) {
    console.error('push-to-talk check failed: nothing is heard with the key held');
    process.exit(1);
  }
  console.log(`push-to-talk: ${silent} packets sent before the key, ${spoken} with it`);

  // A picture for the profile, then a group with one and with an invite link.
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: dialog open/, 'the settings', at);
  at = mark();
  await click(510, 115); // "Add a picture…"
  await (await picker()).setFiles(`${out}/web-chat.png`);
  await waitLog(/ui: picture chosen/, 'the picture to be made', at);
  await shot(page, `${out}/web-picture.png`);
  await press('Escape');
  at = mark();
  await press('Control+Shift+N');
  await waitLog(/ui: dialog open/, 'the new-group dialog', at);
  await type('Friends');
  await click(394, 232); // the peer
  at = mark();
  await click(782, 278); // "Create"
  await waitLog(/ui: dialog done/, 'the group to be created', at);
  at = mark();
  await click(70, 225); // its first channel
  await waitLog(/ui: conversation open/, 'the group', at);
  at = mark();
  await press('Control+i');
  await waitLog(/ui: dialog open/, 'the details of the group', at);
  await click(442, 193); // "Create a link"
  await page.waitForTimeout(500);
  await shot(page, `${out}/web-group.png`);
  await press('Escape');

  // the setting is part of the profile: still off after a reload
  at = mark();
  await page.reload();
  await waitLog(/ui: ready/, 'the page to reload', at, 60000);

  // Passphrase: set one in the settings, then reload: the profile asks for
  // it, refuses a wrong one and opens with the right one.
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: dialog open/, 'the settings', at);
  await shot(page, `${out}/web-settings-profile.png`);
  at = mark();
  await click(760, 312); // "Set a passphrase…", under "Your ID"
  await waitLog(/ui: dialog open/, 'the passphrase dialog', at);
  await type('correct horse');
  await press('Tab'); // "Repeat it" (the eye buttons take no focus)
  await type('correct horse');
  await shot(page, `${out}/web-passphrase.png`);
  at = mark();
  await press('Enter');
  await waitLog(/ui: passphrase set/, 'the passphrase to be set', at);
  await page.waitForTimeout(1000); // the state is sealed again within 150 ms
  at = mark();
  await page.reload();
  await waitLog(/ui: locked/, 'the profile to ask for its passphrase', at, 60000);
  await type('wrong horse');
  at = mark();
  await press('Enter');
  await waitLog(/ui: locked/, 'a wrong passphrase to be refused', at, 60000);
  await shot(page, `${out}/web-locked.png`);
  await type('correct horse');
  at = mark();
  await press('Enter');
  await waitLog(/ui: ready/, 'the right passphrase to open the profile', at, 60000);

  // Backup: save one, then open it in a new profile, which takes over the
  // contact and the messages.
  at = mark();
  await press('Control+Comma');
  await waitLog(/ui: dialog open/, 'the settings', at);
  at = mark();
  await click(703, 312); // "Back up…"
  await waitLog(/ui: dialog open/, 'the backup dialog', at);
  await type('battery staple');
  await press('Tab');
  await type('battery staple');
  await shot(page, `${out}/web-backup.png`);
  const download = page.waitForEvent('download');
  await press('Enter');
  const backup = `${out}/hearth-backup.hearth`;
  await (await download).saveAs(backup);
  at = mark();
  await page.goto(url.replace('profile=e2e', 'profile=restored'));
  await waitLog(/ui: dialog open/, 'the first-run dialog', at, 60000);
  await shot(page, `${out}/web-new-profile.png`);
  at = mark();
  await click(650, 312); // "Restore a backup…"
  await (await picker()).setFiles(backup);
  await waitLog(/ui: dialog open/, 'the restore dialog', at);
  await type('battery staple');
  await shot(page, `${out}/web-restore.png`);
  at = mark();
  await press('Enter');
  await waitLog(/ui: locked/, 'the backup to take the place of the profile', at, 60000);
  await type('battery staple');
  at = mark();
  await press('Enter');
  await waitLog(/ui: ready/, 'the restored profile to open', at, 60000);
  at = mark();
  await click(100, 133); // first direct conversation
  await waitLog(/ui: conversation open/, 'the restored conversation', at);
  await shot(page, `${out}/web-restored.png`);

  // The language: that of the page's address, here on the screen that asks
  // for the passphrase, else that of the browser.
  at = mark();
  await page.goto(url.replace('profile=e2e', 'profile=restored&lang=ja'));
  await waitLog(/ui: locked/, 'the profile to ask for its passphrase', at, 60000);
  await shot(page, `${out}/web-locked-ja.png`);
  const abroad = await browser.newContext({ locale: 'fr-CA' });
  const french = await abroad.newPage();
  await french.goto(url.replace('profile=e2e', 'profile=french'));
  await french.waitForFunction(() => document.documentElement.lang === 'fr', null, { timeout: 60000 });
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
