/* eslint-disable @typescript-eslint/no-explicit-any */

// Hand-maintained mirror of the #[napi] surface in crates/astria-napi/src/lib.rs.
// native.ts types the lazy binding as this module, so any drift between the
// Rust signatures and this file is a compile error in the CLI, not a runtime
// surprise. Field names are camelCase (napi's default rename).

export interface PipelineResultJs {
  nodesAdded: number;
  edgesAdded: number;
  communities: number;
  report: string;
  semanticCached: number;
  semanticGated: number;
  llmInputTokens: number;
  llmOutputTokens: number;
  llmApiCalls: number;
  communitiesLabeled: number;
  communitiesReused: number;
  communitiesFailed: number;
  deepLinks: number;
}

export interface HealthReportJs {
  score: number;
  grade: string;
  deadCode: Array<string>;
  cycles: Array<string>;
  hubs: Array<string>;
  ageDays: number | null;
  nodeCount: number;
  edgeCount: number;
  text: string;
}

export interface DiagnoseReportJs {
  nodeCount: number;
  edgeCount: number;
  danglingEdges: number;
  selfLoops: number;
  duplicateEdges: number;
  stubNodes: number;
  unlinkedNodes: number;
  fileTypeCounts: Array<string>;
  topDanglingTargets: Array<string>;
  /** Per-file extraction completeness counts, "status: count". */
  extractionStatusCounts: Array<string>;
  /** Files whose last extraction was not complete, "path: status". */
  incompleteFiles: Array<string>;
  text: string;
  semanticCoverage: Array<string>;
}

export interface RiskReportJs {
  output: string;
  coverageComplete: boolean;
  unavailable: boolean;
}

export interface SvgCountsJs {
  nodes: number;
  edges: number;
  communities: number;
  truncated: boolean;
}

export interface Neo4jPushCountsJs {
  nodes: number;
  edges: number;
  communities: number;
  statements: number;
}

export interface GraphStatsJs {
  nodeCount: number;
  edgeCount: number;
  communityCount: number;
  fileCount: number;
  typeCounts: Record<string, number>;
  /** Whether this build includes the local embedding runtime. */
  embeddingsSupported: boolean;
  /** Per-file extraction completeness (complete / partial / unsupported / skipped / suspicious_empty / unknown). */
  extraction: Record<string, number>;
}

export interface GraphBuildInfoJs {
  recordedHead: string | null;
  currentHead: string | null;
  graphPublishedAt: string | null;
  astriaVersion: string | null;
  pipelineVersion: string | null;
  extractionHashVersion: string | null;
  buildConfiguration: string | null;
  currentExtractionHashVersion: string;
  staleExternalIndexes: string[];
}

export interface SourceCoverageJs {
  /** The project is a git work tree and git ran successfully. */
  insideGit: boolean;
  /** Why git could not be consulted, when it could not. */
  gitError: string | null;
  currentHead: string | null;
  /** HEAD most recently verified against this graph on a clean checkout. */
  recordedHead: string | null;
  /** Whether the work tree has uncommitted/untracked changes, when known. */
  treeDirty: boolean | null;
  filesChecked: number;
  filesMismatched: number;
  filesMissing: number;
  /** Up to five sample paths that drifted, for the gate's detail line. */
  driftSamples: string[];
  /** true/false = proven; null = cannot determine (not a repository, git
   *  failure, or unresolvable dirty-tree ambiguity). */
  coversHead: boolean | null;
  reason: string;
}

export interface GodNodeJs {
  id: string;
  label: string;
  degree: number;
  community: string | null;
}

export interface CommunityJs {
  id: number;
  label: string;
  summary: string | null;
  labelSource: string;
  cohesion: number | null;
  size: number;
}

export interface CommunitiesJs {
  modularity: number | null;
  communities: Array<CommunityJs>;
}

