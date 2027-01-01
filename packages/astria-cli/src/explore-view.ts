// Presentation helpers for the Explorer. Pure functions with no native or
// prompt imports, so page layout can be tested without an index.
import { basename } from 'node:path';
import type { ChangeConsumer, ChangeReview, ChangedDeclaration } from './commands/change-review';

export type PageNode = { label: string; sourceFile: string; sourceLine: number | null; retrievalReason: string };
export type PageResult = {
  route: string;
  nodes: PageNode[];
  renderedTokens: number;
  suppressedLines: number;
  freshness: { status: string } | null;
};

const ROUTE_LABEL: Record<string, string> = {
  context: 'Edit context', callers: 'Callers', callees: 'Callees', tests: 'Tests', affected: 'Impact',
  definition: 'Definition', source: 'Definition', search: 'Search', query: 'Search', path: 'Path',
  risk: 'Git review', changes: 'Git review', ambiguous: 'Ambiguous symbol',
};

// A verified excerpt header as the engine writes it: `@path:lo-hi [handle]`,
// followed by `  N | code` lines. Anything else after the excerpts (such as
// "Source already shown.") is a note that stays with the visible page.
const EXCERPT_HEAD = /^@\S+:\d+-\d+ \[[0-9a-f]{16}:\d+-\d+\]$/;
const EXCERPT_LINE = /^\s*\d+ \| /;

/** Split a rendered page into the evidence list and the source excerpts after it. */
export function splitPage(text: string): { body: string; excerpts: string[] } {
  const lines = text.split('\n');
  const start = lines.findIndex(line => EXCERPT_HEAD.test(line));
  if (start === -1) return { body: text.replace(/\n*$/, '\n'), excerpts: [] };
  const excerpts: string[] = [];
  const notes: string[] = [];
  let open = false;
  for (const line of lines.slice(start)) {
    if (EXCERPT_HEAD.test(line)) { open = true; excerpts.push(line); }
    else if (open && EXCERPT_LINE.test(line)) excerpts.push(line);
    else { open = false; notes.push(line); }
  }
  return { body: [...lines.slice(0, start), ...notes].join('\n').replace(/\n*$/, '\n'), excerpts };
}

/**
 * List row with a short location, so same-named symbols are told apart on
 * every visible row. Clack shows a hint only on the focused row, which keeps
 * the full path, and never wraps a row, so a long name is cut to fit.
 */
export function withLocation(label: string, file: string, line: number | null | undefined, width = process.stdout.columns ?? 80): string {
  const where = line ? `${basename(file)}:${line}` : basename(file);
  const room = width - 8 - where.length - 2;
  const name = label.length > room ? label.slice(0, Math.max(room - 1, 1)) + '…' : label;
  return `${name}  ${where}`;
}

/** Symbols in generated or vendored trees are found by search but never lead the empty-search list. */
export function isGenerated(file: string): boolean {
  return /(^|\/)(assets|dist|vendor|node_modules|third_party|fixtures)\//i.test(file);
}

/** Page budget that keeps a list page and its menu on one screen of a short terminal. */
export function fitBudget(budget: number, rows: number | undefined): number {
  if (!rows || rows >= 50) return budget;
  return Math.min(budget, Math.max(160, (rows - 11) * 18));
}

const OPAQUE_ID = /::|_[0-9a-f]{8,}$/;
/** A command line a person can read: the symbol's label when it names exactly one symbol, else its id. */
export function readableTerm(term: string, label: string | undefined, symbols: Array<{ label: string }>): string {
  if (!label || !OPAQUE_ID.test(term)) return term;
  return symbols.filter(s => s.label === label).length === 1 ? label : term;
}

/** Symbols worth following from a result; closures only when nothing else is left. */
export function followable<T extends { label: string }>(nodes: T[]): T[] {
  const named = nodes.filter(n => !n.label.startsWith('{closure#'));
  return named.length ? named : nodes;
}

export type EditorLaunch = { command: string; args: string[] };

/**
 * How to open a file at a line: an ASTRIA_EDITOR template such as
 * `code -g {file}:{line}` or `vim {file} +{line}`, else VISUAL/EDITOR with the
 * usual `+line` argument. Undefined when no editor is configured.
 */
export function editorCommand(env: Record<string, string | undefined>, file: string, line: number | null): EditorLaunch | undefined {
  const split = (text: string) => text.match(/"[^"]*"|\S+/g)?.map(part => part.replace(/^"|"$/g, '')) ?? [];
  const template = env.ASTRIA_EDITOR?.trim();
  if (template) {
    const [command, ...args] = split(template);
    const placeholders = args.some(arg => /\{(file|line)\}/.test(arg));
    const expanded = args.map(arg => arg.replaceAll('{file}', file).replaceAll('{line}', String(line ?? 1)));
    // A template without placeholders is an editor name: give it the usual +line and file.
    return { command, args: placeholders ? expanded : [...expanded, ...(line ? [`+${line}`] : []), file] };
  }
  const editor = env.VISUAL?.trim() || env.EDITOR?.trim();
  if (!editor) return undefined;
  const [command, ...args] = split(editor);
  return { command, args: [...args, ...(line ? [`+${line}`] : []), file] };
}

