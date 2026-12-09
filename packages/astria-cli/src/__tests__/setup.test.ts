/**
 * Setup orchestration tests — installs into a temp project without building,
 * and checks the option validation that happens before any native call.
 *
 * Run with: npx tsx src/__tests__/setup.test.ts
 */

import * as fs from 'fs';
import * as os from 'os';
import * as path from 'path';

import { runSetup } from '../commands/setup';

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) passed++;
  else { failed++; console.error(`FAIL: ${message}`); }
}

function tmpDir(prefix: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function testInstallOnly() {
  const root = tmpDir('astria-setup-');
  const result = runSetup(root, { platform: ['claude'], scope: 'project', build: false });
  assert(result.ok, 'setup: install-only succeeds');
  assert(result.installs.length === 1 && result.installs[0].platform === 'claude', 'setup: requested platform installed');
  assert(result.graph === null, 'setup: --no-build reports no graph');
  const settings = JSON.parse(fs.readFileSync(path.join(root, '.claude', 'settings.json'), 'utf8'));
  assert(JSON.stringify(settings.hooks?.SessionStart ?? []).includes('astria hook session-start --managed'), 'setup: SessionStart installed');
  fs.rmSync(root, { recursive: true, force: true });
}

function testValidation() {
  const root = tmpDir('astria-setup-');
  let unknown = false;
  try {
    runSetup(root, { platform: ['not-an-agent'], scope: 'project', build: false });
  } catch (error: any) {
    unknown = String(error?.message || error).includes('Unknown platform');
  }
  assert(unknown, 'setup: unknown platform rejected');

  let allUser = false;
  try {
    runSetup(root, { all: true, scope: 'user', build: false });
  } catch (error: any) {
    allUser = String(error?.message || error).includes('--all is project-only');
  }
  assert(allUser, 'setup: --all with user scope rejected');
  fs.rmSync(root, { recursive: true, force: true });
}

testInstallOnly();
testValidation();

console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
