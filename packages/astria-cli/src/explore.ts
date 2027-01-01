import { existsSync, statSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { stripVTControlCharacters } from 'node:util';
import { DEFAULT_QUERY_BUDGET } from './defaults';
import { displayCommand } from './display-command';
import { graphBuildInfo, graphFreshness, graphGeneration, graphStats, queryDefaults, repoMap, symbolIndex } from './native';
import { VERSION } from './version';
import { executeQuery, type QueryCommand } from './commands/query';
import { inspectInstallation } from './commands/doctor';
import { refresh, refreshState } from './commands/refresh';
import { measure } from './usage';
import { usageCommand } from './commands/usage';
import { setupWizard } from './wizard';

type Prompts = typeof import('@clack/prompts', { with: { 'resolution-mode': 'import' } });
type Action = { value: string; label: string; hint?: string };
type View = 'compact' | 'signature' | 'source';
type Request = { command: QueryCommand; term: string; view: View; cursor: number };
type Session = {
  root: string;
  budget: number;
  seen: string[];
  generation?: string | null;
  picker?: { generation: string; find: NonNullable<Awaited<ReturnType<typeof buildPicker>>> };
  status?: { generation: string; at: number; label: string };
};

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

async function pickSymbol(ui: Prompts, session: Session) {
  const generation = graphGeneration(session.root);
  const find = generation && session.picker?.generation === generation
    ? session.picker.find : await buildPicker(session.root);
  if (!find) {
    ui.log.info('No located code symbols. Try a text query or inspect the index.');
    return;
  }
  if (generation) session.picker = { generation, find };
  const id = await ui.autocomplete<string>({
    message: 'Find a symbol by name or file',
    maxItems: 9,
    filter: () => true,
    options() {
      const search = this.userInput.trim();
      const matches = find(search);
      return matches.map(item => ({ value: item.id, label: oneLine(item.label), hint: oneLine(item.file) + ':' + item.line }));
    },
  });
  if (!ui.isCancel(id)) return id;
}

const symbolActions: Action[] = [
  { value: 'context', label: 'Edit context', hint: 'definition, production callers, tests and source' },
  { value: 'affected', label: 'Analyze impact' },
  { value: 'callers', label: 'Who calls this?' },
  { value: 'callees', label: 'What does it call?' },
  { value: 'tests', label: 'Related tests' },
  { value: 'source', label: 'Definition and source' },
];

async function inspectSymbol(ui: Prompts, term: string): Promise<Request | undefined> {
  const action = await ui.select({ message: 'Inspect symbol', options: symbolActions });
  if (ui.isCancel(action)) return;
  return { command: action as QueryCommand, term, cursor: 0, view: action === 'source' || action === 'context' ? 'source' : 'compact' };
}

async function browse(ui: Prompts, session: Session, first: Request) {
  let request = first;
  let replay = false;
  for (;;) {
    const { command, term, view, cursor } = request;
    const seen = view === 'source' && !replay ? session.seen : [];
    const result = executeQuery(command, term, {
      graph: session.root, budget: String(session.budget), view, cursor: String(cursor), seen,
    }, 'tui');
    replay = false;
    if (result.graphGeneration && result.graphGeneration !== session.generation) {
      session.generation = result.graphGeneration;
      session.status = undefined;
      if (cursor) {
        ui.log.warn('The index changed. Starting again from the first page.');
        request = { ...request, cursor: 0 };
        continue;
      }
    }
    session.seen = [...new Set([...session.seen, ...result.snippetRefs])].slice(-128);
    const text = clean(result.text);
    const cli = commandLine(session, request, result.suppressedLines ? seen : [], result.depth);
    console.log('\n' + text);
    const options: Action[] = [];
    if (result.nextCursor != null) options.push({ value: 'more', label: 'Next page' });
    if (result.nodes.length && command !== 'affected') {
      if (view === 'compact') options.push({ value: 'signature', label: 'Show signatures' });
      if (view !== 'source') options.push({ value: 'source', label: 'Show verified source' });
      if (result.suppressedLines) options.push({ value: 'replay', label: 'Show previously read source' });
    }
    if (result.nodes.length || result.ambiguousSeeds?.length) options.push({ value: 'follow', label: 'Inspect a symbol in these results' });
    options.push({ value: 'context', label: 'Copy AI context' }, { value: 'command', label: 'Copy CLI command' },
      { value: 'back', label: 'Back to Explorer' });
    const summary = [result.route, result.renderedTokens + ' / ' + session.budget + ' tokens'];
    if (result.suppressedLines) summary.push(result.suppressedLines + ' repeated lines skipped');
    for (;;) {
      const action = await ui.select({ message: summary.join(' · '), options });
      if (ui.isCancel(action) || action === 'back') return;
      if (action === 'context' || action === 'command') {
        await copy(ui, action === 'context' ? text : cli);
        continue;
      }
      if (action === 'follow') {
        const candidates = [...result.nodes, ...(result.ambiguousSeeds ?? []).flatMap(item => item.candidates)];
        const id = await ui.select({
          message: 'Choose a symbol', maxItems: 8,
          options: candidates.map(n => ({ value: n.id, label: oneLine(n.label), hint: oneLine(n.sourceFile) + ':' + (n.sourceLine ?? '?') })),
        });
        if (ui.isCancel(id)) continue;
        const next = await inspectSymbol(ui, id);
        if (!next) continue;
        request = next;
      } else if (action === 'more') {
        request = { ...request, cursor: result.nextCursor! };
      } else if (action === 'replay') {
        replay = true;
      } else {
        request = { ...request, view: action as View };
      }
      break;
    }
  }
}

async function overview(ui: Prompts, session: Session) {
  const map = measure(session.root, 'tui', 'map', () => repoMap(session.root, session.budget));
  const text = clean(map.text);
  console.log(text);
  const action = await ui.select({
    message: map.renderedTokens + ' / ' + session.budget + ' tokens',
    options: [{ value: 'back', label: 'Back' }, { value: 'context', label: 'Copy AI context' }, { value: 'command', label: 'Copy CLI command' }],
  });
  if (action === 'context') await copy(ui, text);
  if (action === 'command') await copy(ui, displayCommand(['map', ...graphArgs(session.root), '--budget', String(session.budget)]));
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
      options.push({ value: 'question', label: 'Ask a code question' }, { value: 'symbol', label: 'Find a symbol', hint: 'edit context, callers, tests and impact' },
        { value: 'map', label: 'Repository overview' });
    } else {
      options.push({ value: 'setup', label: 'Connect a coding assistant' }, { value: 'local', label: 'Build a local index', hint: 'CLI only' });
    }
    options.push({ value: 'review', label: 'Review Git changes' });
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
        case 'question': {
          const term = await ui.text({ message: 'Ask about the code', placeholder: 'Who calls …?', validate: v => v?.trim() ? undefined : 'Enter a question.' });
          if (!ui.isCancel(term)) await browse(ui, session, { command: 'query', term, view: 'compact', cursor: 0 });
          break;
        }
        case 'symbol': {
          const symbol = await pickSymbol(ui, session);
          if (!symbol) break;
          const request = await inspectSymbol(ui, symbol);
          if (request) await browse(ui, session, request);
          break;
        }
        case 'review': {
          const term = await ui.select({ message: 'Review against HEAD', options: [
            { value: 'what changed', label: 'Working tree' }, { value: 'what is staged', label: 'Staged changes' },
          ] });
          if (!ui.isCancel(term)) await browse(ui, session, { command: 'query', term, view: 'compact', cursor: 0 });
          break;
        }
      }
    } catch (error: any) { ui.log.error(clean(error.message)); }
  }
  ui.outro('Explorer closed.');
}
