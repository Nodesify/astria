/**
 * Caller completeness — `astria affected <symbol> --depth 1` must name every
 * file that calls the symbol. A call edge the resolver leaves unbound points
 * at a name stub instead of the definition, and that caller silently drops
 * out of the blast radius: the answer looks complete and is not.
 *
 * The oracle is a text search over the fixture, the way a user would check by
 * hand: every file with a call site of the symbol is a caller. Each symbol
 * named here is unique in the fixture, so one seed cannot bleed into another.
 * Shapes the resolver does not bind today are listed in KNOWN_GAPS; the test
 * fails when one of them starts binding (move it to `callers`) and when a
 * binding shape regresses into a gap.
 *
 * Runs the COMPILED CLI (dist/index.js + dist/astria.node); skips when dist
 * has not been built. Run with: npx tsx src/__tests__/affected.test.ts
 */

import { spawnSync } from 'child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from 'fs';
import { tmpdir } from 'os';
import { dirname, join, relative, resolve, sep } from 'path';

const cliEntry = resolve(__dirname, '..', '..', 'dist', 'index.js');
const nativeBin = resolve(__dirname, '..', '..', 'dist', 'astria.node');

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

/** One symbol, where it is defined, and the files that call it. */
interface Case {
  symbol: string;
  /** Relative path of the defining file — the one file a call site there does not count. */
  definition: string;
  /** Relative paths of files with a call site. */
  callers: string[];
  /** Relative paths of files that import the definition's file without calling it. */
  importers?: string[];
}

/** Callers the resolver does not bind today, by symbol. Each is in `callers`
 * too: the text search finds it, `affected` must not yet. All three are a
 * member call through an imported module — Go `pkg.Name()`, CommonJS
 * `mod.name()`, Python `from pkg import mod` + `mod.name()` — where the
 * import names a package or file the resolver never connects to its members. */
const KNOWN_GAPS: Record<string, string[]> = {
  GoHelper: ['go/app/main.go'],
  js_helper: ['js/app.js'],
  py_helper: ['py/scripts/other.py'],
};

const CASES: Case[] = [
  {
    symbol: 'helper',
    definition: 'crates/app/src/util.rs',
    callers: [
      'crates/app/src/callers/by_crate.rs',
      'crates/app/src/inner/by_super.rs',
      'crates/core/src/by_crate_name.rs',
    ],
  },
  {
    symbol: 'open_db',
    definition: 'crates/core/src/db.rs',
    callers: [
      'crates/app/src/inner/deep.rs',
      'crates/app/src/callers/by_crate.rs',
      'crates/core/src/callers/by_crate.rs',
    ],
  },
  {
    // A name that only reaches the crate root through `pub use`.
    symbol: 'env_var',
    definition: 'crates/core/src/langs/config.rs',
    callers: ['crates/app/src/callers/by_reexport.rs', 'crates/core/src/langs/calling_super.rs'],
  },
  {
    // A type's method, reached through the re-exported type.
    symbol: 'load_settings',
    definition: 'crates/core/src/langs/config.rs',
    callers: ['crates/app/src/callers/by_type_method.rs'],
  },
  {
    symbol: 'leaf',
    definition: 'crates/app/src/inner/deep.rs',
    callers: ['crates/core/src/by_crate_name.rs'],
  },
  {
    symbol: 'from_mod',
    definition: 'crates/app/src/inner/mod.rs',
    callers: ['crates/app/src/inner/by_super.rs'],
  },
  {
    // NodeNext: `./util.js` names the authored `util.ts`.
    symbol: 'ts_helper',
    definition: 'ts/src/util.ts',
    callers: ['ts/src/app/main.ts'],
    importers: ['ts/src/app/second.ts'],
  },
  {
    symbol: 'py_helper',
    definition: 'py/pkg/mod.py',
    callers: ['py/pkg/app.py', 'py/scripts/other.py'],
  },
  {
    symbol: 'GoHelper',
    definition: 'go/util/util.go',
    callers: ['go/app/main.go'],
  },
  {
    symbol: 'js_helper',
    definition: 'js/util.js',
    callers: ['js/app.js', 'js/direct.js'],
  },
];

