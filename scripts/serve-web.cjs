#!/usr/bin/env node
// Static server for the browser build, the way it should be hosted:
// the precompressed files (.br, .gz) written by scripts/build-web.sh are
// served with Content-Encoding (about 4x less to download for the wasm),
// wasm as application/wasm (streaming compilation), and every response is
// revalidated (ETag, no-cache) so an update is picked up at once while an
// unchanged file costs a 304 and keeps the browser's compiled-code cache.
//   node scripts/serve-web.cjs [dir=web] [port=8089] [host=127.0.0.1]
// HEARTH_SERVE_LOG=1 logs each request (status, encoding, bytes).
'use strict';
const http = require('http');
const fs = require('fs');
const path = require('path');

const root = path.resolve(process.argv[2] || path.join(__dirname, '..', 'web'));
const port = Number(process.argv[3] || 8089);
const host = process.argv[4] || '127.0.0.1';
const verbose = !!process.env.HEARTH_SERVE_LOG;
const log = (req, status, enc, bytes) =>
  verbose && console.log(`${req.method} ${req.url} ${status} ${enc || '-'} ${bytes}`);

const TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.json': 'application/json',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ttf': 'font/ttf',
};

function resolve(urlPath) {
  let p;
  try {
    p = decodeURIComponent(urlPath.split('?')[0]);
  } catch {
    return null;
  }
  if (p.endsWith('/')) p += 'index.html';
  const full = path.resolve(root, '.' + p);
  // never outside the root
  return full === root || full.startsWith(root + path.sep) ? full : null;
}

function stat(f) {
  try {
    const s = fs.statSync(f);
    return s.isFile() ? s : null;
  } catch {
    return null;
  }
}

http
  .createServer((req, res) => {
    if (req.method !== 'GET' && req.method !== 'HEAD') {
      res.writeHead(405, { Allow: 'GET, HEAD' }).end();
      return;
    }
    const file = resolve(req.url);
    const st = file && stat(file);
    if (!st) {
      res.writeHead(404, { 'Content-Type': 'text/plain' }).end('not found');
      return;
    }
    const accept = String(req.headers['accept-encoding'] || '');
    let body = file;
    let encoding = null;
    for (const [enc, ext] of [['br', '.br'], ['gzip', '.gz']]) {
      const s = new RegExp(`\\b${enc}\\b`).test(accept) && stat(file + ext);
      // a stale compressed copy (older than the file) is ignored
      if (s && s.mtimeMs >= st.mtimeMs) {
        body = file + ext;
        encoding = enc;
        break;
      }
    }
    const bs = body === file ? st : stat(body);
    const etag = `"${bs.size.toString(16)}-${Math.floor(bs.mtimeMs).toString(16)}${encoding ? '-' + encoding : ''}"`;
    const headers = {
      'Content-Type': TYPES[path.extname(file)] || 'application/octet-stream',
      'Cache-Control': 'no-cache',
      ETag: etag,
      Vary: 'Accept-Encoding',
      'X-Content-Type-Options': 'nosniff',
    };
    if (encoding) headers['Content-Encoding'] = encoding;
    if (req.headers['if-none-match'] === etag) {
      log(req, 304, encoding, 0);
      res.writeHead(304, headers).end();
      return;
    }
    headers['Content-Length'] = bs.size;
    log(req, 200, encoding, bs.size);
    res.writeHead(200, headers);
    if (req.method === 'HEAD') {
      res.end();
      return;
    }
    fs.createReadStream(body).pipe(res);
  })
  .listen(port, host, () => console.log(`serving ${root} on http://${host}:${port}/`));
