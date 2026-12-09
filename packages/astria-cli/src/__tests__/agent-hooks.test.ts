/**
 * Agent-hook tests — validates the SessionStart context/dedupe behavior and
 * the Claude plugin hook manifest.
 *
 * Run with: npx tsx src/__tests__/agent-hooks.test.ts
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';

import { buildSessionContext } from '../commands/agent-hooks';

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) passed++;
  else { failed++; console.error(`FAIL: ${message}`); }
}

function tmpDir(prefix: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function testSessionStartWithoutGraph() {
  const root = tmpDir('astria-hook-');
  const session = `s-${Date.now()}-${Math.random()}`;
  const first = buildSessionContext(root, { session_id: session, source: 'startup', cwd: root });
  assert(first !== null && first.includes('astria setup'), 'session-start: guides to setup without a graph');
  const second = buildSessionContext(root, { session_id: session, source: 'startup', cwd: root });
  assert(second === null, 'session-start: same session+source is deduped');
  const compact = buildSessionContext(root, { session_id: session, source: 'compact', cwd: root });
  assert(compact !== null, 'session-start: a different source injects again');
  fs.rmSync(root, { recursive: true, force: true });
}

function testPluginHooksManifest() {
  const manifestPath = path.resolve(__dirname, '..', '..', '..', '..', 'hooks', 'hooks.json');
  assert(fs.existsSync(manifestPath), 'plugin: hooks/hooks.json exists');
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const hooks = manifest.hooks ?? {};
  assert(Array.isArray(hooks.SessionStart) && hooks.SessionStart.length === 1, 'plugin: one SessionStart hook');
  assert(JSON.stringify(hooks.SessionStart).includes('astria hook session-start --managed'), 'plugin: SessionStart runs the CLI hook');
  assert(JSON.stringify(hooks.PreToolUse).includes('astria hook-guard search --managed'), 'plugin: search guard installed');
  assert(JSON.stringify(hooks.PreToolUse).includes('astria hook-guard read --managed'), 'plugin: read guard installed');
  assert(JSON.stringify(hooks.PostToolUse).includes('update'), 'plugin: PostToolUse refreshes the graph');
}

testSessionStartWithoutGraph();
testPluginHooksManifest();

console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
