/**
 * Compiler-index CLI — `astria scip` registers an index and the next
 * `update` binds call edges to their definitions. Two paths are exercised:
 * an index made elsewhere, imported from the committed fixture (always), and
 * the project's own indexer (only when rust-analyzer is installed).
 *
 * Runs the COMPILED CLI (dist/index.js + dist/astria.node); skips when dist
 * has not been built. Run with: npx tsx src/__tests__/scip.test.ts
 */

import { spawnSync } from 'child_process';
import { cpSync, existsSync, mkdtempSync, rmSync } from 'fs';
import { tmpdir } from 'os';
import { join, resolve } from 'path';
import { DatabaseSync } from 'node:sqlite';

const cliEntry = resolve(__dirname, '..', '..', 'dist', 'index.js');
const nativeBin = resolve(__dirname, '..', '..', 'dist', 'astria.node');
const fixtureDir = resolve(
  __dirname, '..', '..', '..', '..', 'crates', 'astria-ingest', 'tests', 'fixtures', 'scip', 'rust',
);

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) {
    passed++;
  } else {
    failed++;
    console.error(`FAIL: ${message}`);
  }
}

/** Spawn the CLI with an argv array — no shell, so arguments stay arguments. */
function runCli(cwd: string, args: string[], timeout = 120_000) {
  const argv: string[] = [cliEntry];
  for (const arg of args) {
    argv.push(arg);
  }
  return spawnSync('node', argv, { cwd, encoding: 'utf-8', timeout });
}

/** Calls the index resolved: bound edges are RESOLVED at score 0.9. */
function boundCalls(dbPath: string): number {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const row = db
      .prepare(
        "SELECT COUNT(*) AS n FROM edges WHERE relation = 'calls' AND confidence = 'RESOLVED' " +
          'AND confidence_score > 0.89',
      )
      .get() as { n: number };
    return Number(row.n);
  } finally {
    db.close();
  }
}

/** Whether `render_all` calls `Circle`'s `area`, as opposed to any other one. */
function callsCircleArea(dbPath: string): number {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const row = db
      .prepare(
        "SELECT COUNT(*) AS n FROM edges WHERE relation = 'calls' AND source GLOB '*::render_all' " +
          "AND target GLOB '*_Circle::area'",
      )
      .get() as { n: number };
    return Number(row.n);
  } finally {
    db.close();
  }
}

function copyFixture(to: string): void {
  cpSync(fixtureDir, to, { recursive: true });
}

function main() {
  const tmp = mkdtempSync(join(tmpdir(), 'astria-scip-'));

  // 1. An index made elsewhere: register it, then update binds with it.
  {
    const project = join(tmp, 'imported');
    copyFixture(project);
    const dbPath = join(project, '.astria', 'db.sqlite');

    const run = runCli(project, ['run', '.']);
    assert(run.status === 0, `run should exit 0, got ${run.status}: ${String(run.stderr).slice(0, 300)}`);
    assert(boundCalls(dbPath) === 0, 'without an index nothing is bound');

    const missing = runCli(project, ['scip', '.', '--import', 'nope.scip']);
    assert(missing.status !== 0, 'importing a missing index should exit non-zero');
    assert(String(missing.stderr).includes('nope.scip'), 'the error should name the missing index');

    const imported = runCli(project, ['scip', '.', '--import', 'index.scip', '--json']);
    assert(imported.status === 0, `scip --import should exit 0, got ${imported.status}: ${String(imported.stderr).slice(0, 300)}`);
    const registration = JSON.parse(String(imported.stdout));
    assert(typeof registration.id === 'string' && registration.id.length === 16, 'registration should name a 16-hex id');
    assert(registration.tool === 'rust-analyzer', `the fixture index is rust-analyzer's, got ${registration.tool}`);
    assert(registration.documents === 2, `the fixture index covers 2 documents, got ${registration.documents}`);
    assert(registration.replaced === null, 'the first registration replaces nothing');

    const update = runCli(project, ['update', '.']);
    assert(update.status === 0, `update should exit 0, got ${update.status}`);
    assert(String(update.stderr).includes('bound 4 call(s)'),
      `update should report the binding pass: ${String(update.stderr).slice(0, 300)}`);
    assert(boundCalls(dbPath) === 4, `four calls should be RESOLVED at 0.9, got ${boundCalls(dbPath)}`);
    assert(callsCircleArea(dbPath) === 1, 'render_all should call Circle::area, not any other area');

    // --list reports the index and what the last build bound through it.
    const listed = runCli(project, ['scip', '.', '--list', '--json']);
    assert(listed.status === 0, 'scip --list should exit 0');
    const indexes = JSON.parse(String(listed.stdout));
    assert(Array.isArray(indexes) && indexes.length === 1, 'one index should be registered');
    assert(indexes[0].id === registration.id, 'the listed id should match the registration');
    assert(indexes[0].stale === 0, 'nothing changed since indexing');
    assert(indexes[0].binding && indexes[0].binding.callsBound === 4, 'the last build should have bound 4 calls');

    // status carries the compiler-index section.
    const status = runCli(project, ['status', '--graph', '.']);
    assert(status.status === 0, `status should exit 0, got ${status.status}`);
    assert(status.stdout.includes('Compiler indexes: 1 registered'), 'status should list the compiler index');

    // Removing the index republishes without it.
    const removed = runCli(project, ['scip', '.', '--remove', registration.id]);
    assert(removed.status === 0, `scip --remove should exit 0, got ${removed.status}`);
    const updateAfter = runCli(project, ['update', '.']);
    assert(updateAfter.status === 0, 'update after removal should exit 0');
    assert(boundCalls(dbPath) === 0, 'no call should stay bound after the index is removed');

    const empty = runCli(project, ['scip', '.', '--list']);
    assert(empty.stdout.includes('No compiler indexes are registered'), 'an empty store should say so');
  }

  // 2. The project's own indexer, when the toolchain has one.
  const rustAnalyzer = spawnSync('rust-analyzer', ['--version'], { encoding: 'utf-8' });
  if (rustAnalyzer.status !== 0) {
    console.log('(rust-analyzer not installed - skipping the generate path)');
  } else {
    const project = join(tmp, 'generated');
    copyFixture(project);
    rmSync(join(project, 'index.scip'));
    const run = runCli(project, ['run', '.']);
    assert(run.status === 0, 'run should exit 0 before generating');
    const generated = runCli(project, ['scip', '.', '--json'], 300_000);
    assert(generated.status === 0, `scip should generate an index, got ${generated.status}: ${String(generated.stderr).slice(0, 300)}`);
    if (generated.status === 0) {
      const registration = JSON.parse(String(generated.stdout));
      assert(registration.id.length === 16, 'the generated index should be registered');
      assert(registration.seconds > 0, 'a generated index records how long it took');
      const update = runCli(project, ['update', '.']);
      assert(update.status === 0, 'update should exit 0 after generating');
      assert(boundCalls(join(project, '.astria', 'db.sqlite')) === 4,
        'the generated index should bind the same four calls');
    }
  }

  rmSync(tmp, { recursive: true, force: true });
  console.log(`\n${passed} passed, ${failed} failed`);
  if (failed > 0) {
    process.exit(1);
  }
}

if (!existsSync(cliEntry) || !existsSync(nativeBin)) {
  console.log('(dist not built - skipping compiler-index CLI tests; run `npm run build` and `npm run napi:build`)');
} else if (!existsSync(fixtureDir)) {
  console.log(`(fixture missing: ${fixtureDir} - skipping compiler-index CLI tests)`);
} else {
  main();
}
