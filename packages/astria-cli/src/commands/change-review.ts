import { riskReport } from '../native';

export interface ChangedDeclaration {
  id: string; label: string; file: string; line: number; endLine: number;
  kind: string; snapshot: 'before' | 'after'; change: string;
  owners: string[]; ownerSource: string | null;
}

interface EvidenceStep {
  from: string; to: string; relation: string; evidence: string; file: string; line: number | null;
}

export interface ChangeConsumer {
  id: string; label: string; file: string; line: number | null;
  snapshot: 'before' | 'after'; changedId: string; depth: number; evidence: string;
  stillPresent: boolean; isTest: boolean; owners: string[]; ownerSource: string | null;
  relationship: 'current' | 'previous' | 'before-only' | 'target-removed' | 'caller-removed';
  directSites: EvidenceStep[];
  path: EvidenceStep[];
}

export interface ChangeReview {
  schemaVersion: 2;
  status: 'complete' | 'partial' | 'unavailable' | 'no-changes';
  score: number | null; level: string; scope: string;
  baseCommit: string; requestedBaseCommit: string; headCommit: string | null;
  beforeIdentity: string; afterIdentity: string;
  changedFiles: Array<{ status: string; oldPath: string | null; newPath: string | null }>;
  declarations: ChangedDeclaration[]; consumers: ChangeConsumer[];
  impacted: number; directConsumers: number; inferredConsumers: number; testConsumers: number;
  currentConsumers: number; directCallers: number; directImporters: number;
  beforeOnlyConsumers: number; removedTargetConsumers: number;
  coverageComplete: boolean; coverageIssues: string[]; baselineIssues: string[];
  unresolvedBefore: number; unresolvedAfter: number;
  filesIndexedBefore: number; filesIndexedAfter: number; indexingMs: number;
  timings: { gitMs: number; parseBindMs: number; traversalMs: number; verificationMs: number; renderMs: number; totalMs: number };
  text: string;
}

export type ReviewSummary = Pick<ChangeReview,
  'text' | 'score' | 'baseCommit' | 'headCommit' | 'afterIdentity' | 'changedFiles' |
  'impacted' | 'directConsumers' | 'testConsumers' | 'coverageComplete' | 'coverageIssues' | 'baselineIssues'>;

export function coverageGaps(review: ReviewSummary): string[] {
  return [...review.coverageIssues, ...review.baselineIssues.map(issue => `Both revisions: ${issue}`)];
}

export interface ReviewOptions { graph: string; staged?: boolean; base?: string; head?: string }

/** One native engine serves local review, merge gates, and the PR dashboard. */
export function nativeReview(opts: ReviewOptions, format: 'text' | 'summary' | 'json') {
  if (opts.head && !opts.base) throw new Error('--head requires --base');
  if (opts.staged && opts.base) throw new Error('--staged cannot be combined with --base');
  return riskReport(opts.graph, opts.staged === true, opts.base, opts.base ? (opts.head ?? 'HEAD') : undefined, format);
}

export function changeReview(opts: ReviewOptions, full: boolean): ReviewSummary | ChangeReview {
  return JSON.parse(nativeReview(opts, full ? 'json' : 'summary').output);
}

/** The complete review: declarations, consumers and gaps, not just the summary. */
export function fullReview(opts: ReviewOptions): ChangeReview {
  return changeReview(opts, true) as ChangeReview;
}
