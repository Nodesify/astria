// Fetch Microsoft's official ONNX Runtime for a Linux target, and lay it
// out for the release build: the library under its soname, with its notices.
//
//   node scripts/fetch-onnxruntime.mjs <x64|arm64> <directory>
//
// The `ort` crate's default is to download its own prebuilt runtime and link
// it statically. That build needs GCC 13's libstdc++ (`_M_replace_cold`), so
// a module carrying it fails to load on Debian 12, Ubuntu 22.04, RHEL 9 and
// anything older — every glibc Linux package from 1.1.1 to 1.7.0. Microsoft's
// official builds need glibc 2.27 and GLIBCXX_3.4.21 and nothing newer. The
// release links them dynamically for the glibc Linux targets
// (`ORT_LIB_LOCATION` and `ORT_PREFER_DYNAMIC_LINK`, which the `ort-sys`
// build script honours ahead of its own download) and ships the library
// beside the module.
//
// The wheels are pinned by SHA-256. The version is the API level the `ort`
// crate in Cargo.lock binds (ort-sys 2.0.0-rc.13 is ONNX Runtime 1.28.0):
// upgrade both together. A runtime of another version fails loudly at the
// install check, which resolves every symbol of the module against it.
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { inflateRawSync } from 'node:zlib';

export const RUNTIME_VERSION = '1.28.0';

export const WHEELS = {
  x64: {
    name: 'onnxruntime-1.28.0-cp311-cp311-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl',
    sha256: 'a166b78ee04f3a37fa1ef82034b6a3ce96d9684e582d4d30b296de83e9998bb5',
  },
  arm64: {
    name: 'onnxruntime-1.28.0-cp311-cp311-manylinux_2_27_aarch64.manylinux_2_28_aarch64.whl',
    sha256: '8d66f9ceb29909c70839e4e4fb3435c7b490050d8f162bd5f3aba4ca01ee517f',
  },
};

// [member of the wheel, name in the package]. The library goes under its
// soname: that is the name the module asks for and the loader looks for
// beside it.
export const MEMBERS = [
  ['onnxruntime/capi/libonnxruntime.so.1.28.0', 'libonnxruntime.so.1'],
  ['onnxruntime/LICENSE', 'ONNX-RUNTIME-LICENSE'],
  ['onnxruntime/ThirdPartyNotices.txt', 'ONNX-RUNTIME-ThirdPartyNotices.txt'],
];
/// The same library under a second name, for the link step only: `ort-sys`
/// links with `-lonnxruntime`, and the linker looks for exactly
/// `lib<name>.so`. This copy never ships.
export const LINK_NAME = 'libonnxruntime.so';
/// What the release puts beside the module: the soname and the notices.
export const SHIPPED = MEMBERS.map(([, name]) => name);

const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

/// `bytes` is what was pinned for `name`, or nothing is written.
export function verifyPinned(bytes, expected, name) {
  const actual = sha256(bytes);
  if (actual !== expected) throw new Error(`${name}: SHA-256 ${actual} is not the pinned ${expected}`);
}

/// One member of a zip archive, inflated. A wheel is an ordinary zip file
/// with no zip64: the central directory is found from the end record, and
/// the member's data from its own local header.
export function zipMember(archive, name) {
  const END = 0x06054b50, ENTRY = 0x02014b50, LOCAL = 0x04034b50;
  // The end record is 22 bytes and may be followed by a comment of up to
  // 65535 bytes.
  let end = -1;
  for (let at = archive.length - 22; at >= Math.max(0, archive.length - 22 - 65535); at--) {
    if (archive.readUInt32LE(at) === END) { end = at; break; }
  }
  if (end < 0) throw new Error('not a zip archive: no end record');
  const count = archive.readUInt16LE(end + 10);
  let at = archive.readUInt32LE(end + 16);
  for (let n = 0; n < count; n++) {
    if (archive.readUInt32LE(at) !== ENTRY) throw new Error('not a zip archive: bad central directory');
    const method = archive.readUInt16LE(at + 10);
    const size = archive.readUInt32LE(at + 20);
    const nameLength = archive.readUInt16LE(at + 28);
    const extraLength = archive.readUInt16LE(at + 30);
    const commentLength = archive.readUInt16LE(at + 32);
    const local = archive.readUInt32LE(at + 42);
    const memberName = archive.subarray(at + 46, at + 46 + nameLength).toString('utf8');
    if (memberName === name) {
      if (archive.readUInt32LE(local) !== LOCAL) throw new Error(`not a zip archive: bad local header for ${name}`);
      const start = local + 30 + archive.readUInt16LE(local + 26) + archive.readUInt16LE(local + 28);
      const data = archive.subarray(start, start + size);
      if (method === 0) return data;
      if (method === 8) return inflateRawSync(data);
      throw new Error(`${name}: unsupported compression ${method}`);
    }
    at += 46 + nameLength + extraLength + commentLength;
  }
  throw new Error(`${name} is not in the archive`);
}

async function download(url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

/// Fetch the runtime for `arch`, verify it, and write its members into
/// `directory`. Returns the library's path. `get` is the fetcher, passed in
/// by the tests.
export async function fetchRuntime(arch, directory, { get = download, wheels = WHEELS, members = MEMBERS, linkName = LINK_NAME, version = RUNTIME_VERSION } = {}) {
  const wheel = wheels[arch];
  if (!wheel) throw new Error(`No ONNX Runtime wheel for "${arch}"; expected one of ${Object.keys(wheels).join(', ')}`);
  const index = JSON.parse((await get(`https://pypi.org/pypi/onnxruntime/${version}/json`)).toString('utf8'));
  const url = index.urls.find(file => file.filename === wheel.name)?.url;
  if (!url) throw new Error(`PyPI lists no ${wheel.name} under onnxruntime ${version}`);
  const archive = await get(url);
  verifyPinned(archive, wheel.sha256, wheel.name);
  const files = members.map(([member, name]) => [name, zipMember(archive, member)]);
  mkdirSync(directory, { recursive: true });
  for (const [name, bytes] of files) writeFileSync(path.join(directory, name), bytes);
  writeFileSync(path.join(directory, linkName), files[0][1]);
  return path.join(directory, members[0][1]);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [arch, directory] = process.argv.slice(2);
  if (!arch || !directory) {
    console.error('Usage: node scripts/fetch-onnxruntime.mjs <x64|arm64> <directory>');
    process.exit(2);
  }
  fetchRuntime(arch, directory)
    .then(library => console.log(`ONNX Runtime ${RUNTIME_VERSION} (${arch}) verified, library at ${library}`))
    .catch(error => {
      console.error(error.message);
      process.exit(1);
    });
}
