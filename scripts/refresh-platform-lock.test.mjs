// Tests for refresh-platform-lock.mjs: node --test "scripts/*.test.mjs"
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { refresh } from './refresh-platform-lock.mjs';

const OLD = {
  version: '1.7.0',
  resolved: 'https://registry.npmjs.org/@nodesify/astria-linux-x64-gnu/-/astria-linux-x64-gnu-1.7.0.tgz',
  integrity: 'sha512-old',
  cpu: ['x64'], engines: { node: '>=22' }, license: 'MIT', optional: true, os: ['linux'], libc: ['glibc'],
};
const NEW = {
  version: '1.7.1',
  resolved: 'https://registry.npmjs.org/@nodesify/astria-linux-x64-gnu/-/astria-linux-x64-gnu-1.7.1.tgz',
  integrity: 'sha512-new',
  cpu: ['x64'], os: ['linux'], libc: ['glibc'],
};
const other = { version: '9.9.9', resolved: 'https://registry.npmjs.org/commander/-/commander-9.9.9.tgz', integrity: 'sha512-kept', dev: true };
const lock = () => ({
  name: 'astria', lockfileVersion: 3, requires: true,
  packages: {
    '': { name: 'astria', devDependencies: { commander: '^9' } },
    'node_modules/commander': { ...other },
    'packages/astria-cli': { name: '@nodesify/astria', version: '1.7.1', optionalDependencies: { '@nodesify/astria-linux-x64-gnu': '1.7.1' } },
    'packages/astria-cli/node_modules/@nodesify/astria-linux-x64-gnu': { ...OLD },
  },
});

test('a published platform package moves its entry and touches nothing else', () => {
  const before = lock();
  const after = lock();
  const changes = refresh(after, { '@nodesify/astria-linux-x64-gnu': '1.7.1' }, () => NEW);
  const entry = after.packages['packages/astria-cli/node_modules/@nodesify/astria-linux-x64-gnu'];
  assert.equal(entry.version, '1.7.1');
  assert.equal(entry.resolved, NEW.resolved);
  assert.equal(entry.integrity, 'sha512-new');
  // The platform tags that decide which Linux variant npm installs survive:
  // dropping them is what npm 10's --package-lock-only does.
  assert.deepEqual(entry.libc, ['glibc']);
  assert.deepEqual(entry.cpu, ['x64']);
  assert.deepEqual(entry.os, ['linux']);
  assert.equal(entry.optional, true);
  assert.deepEqual(entry.engines, { node: '>=22' });
  assert.deepEqual(after.packages['node_modules/commander'], other);
  assert.deepEqual(after.packages['packages/astria-cli'], before.packages['packages/astria-cli']);
  assert.deepEqual(after.packages[''], before.packages['']);
  assert.deepEqual(changes, ['@nodesify/astria-linux-x64-gnu: 1.7.1']);
});

test('the platform tags come from the registry when the entry has none', () => {
  const after = lock();
  const key = 'packages/astria-cli/node_modules/@nodesify/astria-linux-x64-gnu';
  delete after.packages[key].libc;
  delete after.packages[key].os;
  refresh(after, { '@nodesify/astria-linux-x64-gnu': '1.7.1' }, () => NEW);
  assert.deepEqual(after.packages[key].libc, ['glibc']);
  assert.deepEqual(after.packages[key].os, ['linux']);
});

test('a version the registry does not have, or does not have as asked, is refused', () => {
  assert.throws(() => refresh(lock(), { '@nodesify/astria-linux-x64-gnu': '1.7.1' }, () => null),
    /@nodesify\/astria-linux-x64-gnu@1\.7\.1 is not on the registry yet/);
  // Served a different version under the same request.
  assert.throws(() => refresh(lock(), { '@nodesify/astria-linux-x64-gnu': '1.7.1' }, () => ({ ...NEW, version: '1.7.0' })), /is not what the CLI depends on/);
  // Served a tarball that is not of that version.
  assert.throws(() => refresh(lock(), { '@nodesify/astria-linux-x64-gnu': '1.7.1' }, () => ({ ...NEW, resolved: OLD.resolved })), /is not what the CLI depends on/);
});

test('a dependency with no lockfile entry is refused by name', () => {
  assert.throws(() => refresh(lock(), { '@nodesify/astria-linux-riscv64-gnu': '1.7.1' }, () => null),
    /The lockfile has no entry for @nodesify\/astria-linux-riscv64-gnu\./);
});