/** One line for the result menu: target, location, freshness, token use. */
export function pageSummary(result: PageResult, budget: number): string {
  const target = result.nodes[0]?.retrievalReason === 'target' ? result.nodes[0] : undefined;
  const tail: string[] = [];
  if (result.freshness?.status) tail.push(result.freshness.status);
  tail.push(`${result.renderedTokens} / ${budget} tokens`);
  if (result.suppressedLines) tail.push(`${result.suppressedLines} repeated lines skipped`);
  if (!target) return [ROUTE_LABEL[result.route] ?? result.route, ...tail].join(' · ');
  const line = target.sourceLine ? `${target.sourceFile}:${target.sourceLine}` : target.sourceFile;
  const full = [`${target.label} @ ${line}`, ...tail].join(' · ');
  // Keep the menu on one line in an 80-column terminal.
  return full.length > 72 && line
    ? [`${target.label} @ ${basename(line)}`, ...tail].join(' · ')
    : full;
}

// ---- Git review: the engine's structured report, laid out for browsing. ----
export type Review = Pick<ChangeReview, 'status' | 'scope' | 'coverageComplete' | 'coverageIssues' | 'baselineIssues'
  | 'changedFiles' | 'declarations' | 'consumers' | 'impacted' | 'testConsumers' | 'text'>;
type Site = { relation: string; file: string; line: number | null };

/** Declarations a reviewer can open: current symbols, plus removed ones; closures are noise. */
export function reviewSymbols(review: Pick<Review, 'declarations'>): ChangedDeclaration[] {
  const current = new Set(review.declarations.filter(d => d.snapshot === 'after').map(d => d.id));
  return review.declarations
    .filter(d => d.kind !== 'file' && !d.label.startsWith('{closure#') && (d.snapshot === 'after' || !current.has(d.id)))
    .sort((a, b) => a.file.localeCompare(b.file) || a.line - b.line);
}

/** One line for the report menu. */
export function reviewSummary(review: Review, symbols: ChangedDeclaration[]): string {
  if (review.status === 'no-changes') return 'No changes';
  const scope = { 'working-tree': 'Working tree', staged: 'Staged changes', 'commit-range': 'Commit range' }[review.scope] ?? review.scope;
  return [scope, review.coverageComplete ? 'complete coverage' : 'partial coverage',
    `${review.impacted} consumers`, `${review.testConsumers} tests`, `${symbols.length} changed symbols`].join(' · ');
}

function consumerRow(c: ChangeConsumer): string {
  const sites = c.directSites as Site[];
  const site = sites[0];
  const where = site ? `${site.relation} at ${basename(site.file)}:${site.line}` : withLocation('', c.file, c.line).trim();
  return `  ${c.label}  ·  ${where}${sites.length > 1 ? ` (+${sites.length - 1} more)` : ''}${c.relationship === 'current' ? '' : `  [${c.relationship}]`}`;
}

/** The consumers of one changed symbol, one row per consumer. */
export function symbolConsumers(review: Pick<Review, 'consumers'>, declaration: ChangedDeclaration): ChangeConsumer[] {
  const seen = new Set<string>();
  return review.consumers.filter(c => c.changedId === declaration.id && !seen.has(c.id) && seen.add(c.id));
}

/** Detail page for one changed symbol: who uses it, which tests cover it, and the coverage notes about it. */
export function symbolDetail(review: Review, declaration: ChangedDeclaration): string {
  const consumers = symbolConsumers(review, declaration);
  const tests = consumers.filter(c => c.isTest);
  const callers = consumers.filter(c => !c.isTest && c.relationship === 'current');
  const stale = consumers.filter(c => !c.isTest && c.relationship !== 'current');
  const name = declaration.label.replace(/\(\)$/, '');
  const notes = [...review.coverageIssues, ...review.baselineIssues]
    .filter(issue => issue.includes(declaration.file) || issue.includes(`'${name}'`));
  const group = (title: string, rows: ChangeConsumer[]) => [title, ...(rows.length ? rows.map(consumerRow) : ['  none found'])];
  return [
    `${declaration.label}  ·  ${declaration.change}  ·  ${declaration.file}:${declaration.line}-${declaration.endLine}`,
    '', ...group(`Callers and importers (${callers.length})`, callers),
    '', ...group(`Related tests (${tests.length})`, tests),
    ...(stale.length ? ['', ...group(`Seen only in the previous snapshot (${stale.length})`, stale)] : []),
    '', ...(notes.length ? ['Coverage notes', ...notes.map(issue => '  ' + issue)] : [`Coverage: ${review.coverageComplete ? 'complete' : 'partial'}. No notes for this symbol.`]),
  ].join('\n') + '\n';
}
