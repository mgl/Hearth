#!/usr/bin/env node
// Browser build benchmark (Chromium through Playwright): time to the first
// frame, unthrottled and over a 20 Mb/s, 40 ms link, then the main thread's
// CPU time for a scripted workload (typing, window resizes).
//
//   node scripts/web-bench.cjs URL [out-dir]
//
// URL serves web/ (`hearth-web serve`); no relay is needed. With out-dir
// (or HEARTH_BENCH_DIR) the results go to <dir>/web.json for perf-report.cjs.
'use strict';
const { chromium } = require('playwright');
const fs = require('fs');
const path = require('path');

const url = process.argv[2];
const outDir = process.argv[3] || process.env.HEARTH_BENCH_DIR;
if (!url) {
  console.error('usage: web-bench.cjs URL [out-dir]');
  process.exit(2);
}

// time of the first WebGL draw call, in ms since navigation start
function probe() {
  window.__draw = 0;
  const proto = WebGL2RenderingContext.prototype;
  for (const f of ['drawArrays', 'drawElements', 'drawArraysInstanced', 'drawElementsInstanced']) {
    const o = proto[f];
    proto[f] = function (...a) {
      if (!window.__draw) window.__draw = performance.now();
      return o.apply(this, a);
    };
  }
}

async function firstDraw(browser, mbps) {
  // a fresh context: empty HTTP cache, as on a first visit
  const ctx = await browser.newContext({ viewport: { width: 1200, height: 760 } });
  await ctx.addInitScript(probe);
  const page = await ctx.newPage();
  if (mbps) {
    const c = await ctx.newCDPSession(page);
    await c.send('Network.enable');
    await c.send('Network.emulateNetworkConditions', {
      offline: false,
      latency: 40,
      downloadThroughput: mbps * 125000,
      uploadThroughput: 625000,
    });
  }
  await page.goto(url);
  await page.waitForFunction(() => window.__draw, null, { timeout: 120000 });
  const ms = await page.evaluate(() => window.__draw);
  return { ctx, page, ms: Math.round(ms) };
}

(async () => {
  const browser = await chromium.launch({ args: ['--force-device-scale-factor=2'] });
  const results = {};

  // median of three cold loads, unthrottled
  const cold = [];
  for (let i = 0; i < 3; i++) {
    const { ctx, ms } = await firstDraw(browser, 0);
    cold.push(ms);
    await ctx.close();
  }
  cold.sort((a, b) => a - b);
  results.load_local = { first_draw_ms: cold[1] };

  const slow = await firstDraw(browser, 20);
  results.load_20mbps = { first_draw_ms: slow.ms };
  await slow.ctx.close();

  // interaction: CPU time on the main thread (JS + wasm)
  const { ctx, page } = await firstDraw(browser, 0);
  await page.waitForTimeout(3000);
  const cdp = await ctx.newCDPSession(page);
  await cdp.send('Profiler.enable');
  await cdp.send('Profiler.setSamplingInterval', { interval: 200 });
  await cdp.send('Profiler.start');
  const t0 = Date.now();
  for (let i = 0; i < 6; i++) {
    await page.keyboard.type('The quick brown fox jumps over the lazy dog ', { delay: 8 });
    for (let k = 0; k < 40; k++) await page.keyboard.press('Backspace');
    for (const [w, h] of [[900, 700], [1300, 820], [1100, 760], [1200, 760]]) {
      await page.setViewportSize({ width: w, height: h });
      await page.waitForTimeout(60);
    }
  }
  const wall = Date.now() - t0;
  const { profile } = await cdp.send('Profiler.stop');
  const self = new Map();
  profile.samples.forEach((id, i) => self.set(id, (self.get(id) || 0) + profile.timeDeltas[i] / 1000));
  let busy = 0;
  let wasm = 0;
  for (const n of profile.nodes) {
    const name = n.callFrame.functionName;
    if (name === '(idle)' || name === '(program)') continue;
    const ms = self.get(n.id) || 0;
    busy += ms;
    if (n.callFrame.url.startsWith('wasm://')) wasm += ms;
  }
  results.interaction = {
    wall_ms: wall,
    main_busy_ms: Math.round(busy),
    wasm_cpu_ms: Math.round(wasm),
  };
  await browser.close();

  for (const [c, m] of Object.entries(results)) {
    console.log(`${c.padEnd(12)} ${Object.entries(m).map(([k, v]) => `${k} ${v}`).join('  ')}`);
  }
  if (outDir) {
    fs.mkdirSync(outDir, { recursive: true });
    fs.writeFileSync(path.join(outDir, 'web.json'), JSON.stringify({ suite: 'web', results }, null, 1) + '\n');
  }
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