const FIXTURE: Record<string, string> = {
  // ---- Rust: two crates, every way a path reaches an item ----
  'crates/core/Cargo.toml': '[package]\nname = "astria-core"\n',
  'crates/core/src/lib.rs': [
    'mod by_crate_name;',
    'mod callers;',
    'pub mod db;',
    'pub mod langs;',
    'pub use langs::config::{env_var, Config};',
    '',
  ].join('\n'),
  'crates/core/src/db.rs': 'pub fn open_db() {}\n',
  'crates/core/src/by_crate_name.rs': 'pub fn run() {\n    astria_app::util::helper();\n    astria_app::inner::deep::leaf();\n}\n',
  'crates/core/src/callers/mod.rs': 'mod by_crate;\n',
  'crates/core/src/callers/by_crate.rs': 'pub fn run() {\n    crate::db::open_db();\n}\n',
  'crates/core/src/langs/mod.rs': 'mod calling_super;\npub mod config;\n',
  'crates/core/src/langs/config.rs': [
    'pub fn env_var() -> u32 { 1 }',
    'pub struct Config;',
    'impl Config {',
    '    pub fn load_settings() -> u32 { 2 }',
    '}',
    '',
  ].join('\n'),
  // `super` from a sibling module is `langs`; `config` is its child.
  'crates/core/src/langs/calling_super.rs': 'pub fn run() {\n    super::config::env_var();\n}\n',

  'crates/app/Cargo.toml': '[package]\nname = "astria-app"\n',
  'crates/app/src/lib.rs': 'mod callers;\npub mod inner;\nmod util;\n',
  'crates/app/src/util.rs': 'pub fn helper() {}\n',
  'crates/app/src/callers/mod.rs': 'mod by_crate;\nmod by_reexport;\nmod by_type_method;\n',
  'crates/app/src/callers/by_crate.rs': 'pub fn run() {\n    crate::util::helper();\n    astria_core::db::open_db();\n}\n',
  'crates/app/src/callers/by_reexport.rs': 'pub fn run() {\n    astria_core::env_var();\n}\n',
  'crates/app/src/callers/by_type_method.rs': 'pub fn run() {\n    astria_core::Config::load_settings();\n}\n',
  'crates/app/src/inner/mod.rs': 'mod by_super;\npub mod deep;\npub fn from_mod() {}\n',
  // `super` from `inner/by_super.rs` is `inner`; twice is the crate root.
  'crates/app/src/inner/by_super.rs': 'pub fn run() {\n    super::super::util::helper();\n    super::from_mod();\n}\n',
  'crates/app/src/inner/deep.rs': 'pub fn leaf() {}\n\npub fn run() {\n    astria_core::db::open_db();\n}\n',

  // ---- TypeScript under NodeNext ----
  'ts/package.json': JSON.stringify({ name: 'ts-fixture', type: 'module' }, null, 2) + '\n',
  'ts/src/util.ts': 'export function ts_helper(): number {\n  return 1;\n}\n',
  'ts/src/app/main.ts': "import { ts_helper } from '../util.js';\n\nexport function run(): number {\n  return ts_helper();\n}\n",
  'ts/src/app/second.ts': "export { ts_helper } from '../util.js';\n",

  // ---- Python ----
  'py/pkg/__init__.py': '',
  'py/pkg/mod.py': 'def py_helper():\n    return 1\n',
  'py/pkg/app.py': 'from pkg.mod import py_helper\n\n\ndef run():\n    return py_helper()\n',
  'py/scripts/other.py': 'from pkg import mod\n\n\ndef run():\n    return mod.py_helper()\n',

  // ---- Go ----
  'go/go.mod': 'module example.com/fixture\n\ngo 1.22\n',
  'go/util/util.go': 'package util\n\nfunc GoHelper() int {\n\treturn 1\n}\n',
  'go/app/main.go': 'package main\n\nimport "example.com/fixture/util"\n\nfunc run() int {\n\treturn util.GoHelper()\n}\n',

  // ---- JavaScript, CommonJS ----
  'js/util.js': 'function js_helper() {\n  return 1;\n}\n\nmodule.exports = { js_helper };\n',
  'js/app.js': "const util = require('./util');\n\nfunction run() {\n  return util.js_helper();\n}\n",
  'js/direct.js': "const { js_helper } = require('./util');\n\nfunction run() {\n  return js_helper();\n}\n",
};

const SOURCE_EXTENSIONS = new Set(['.rs', '.ts', '.py', '.go', '.js']);

function walk(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(path, out);
    } else {
      out.push(path);
    }
  }
  return out;
}

/** Files with a call site of `symbol`: the name right before a `(`, outside its own definition and outside comments. */
function callSites(project: string, case_: Case): string[] {
  const call = new RegExp(`(^|[^A-Za-z0-9_])${case_.symbol}\\s*\\(`);
  const found: string[] = [];
  for (const path of walk(project)) {
    const rel = relative(project, path).split(sep).join('/');
    if (rel === case_.definition || rel.startsWith('.astria/')) continue;
    const dot = path.lastIndexOf('.');
    if (dot < 0 || !SOURCE_EXTENSIONS.has(path.slice(dot))) continue;
    const lines = readFileSync(path, 'utf-8').split(/\r?\n/);
    if (lines.some((line) => call.test(stripComment(line)))) {
      found.push(rel);
    }
  }
  return found.sort();
}

