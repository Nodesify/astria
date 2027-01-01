import { queryDefaults, queryGraph } from '../native';
import { DEFAULT_QUERY_BUDGET } from '../defaults';

export async function queryCommand(question: string, opts: {
  graph: string;
  dfs: boolean;
  depth?: string;
  budget?: string;
  directed?: boolean;
  detail?: string;
  cursor?: string;
  embed?: boolean;
  seed?: string[];
  view?: string;
  seen?: string[];
  json?: boolean;
}) {
  try {
    const mode = opts.dfs ? 'dfs' : 'bfs';
    // Resolution order per setting: explicit flag > [query] in .astria.toml >
    // built-in default. A malformed project setting warns and falls back.
    const project = queryDefaults(opts.graph);
    if (project.warning) console.error(`warning: ${project.warning}`);
    const depth = Number(opts.depth ?? String(project.depth ?? 2));
    const budget = Number(opts.budget ?? String(project.budget ?? DEFAULT_QUERY_BUDGET));
    const cursor = Number(opts.cursor ?? '0');
    if (![depth, budget, cursor].every(Number.isSafeInteger) || depth < 0 || cursor < 0) {
      throw new Error('depth, budget and cursor must be integers; depth and cursor must be nonnegative');
    }
    // The native layer reads ASTRIA_EMBED at query time; the flag shares the
    // same switch so CLI and MCP callers get identical behavior.
    if (opts.embed === false) process.env.ASTRIA_EMBED = 'off';
    const seeds = (opts.seed ?? []).map((s) => s.trim()).filter((s) => s.length > 0);
    const result = queryGraph(
      opts.graph,
      question,
      mode,
      opts.depth === undefined && project.depth == null ? null : depth,
      budget,
      opts.directed ?? false,
      opts.detail,
      cursor,
      seeds.length > 0 ? seeds : null,
      opts.view,
      opts.seen,
    );
    if (opts.json) {
      console.log(
        JSON.stringify(
          {
            question,
            mode,
            route: result.route,
            view: opts.view ?? 'compact',
            snippetRefs: result.snippetRefs,
            suppressedLines: result.suppressedLines,
            depth: result.route === 'path' || result.route === 'risk' ? null : opts.depth === undefined && project.depth == null
              ? ({ callers: 1, callees: 1, definition: 0 } as Record<string, number>)[result.route] ?? depth : depth,
            budget,
            directed: result.route === 'path' || result.route === 'callees' || !!opts.directed,
            seeds,
            nodeCount: result.nodeCount,
            edgeCount: result.edgeCount,
            // Present when the node list was truncated; pass back as --cursor.
            nextCursor: result.nextCursor ?? null,
            graphBuiltAt: result.graphBuiltAt ?? null,
            graphGeneration: result.graphGeneration ?? null,
            freshness: result.freshness ?? null,
            nodes: result.nodes,
            edges: result.edges,
            renderedTokens: result.renderedTokens,
            rankingMilliseconds: result.rankingMilliseconds,
            renderMilliseconds: result.renderMilliseconds,
            elapsedMilliseconds: result.elapsedMilliseconds,
            snapshotEstimatedBytes: result.snapshotEstimatedBytes,
            unresolvedSeeds: result.unresolvedSeeds ?? [],
            ambiguousSeeds: result.ambiguousSeeds,
            text: result.text,
          },
          null,
          2,
        ),
      );
      return;
    }
    process.stdout.write(result.text);
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
