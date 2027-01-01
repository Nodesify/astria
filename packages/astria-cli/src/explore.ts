import { existsSync, statSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { stripVTControlCharacters } from 'node:util';
import { DEFAULT_QUERY_BUDGET } from './defaults';
import { displayCommand } from './display-command';
import { pageSummary, reviewSummary, reviewSymbols, splitPage, symbolConsumers, symbolDetail, withLocation, type Review } from './explore-view';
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
  seen: string[];
  generation?: string | null;
  picker?: { generation: string; find: NonNullable<Awaited<ReturnType<typeof buildPicker>>> };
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
  try {
    const { default: clipboard } = await import('clipboardy');
    await clipboard.write(text);
    ui.log.success('Copied to clipboard.');
  } catch {
    ui.log.warn('Clipboard unavailable. Select the text below to copy.');
    console.log(text);
  }
}

function graphArgs(root: string) {
  return root === process.cwd() ? [] : ['--graph', root];
}

function commandLine(session: Session, request: Request, seen: string[], depth: number | null) {
  const { command, term, cursor, view } = request;
  const args = [command, ...graphArgs(session.root), '--budget', String(session.budget)];
  if (cursor) args.push('--cursor', String(cursor));
  if (command === 'affected') args.push('--depth', String(depth ?? 2));
  else {
    args.push('--view', view);
    if (view === 'source') for (const ref of seen) args.push('--seen', ref);
  }
  return displayCommand([...args, '--', term]);
}

async function buildPicker(root: string) {
  const symbols = symbolIndex(root);
  if (!symbols.length) return;
  const { go, snapshot } = await import('fuzzysort');
  const index = snapshot(symbols, { keys: ['label', 'file'] });
  return (search: string) => search
    ? go(search, index, { limit: 50, threshold: 0.2 }).map(hit => hit.obj)
    : symbols.slice(0, 50);
}

/** Remembers the search and the chosen symbol, so returning here restores both. */
type PickerState = { search: string; symbol?: string; action?: QueryCommand };

async function pickSymbol(ui: Prompts, session: Session, state: PickerState) {
  const generation = graphGeneration(session.root);
  const find = generation && session.picker?.generation === generation
    ? session.picker.find : await buildPicker(session.root);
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
      const cli = commandLine(session, request, result.suppressedLines ? seen : [], result.depth);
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
    // The target itself is not a lead to follow.
    const candidates = [...result.nodes.filter(n => n.retrievalReason !== 'target'), ...(result.ambiguousSeeds ?? []).flatMap(item => item.candidates)];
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
      let loaded: Page | undefined;
      if (action === 'follow') {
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

/** Git review as a chain: scope, report, changed symbols, one symbol, its consumers, then the index. */
async function review(ui: Prompts, session: Session) {
  let scope: string | undefined;
  let staged = false;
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
        { value: 'working', label: 'Working tree' }, { value: 'staged', label: 'Staged changes' },
      ] });
      if (ui.isCancel(picked)) return 'back';
      staged = picked === 'staged';
      scope = picked;
      return 'next';
    },
    async () => {
      const current = report = measure(session.root, 'tui', 'risk', () => fullReview({ graph: session.root, staged }));
      const text = clean(current.text);
      console.log('\n' + text);
      if (current.status === 'unavailable') return 'home';
      symbols = reviewSymbols(current);
      const cli = displayCommand(['risk', ...graphArgs(session.root), ...(staged ? ['--staged'] : [])]);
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

async function refreshIndex(ui: Prompts, root: string) {
  const state = refreshState(root);
  if (state !== 'idle') return ui.log.info('Refresh ' + state + '.');
  const info = graphFreshness(root);
  if (info.versionWarning) return ui.log.warn(info.versionWarning);
  const build = graphBuildInfo(root);
  if (info.status === 'fresh' && build.currentHead === build.recordedHead) {
    return ui.log.info('Index is current.');
  }
  const yes = await ui.confirm({ message: 'Refresh with the saved indexing policy? It may include paid enrichment.', initialValue: false });
  if (yes === true && await refresh(root, {})) ui.log.error('Refresh failed. Check diagnostics.');
}

export async function explore(path: string) {
  const root = resolve(path);
  if (!statSync(root).isDirectory()) throw new Error('Choose a project directory.');
  const ui = await import('@clack/prompts');
  const session: Session = { root, budget: queryDefaults(root).budget ?? DEFAULT_QUERY_BUDGET, seen: [] };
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
      { value: 'budget', label: 'Session token budget', hint: String(session.budget) }, { value: 'exit', label: 'Exit' });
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
          if (!ui.isCancel(value)) session.budget = Number(value);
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
