/**
 * Explorer presentation tests — page splitting (evidence vs. source excerpts)
 * and the one-line result menu summary.
 *
 * Run with: npx tsx src/__tests__/explore-view.test.ts
 */

import { pageSummary, reviewSummary, reviewSymbols, splitPage, symbolDetail, withLocation, type Review } from '../explore-view';
import type { ChangeConsumer, ChangedDeclaration } from '../commands/change-review';

let passed = 0;
let failed = 0;

function assert(condition: boolean, message: string) {
  if (condition) passed++;
  else { failed++; console.error(`FAIL: ${message}`); }
}

// Shape mirrors an `astria context <symbol> --view source` page.
const page = [
  '# source freshness: fresh',
  'Definition open_db() @ crates/astria-core/src/db.rs:325 | incoming edit context depth 2',
  'Partial or unknown extraction in 14/372 indexed code files.',
  'Code · hop 1 · calls RESOLVED',
  'crates/astria-mcp/src/http.rs',
  '  502 handle_message_for_db()',
  '(continuation: cursor 18, 56 remaining)',
  '@crates/astria-core/src/db.rs:324-326 [8ed2c68ac3b6219c:324-326]',
  '  324 | ',
  '  325 | pub fn open_db(path: &std::path::Path) -> Result<Connection> {',
  '  326 |     let conn = Connection::open(path)?;',
  '@crates/astria-mcp/src/http.rs:501-503 [de7c4ca3f214eb49:501-503]',
  '  501 | fn handle_message_for_db(db_path: &std::path::Path, msg: &Value) -> Option<Value> {',
  '  502 |     let db = match astria_core::open_db(db_path) {',
  '  503 |         Ok(db) => db,',
  '',
].join('\n');

function testSplit() {
  const { body, excerpts } = splitPage(page);
  assert(body.startsWith('# source freshness: fresh\nDefinition open_db()'), 'split: header stays on the page');
  assert(body.includes('  502 handle_message_for_db()'), 'split: callers stay on the page');
  assert(body.includes('(continuation: cursor 18, 56 remaining)'), 'split: continuation stays on the page');
  assert(!body.includes('pub fn open_db'), 'split: source code is hidden from the page');
  assert(body.endsWith('\n') && !body.endsWith('\n\n'), 'split: body ends with a single newline');
  assert(excerpts.length === 8, `split: two excerpts with three lines each (got ${excerpts.length})`);
  assert(excerpts[0].startsWith('@crates/astria-core/src/db.rs:324-326 ['), 'split: excerpt keeps its handle header');
  assert(excerpts[4].startsWith('@crates/astria-mcp/src/http.rs:501-503 ['), 'split: second excerpt follows the first');
  assert(excerpts.at(-1) === '  503 |         Ok(db) => db,', 'split: last source line kept');

  const compact = splitPage('# source freshness: fresh\nCode · hop 1 · calls RESOLVED\ncrates/x.rs\n  1 f()\n');
  assert(compact.excerpts.length === 0 && compact.body === '# source freshness: fresh\nCode · hop 1 · calls RESOLVED\ncrates/x.rs\n  1 f()\n', 'split: page without source is unchanged');
}

function testNotesStayVisible() {
  const { body, excerpts } = splitPage(page + 'Source already shown.\n1 source file(s) could not be verified or read within limits.\n');
  assert(excerpts.length === 8, 'split: notes are not counted as excerpts');
  assert(body.includes('Source already shown.'), 'split: skip notes stay visible');
  assert(body.includes('1 source file(s) could not be verified'), 'split: unreadable-file notes stay visible');
  assert(body.indexOf('Source already shown.') < body.indexOf('1 source file(s)'), 'split: notes keep their order');

  // A line starting with @ that is not an excerpt header is page content.
  const literal = splitPage('Search\n@decorator\n  1 f()\n');
  assert(literal.excerpts.length === 0, 'split: non-excerpt @ line does not split the page');
}

function testSummary() {
  const node = (label: string, file: string, line: number | null, reason = 'target') => ({ label, sourceFile: file, sourceLine: line, retrievalReason: reason });
  const base = { route: 'context', renderedTokens: 660, suppressedLines: 0, freshness: { status: 'fresh' } };
  assert(pageSummary({ ...base, nodes: [node('open_db()', 'crates/astria-core/src/db.rs', 325)] }, 700)
    === 'open_db() @ crates/astria-core/src/db.rs:325 · fresh · 660 / 700 tokens', 'summary: target, location, freshness, tokens');
  assert(pageSummary({ ...base, nodes: [node('seed_repo()', 'crates/astria-napi/src/global.rs', 903)] }, 700)
    === 'seed_repo() @ global.rs:903 · fresh · 660 / 700 tokens', 'summary: long locations shrink to the file name');
  assert(pageSummary({ ...base, nodes: [], route: 'search', freshness: null }, 700)
    === 'Search · 660 / 700 tokens', 'summary: no target falls back to the route label');
  assert(pageSummary({ ...base, nodes: [node('f()', 'a.rs', null)] }, 700)
    === 'f() @ a.rs · fresh · 660 / 700 tokens', 'summary: missing line still shows the file');
  assert(pageSummary({ ...base, suppressedLines: 4, nodes: [node('f()', 'a.rs', 1)] }, 700)
    === 'f() @ a.rs:1 · fresh · 660 / 700 tokens · 4 repeated lines skipped', 'summary: skipped source is called out');
  assert(pageSummary({ ...base, nodes: [node('f()', 'a.rs', 1, 'score 0.9')], route: 'callers' }, 700)
    .startsWith('Callers · '), 'summary: a hit is not presented as the target');
}