export interface QueryResultJs {
  route: string;
  snippetRefs: string[];
  suppressedLines: number;
  rankingMilliseconds: number;
  renderMilliseconds: number;
  text: string;
  nodeCount: number;
  edgeCount: number;
  /** Present when the node list was truncated — pass back as `cursor`. */
  nextCursor: number | null;
  graphBuiltAt: string | null;
  graphGeneration: string | null;
  freshness: GraphFreshnessJs | null;
  nodes: QueryNodeJs[];
  edges: QueryEdgeJs[];
  renderedTokens: number;
  elapsedMilliseconds: number;
  snapshotEstimatedBytes: number;
  /** Explicitly supplied seeds that resolved to no node. */
  unresolvedSeeds: string[];
  ambiguousSeeds: Array<{
    seed: string;
    candidates: Array<{ id: string; label: string; sourceFile: string; sourceLine?: number | null; repo?: string | null }>;
  }>;
}

export interface QueryNodeJs {
  retrievalReason: string;
  matchLine?: number | null;
  id: string; label: string; fileType: string; sourceFile: string;
  sourceLine: number | null; community: number | null;
  signature: string | null; summary: string | null;
}
export interface QueryEdgeJs {
  source: string; target: string; relation: string; confidence: string;
  confidenceScore: number | null; sourceFile: string; sourceLine: number | null;
}
export interface GraphFreshnessJs {
  status: string; added: number; modified: number; deleted: number; filesChecked: number;
  extractionHashVersion?: string; currentExtractionHashVersion: string;
  sourceChangesKnown: boolean; versionWarning?: string;
  extractionOutdated: boolean; artifactsChecked: boolean; artifactsConsistent: boolean | null;
  graphGeneration: string | null; graphBuiltAt: string | null; staleExternalIndexes: string[];
  manifestMilliseconds: number; discoveryMilliseconds: number; readHashMilliseconds: number; artifactMilliseconds: number;
  checkMilliseconds: number; checkPhase?: 'first' | 'repeat' | 'afterEdit'; error: string | null;
}
export function graphFreshness(root: string): GraphFreshnessJs;

export interface QueryDefaultsJs {
  budget: number | null;
  depth: number | null;
  /** Why a value was rejected, when one was; the caller falls back to the built-in defaults for that setting. */
  warning: string | null;
}
export function queryDefaults(root: string): QueryDefaultsJs;

export interface RepoMapJs {
  freshness: GraphFreshnessJs;
  renderedTokens: number;
  text: string;
  filesShown: number;
}

export interface PathResultJs {
  found: boolean;
  hops: number;
  text: string;
}

export interface EdgeInfoJs {
  neighborId: string;
  neighborLabel: string;
  neighborFile: string;
  neighborLine: number | null;
  /** True when the edge points from the explained node to the neighbor. */
  outgoing: boolean;
  relation: string;
  confidence: string;
  confidenceScore: number | null;
}

export interface ExplainResultJs {
  id: string;
  label: string;
  sourceFile: string;
  sourceLine: number | null;
  community: number | null;
  hyperedges: Array<string>;
  neighborCount: number;
  neighbors: Array<EdgeInfoJs>;
}

export interface AffectedHitJs {
  id: string;
  label: string;
  depth: number;
  relation: string;
  provenance: string;
  pathEvidence: string;
  path: Array<{ from: string; to: string; file: string; line?: number | null; relation: string; evidence: string }>;
  viaFile: string;
  viaLines: number[];
}

export interface AffectedResultJs {
  text: string;
  rankingMilliseconds: number;
  renderMilliseconds: number;
  renderedTokens: number;
  nextCursor: number | null;
  seed: string;
  seedLabel: string;
  seedFile: string;
  seedDefined: boolean;
  seedLine?: number;
  total: number;
  hits: Array<AffectedHitJs>;
  freshness: GraphFreshnessJs;
}

