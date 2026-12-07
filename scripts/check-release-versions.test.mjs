// The release version contract is one script; these tests prove it accepts a
// consistent tree and rejects each copy that drifts.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const script = path.resolve(path.dirname(fileURLToPath(import.meta.url)), 'check-release-versions.mjs');
const VERSION = '9.9.9';
const PLATFORMS = [
  'darwin-arm64', 'darwin-x64', 'linux-arm64-gnu',
  'linux-x64-gnu', 'linux-x64-musl', 'win32-arm64-msvc', 'win32-x64-msvc',
];

function writeJson(root, relative, value) {
  const file = path.join(root, relative);
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, JSON.stringify(value, null, 2) + '\n');
}

function fixture() {
  const root = mkdtempSync(path.join(os.tmpdir(), 'astria-release-'));
  writeJson(root, 'packages/astria-cli/package.json', {
    name: '@nodesify/astria',
    version: VERSION,
    mcpName: 'io.github.Nodesify/astria',
    optionalDependencies: Object.fromEntries(PLATFORMS.map((p) => [`@nodesify/astria-${p}`, VERSION])),
  });
  for (const platform of PLATFORMS) {
    writeJson(root, `packages/astria-cli/npm/${platform}/package.json`, {
      name: `@nodesify/astria-${platform}`,
      version: VERSION,
    });
  }
  writeJson(root, '.claude-plugin/plugin.json', { name: 'astria', version: VERSION });
  writeJson(root, '.claude-plugin/marketplace.json', {
    metadata: { version: VERSION },
    plugins: [{ name: 'astria', version: VERSION }],
  });
  writeJson(root, 'server.json', {
    name: 'io.github.Nodesify/astria',
    version: VERSION,
    packages: [{ registryType: 'npm', identifier: '@nodesify/astria', version: VERSION }],
  });
  writeJson(root, 'package-lock.json', { packages: { 'packages/astria-cli': { version: VERSION } } });
  return root;
}

function run(root) {
  return spawnSync(process.execPath, [script, '--root', root], { encoding: 'utf8' });
}

test('accepts a tree where every copy agrees', () => {
  const root = fixture();
  try {
    const result = run(root);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /release metadata agrees/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('rejects a plugin version that drifted', () => {
  const root = fixture();
  try {
    writeJson(root, '.claude-plugin/plugin.json', { name: 'astria', version: '1.0.0' });
    const result = run(root);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /plugin\.json version 1\.0\.0/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('rejects an optional dependency that did not move with the CLI', () => {
  const root = fixture();
  try {
    const pkgFile = path.join(root, 'packages/astria-cli/package.json');
    const pkg = JSON.parse(readFileSync(pkgFile, 'utf8'));
    pkg.optionalDependencies['@nodesify/astria-linux-x64-gnu'] = '1.8.0';
    writeJson(root, 'packages/astria-cli/package.json', pkg);
    const result = run(root);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /linux-x64-gnu is 1\.8\.0/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
