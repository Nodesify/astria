import * as fs from 'fs';
import * as path from 'path';

export const cliRelease: string = require('../../package.json').version;

// Inspect package metadata only. Never execute the contents of an editor
// configuration, a Git hook or an untrusted executable discovered on PATH.
export function releaseForEntry(entry?: string): string | undefined {
  if (!entry || !path.isAbsolute(entry) || /^[\\/]{2}/.test(entry)) return;
  try {
    const actual = fs.realpathSync(entry);
    const dir = path.dirname(actual);
    const manifests = path.basename(actual) === 'index.js' && path.basename(dir) === 'dist'
      ? [path.join(dir, '..', 'package.json')]
      : [path.join(dir, 'node_modules', '@nodesify', 'astria', 'package.json'),
         path.join(dir, '..', '@nodesify', 'astria', 'package.json')];
    for (const file of manifests) {
      if (!fs.existsSync(file)) continue;
      const pkg = JSON.parse(fs.readFileSync(file, 'utf8'));
      if (pkg.name === '@nodesify/astria' && typeof pkg.version === 'string') return pkg.version;
    }
  } catch { /* A custom shim cannot be attested just from its name. */ }
}