export interface DiffResultJs {
  nodesAdded: number;
  nodesRemoved: number;
  edgesAdded: number;
  edgesRemoved: number;
  addedNodeLabels: Array<string>;
  removedNodeLabels: Array<string>;
}

export interface HistoryEntryJs {
  id: number;
  question: string;
  answer: string | null;
  queriedAt: string;
}

export interface SavedResultJs {
  memoryPath: string;
  nodeId: string;
}

export interface GlobalAddResultJs {
  tag: string;
  nodesAdded: number;
  edgesAdded: number;
  sameTypeEdges: number;
  crossRepoCallEdges: number;
}

export interface GlobalListEntryJs {
  tag: string;
  nodes: number;
  edges: number;
  root: string;
  sourceCommit?: string;
  graphGeneration?: string;
  graphBuiltAt?: string;
  state: string;
}

export interface IngestCountsJs {
  nodesAdded: number;
  edgesAdded: number;
}

export interface IngestResultJs {
  savedPath: string;
  graphUpdated: boolean;
}

/** What `astria scip` registers: an index it makes, or one made elsewhere. */
export interface ScipRegisterJs {
  /** Directory to index, inside the project; the project root when omitted. */
  root?: string | null;
  /** Register the SCIP file at this path instead of running an indexer. */
  import?: string | null;
  /** Let npx fetch `@sourcegraph/scip-typescript` when the project has not installed it. */
  download?: boolean | null;
}

export interface ScipIndexJs {
  /** What `astria scip --remove` takes. */
  id: string;
  tool: string;
  version: string;
  /** Directory the documents are relative to, relative to the project root while inside it. */
  root: string;
  documents: number;
  occurrences: number;
  /** Unix time of registration. */
  indexedAt: number;
  /** Seconds the indexer took; importing a file takes none. */
  seconds: number;
  /** The index this one replaced, when there was one. */
  replaced: string | null;
}

export interface ScipBindingJs {
  documentsUsed: number;
  staleDocuments: number;
  symbolsMapped: number;
  callsBound: number;
  confirmed: number;
  conflicts: number;
  /** Callables the AST had no node for whose definition node the binder created. */
  definitionsSynthesized: number;
  /** Type references bound to their definition. */
  usesBound: number;
}

export interface ScipStatusJs {
  id: string;
  tool: string;
  version: string;
  root: string;
  indexedAt: number;
  documents: number;
  occurrences: number;
  /** Documents whose file changed or vanished since registration. */
  stale: number;
  /** What the last build bound through this index, when it was used. */
  binding: ScipBindingJs | null;
}

export interface SemanticCandidateJs {
  nodeId: string;
  cosine: number;
}

export interface McpHttpOptionsJs {
  root: string;
  host?: string | null;
  port?: number | null;
  token?: string | null;
  projects?: Array<string> | null;
  /** Browser origins allowed to send requests (exact match). */
  allowedOrigins?: Array<string> | null;
}

