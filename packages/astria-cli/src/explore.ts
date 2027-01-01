import { existsSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { stripVTControlCharacters } from 'node:util';
import { writeClipboard } from './clipboard';
import { DEFAULT_QUERY_BUDGET } from './defaults';
import { displayCommand } from './display-command';
import { editorCommand, fitBudget, followable, isGenerated, pageSummary, readableTerm, reviewSummary, reviewSymbols, splitPage, symbolConsumers, symbolDetail, withLocation, type Review } from './explore-view';
import { graphBuildInfo, graphFreshness, graphGeneration, graphStats, queryDefaults, repoMap, symbolIndex } from './native';
import { VERSION } from './version';
import { executeQuery, type QueryCommand } from './commands/query';
import { fullReview, type ChangeConsumer, type ChangedDeclaration } from './commands/change-review';
import { inspectInstallation } from './commands/doctor';
import { refresh, refreshState } from './commands/refresh';
import { measure } from './usage';
import { usageCommand } from './commands/usage';
import { setupWizard } from './wizard';

type Prompts = typeof import('@clack/prompts', { with: { 'resolution-mode': 'import' } });
type Action = { value: string; label: string; hint?: string };
type View = 'compact' | 'signature' | 'source';
type Request = { command: QueryCommand; term: string; view: View; cursor: number };
type QueryResult = ReturnType<typeof executeQuery>;
type Symbol = ReturnType<typeof symbolIndex>[number];
/** A rendered page, kept on a stack so Esc can return to it unchanged. */
type Page = {
  request: Request;
  result: QueryResult;
  text: string;
  body: string;
  excerpts: string[];
  cli: string;
  /** Last menu choice, followed symbol and inspect action, restored when the page is shown again. */
  action?: string;
  symbol?: string;
  inspect?: QueryCommand;
};
type Session = {
  root: string;
  budget: number;
  /** Set once the user chose a budget; a chosen budget is not fitted to the terminal. */
  fixed?: boolean;
  seen: string[];
  generation?: string | null;
  symbols?: { generation?: string | null; items: Symbol[] };
  picker?: { generation: string; find: NonNullable<Awaited<ReturnType<typeof buildFinder>>> };
  status?: { generation: string; at: number; label: string };
};
/** How a result loop ended: Esc asks for the step before it, Back to Explorer goes home. */
type Exit = 'back' | 'home';
type Outcome = Exit | 'next';

/**
 * Run a chain of prompts. Esc (a 'back' outcome) returns to the previous prompt,
 * which restores its input; Esc on the first one or 'home' leaves the chain.
 */
async function walk(steps: Array<() => Promise<Outcome>>) {
  for (let at = 0; at >= 0 && at < steps.length;) {
    const outcome = await steps[at]();
    if (outcome === 'back') at--;
    else if (outcome === 'home') break;
    else at++;
  }
}

const clean = (text: string) => stripVTControlCharacters(text).replace(/[\x00-\x08\x0b-\x1f\x7f]/g, '');
const oneLine = (text: string) => clean(text).replace(/[\n\t]+/g, ' ');

async function copy(ui: Prompts, text: string) {
  if (await writeClipboard(text)) return ui.log.success('Copied to clipboard.');
  // Never flood the scrollback with a page: keep it in a file the user can open.
  try {
    const file = join(tmpdir(), 'astria-page.txt');
    writeFileSync(file, text);
    ui.log.warn('Clipboard unavailable. Saved the page to ' + file);
  } catch { ui.log.warn('Clipboard unavailable.'); }
}

/** Open a file at a line in the configured editor; explains how to configure one. */
function openInEditor(ui: Prompts, root: string, node: { sourceFile: string; sourceLine: number | null }) {
  const launch = editorCommand(process.env, join(root, node.sourceFile), node.sourceLine);
  if (!launch) return ui.log.warn('No editor configured. Set ASTRIA_EDITOR, for example: code -g {file}:{line}');
  // Windows: a shell resolves .cmd shims such as code.cmd. One quoted command line through
  // cmd.exe avoids passing an argument array to a shell, which Node deprecates.
  const windows = process.platform === 'win32';
  const quote = (arg: string) => windows && /[\s"^&|<>()]/.test(arg) ? `"${arg}"` : arg;
  const line = [launch.command, ...launch.args].map(quote).join(' ');
  const child = windows
    ? spawn(process.env.ComSpec || 'cmd.exe', ['/d', '/s', '/c', `"${line}"`], { detached: true, stdio: 'ignore', cwd: root, windowsHide: true })
    : spawn(launch.command, launch.args, { detached: true, stdio: 'ignore', cwd: root });
  child.on('error', () => ui.log.warn('Could not start ' + launch.command));
  child.unref();
  ui.log.success('Opening ' + basename(node.sourceFile) + (node.sourceLine ? ':' + node.sourceLine : '') + ' in ' + launch.command);
}

/** Graph arguments for a project that is not the working directory. */
function graphArgs(root: string) {
  return root === process.cwd() ? [] : ['--graph', root];
}

/** The home menu says when the budget was fitted to a short terminal rather than chosen. */
function budgetNote(session: Session) {
  const rows = process.stdout.rows;
  return session.fixed || !rows || rows >= 50 ? '' : ' · fitted to this terminal';
}

/** The CLI command that reproduces a page. `shown` replaces an opaque node id with the symbol's name. */
function commandLine(session: Session, request: Request, seen: string[], depth: number | null, shown = request.term) {
  const { command, cursor, view } = request;
  const args = [command, ...graphArgs(session.root), '--budget', String(session.budget)];
  if (cursor) args.push('--cursor', String(cursor));
  if (command === 'affected') args.push('--depth', String(depth ?? 2));
  else {
    args.push('--view', view);
    if (view === 'source') for (const ref of seen) args.push('--seen', ref);
  }
  return displayCommand([...args, '--', shown]);
}

/** The symbol index, cached for the current graph generation. */
async function symbolsFor(session: Session): Promise<Symbol[]> {
  const generation = graphGeneration(session.root);
  if (session.symbols && (!generation || session.symbols.generation === generation)) return session.symbols.items;
  const items = symbolIndex(session.root);
  session.symbols = { generation, items };
  return items;
}

async function buildFinder(symbols: Symbol[]) {
  if (!symbols.length) return;
  const { go, snapshot } = await import('fuzzysort');
  const index = snapshot(symbols, { keys: ['label', 'file'] });
  return (search: string) => search
    ? go(search, index, { limit: 50, threshold: 0.2 }).map(hit => hit.obj)
    // With nothing typed, lead with real source: generated and vendored trees are found only by search.
    : [...symbols.filter(item => !isGenerated(item.file)), ...symbols.filter(item => isGenerated(item.file))].slice(0, 50);
}

/** Remembers the search and the chosen symbol, so returning here restores both. */
type PickerState = { search: string; symbol?: string; action?: QueryCommand };

async function pickSymbol(ui: Prompts, session: Session, state: PickerState) {
  const generation = graphGeneration(session.root);
  const symbols = await symbolsFor(session);
  const find = generation && session.picker?.generation === generation
    ? session.picker.find : await buildFinder(symbols);
  if (!find) {
    ui.log.info('No located code symbols. Try a text query or inspect the index.');
    return;
  }
  if (generation) session.picker = { generation, find };
  const id = await ui.autocomplete<string>({
    message: 'Find a symbol by name or file', maxItems: 9, initialUserInput: state.search, initialValue: state.symbol,
    filter: () => true,
    options() {
      const search = this.userInput.trim();
      state.search = search;
      const matches = find(search);
      return matches.map(item => ({ value: item.id, label: withLocation(oneLine(item.label), oneLine(item.file), item.line), hint: oneLine(item.file) + ':' + item.line }));
    },
  });
  if (!ui.isCancel(id)) return id;
}

const symbolActions: Action[] = [
  { value: 'context', label: 'Edit context', hint: 'definition, callers and tests; source on demand' },
  { value: 'affected', label: 'Analyze impact' },
  { value: 'callers', label: 'Who calls this?' },
  { value: 'callees', label: 'What does it call?' },
  { value: 'tests', label: 'Related tests' },
  { value: 'source', label: 'Definition and source' },
];

async function inspectSymbol(ui: Prompts, term: string, last?: QueryCommand): Promise<Request | undefined> {
  const action = await ui.select({ message: 'Inspect symbol', options: symbolActions, initialValue: last });
  if (ui.isCancel(action)) return;
  return { command: action as QueryCommand, term, cursor: 0, view: action === 'source' || action === 'context' ? 'source' : 'compact' };
}

/** Run a request and lay the page out. Source excerpts start collapsed unless asked for.
 * A failed query (for example a symbol the index predates) warns and yields no page. */
async function load(ui: Prompts, session: Session, request: Request, replay: boolean, expand: boolean): Promise<Page | undefined> {
  try {
    for (;;) {
      const seen = request.view === 'source' && !replay ? session.seen : [];
      const result = executeQuery(request.command, request.term, {
        graph: session.root, budget: String(session.budget), view: request.view, cursor: String(request.cursor), seen,
      }, 'tui');
      if (result.graphGeneration && result.graphGeneration !== session.generation) {
        session.generation = result.graphGeneration;
        session.status = undefined;
        if (request.cursor) {
          ui.log.warn('The index changed. Starting again from the first page.');
          request = { ...request, cursor: 0 };
          continue;
        }
      }
      session.seen = [...new Set([...session.seen, ...result.snippetRefs])].slice(-128);
      const text = clean(result.text);
      const label = result.nodes.find(n => n.id === request.term)?.label;
      const shown = readableTerm(request.term, label, await symbolsFor(session));
      const cli = commandLine(session, request, result.suppressedLines ? seen : [], result.depth, shown);
      return { request, result, text, cli, ...(expand ? { body: text, excerpts: [] } : splitPage(text)) };
    }
  } catch (error: any) {
    ui.log.warn(clean(error.message) + ' Choose Refresh index if the symbol is new to the working tree.');
    return undefined;
  }
}

const show = (page: Page) => console.log('\n' + page.body);

async function browse(ui: Prompts, session: Session, first: Request): Promise<Exit> {
  const stack: Page[] = [];
  let page = await load(ui, session, first, false, first.view !== 'source');
  if (!page) return 'back';
  for (;;) {
    show(page);
    const { request, result } = page;
    // The target itself is not a lead to follow, and closures only when nothing else is left.
    const candidates = followable([...result.nodes.filter(n => n.retrievalReason !== 'target'), ...(result.ambiguousSeeds ?? []).flatMap(item => item.candidates)]);
    const target = result.nodes[0]?.retrievalReason === 'target' ? result.nodes[0] : undefined;
    const stale = !!result.freshness && result.freshness.status !== 'fresh';
    const summary = pageSummary(result, session.budget);
    // The menu repeats after copies and cancelled sub-prompts; the page is printed once above it.
    for (;;) {
      const options: Action[] = [];
      if (result.nextCursor != null) options.push({ value: 'more', label: 'Next page' });
      if (page.excerpts.length) options.push({ value: 'excerpts', label: 'Show source excerpts', hint: page.excerpts.length + ' lines' });
      if (result.nodes.length && request.command !== 'affected') {
        if (request.view === 'compact') options.push({ value: 'signature', label: 'Show signatures' });
        if (request.view !== 'source') options.push({ value: 'source', label: 'Show verified source' });
        if (result.suppressedLines) options.push({ value: 'replay', label: 'Show previously read source' });
      }
      if (candidates.length) options.push({ value: 'follow', label: 'Inspect a symbol in these results' });
      if (target?.sourceFile) options.push({ value: 'open', label: 'Open in editor', hint: basename(target.sourceFile) + (target.sourceLine ? ':' + target.sourceLine : '') });
      if (stale) options.push({ value: 'refresh', label: 'Refresh index and reload', hint: 'the index predates the working tree' });
      options.push({ value: 'context', label: 'Copy this page', hint: page.excerpts.length ? 'without source excerpts' : undefined },
        { value: 'command', label: 'Copy CLI command' }, { value: 'back', label: 'Back to Explorer' });
      const action = await ui.select({ message: summary, options, initialValue: page.action });
      if (ui.isCancel(action)) {
        // Esc goes back one step: the previous page, or the prompt before this result.
        if (!stack.length) return 'back';
        page = stack.pop()!;
        break;
      }
      page.action = action;
      if (action === 'back') return 'home';
      if (action === 'context' || action === 'command') {
        await copy(ui, action === 'context' ? page.body : page.cli);
        continue;
      }
      if (action === 'excerpts') {
        console.log(page.excerpts.join('\n'));
        page.body = page.text;
        page.excerpts = [];
        continue;
      }
      if (action === 'open') {
        openInEditor(ui, session.root, target!);
        continue;
      }
      let loaded: Page | undefined;
      if (action === 'refresh') {
        if (!await refreshIndex(ui, session.root)) continue;
        // Everything cached against the old index is gone; start this page over.
        session.symbols = session.picker = session.status = undefined;
        session.generation = undefined;
        stack.length = 0;
        loaded = await load(ui, session, { ...request, cursor: 0 }, false, request.view !== 'source');
      } else if (action === 'follow') {
        const id = await ui.select({
          message: 'Choose a symbol', maxItems: 8, initialValue: page.symbol,
          options: candidates.map(n => ({ value: n.id, label: withLocation(oneLine(n.label), oneLine(n.sourceFile), n.sourceLine), hint: oneLine(n.sourceFile) + ':' + (n.sourceLine ?? '?') })),
        });
        if (ui.isCancel(id)) continue;
        page.symbol = id;
        const next = await inspectSymbol(ui, id, page.inspect);
        if (!next) continue;
        page.inspect = next.command;
        loaded = await load(ui, session, next, false, next.view !== 'source');
        // Keep the page we came from only when the new one opened.
        if (loaded) stack.push(page);
      } else if (action === 'more') {
        // A page shown with its excerpts keeps showing them on the next page.
        loaded = await load(ui, session, { ...request, cursor: result.nextCursor! }, false, request.view === 'source' && !page.excerpts.length);
        if (loaded) stack.push(page);
      } else if (action === 'replay') {
        loaded = await load(ui, session, request, true, true);
      } else {
        loaded = await load(ui, session, { ...request, view: action as View }, false, true);
      }
      // A query that failed leaves the current page and its menu in place.
      if (!loaded) continue;
      page = loaded;
      break;
    }
  }
}

async function overview(ui: Prompts, session: Session) {
  const map = measure(session.root, 'tui', 'map', () => repoMap(session.root, session.budget));
  const text = clean(map.text);
  console.log(text);
  const options: Action[] = [{ value: 'back', label: 'Back' }, { value: 'context', label: 'Copy this page' }, { value: 'command', label: 'Copy CLI command' }];
  let last: string | undefined;
  for (;;) {
    const action = await ui.select({ message: map.renderedTokens + ' / ' + session.budget + ' tokens', options, initialValue: last });
    if (ui.isCancel(action) || action === 'back') return;
    last = action;
    if (action === 'context') await copy(ui, text);
    if (action === 'command') await copy(ui, displayCommand(['map', ...graphArgs(session.root), '--budget', String(session.budget)]));
  }
}

/** Branch and remote names for the review's base prompt; empty when git cannot answer. */
function gitRefs(root: string): string[] {
  try {
    return execFileSync('git', ['for-each-ref', '--format=%(refname:short)', 'refs/heads', 'refs/remotes'], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })
      .split('\n').map(ref => ref.trim()).filter(Boolean);
  } catch { return []; }
}

/** Git review as a chain: scope, base ref, report, changed symbols, one symbol, its consumers, then the index. */
async function review(ui: Prompts, session: Session) {
  let scope: string | undefined;
  let staged = false;
  let base: string | undefined;
  let ref = '';
  let report: Review | undefined;
  let symbols: ChangedDeclaration[] = [];
  let declaration: ChangedDeclaration | undefined;
  let consumers: ChangeConsumer[] = [];
  let consumer: ChangeConsumer | undefined;
  let request: Request | undefined;
  let inspect: QueryCommand | undefined;
  await walk([
    async () => {
      const picked = await ui.select({ message: 'Review against HEAD', initialValue: scope, options: [
        { value: 'working', label: 'Working tree' }, { value: 'staged', label: 'Staged changes' }, { value: 'base', label: 'Against a branch', hint: 'committed changes' },
      ] });
      if (ui.isCancel(picked)) return 'back';
      staged = picked === 'staged';
      scope = picked;
      return 'next';
    },
    async () => {
      if (scope !== 'base') return 'next';
      const refs = gitRefs(session.root);
      const picked = await ui.autocomplete<string>({
        message: 'Base branch or commit', maxItems: 8, initialUserInput: ref, placeholder: refs[0] ? 'e.g. ' + refs[0] : 'e.g. main',
        options() {
          const typed = this.userInput.trim();
          ref = typed;
          const hits = refs.filter(name => !typed || name.toLowerCase().includes(typed.toLowerCase())).slice(0, 8).map(name => ({ value: name, label: name }));
          return [...hits, ...(typed && !hits.some(hit => hit.value === typed) ? [{ value: typed, label: typed, hint: 'as typed' }] : [])];
        },
      });
      if (ui.isCancel(picked)) return 'back';
      base = picked;
      return 'next';
    },
    async () => {
      const current = report = measure(session.root, 'tui', 'risk', () => fullReview({ graph: session.root, staged, base }));
      const text = clean(current.text);
      console.log('\n' + text);
      if (current.status === 'unavailable') return 'home';
      symbols = reviewSymbols(current);
      const cli = displayCommand(['risk', ...graphArgs(session.root), ...(staged ? ['--staged'] : []), ...(base ? ['--base', base] : [])]);
      let last: string | undefined;
      for (;;) {
        const options: Action[] = [];
        if (symbols.length) options.push({ value: 'symbol', label: 'Inspect a changed symbol', hint: symbols.length + ' symbols' });
        options.push({ value: 'context', label: 'Copy this page' }, { value: 'command', label: 'Copy CLI command' }, { value: 'back', label: 'Back to Explorer' });
        const action = await ui.select({ message: reviewSummary(current, symbols), options, initialValue: last });
        if (ui.isCancel(action)) return 'back';
        last = action;
        if (action === 'back') return 'home';
        if (action === 'context') await copy(ui, text);
        else if (action === 'command') await copy(ui, cli);
        else return 'next';
      }
    },
    async () => {
      const id = await ui.select({ message: 'Changed symbols', maxItems: 10, initialValue: declaration?.id,
        options: symbols.map(d => ({ value: d.id, label: withLocation(d.label, d.file, d.line), hint: d.change })) });
      if (ui.isCancel(id)) return 'back';
      declaration = symbols.find(d => d.id === id);
      return 'next';
    },
    async () => {
      console.log('\n' + symbolDetail(report!, declaration!));
      consumers = symbolConsumers(report!, declaration!);
      let last: string | undefined;
      for (;;) {
        const options: Action[] = [];
        if (consumers.length) options.push({ value: 'consumer', label: 'Inspect a consumer in the index', hint: consumers.length + ' listed' });
        options.push({ value: 'context', label: 'Copy this page' }, { value: 'symbols', label: 'Back to changed symbols' }, { value: 'back', label: 'Back to Explorer' });
        const action = await ui.select({ message: declaration!.label + '  ·  ' + declaration!.change, options, initialValue: last });
        if (ui.isCancel(action) || action === 'symbols') return 'back';
        last = action;
        if (action === 'back') return 'home';
        if (action === 'context') await copy(ui, symbolDetail(report!, declaration!));
        else return 'next';
      }
    },
    async () => {
      const id = await ui.select({ message: 'Inspect which consumer', maxItems: 8, initialValue: consumer?.id,
        options: consumers.map(c => ({ value: c.id, label: withLocation(c.label, c.file, c.line), hint: c.relationship })) });
      if (ui.isCancel(id)) return 'back';
      consumer = consumers.find(c => c.id === id);
      return 'next';
    },
    async () => {
      request = await inspectSymbol(ui, consumer!.id, inspect);
      if (!request) return 'back';
      inspect = request.command;
      return 'next';
    },
    () => browse(ui, session, request!),
  ]);
}

/** Refresh on request; false when it was not needed, declined or failed. */
async function refreshIndex(ui: Prompts, root: string): Promise<boolean> {
  const state = refreshState(root);
  if (state !== 'idle') { ui.log.info('Refresh ' + state + '.'); return false; }
  const info = graphFreshness(root);
  if (info.versionWarning) { ui.log.warn(info.versionWarning); return false; }
  const build = graphBuildInfo(root);
  if (info.status === 'fresh' && build.currentHead === build.recordedHead) {
    ui.log.info('Index is current.');
    return false;
  }
  const yes = await ui.confirm({ message: 'Refresh with the saved indexing policy? It may include paid enrichment.', initialValue: false });
  if (yes !== true) return false;
  if (await refresh(root, {})) { ui.log.error('Refresh failed. Check diagnostics.'); return false; }
  return true;
}

export async function explore(path: string) {
  const root = resolve(path);
  if (!statSync(root).isDirectory()) throw new Error('Choose a project directory.');
  const ui = await import('@clack/prompts');
  // Esc steps back through prompts; Ctrl+C always leaves, with the cursor restored.
  process.stdin.on('keypress', (_text: string, key: { ctrl?: boolean; name?: string }) => {
    if (key?.ctrl && key.name === 'c') { process.stdout.write('\x1b[?25h'); process.exit(130); }
  });
  const session: Session = { root, budget: fitBudget(queryDefaults(root).budget ?? DEFAULT_QUERY_BUDGET, process.stdout.rows), seen: [] };
  ui.intro('ASTRIA ' + VERSION + '  /  ' + oneLine(basename(root)));
  for (;;) {
    const ready = existsSync(join(root, '.astria', 'db.sqlite'));
    const options: Action[] = [];
    let status = 'No local index';
    if (ready) {
      try {
        // Cache only the menu label. Every query still verifies the current working tree.
        const generation = graphGeneration(root);
        if (generation && session.status?.generation === generation && performance.now() - session.status.at < 3000) {
          status = session.status.label;
        } else {
          const stats = graphStats(root);
          const fresh = graphFreshness(root);
          status = [fresh.status, stats.fileCount + ' files', stats.nodeCount + ' nodes', stats.edgeCount + ' edges'].join(' · ');
          if (fresh.versionWarning) ui.log.warn(fresh.versionWarning);
          if (generation) session.status = { generation, at: performance.now(), label: status };
        }
      } catch (error: any) { status = oneLine(error.message); }
      options.push({ value: 'symbol', label: 'Find a symbol', hint: 'edit context, callers, tests and impact' }, { value: 'question', label: 'Ask a code question' },
        { value: 'review', label: 'Review Git changes', hint: 'working tree or staged' }, { value: 'map', label: 'Repository overview' });
    } else {
      options.push({ value: 'local', label: 'Build a local index', hint: 'CLI only' }, { value: 'setup', label: 'Connect a coding assistant' }, { value: 'review', label: 'Review Git changes' });
    }
    if (ready) options.push({ value: 'update', label: 'Refresh index' }, { value: 'setup', label: 'Setup and integrations' });
    options.push({ value: 'doctor', label: 'Diagnostics' }, { value: 'usage', label: 'Context usage', hint: 'last 7 days' },
      { value: 'budget', label: 'Session token budget', hint: String(session.budget) + budgetNote(session) }, { value: 'exit', label: 'Exit' });
    const action = await ui.select({ message: status, options, maxItems: 10 });
    if (ui.isCancel(action) || action === 'exit') break;
    try {
      if (['setup', 'local', 'update'].includes(action)) session.status = undefined;
      switch (action) {
        case 'setup': await setupWizard(root); break;
        case 'local': await setupWizard(root, { cliOnly: true, scope: 'project', build: true }); break;
        case 'map': await overview(ui, session); break;
        case 'update': await refreshIndex(ui, root); break;
        case 'usage': usageCommand({ graph: root, since: '7d' }); break;
        case 'doctor': {
          const report = inspectInstallation({ graph: root, scope: 'project' });
          for (const item of report.checks) console.log(item.status.toUpperCase(), item.name, clean(item.detail));
          for (const step of report.actions) ui.log.step(clean(step));
          break;
        }
        case 'budget': {
          const value = await ui.text({
            message: 'Maximum tokens per page', initialValue: String(session.budget),
            validate: v => /^\d+$/.test(v ?? '') && Number(v) >= 1 && Number(v) <= 100000 ? undefined : 'Enter 1–100000.',
          });
          if (!ui.isCancel(value)) { session.budget = Number(value); session.fixed = true; }
          break;
        }
        // Each chain below is a sequence of prompts: Esc from a result returns to
        // the prompt before it with its input restored; Esc there steps back again.
        case 'question': {
          let question = '';
          await walk([
            async () => {
              const term = await ui.text({ message: 'Ask about the code', placeholder: 'Who calls …?', initialValue: question, validate: v => v?.trim() ? undefined : 'Enter a question.' });
              if (ui.isCancel(term)) return 'back';
              question = term;
              return 'next';
            },
            () => browse(ui, session, { command: 'query', term: question, view: 'compact', cursor: 0 }),
          ]);
          break;
        }
        case 'symbol': {
          const state: PickerState = { search: '' };
          let request: Request | undefined;
          await walk([
            async () => {
              const id = await pickSymbol(ui, session, state);
              if (!id) return 'back';
              state.symbol = id;
              return 'next';
            },
            async () => {
              request = await inspectSymbol(ui, state.symbol!, state.action);
              if (!request) return 'back';
              state.action = request.command;
              return 'next';
            },
            () => browse(ui, session, request!),
          ]);
          break;
        }
        case 'review': await review(ui, session); break;
      }
    } catch (error: any) { ui.log.error(clean(error.message)); }
  }
  ui.outro('Explorer closed.');
}
