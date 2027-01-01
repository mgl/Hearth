// Short check of the page in Firefox, driven by scripts/web-e2e.sh: it opens,
// connects to a relay, sends a message and receives the peer's echo. Through
// geckodriver, since the Firefox of Playwright is a patched one.
const { spawn } = require('child_process');
const fs = require('fs');

const [base, relay, peer, out] = process.argv.slice(2);
const port = 4455;
const [TAB, ENTER, CONTROL] = ['\ue004', '\ue007', '\ue009'];
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

// it has no WebGL without a display, nor without a graphics card unless forced
const driver = spawn('xvfb-run', ['-a', '-s', '-screen 0 1200x900x24', 'geckodriver', '--port', port], {
  detached: true, // a group of its own, to stop all of it
  env: { ...process.env, LIBGL_ALWAYS_SOFTWARE: '1' },
  stdio: ['ignore', fs.openSync(`${out}/geckodriver.log`, 'w'), 'inherit'],
});

async function call(method, path, body) {
  const r = await fetch(`http://127.0.0.1:${port}${path}`, {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body && JSON.stringify(body),
  });
  const { value } = await r.json();
  if (!r.ok) throw new Error(`${path}: ${value.message}`);
  return value;
}

async function main() {
  for (let i = 0; !(await call('GET', '/status').catch(() => undefined))?.ready; i++) {
    if (i === 100) throw new Error('geckodriver did not start');
    await wait(100);
  }
  const alwaysMatch = {
    acceptInsecureCerts: true,
    'moz:firefoxOptions': {
      ...(process.env.FIREFOX && { binary: process.env.FIREFOX }),
      args: ['--width=1200', '--height=850'],
      prefs: { 'webgl.force-enabled': true },
    },
  };
  const { sessionId, capabilities } = await call('POST', '/session', { capabilities: { alwaysMatch } });
  const s = `/session/${sessionId}`;
  const run = (script) => call('POST', `${s}/execute/sync`, { script, args: [] });
  const keys = (actions) => call('POST', `${s}/actions`, { actions: [{ type: 'key', id: 'keys', actions }] });
  const press = (key) => [{ type: 'keyDown', value: key }, { type: 'keyUp', value: key }];
  const type = (text) => keys([...text].flatMap(press));
  // the app says what it does in the console, which WebDriver does not read
  const seen = async (text, what, times = 1) => {
    for (let i = 0; i < 300; i++, await wait(100)) {
      const log = await run('return window.said ?? []');
      if (log.filter((l) => l.includes(text)).length >= times) return wait(300);
    }
    throw new Error(`timed out waiting for ${what}\n${(await run('return window.said')).slice(-12).join('\n')}`);
  };
  try {
    console.log(`Firefox ${capabilities.browserVersion}`);
    await call('POST', `${s}/url`, { url: `${base}/?profile=firefox&debug=1` });
    await run(`window.said = []; for (const k of ['log', 'debug', 'info', 'warn', 'error']) {
      const say = console[k]; console[k] = (...a) => { window.said.push(a.join(' ')); say.apply(console, a); };
    }`);
    await seen('ui: ready', 'the app');
    await type('Erin (Firefox)');
    await type(TAB + TAB + ' '); // "I have no link"
    await type(relay);
    await type(ENTER);
    await seen('ui: online', 'the relay');
    await keys([{ type: 'keyDown', value: CONTROL }, ...press('n'), { type: 'keyUp', value: CONTROL }]);
    await seen('ui: dialog open', 'the add-contact dialog', 2);
    await type(peer + TAB + 'Dave' + ENTER);
    await seen('ui: conversation open', 'the conversation');
    await type('Hello from Firefox' + ENTER);
    // the peer answers a first message with an echo, then a picture
    await seen('ui: picture shown', "the peer's answer");
  } finally {
    const shot = await call('GET', `${s}/screenshot`).catch(() => undefined);
    if (shot) fs.writeFileSync(`${out}/web-firefox.png`, Buffer.from(shot, 'base64'));
    await call('DELETE', s).catch(() => {});
  }
}

main()
  .catch((e) => {
    console.error(`FAIL (Firefox): ${e.message}`);
    process.exitCode = 1;
  })
  .finally(() => driver.exitCode ?? process.kill(-driver.pid));