export function diagnoseGraph(root: string): DiagnoseReportJs;
export function riskReport(
  root: string,
  staged: boolean,
  base: string | undefined,
  head: string | undefined,
  format: 'text' | 'summary' | 'json',
): RiskReportJs;
export function exportSvgCmd(root: string, outPath: string): SvgCountsJs;
export function neo4jPushCmd(
  root: string,
  url: string,
  user?: string | null,
  pass?: string | null,
): Neo4jPushCountsJs;
export function healthReport(root: string): HealthReportJs;
export function saveQueryResult(
  root: string,
  question: string,
  answer: string,
  outcome?: string | null,
  correction?: string | null,
  sourceNodes?: Array<string> | null,
): SavedResultJs;
export function reflect(root: string): string;
export function globalAdd(root: string, tag?: string | null): GlobalAddResultJs;
export function globalRemove(tag: string): number;
export function globalList(): Array<GlobalListEntryJs>;
export function globalPath(source: string, target: string): string | null;
export function ingestScip(root: string, scipPath: string): IngestCountsJs;
export function ingestPostgres(root: string, dsn: string): IngestCountsJs;
export function scipIndex(root: string, options?: ScipRegisterJs | null): ScipIndexJs;
export function scipList(root: string): Array<ScipStatusJs>;
export function scipRemove(root: string, id: string): boolean;
export function runPipeline(
  root: string,
  noDedup?: boolean,
  embed?: boolean,
  labelCommunities?: boolean,
  deep?: boolean,
  cliVersion?: string | null,
): PipelineResultJs;
export function updatePipeline(
  root: string,
  noDedup?: boolean,
  embed?: boolean,
  labelCommunities?: boolean,
  deep?: boolean,
  cliVersion?: string | null,
): PipelineResultJs;
export function embeddingsSupported(): boolean;
export function graphStats(root: string): GraphStatsJs;
export function graphBuildInfo(root: string): GraphBuildInfoJs;
export function graphGeneration(root: string): string | null;
export function verifySourceCommit(root: string): SourceCoverageJs;
export function verifyReviewBase(root: string): SourceCoverageJs;
export function godNodes(root: string): Array<GodNodeJs>;
export interface SymbolLocationJs {
  id: string;
  label: string;
  file: string;
  line: number;
}
export function symbolIndex(root: string, limit?: number): SymbolLocationJs[];
export function listCommunities(root: string): CommunitiesJs;
export function exportJsonCmd(root: string, outPath: string): void;
export function exportHtmlCmd(root: string, outPath: string, mode?: string | null): void;
export function exportGraphmlCmd(root: string, outPath: string): void;
export function exportCypherCmd(root: string, outPath: string): number;
export function tokenBenchmark(root: string): string;
export function callflowMermaid(
  root: string,
  node: string,
  depth: number,
  direction: string,
): string;
export function nativeRelease(): string;
export function contextPage(body: string, budget: number, cursor: number): {text: string; nextCursor: number | null; renderedTokens: number};
export function queryGraph(
  root: string,
  question: string,
  mode: string,
  depth: number | null,
  budget: number,
  directed?: boolean | null,
  detail?: string | null,
  cursor?: number | null,
  seeds?: string[] | null,
  view?: string | null,
  seen?: string[] | null,
  operation?: 'callers' | 'callees' | 'tests' | 'source' | 'affected' | 'context' | null,
): QueryResultJs;
export function repoMap(root: string, budget: number, detail?: string | null): RepoMapJs;
export function findPath(
  root: string,
  source: string,
  target: string,
  directed?: boolean | null,
  detail?: string | null,
): PathResultJs;
export function explainNode(root: string, nodeId: string, relation?: string | null): ExplainResultJs | null;
export function affectedNode(
  root: string,
  node: string,
  depth?: number | null,
  relation?: string | null,
  budget?: number,
  cursor?: number,
): AffectedResultJs;
export function exportTree(root: string, out: string, maxChildren?: number | null): number;
export function exportWiki(root: string, outDir: string, maxKeyNodes?: number | null): number;
export function exportObsidian(root: string, outDir: string): number;
export function semanticCandidates(root: string, question: string): Array<SemanticCandidateJs>;
export function ingestUrl(
  root: string,
  url: string,
  author?: string | null,
  contributor?: string | null,
): IngestResultJs;
export function saveTranscript(
  root: string,
  source?: string | null,
  content?: string | null,
): IngestResultJs;
export function runMcpServer(root: string): void;
export function runMcpHttpServer(opts: McpHttpOptionsJs): void;
export function clusterOnly(
  root: string,
  resolution?: number | null,
  excludeHubs?: boolean | null,
): PipelineResultJs;
export function mergeGraphs(
  rootA: string,
  rootB: string,
  outRoot: string,
  sameRepo?: boolean | null,
): PipelineResultJs;
export function diffGraphs(rootA: string, rootB: string): DiffResultJs;
export function graphHistory(root: string, limit: number): Array<HistoryEntryJs>;
