/**
 * Clipboard fallback chain tests — clipboardy first, then the system tool,
 * then an honest false so the Explorer can offer the text instead.
 *
 * Run with: npx tsx src/__tests__/clipboard.test.ts
 */

import { clipboardTools, writeClipboard } from '../clipboard';

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) passed++;
  else { failed++; console.error(`FAIL: ${message}`); }
}

async function testChain() {
  const calls: string[] = [];
  const run = async (command: string, _args: string[], input: string) => { calls.push(command + ' ' + input); return command !== 'wl-copy'; };
  assert(await writeClipboard('page', { platform: 'win32', run, copy: async () => undefined }) === true, 'chain: clipboardy success skips the system tool');
  assert(calls.length === 0, 'chain: nothing spawned when clipboardy worked');
  assert(await writeClipboard('page', { platform: 'win32', run, copy: async () => { throw new Error('helper exit 1'); } }) === true, 'chain: a clipboardy failure falls back to the system tool');
  assert(calls[0] === 'powershell.exe page', 'chain: Windows uses PowerShell Set-Clipboard');
  assert(await writeClipboard('page', { platform: 'linux', run, copy: async () => { throw new Error('x'); } }) === true, 'chain: Linux tries the next tool after a failure');
  assert(calls.slice(1).join(',') === 'wl-copy page,xclip page', 'chain: wl-copy before xclip');
  const none = async () => false;
  assert(await writeClipboard('page', { platform: 'linux', run: none, copy: async () => { throw new Error('x'); } }) === false, 'chain: every failure resolves false');
  assert(await writeClipboard('page', { platform: 'sunos', run: none, copy: async () => { throw new Error('x'); } }) === false, 'chain: an unknown platform has no tools');
}

function testTools() {
  const windows = clipboardTools('win32')[0];
  assert(windows.command === 'powershell.exe' && windows.args.join(' ').includes('Set-Clipboard') && windows.args.join(' ').includes('UTF8'), 'tools: Windows reads UTF-8 stdin into Set-Clipboard');
  assert(clipboardTools('darwin')[0].command === 'pbcopy', 'tools: macOS uses pbcopy');
  assert(clipboardTools('linux').map(t => t.command).join(',') === 'wl-copy,xclip', 'tools: Linux tries Wayland then X11');
  assert(clipboardTools('freebsd').length === 0, 'tools: other platforms have no fallback');
}

async function main() {
  await testChain();
  testTools();
  console.log(`\n${passed} passed, ${failed} failed`);
  if (failed > 0) process.exit(1);
}
void main();
