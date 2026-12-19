/**
 * End-to-end test — runs the COMPILED CLI (dist/index.js + dist/astria.node)
 * against a real fixture project: full pipeline, stats, query, status, and
 * export, all through the actual binary the user installs. Skips when dist
 * has not been built yet (CI builds the native module and the CLI before
 * `npm test`; locally run `npm run build` first).
 *
 * Run with: npx tsx src/__tests__/e2e.test.ts
 */

import { spawnSync } from 'child_process';
import { cpSync, existsSync, mkdtempSync, readFileSync } from 'fs';
import { tmpdir } from 'os';
import { join, resolve } from 'path';

const cliEntry = resolve(__dirname, '..', '..', 'dist', 'index.js');
const nativeBin = resolve(__dirname, '..', '..', 'dist', 'astria.node');
const fixtureDir = resolve(__dirname, '..', '..', '..', '..', 'crates', 'astria-napi', 'tests', 'fixtures', 'python');

// eslint-disable-next-line @typescript-eslint/no-var-requires
const pkg = require('../../package.json');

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

function runCli(args: string[], cwd: string) {
  return spawnSync(process.execPath, [cliEntry, ...args], {
    cwd,
    encoding: 'utf-8',
    timeout: 120_000,
  });
}

if (!existsSync(cliEntry) || !existsSync(nativeBin)) {
  console.log('(dist not built - skipping CLI e2e tests; run `npm run build` and copy astria.node)');
} else if (!existsSync(fixtureDir)) {
  console.log(`(fixture missing: ${fixtureDir} - skipping CLI e2e tests)`);
} else {
  const tmp = mkdtempSync(join(tmpdir(), 'astria-e2e-'));
  const project = join(tmp, 'project');
  cpSync(fixtureDir, project, { recursive: true });

  // 1. Full pipeline through the binary
  const run = runCli(['run', '.'], project);
  assert(run.status === 0, `run should exit 0, got ${run.status}: ${String(run.stderr).slice(0, 200)}`);
  assert(existsSync(join(project, '.astria', 'db.sqlite')), 'run should create .astria/db.sqlite');
  assert(existsSync(join(project, '.astria', 'graph_report.md')), 'run should create graph_report.md');
  assert(existsSync(join(project, '.astria', 'graph.json')), 'run should create graph.json');

  // 2. Incremental run adds nothing on unchanged files
  const rerun = runCli(['update', '.'], project);
  assert(rerun.status === 0, `update should exit 0 on unchanged files`);

  // 3. stats reports the extracted graph
  const stats = runCli(['status', '--stats', '--graph', '.'], project);
  assert(stats.status === 0, `stats should exit 0, got ${stats.status}: ${String(stats.stderr).slice(0, 200)}`);
  const nodeCount = Number((stats.stdout.match(/Nodes: (\d+)/) || [])[1]);
  assert(nodeCount > 0, `stats should report nodes, got "${stats.stdout.split('\n')[0]}"`);

  // 4. query answers a question grounded in the fixture
  const query = runCli(['query', 'sensor record', '--graph', '.', '--budget', '1000'], project);
  assert(query.status === 0, `query should exit 0, got ${query.status}: ${String(query.stderr).slice(0, 200)}`);
  assert(query.stdout.trim().length > 0, 'query should return output for a fixture concept');

  // 5. status reports a healthy graph
  const status = runCli(['status', '--graph', '.'], project);
  assert(status.status === 0, `status should exit 0, got ${status.status}`);
  assert(/healthy|ok/i.test(status.stdout) || status.stdout.length > 0, 'status should print a report');

  // 5a. status --json carries build provenance: which CLI and extraction
  // rules built the graph, plus the mismatch flag a freshness probe reads
  const statusJson = runCli(['status', '--graph', '.', '--json'], project);
  assert(statusJson.status === 0, `status --json should exit 0, got ${statusJson.status}`);
  const provenance = JSON.parse(statusJson.stdout);
  assert(provenance.nodes > 0, 'status --json should report nodes');
  assert(provenance.astriaVersion === pkg.version,
    `status --json should report the building CLI version (${pkg.version}), got ${provenance.astriaVersion}`);
  assert(provenance.extractionHashVersion === provenance.currentExtractionHashVersion,
    'a freshly built graph must not be extraction-outdated');
  assert(provenance.extractionOutdated === false, 'extractionOutdated must be false on a fresh graph');

  // 5b. MCP-parity commands answer from the CLI
  const gods = runCli(['god-nodes', '--graph', '.', '--json'], project);
  assert(gods.status === 0, `god-nodes should exit 0, got ${gods.status}`);
  const godList = JSON.parse(gods.stdout);
  assert(Array.isArray(godList) && godList.length > 0, 'god-nodes --json should list hubs');
  assert(godList[0].degree > 0 && godList[0].label.length > 0, 'each hub needs a label and degree');

  const comms = runCli(['communities', '--graph', '.', '--json'], project);
  assert(comms.status === 0, `communities should exit 0, got ${comms.status}`);
  const communityList = JSON.parse(comms.stdout);
  assert(Array.isArray(communityList.communities) && communityList.communities.length > 0,
    'communities --json should list communities');

  const neighborNode = godList[0].id;
  const nbrs = runCli(['explain', neighborNode, '--graph', '.', '--json'], project);
  assert(nbrs.status === 0, `neighbors should exit 0, got ${nbrs.status}`);
  const neighborObj = JSON.parse(nbrs.stdout);
  assert(neighborObj.id === neighborNode, 'neighbors should answer for the requested node');
  assert(Array.isArray(neighborObj.neighbors), 'neighbors --json should return a neighbor array');

  // 5c. query --json is a machine-readable envelope (counts, cursor, text)
  const queryJson = runCli(['query', 'sensor record', '--graph', '.', '--budget', '1000', '--json'], project);
  assert(queryJson.status === 0, `query --json should exit 0, got ${queryJson.status}`);
  const envelope = JSON.parse(queryJson.stdout);
  assert(envelope.nodeCount > 0, 'query --json should report nodeCount');
  assert(typeof envelope.text === 'string' && envelope.text.length > 0, 'query --json should carry the answer text');
  assert('nextCursor' in envelope && 'graphBuiltAt' in envelope, 'query --json should carry cursor and build facts');

  // 6. export produces valid JSON through the binary
  const outPath = join(tmp, 'export.json');
  const exportJson = runCli(['export', '--graph', '.', '--format', 'json', '--out', outPath], project);
  assert(exportJson.status === 0, `export json should exit 0, got ${exportJson.status}`);
  const parsed = JSON.parse(readFileSync(outPath, 'utf-8'));
  assert(Array.isArray(parsed.nodes) && parsed.nodes.length > 0, 'export json should contain nodes');

  // 6a. cypher export writes an idempotent Neo4j import script
  const cypherPath = join(tmp, 'graph.cypher');
  const exportCypher = runCli(['export', '--graph', '.', '--format', 'cypher', '--out', cypherPath], project);
  assert(exportCypher.status === 0, `export cypher should exit 0, got ${exportCypher.status}`);
  const cypher = readFileSync(cypherPath, 'utf-8');
  assert(cypher.includes('MERGE (n:'), 'cypher export should MERGE nodes');
  assert(cypher.includes('MERGE (a)-[r:'), 'cypher export should MERGE relationships');
  assert(!/Reduction:\s+[0-9.]+x/.test(run.stdout), 'run should leave token benchmarks to explicit benchmark workflows');

  // 6c. an unknown format is rejected, not silently exported as JSON
  // (obsidian is a wiki format, a plausible typo for `wiki --format obsidian`)
  const badPath = join(tmp, 'should-not-exist.json');
  const badFormat = runCli(['export', '--graph', '.', '--format', 'obsidian', '--out', badPath], project);
  assert(badFormat.status !== 0, 'export with unknown format should exit non-zero');
  assert(/json, html, graphml, cypher/.test(String(badFormat.stderr)),
    'unknown-format error should list the valid formats');
  assert(String(badFormat.stderr).includes('wiki --format obsidian'),
    'obsidian export should point at `wiki --format obsidian`');
  assert(!existsSync(badPath), 'rejected export must not write an output file');

  // 6b. wiki writes an agent-crawlable markdown wiki with a valid index
  const wiki = runCli(['export', 'wiki', '--graph', '.'], project);
  assert(wiki.status === 0, `wiki should exit 0, got ${wiki.status}: ${String(wiki.stderr).slice(0, 200)}`);
  const wikiIndex = join(project, '.astria', 'wiki', 'index.md');
  assert(existsSync(wikiIndex), 'wiki should create .astria/wiki/index.md');
  const index = readFileSync(wikiIndex, 'utf-8');
  assert(index.includes('## Communities'), 'wiki index should list communities');
  // every relative link in the index resolves to a real article
  const links = [...index.matchAll(/\]\(([^)]+\.md)\)/g)].map((m) => m[1]);
  assert(links.length > 0, 'wiki index should contain article links');
  for (const link of links) {
    assert(existsSync(join(project, '.astria', 'wiki', link)),
      `wiki index link should resolve: ${link}`);
  }

  // 7. a missing graph fails with a non-zero exit, not a silent success
  const missing = runCli(['status', '--stats', '--graph', join(tmp, 'nowhere')], tmp);
  assert(missing.status !== 0, 'stats on a nonexistent graph should exit non-zero');
  assert(String(missing.stderr).length > 0 || String(missing.stdout).length > 0,
    'stats on a nonexistent graph should print an error');
  assert(!existsSync(join(tmp, 'nowhere', '.astria')),
    'failed stats must not create a .astria directory');

  // 8. the MCP server refuses to serve (or create) a graph that was never built
  const mcpMissing = runCli(['mcp', '--graph', join(tmp, 'nowhere2')], tmp);
  assert(mcpMissing.status !== 0, 'mcp on a nonexistent graph should exit non-zero');
  assert(!existsSync(join(tmp, 'nowhere2', '.astria')),
    'failed mcp must not create a .astria directory');

  console.log(`\n${passed} passed, ${failed} failed`);
  if (failed > 0) {
    process.exit(1);
  }
}
