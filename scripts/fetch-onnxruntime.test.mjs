// Tests for fetch-onnxruntime.mjs: node --test "scripts/*.test.mjs"
//
// The script runs inside the release build, with network access. What is
// exercised here is everything around the download: the pinned checksum is
// enforced before any file is written, and a wheel's members are read
// correctly.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { crc32, deflateRawSync } from 'node:zlib';
import { fetchRuntime, verifyPinned, zipMember, MEMBERS, RUNTIME_VERSION, WHEELS, LINK_NAME, SHIPPED } from './fetch-onnxruntime.mjs';

function sandbox(t) {
  const dir = mkdtempSync(path.join(tmpdir(), 'astria-ort-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

// A zip archive of [name, contents, deflated] members, as a wheel is laid
// out: local headers, then the central directory, then the end record.
function zip(members) {
  const parts = [];
  const directory = [];
  let offset = 0;
  for (const [name, contents, deflated] of members) {
    const nameBytes = Buffer.from(name);
    const data = deflated ? deflateRawSync(contents) : contents;
    const method = deflated ? 8 : 0;
    const header = Buffer.alloc(30);
    header.writeUInt32LE(0x04034b50, 0);
    header.writeUInt16LE(20, 4);
    header.writeUInt16LE(method, 8);
    header.writeUInt32LE(crc32(contents), 14);
    header.writeUInt32LE(data.length, 18);
    header.writeUInt32LE(contents.length, 22);
    header.writeUInt16LE(nameBytes.length, 26);
    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(20, 4);
    entry.writeUInt16LE(20, 6);
    entry.writeUInt16LE(method, 10);
    entry.writeUInt32LE(crc32(contents), 16);
    entry.writeUInt32LE(data.length, 20);
    entry.writeUInt32LE(contents.length, 24);
    entry.writeUInt16LE(nameBytes.length, 28);
    entry.writeUInt32LE(offset, 42);
    parts.push(header, nameBytes, data);
    directory.push(entry, nameBytes);
    offset += header.length + nameBytes.length + data.length;
  }
  const central = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(members.length, 8);
  end.writeUInt16LE(members.length, 10);
  end.writeUInt32LE(central.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

// What the script should get for a wheel whose bytes are `archive`.
function serving(archive, name = 'runtime.whl') {
  const urls = [{ filename: name, url: `https://example.test/${name}` }];
  return async url => Buffer.from(url.endsWith('/json') ? JSON.stringify({ urls }) : archive);
}

test('the pinned table agrees with the runtime version', () => {
  assert.match(RUNTIME_VERSION, /^\d+\.\d+\.\d+$/);
  assert.equal(MEMBERS[0][0], `onnxruntime/capi/libonnxruntime.so.${RUNTIME_VERSION}`);
  for (const arch of Object.keys(WHEELS)) {
    assert.ok(WHEELS[arch].name.startsWith(`onnxruntime-${RUNTIME_VERSION}-`), `${arch}: wheel name carries the version`);
    assert.match(WHEELS[arch].sha256, /^[0-9a-f]{64}$/, `${arch}: SHA-256 is pinned`);
  }
  // The library is shipped under its soname: the name the loader looks for.
  assert.equal(MEMBERS[0][1], 'libonnxruntime.so.1');
});

test('a pinned digest passes, another is refused by name', () => {
  const bytes = Buffer.from('wheel');
  const digest = sha256(bytes);
  assert.doesNotThrow(() => verifyPinned(bytes, digest, 'runtime.whl'));
  assert.throws(() => verifyPinned(bytes, '0'.repeat(64), 'runtime.whl'), error =>
    error.message.includes('runtime.whl') && error.message.includes(digest) && error.message.includes('0'.repeat(64)));
});

test('a wheel\'s members are read, deflated or stored', () => {
  const big = Buffer.alloc(200000, 7);
  const archive = zip([
    ['onnxruntime/capi/libonnxruntime.so.1.28.0', big, true],
    ['onnxruntime/LICENSE', Buffer.from('MIT'), true],
    ['stored.txt', Buffer.from('kept as is'), false],
  ]);
  assert.deepEqual(zipMember(archive, 'onnxruntime/LICENSE'), Buffer.from('MIT'));
  assert.deepEqual(zipMember(archive, 'stored.txt'), Buffer.from('kept as is'));
  assert.equal(zipMember(archive, 'onnxruntime/capi/libonnxruntime.so.1.28.0').length, big.length);
  assert.throws(() => zipMember(archive, 'onnxruntime/missing'), /missing is not in the archive/);
  assert.throws(() => zipMember(Buffer.from('not a zip file at all'), 'x'), /not a zip archive/);
});

test('the runtime is written under its package names', async t => {
  const dir = path.join(sandbox(t), 'ort');
  const archive = zip(MEMBERS.map(([name], n) => [name, Buffer.from(`member ${n}`), true]));
  const library = await fetchRuntime('x64', dir, { get: serving(archive), wheels: { x64: { name: 'runtime.whl', sha256: sha256(archive) } } });
  assert.equal(library, path.join(dir, 'libonnxruntime.so.1'));
  assert.deepEqual(readdirSync(dir).sort(), [...SHIPPED, LINK_NAME].sort());
  assert.equal(readFileSync(path.join(dir, 'ONNX-RUNTIME-LICENSE'), 'utf8'), 'member 1');
  // The linker asks for `libonnxruntime.so`; it gets the library itself.
  assert.deepEqual(readFileSync(path.join(dir, LINK_NAME)), readFileSync(library));
});

test('a wheel that is not what was pinned writes nothing', async t => {
  const dir = path.join(sandbox(t), 'ort');
  const archive = zip(MEMBERS.map(([name], n) => [name, Buffer.from(`member ${n}`), true]));
  await assert.rejects(
    fetchRuntime('x64', dir, { get: serving(archive), wheels: { x64: { name: 'runtime.whl', sha256: 'f'.repeat(64) } } }),
    /runtime\.whl: SHA-256 .* is not the pinned f{64}/,
  );
  assert.equal(existsSync(dir), false);
});

test('a target with no wheel, or a wheel the index does not list, is refused', async t => {
  const dir = sandbox(t);
  await assert.rejects(fetchRuntime('riscv64', dir, { get: serving(Buffer.alloc(0)) }), /No ONNX Runtime wheel for "riscv64"; expected one of x64, arm64/);
  await assert.rejects(
    fetchRuntime('x64', dir, { get: serving(Buffer.alloc(0), 'another.whl'), wheels: { x64: { name: 'runtime.whl', sha256: '0'.repeat(64) } } }),
    /PyPI lists no runtime\.whl under onnxruntime 1\.28\.0/,
  );
});
