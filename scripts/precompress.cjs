#!/usr/bin/env node
// Write .br and .gz copies of the browser build's files, for hosts that
// serve precompressed files (scripts/serve-web.cjs, Caddy `precompressed`,
// nginx `brotli_static`/`gzip_static`). Maximum compression: done once per
// build, it saves every visitor about three quarters of the download.
//   node scripts/precompress.cjs DIR...
'use strict';
const fs = require('fs');
const path = require('path');
const zlib = require('zlib');

const EXT = new Set(['.wasm', '.js', '.html', '.json', '.css', '.svg']);

function* files(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isFile() && EXT.has(path.extname(e.name))) yield p;
  }
}

const { promisify } = require('util');
const brotli = promisify(zlib.brotliCompress);
const gzip = promisify(zlib.gzip);

// in parallel: zlib runs on libuv's thread pool
(async () => {
  const jobs = process.argv.slice(2).flatMap((d) => [...files(d)]);
  const sizes = await Promise.all(
    jobs.map(async (f) => {
      const data = fs.readFileSync(f);
      const [b, g] = await Promise.all([
        brotli(data, {
          params: {
            [zlib.constants.BROTLI_PARAM_QUALITY]: 11,
            [zlib.constants.BROTLI_PARAM_LGWIN]: 24,
            [zlib.constants.BROTLI_PARAM_SIZE_HINT]: data.length,
          },
        }),
        gzip(data, { level: 9 }),
      ]);
      fs.writeFileSync(f + '.br', b);
      fs.writeFileSync(f + '.gz', g);
      return [data.length, b.length];
    }),
  );
  const raw = sizes.reduce((a, [r]) => a + r, 0);
  const br = sizes.reduce((a, [, b]) => a + b, 0);
  const mb = (n) => (n / 1e6).toFixed(1) + ' MB';
  console.log(`precompressed: ${mb(raw)} -> ${mb(br)} brotli`);
})();
