/**
 * Local usage and platform-detection tests — validates duration parsing,
 * aggregation, JSONL tolerance, and the install-time detection probes.
 *
 * Run with: npx tsx src/__tests__/usage.test.ts
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';

import { appendUsage, parseSince, readUsage, summarize } from '../usage';
import { detectPlatforms } from '../install/detect';

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) passed++;
  else { failed++; console.error(`FAIL: ${message}`); }
}

function tmpDir(prefix: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function testParseSince() {
  assert(parseSince('30s') === 30, 'parseSince: seconds');
  assert(parseSince('30m') === 1800, 'parseSince: minutes');
  assert(parseSince('24h') === 86400, 'parseSince: hours');
  assert(parseSince('7d') === 604800, 'parseSince: days');
  assert(parseSince('0d') === null, 'parseSince: zero rejected');
  assert(parseSince('7w') === null, 'parseSince: unknown unit rejected');
  assert(parseSince('') === null, 'parseSince: empty rejected');
}

function testUsageRoundTrip() {
  const root = tmpDir('astria-usage-');
  assert(readUsage(root).length === 0, 'usage: missing file is empty');
  const now = Date.now() / 1000;
  assert(appendUsage(root, { ts: now - 3600, tool: 'query_graph', ms: 12, stale: false }), 'usage: append succeeds');
  assert(appendUsage(root, { ts: now - 60, tool: 'repo_map', ms: 8 }), 'usage: append succeeds');
  fs.appendFileSync(path.join(root, '.astria', 'usage.jsonl'), 'not json\n');
  const entries = readUsage(root);
  assert(entries.length === 2, 'usage: malformed line skipped');
  assert(entries[0].tool === 'query_graph' && entries[0].stale === false, 'usage: fields survive');
  assert(entries[1].stale === null, 'usage: absent stale is null');

  const summary = summarize(entries, 7200, now);
  assert(summary.total === 2, 'summary: both entries inside window');
  assert(summary.byTool[0].tool === 'query_graph' || summary.byTool[0].tool === 'repo_map', 'summary: tools grouped');
  assert(summary.stale === 0, 'summary: no stale calls');
  assert(Math.round(summary.averageMs) === 10, 'summary: average duration');

  const narrow = summarize(entries, 60, now);
  assert(narrow.total === 1 && narrow.byTool[0].tool === 'repo_map', 'summary: since window filters');
  fs.rmSync(root, { recursive: true, force: true });
}

function testDetect() {
  const home = tmpDir('astria-home-');
  fs.mkdirSync(path.join(home, '.claude'), { recursive: true });
  fs.mkdirSync(path.join(home, '.codex'), { recursive: true });
  const detected = detectPlatforms({ home, pathValue: '', platform: 'linux' });
  assert(detected.includes('claude') && detected.includes('codex'), 'detect: config directories');
  assert(!detected.includes('gemini'), 'detect: absent platform stays out');

  const bin = tmpDir('astria-bin-');
  fs.writeFileSync(path.join(bin, 'gemini'), '');
  const fromPath = detectPlatforms({ home, pathValue: bin, platform: 'linux' });
  assert(fromPath.includes('gemini'), 'detect: executable on PATH');

  const vscodeHome = tmpDir('astria-vscode-');
  fs.mkdirSync(path.join(vscodeHome, '.vscode', 'extensions', 'saoudrizwan.claude-dev-1.0.0'), { recursive: true });
  const vscode = detectPlatforms({ home: vscodeHome, pathValue: '', platform: 'linux' });
  assert(vscode.includes('cline'), 'detect: VS Code extension');

  assert(detectPlatforms({ home: tmpDir('astria-empty-'), pathValue: '', platform: 'linux' }).length === 0, 'detect: empty host');
  fs.rmSync(home, { recursive: true, force: true });
  fs.rmSync(bin, { recursive: true, force: true });
  fs.rmSync(vscodeHome, { recursive: true, force: true });
}

testParseSince();
testUsageRoundTrip();
testDetect();

console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
