#!/usr/bin/env node
// Checks benchmark results against perf/baseline.json and prints a Markdown
// report (CI appends it to the job summary).
//
//   node scripts/perf-report.cjs [results-dir=target/perf] [baseline=perf/baseline.json] [main-results-dir]
//
// Each results file is {"suite": s, "results": {case: {metric: value}}},
// written by the benchmarks (HEARTH_BENCH_DIR). Each baseline entry
// "suite/case/metric" holds a reference value ("ref", for the trend) and a
// hard limit ("max" or "min"). The script exits 1 when a limit is crossed,
// or when a suite that ran lacks a metric the baseline expects.
//
// With a third directory, the results of the latest run on main, each metric
// is also compared with main: a change for the worse of more than
// REGRESSION_PCT is flagged, or INSTRUCTIONS_PCT for instruction counts, which
// do not depend on the runner's speed. This warns and leaves failing to the
// hard limits.
'use strict';
const fs = require('fs');
const path = require('path');

const dir = process.argv[2] || 'target/perf';
const baselinePath = process.argv[3] || path.join(__dirname, '..', 'perf', 'baseline.json');
const mainDir = process.argv[4];
const baseline = JSON.parse(fs.readFileSync(baselinePath, 'utf8')).metrics;
const REGRESSION_PCT = 25;
const INSTRUCTIONS_PCT = 5;
const tolerance = (key) => (key.endsWith('/instructions') ? INSTRUCTIONS_PCT : REGRESSION_PCT);

// "suite/case/metric" -> value, and the suites that ran
function load(d) {
  const results = new Map();
  const suites = new Set();
  for (const f of d && fs.existsSync(d) ? fs.readdirSync(d) : []) {
    if (!f.endsWith('.json')) continue;
    const { suite, results: cases } = JSON.parse(fs.readFileSync(path.join(d, f), 'utf8'));
    suites.add(suite);
    for (const [c, metrics] of Object.entries(cases)) {
      for (const [m, v] of Object.entries(metrics)) results.set(`${suite}/${c}/${m}`, v);
    }
  }
  return { results, suites };
}
const { results, suites } = load(dir);
const main = load(mainDir).results;
const withMain = main.size > 0;

const fmt = (v) => (v === null || v === undefined ? '–' : Number.isInteger(v) ? String(v) : v.toFixed(1));
const pct = (v, ref) => (100 * (v - ref)) / Math.abs(ref);
const signed = (d) => `${d >= 0 ? '+' : ''}${d.toFixed(0)}%`;
const rows = [];
let failed = 0;
let regressed = 0;
for (const [key, b] of Object.entries(baseline)) {
  const suite = key.split('/')[0];
  if (!suites.has(suite)) continue;
  const v = results.get(key);
  let status = 'ok';
  if (v === undefined || v === null) status = 'missing';
  else if (b.max !== undefined && v > b.max) status = 'over limit';
  else if (b.min !== undefined && v < b.min) status = 'under limit';
  if (status !== 'ok') failed++;
  const trend = typeof v === 'number' && b.ref ? signed(pct(v, b.ref)) : '';
  // against main: worse is up for a maximum, down for a minimum
  let vsMain = '';
  const m = main.get(key);
  if (typeof v === 'number' && typeof m === 'number' && m !== 0) {
    const d = pct(v, m);
    const worse = b.max !== undefined ? d : -d;
    vsMain = signed(d);
    if (worse > tolerance(key)) {
      vsMain += ' ⚠️';
      regressed++;
    }
  }
  const limit = b.max !== undefined ? `≤ ${fmt(b.max)}` : `≥ ${fmt(b.min)}`;
  const icon = status === 'ok' ? '✅' : '❌';
  const cells = [icon, `\`${key}\``, fmt(v), ...(withMain ? [fmt(m), vsMain] : []), fmt(b.ref), trend, limit];
  rows.push(`| ${cells.join(' | ')} |`);
}

const out = [];
out.push('### Performance');
out.push('');
if (rows.length === 0) {
  out.push(`No results in \`${dir}\`.`);
} else {
  out.push(`Suites: ${[...suites].sort().join(', ')}. ${failed ? `**${failed} check(s) failed.**` : 'All checks passed.'}`);
  if (withMain) {
    out.push('');
    out.push(
      regressed
        ? `> [!WARNING]\n> ${regressed} metric(s) worse than on main (⚠️) by more than ${REGRESSION_PCT} %, or ${INSTRUCTIONS_PCT} % for instruction counts. CI runners vary in speed, so check timings before merging.`
        : `Compared with the latest run on main: no metric more than ${REGRESSION_PCT} % worse (${INSTRUCTIONS_PCT} % for instruction counts).`,
    );
  }
  out.push('');
  if (withMain) {
    out.push('| | Metric | Value | Main | vs main | Reference | Trend | Limit |');
    out.push('|---|---|---:|---:|---:|---:|---:|---:|');
  } else {
    out.push('| | Metric | Value | Reference | Trend | Limit |');
    out.push('|---|---|---:|---:|---:|---:|');
  }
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