/** Comment text is not a call site. Enough for the fixture: line comments only. */
function stripComment(line: string): string {
  const start = line.search(/\/\/|#/);
  return start < 0 ? line : line.slice(0, start);
}

function main() {
  const tmp = mkdtempSync(join(tmpdir(), 'astria-affected-'));
  const project = join(tmp, 'project');
  for (const [rel, content] of Object.entries(FIXTURE)) {
    const path = join(project, rel);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, content);
  }

  const runCli = (args: string[]) =>
    spawnSync(process.execPath, [cliEntry, ...args], { cwd: project, encoding: 'utf-8', timeout: 120_000 });

  const build = runCli(['run', '.']);
  assert(build.status === 0, `run should exit 0, got ${build.status}: ${String(build.stderr).slice(0, 200)}`);

  interface Hit {
    id: string;
    label: string;
    depth: number;
    relation: string;
    provenance: string;
    viaFile: string;
  }
  interface Envelope {
    seed: string;
    seedLabel: string;
    total: number;
    hits: Hit[];
  }

  /** `viaFile` as a project-relative path with forward slashes. */
  const toRelative = (via: string): string => {
    const absolute = resolve(project, via);
    return relative(project, absolute).split(sep).join('/');
  };

  let gapped = 0;
  let complete = 0;
  for (const case_ of CASES) {
    // 1. The declared truth is the text search's truth.
    const scanned = callSites(project, case_);
    assert(
      JSON.stringify(scanned) === JSON.stringify([...case_.callers].sort()),
      `${case_.symbol}: declared callers must equal the call sites the text search finds ` +
        `(scan: ${scanned.join(', ') || 'none'}; declared: ${case_.callers.join(', ') || 'none'})`,
    );

    // 2. `affected` names every one of them.
    const result = runCli(['affected', case_.symbol, '--graph', '.', '--depth', '1', '--json']);
    if (result.status !== 0) {
      assert(false, `${case_.symbol}: affected should exit 0, got ${result.status}: ${String(result.stderr).slice(0, 200)}`);
      continue;
    }
    const envelope = JSON.parse(String(result.stdout)) as Envelope;
    const reported = new Set(
      envelope.hits
        .filter((hit) => hit.depth === 1 && hit.relation === 'calls')
        .map((hit) => toRelative(hit.viaFile)),
    );
    const gaps = KNOWN_GAPS[case_.symbol] ?? [];
    let symbolComplete = gaps.length === 0;
    for (const caller of case_.callers) {
      const found = reported.has(caller);
      if (gaps.includes(caller)) {
        // A gap that closed leaves the list above claiming a miss there is not.
        assert(!found, `${case_.symbol}: caller ${caller} is now reported — remove it from KNOWN_GAPS`);
        gapped++;
      } else if (!found) {
        assert(false, `${case_.symbol}: caller ${caller} is missing from the blast radius (reported: ${[...reported].join(', ') || 'none'})`);
        symbolComplete = false;
      }
    }
    if (symbolComplete) complete++;

    // 3. Files that only import the definition's file are importers. A file
    //    seed reaches them; a function seed cannot (containment is not an
    //    impact relation).
    for (const importer of case_.importers ?? []) {
      const file = runCli(['affected', case_.definition, '--graph', '.', '--depth', '1', '--json']);
      assert(file.status === 0, `${case_.definition}: affected should exit 0, got ${file.status}: ${String(file.stderr).slice(0, 200)}`);
      if (file.status !== 0) continue;
      const imported = (JSON.parse(String(file.stdout)) as Envelope).hits.some(
        (hit) => hit.depth === 1 && hit.relation === 'imports' && toRelative(hit.viaFile) === importer,
      );
      assert(imported, `${case_.definition}: importer ${importer} is missing from the blast radius`);
    }
  }

  const shapes = CASES.reduce((sum, case_) => sum + case_.callers.length, 0);
  console.log(`\ncaller completeness: ${shapes - gapped}/${shapes} call shapes bound, ${complete}/${CASES.length} symbols complete`);
  console.log(`${passed} passed, ${failed} failed`);
  if (failed > 0) {
    process.exit(1);
  }
}

if (!existsSync(cliEntry) || !existsSync(nativeBin)) {
  console.log('(dist not built - skipping caller-completeness tests; run `npm run build` and `npm run napi:build`)');
} else {
  main();
}
