#!/usr/bin/env node
// Checks benchmark results against perf/baseline.json and prints a Markdown
// report (CI appends it to the job summary).
//
//   node scripts/perf-report.cjs [results-dir=target/perf] [baseline=perf/baseline.json]
//
// Each results file is {"suite": s, "results": {case: {metric: value}}},
// written by the benchmarks (HEARTH_BENCH_DIR). Each baseline entry
// "suite/case/metric" holds a reference value ("ref", for the trend) and a
// hard limit ("max" or "min"). The script exits 1 when a limit is crossed,
// or when a suite that ran lacks a metric the baseline expects.
'use strict';
const fs = require('fs');
const path = require('path');

const dir = process.argv[2] || 'target/perf';
const baselinePath = process.argv[3] || path.join(__dirname, '..', 'perf', 'baseline.json');
const baseline = JSON.parse(fs.readFileSync(baselinePath, 'utf8')).metrics;

const results = new Map();
const suites = new Set();
for (const f of fs.existsSync(dir) ? fs.readdirSync(dir) : []) {
  if (!f.endsWith('.json')) continue;
  const { suite, results: cases } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'));
  suites.add(suite);
  for (const [c, metrics] of Object.entries(cases)) {
    for (const [m, v] of Object.entries(metrics)) results.set(`${suite}/${c}/${m}`, v);
  }
}

const fmt = (v) => (v === null || v === undefined ? '–' : Number.isInteger(v) ? String(v) : v.toFixed(1));
const rows = [];
let failed = 0;
for (const [key, b] of Object.entries(baseline)) {
  const suite = key.split('/')[0];
  if (!suites.has(suite)) continue;
  const v = results.get(key);
  let status = 'ok';
  if (v === undefined || v === null) status = 'missing';
  else if (b.max !== undefined && v > b.max) status = 'over limit';
  else if (b.min !== undefined && v < b.min) status = 'under limit';
  if (status !== 'ok') failed++;
  let trend = '';
  if (typeof v === 'number' && b.ref) {
    const d = (100 * (v - b.ref)) / Math.abs(b.ref);
    trend = `${d >= 0 ? '+' : ''}${d.toFixed(0)}%`;
  }
  const limit = b.max !== undefined ? `≤ ${fmt(b.max)}` : `≥ ${fmt(b.min)}`;
  rows.push(`| ${status === 'ok' ? '✅' : '❌'} | \`${key}\` | ${fmt(v)} | ${fmt(b.ref)} | ${trend} | ${limit} |`);
}

const out = [];
out.push('### Performance');
out.push('');
if (rows.length === 0) {
  out.push(`No results in \`${dir}\`.`);
} else {
  out.push(`Suites: ${[...suites].sort().join(', ')}. ${failed ? `**${failed} check(s) failed.**` : 'All checks passed.'}`);
  out.push('');
  out.push('| | Metric | Value | Reference | Trend | Limit |');
  out.push('|---|---|---:|---:|---:|---:|');
  out.push(...rows);
}
const extra = [...results.keys()].filter((k) => !(k in baseline)).sort();
if (extra.length) {
  out.push('');
  out.push('<details><summary>Other measurements</summary>');
  out.push('');
  for (const k of extra) out.push(`- \`${k}\`: ${fmt(results.get(k))}`);
  out.push('</details>');
}
console.log(out.join('\n'));
process.exit(failed ? 1 : 0);
