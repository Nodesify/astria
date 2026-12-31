// npm can expose a version before its CDN serves the actual archive.
// The Homebrew digest must describe the very bytes verified against npm.
import { createHash } from 'node:crypto';
import { setTimeout as sleep } from 'node:timers/promises';
import cli from '../packages/astria-cli/package.json' with { type: 'json' };

const { name, version } = cli;
const registry = 'https://registry.npmjs.org';
const metadata = `${registry}/${name.replace('/', '%2F')}/${version}`;
const url = `${registry}/${name}/-/astria-${version}.tgz`;
const deadline = Date.now() + 12 * 60_000;

async function download(address) {
  const response = await fetch(address, { signal: AbortSignal.timeout(15_000) });
  if (!response.ok) {
    await response.body?.cancel();
    throw new Error(`HTTP ${response.status} for ${address}`);
  }
  return response;
}

async function publishedArchive() {
  while (true) {
    try {
      const manifest = await (await download(metadata)).json();
      if (manifest.name !== name || manifest.version !== version || manifest.dist?.tarball !== url) {
        throw new Error('Published metadata does not match the expected package, version and tarball URL');
      }
      const bytes = Buffer.from(await (await download(url)).arrayBuffer());
      if (bytes.length === 0) throw new Error('Empty npm tarball');
      const integrity = 'sha512-' + createHash('sha512').update(bytes).digest('base64');
      if (integrity !== manifest.dist.integrity) throw new Error('Tarball failed npm integrity verification');
      return bytes;
    } catch (error) {
      if (Date.now() + 10_000 >= deadline) throw error;
      console.warn(`${error.message}. Retrying in 10 seconds.`);
      await sleep(10_000);
    }
  }
}

const archive = await publishedArchive();
const sha = createHash('sha256').update(archive).digest('hex');
console.log(`Verified ${name}@${version} (${archive.length} bytes) against npm dist.integrity.`);
console.log('Paste into Nodesify/homebrew-tap Formula/astria.rb:');
console.log(`  version "${version}"\n  url "${url}"\n  sha256 "${sha}"`);
console.log('Verify with: brew install --build-from-source nodesify/tap/astria');
