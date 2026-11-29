// Refresh the root lockfile's entries for the platform packages once a
// release has published them.
//
//   node scripts/refresh-platform-lock.mjs
//
// A release bumps the CLI's version and its optionalDependencies before the
// tag. The platform packages do not exist yet at that point, so their
// lockfile entries necessarily stay one version behind — `npm ci` would
// fail before anything was published otherwise. Once they are on npm the
// entries have to follow, or it fails after: `npm ci` rejects a lockfile
// whose platform entries do not satisfy the CLI's dependencies. v1.7.0's
// publish job stopped on exactly that.
//
// Letting npm redo the lockfile is not the answer: npm 10's
// `--package-lock-only` drops the `libc` field from every platform entry,
// and without it npm installs the glibc variant of the Linux package on
// Alpine. So only what the registry says about each platform package is
// written — its version, where it is, its checksum and its platform tags —
// and nothing else in the lockfile is touched.
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REGISTRY = 'https://registry.npmjs.org';
// [lockfile field, field of what `npm view` returns]
const FIELDS = [['version', 'version'], ['resolved', 'resolved'], ['integrity', 'integrity'], ['cpu', 'cpu'], ['os', 'os'], ['libc', 'libc']];

/// Move each platform package's lockfile entry to the published version.
/// `view(name, version)` returns what the registry has for that exact
/// version, or null when it has nothing. Returns one line per package.
export function refresh(lock, dependencies, view) {
  const entries = lock.packages;
  const changes = [];
  for (const [name, version] of Object.entries(dependencies)) {
    const key = Object.keys(entries).find(k => k === `node_modules/${name}` || k.endsWith(`/node_modules/${name}`));
    if (!key) throw new Error(`The lockfile has no entry for ${name}.`);
    const published = view(name, version);
    if (!published || published.version !== version || typeof published.integrity !== 'string' || !published.resolved?.endsWith(`-${version}.tgz`)) {
      throw new Error(`${name}@${version} is not on the registry yet, or is not what the CLI depends on.`);
    }
    const entry = entries[key];
    for (const [field, source] of FIELDS) {
      // Assigned in place: a field that is already there keeps its position,
      // so the lockfile changes only in what the release changed.
      if (published[source] !== undefined) entry[field] = published[source];
    }
    changes.push(`${name}: ${entry.version}`);
  }
  return changes;
}

/// What the registry has for one exact version of one package, as the
/// lockfile spells it. Null when there is no such version.
export function fromRegistry(name, version, { registry = REGISTRY, run = spawnSync } = {}) {
  const args = ['view', `${name}@${version}`, 'version', 'dist.tarball', 'dist.integrity', 'cpu', 'os', 'libc', '--json', '--registry', registry];
  // npm is a batch file on Windows: run it with the Node that runs this.
  // npm_execpath is set inside npm scripts; outside them, npm ships beside
  // the Node it was installed with.
  const npmCli = process.env.npm_execpath || path.join(path.dirname(process.execPath), 'node_modules', 'npm', 'bin', 'npm-cli.js');
  const result = process.platform === 'win32'
    ? run(process.execPath, [npmCli, ...args], { encoding: 'utf8' })
    : run('npm', args, { encoding: 'utf8' });
  if (result.error || result.status !== 0) return null;
  const records = JSON.parse(result.stdout);
  // Asked for by name, the fields come back flat: "dist.tarball", not
  // dist: { tarball }.
  const record = Array.isArray(records) ? records[0] : records;
  if (!record?.['dist.tarball'] || !record?.['dist.integrity']) return null;
  return {
    version: record.version,
    resolved: record['dist.tarball'],
    integrity: record['dist.integrity'],
    cpu: record.cpu,
    os: record.os,
    libc: record.libc,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const file = path.join(repo, 'package-lock.json');
  const { optionalDependencies } = JSON.parse(readFileSync(path.join(repo, 'packages', 'astria-cli', 'package.json'), 'utf8'));
  const lock = JSON.parse(readFileSync(file, 'utf8'));
  let changes;
  try {
    changes = refresh(lock, optionalDependencies, fromRegistry);
  } catch (error) {
    // Nothing has been written: the lockfile is as it was.
    console.error(error.message);
    process.exit(1);
  }
  writeFileSync(file, JSON.stringify(lock, null, 2) + '\n');
  for (const change of changes) console.log(`lockfile: ${change}`);
}
