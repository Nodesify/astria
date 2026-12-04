#!/usr/bin/env node
// Viewer bundle drift guard: rebuilds the viewer from source with the same
// esbuild options as `packages/viewer`'s build script into a temp file and
// compares the result with the committed bundle the Rust exporter embeds
// (`crates/astria-export/assets/viewer.js`, via include_str!). Source edits
// without a rebuild ship stale interactive HTML exports; this check fails CI
// instead.
//
// The comparison ignores line endings. Git's `core.autocrlf` gives a Windows
// checkout CRLF line endings, and esbuild carries the source's line endings
// into the bundle, so a fresh build there differs from the committed bundle in
// nothing but CR characters. The bundle itself is kept LF in every checkout by
// `.gitattributes`, so that a build on any platform embeds the same bytes.

import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const viewerDir = join(root, 'packages', 'viewer');
const committedBundle = join(root, 'crates', 'astria-export', 'assets', 'viewer.js');

// Same options as packages/viewer's build script — keep the two in sync.
const ESBUILD_ARGS = [
  'src/viewer.ts',
  '--bundle',
  '--minify',
  '--platform=browser',
  '--target=es2020',
];

function resolveEsbuild() {
  // Run esbuild's JS entry through node directly — spawning .cmd shims via
  // execFileSync is blocked on Windows. The workspace hoists deps to the
  // repo root, so both install locations are probed.
  const candidates = [
    join(viewerDir, 'node_modules', 'esbuild', 'bin', 'esbuild'),
    join(root, 'node_modules', 'esbuild', 'bin', 'esbuild'),
  ];
  for (const local of candidates) {
    try {
      execFileSync(process.execPath, [local, '--version'], { stdio: 'pipe' });
      return { cmd: process.execPath, args: [local] };
    } catch {
      // try the next location
    }
  }
  const npx = process.platform === 'win32' ? 'npx.cmd' : 'npx';
  return { cmd: npx, args: ['esbuild'] };
}

/// Whether the committed bundle and a fresh build hold the same bytes once
/// CRLF line endings are reduced to LF.
export function sameViewerBundle(committed, fresh) {
  return withLfEndings(committed) === withLfEndings(fresh);
}

const withLfEndings = (text) => text.replace(/\r\n/g, '\n');

function main() {
  const tmp = mkdtempSync(join(tmpdir(), 'astria-viewer-check-'));
  try {
    const { cmd, args } = resolveEsbuild();
    const rebuilt = join(tmp, 'viewer.js');
    execFileSync(cmd, [...args, ...ESBUILD_ARGS, `--outfile=${rebuilt}`], {
      cwd: viewerDir,
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    const committed = readFileSync(committedBundle, 'utf8');
    const fresh = readFileSync(rebuilt, 'utf8');
    if (!sameViewerBundle(committed, fresh)) {
      console.error(
        'viewer bundle drift: crates/astria-export/assets/viewer.js does not match a fresh build of packages/viewer/src/viewer.ts\n' +
          '  rebuild with: cd packages/viewer && npm run build',
      );
      return 1;
    }
    console.log('viewer bundle in sync with source');
    return 0;
  } catch (err) {
    console.error(`viewer bundle check could not run: ${err.message}`);
    return 1;
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(main());
}