function testLocation() {
  assert(withLocation('open_db()', 'crates/astria-core/src/db.rs', 325) === 'open_db()  db.rs:325', 'location: short file and line on every row');
  assert(withLocation('seed_repo()', 'crates/astria-napi/src/global.rs', null) === 'seed_repo()  global.rs', 'location: missing line still shows the file');
  const long = 'absolute_and_unc_spellings_are_refused_before_any_lookup_here()';
  assert(withLocation(long, 'crates/astria-napi/tests/merge.rs', 12) === long, 'location: long names keep the row to themselves');
}

// Shape mirrors `astria risk --json` for a working-tree review.
const site = (relation: string, file: string, line: number) => ({ relation, file, line, from: 'a', to: 'b', evidence: 'RESOLVED' });
const declaration = (id: string, label: string, line: number, change: string, snapshot: 'before' | 'after' = 'after'): ChangedDeclaration =>
  ({ id, label, file: 'src/explore.ts', line, endLine: line + 4, kind: 'function', snapshot, change, owners: [], ownerSource: null });
const consumer = (id: string, label: string, changedId: string, isTest: boolean, relationship: ChangeConsumer['relationship'] = 'current'): ChangeConsumer => ({
  id, label, file: 'src/explore.ts', line: 10, snapshot: 'after', changedId, depth: 1, evidence: 'RESOLVED', stillPresent: true, isTest,
  owners: [], ownerSource: null, relationship, directSites: [site('calls', 'src/explore.ts', 158)], path: [],
});
const review: Review = {
  status: 'partial', scope: 'working-tree', coverageComplete: false,
  coverageIssues: ["after: 52 unresolved call(s) share the changed name 'walk' and may be missing from the caller list", 'after: README.md: change has no structural dependency model'],
  baselineIssues: ['crates/x.rs: excluded by revision .astriaignore'],
  changedFiles: [{ status: 'M', oldPath: 'src/explore.ts', newPath: 'src/explore.ts' }],
  declarations: [
    { ...declaration('f1', 'explore.ts', 1, 'modified'), kind: 'file' },
    declaration('d1', 'browse()', 164, 'modified'), declaration('d1', 'browse()', 105, 'modified', 'before'),
    declaration('d2', 'walk()', 50, 'added'), declaration('d2c', '{closure#1}()', 51, 'added'),
    declaration('d3', 'validate()', 252, 'removed', 'before'),
  ],
  consumers: [
    consumer('c1', 'index.ts', 'd1', false), consumer('c1', 'index.ts', 'd1', false),
    consumer('c2', 'testBrowse()', 'd1', true), consumer('c3', 'oldCaller()', 'd1', false, 'previous'),
    consumer('c4', 'caller()', 'd2', false),
  ],
  impacted: 4, testConsumers: 1, text: '# Change review',
};

function testReview() {
  const symbols = reviewSymbols(review);
  assert(symbols.map(d => d.label).join(',') === 'walk(),browse(),validate()', 'review: file nodes and closures are skipped, current line numbers win, removed symbols stay');
  assert(symbols[1].line === 164, 'review: the after snapshot is the one shown');
  assert(reviewSummary({ ...review, status: 'no-changes', declarations: [], consumers: [], impacted: 0, testConsumers: 0 }, []).startsWith('No changes'), 'review: no-changes summary');
  assert(reviewSummary(review, symbols) === 'Working tree · partial coverage · 4 consumers · 1 tests · 3 changed symbols', 'review: summary line');
  assert(reviewSummary({ ...review, scope: 'staged', coverageComplete: true }, symbols).startsWith('Staged changes · complete coverage'), 'review: staged scope and complete coverage');

  const text = symbolDetail(review, symbols[1]);
  assert(text.startsWith('browse()  ·  modified  ·  src/explore.ts:164-168\n'), 'detail: header with change and span');
  assert(text.includes('Callers and importers (1)\n  index.ts  ·  calls at explore.ts:158'), 'detail: callers deduplicated with their call site');
  assert(text.includes('Related tests (1)\n  testBrowse()'), 'detail: related tests');
  assert(text.includes('Seen only in the previous snapshot (1)\n  oldCaller()  ·  calls at explore.ts:158  [previous]'), 'detail: previous-snapshot consumers are marked');
  assert(text.includes('Coverage: partial. No notes for this symbol.'), 'detail: notes about other symbols are dropped');
  const walk = symbolDetail(review, symbols[0]);
  assert(walk.includes("Coverage notes\n  after: 52 unresolved call(s) share the changed name 'walk'") && !walk.includes('README.md'), 'detail: notes about the symbol are kept, unrelated ones are not');
  assert(text.endsWith('\n'), 'detail: ends with a newline');
  const quiet = symbolDetail({ ...review, declarations: [declaration('d9', 'lonely()', 1, 'added')], consumers: [] }, declaration('d9', 'lonely()', 1, 'added'));
  assert(quiet.includes('Callers and importers (0)\n  none found') && quiet.includes('Coverage: partial. No notes for this symbol.'), 'detail: empty groups and no notes are stated');
}

testSplit();
testNotesStayVisible();
testSummary();
testLocation();
testReview();

console.log(`\n${passed} passed, ${failed} failed`);
if (failed > 0) process.exit(1);
