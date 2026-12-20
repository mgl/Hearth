#!/usr/bin/env node
// Prints line, function and region coverage per crate as a Markdown table
// (CI appends it to the job summary), and fails when a crate's line coverage
// falls below its floor in perf/coverage.json.
//
//   cargo llvm-cov report --json --summary-only --output-path target/coverage/summary.json
//   node scripts/coverage-report.cjs [summary=target/coverage/summary.json] [floors=perf/coverage.json]
//
// The floors sit a little under the measured values: a pull request that adds
// code without tests, or removes tests, crosses one. Raise them when coverage
// goes up for good.
'use strict';
const fs = require('fs');
const path = require('path');

const summaryPath = process.argv[2] || 'target/coverage/summary.json';
const floorsPath = process.argv[3] || path.join(__dirname, '..', 'perf', 'coverage.json');
const export_ = JSON.parse(fs.readFileSync(summaryPath, 'utf8'));
const floors = JSON.parse(fs.readFileSync(floorsPath, 'utf8')).lines;

const KINDS = ['lines', 'functions', 'regions'];
const zero = () => Object.fromEntries(KINDS.map((k) => [k, { count: 0, covered: 0 }]));
const crates = new Map();
const total = zero();
for (const f of export_.data[0].files) {
  // only the workspace's own sources: crates/<name>/...
  const m = /(?:^|[\\/])crates[\\/]([^\\/]+)[\\/]/.exec(f.filename);
  if (!m) continue;
  const c = crates.get(m[1]) || zero();
  for (const k of KINDS) {
    for (const acc of [c[k], total[k]]) {
      acc.count += f.summary[k].count;
      acc.covered += f.summary[k].covered;
    }
  }
  crates.set(m[1], c);
}

const pct = (s) => (s.count ? (100 * s.covered) / s.count : 100);
const fmt = (s) => `${pct(s).toFixed(1)} %`;
const rows = [];
let failed = 0;
for (const name of [...crates.keys()].sort()) {
  const c = crates.get(name);
  const floor = floors[name];
  const low = floor !== undefined && pct(c.lines) < floor;
  if (low) failed++;
  const icon = floor === undefined ? '' : low ? '❌' : '✅';
  const cells = [icon, `\`${name}\``, fmt(c.lines), `${c.lines.covered} / ${c.lines.count}`, fmt(c.functions), fmt(c.regions)];
  rows.push(`| ${cells.join(' | ')} | ${floor === undefined ? '–' : `≥ ${floor} %`} |`);
}
// a floor for a crate that no longer reports is a mistake in the floors file
const missing = Object.keys(floors).filter((n) => !crates.has(n));
failed += missing.length;

const out = ['### Coverage', ''];
out.push(
  `Lines ${fmt(total.lines)}, functions ${fmt(total.functions)}, regions ${fmt(total.regions)}. ` +
    (failed ? `**${failed} check(s) failed.**` : 'Every crate is at or above its floor.'),
);
out.push('');
out.push('| | Crate | Lines | Covered | Functions | Regions | Floor (lines) |');
out.push('|---|---|---:|---:|---:|---:|---:|');
out.push(...rows);
for (const n of missing) out.push('', `❌ \`${n}\` has a floor but no coverage data.`);
console.log(out.join('\n'));
process.exit(failed ? 1 : 0);
