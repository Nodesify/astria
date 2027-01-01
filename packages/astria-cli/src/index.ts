#!/usr/bin/env node

import { Command, Help } from 'commander';
import { DEFAULT_QUERY_BUDGET } from './defaults';
import { runCommand } from './commands/run';
import { healthCommand } from './commands/health';
import { riskCommand } from './commands/risk';
import { statsCommand } from './commands/stats';
import { godNodesCommand } from './commands/god-nodes';
import { communitiesCommand } from './commands/communities';
import { explainCommand } from './commands/explain';
import { exportCommand } from './commands/export';
import { callflowCommand } from './commands/callflow';
import { queryCommand, type QueryCommand } from './commands/query';
import { pathCommand } from './commands/path';
import { mapCommand } from './commands/map';
import { affectedCommand } from './commands/affected';
import { mcpCommand } from './commands/mcp';
import { treeCommand } from './commands/tree';
import { wikiCommand } from './commands/wiki';
import { prsCommand } from './commands/prs';
import { addCommand } from './commands/add';
import { scipCommand } from './commands/scip';
import { diagnoseCommand } from './commands/diagnose';
import { saveResultCommand, reflectCommand } from './commands/feedback';
import { globalAddCommand, globalRemoveCommand, globalListCommand, globalPathCommand } from './commands/global';
import { hookGuard } from './commands/hook-guard';
import { refresh } from './commands/refresh';
import { watchCommand } from './commands/watch';
import { clusterCommand } from './commands/cluster';
import { mergeCommand } from './commands/merge';
import { diffCommand } from './commands/diff';
import { historyCommand } from './commands/history';
import { statusCommand } from './commands/status';
import { registerInstallCommand } from './commands/install';
import { registerSetupCommand } from './commands/setup';
import { usageCommand } from './commands/usage';
import { versionCommand } from './commands/version';
import { doctorCommand } from './commands/doctor';
import { registerHookCommand } from './commands/hook';
import { mergeDriverInstall, mergeDriverRun, mergeDriverUninstall } from './commands/merge-driver';
import { digestCommand } from './commands/digest';
import { mergeGateCommand } from './commands/merge-gate';

const program = new Command();

const primary = ['explore', 'setup', 'risk', 'run', 'map', 'query', 'context', 'callers', 'callees', 'tests', 'source', 'affected', 'explain', 'path', 'status', 'doctor', 'update'];
const help = new Help();
program
  .name('astria')
  .description('Find code, trace dependencies and review changes locally')
  .version(require('../package.json').version)
  .enablePositionalOptions()
  .option('--help-all', 'List advanced commands and integrations')
  .showHelpAfterError()
  .configureHelp({
    visibleCommands(cmd) {
      const commands = help.visibleCommands(cmd);
      if (cmd !== program) return commands;
      if (program.opts().helpAll) return commands.sort((a, b) => a.name().localeCompare(b.name()));
      return primary.flatMap(name => commands.filter(c => c.name() === name));
    },
  })
  .addHelpText('after', `
Start with a change
  astria risk --staged       Review callers and tests without building a persistent graph

Explore a repository
  astria                     Open Explorer in a terminal
  astria setup --interactive Preview and choose integrations
  astria run .               Build a local index
  astria query "where are sessions created"

Use astria --help-all for advanced tools, or astria doctor for setup problems.`);

program
  .command('run')
  .description('Index a directory without installing integrations')
  .argument('<path>', 'Directory to analyze')
  .option('--no-dedup', 'Skip near-duplicate node merging')
  .option('--backend <name>', 'Semantic LLM backend: claude, openai (any OpenAI-compatible), azure (Azure OpenAI), bedrock (AWS SigV4), kimi (Moonshot), or gemini')
  .option('--judge <name>', 'Decision layer over the backend: jev (TypeSafe System One — gates trivial files, re-judges relations/node types, adds calibrated edge confidence)')
  .option('--model <name>', 'Semantic LLM model name (backend-specific)')
  .option('--wiki', 'Also export a markdown wiki to .astria/wiki')
  .option('--embed', 'Compute local embeddings: similar_to edges + semantic query recall (one-time ~615 MB local model download, then offline)')
  .option('--label-communities', 'Name communities thematically with one LLM call per changed community (requires a semantic backend)')
  .option('--deep', 'Second extraction tier: LLM-linked cross-file concept edges, cached per file (requires a semantic backend)')
  .option('--global', 'After building, merge this repo into the cross-repo global graph')
  .option('--as <tag>', 'Repo tag for --global (defaults to the directory name)')
  .action((path, opts) => runCommand(path, { ...opts, global: opts.global, as: opts.as }));

program
  .command('update')
  .description('Refresh the graph using its saved indexing policy')
  .argument('<path>', 'Directory to update')
  .option('--no-dedup', 'Skip near-duplicate node merging')
  .option('--dedup', 'Enable near-duplicate merging in the saved policy')
  .option('--backend <name>', 'Semantic LLM backend: claude, openai (any OpenAI-compatible), azure (Azure OpenAI), bedrock (AWS SigV4), kimi (Moonshot), or gemini')
  .option('--judge <name>', 'Decision layer over the backend: jev (TypeSafe System One — gates trivial files, re-judges relations/node types, adds calibrated edge confidence)')
  .option('--model <name>', 'Semantic LLM model name (backend-specific)')
  .option('--embed', 'Compute local embeddings: similar_to edges + semantic query recall (one-time ~615 MB local model download, then offline)')
  .option('--no-embed', 'Disable local embeddings and remove their vectors and similarity edges')
  .option('--label-communities', 'Name communities thematically with one LLM call per changed community (requires a semantic backend)')
  .option('--no-label-communities', 'Disable community naming in the saved policy')
  .option('--deep', 'Second extraction tier: LLM-linked cross-file concept edges, cached per file (requires a semantic backend)')
  .option('--no-deep', 'Disable concept linking in the saved policy')
  .option('--quiet', 'Suppress progress lines')
  .option('--if-stale <minutes>', 'Skip a recent graph when its source and Git baseline are current')
  .option('--refresh-policy', 'Explicitly replace the saved indexing policy with the supplied options')
  .option('--llm-budget <n>', 'Maximum LLM tokens for an explicitly selected paid indexing policy')
  .action(async (path, opts, command) => {
    try {
      process.exitCode = await refresh(path, {
        ...opts,
        dedup: command.getOptionValueSource('dedup') === 'cli' ? opts.dedup : undefined,
        ifStale: opts.ifStale ? Number(opts.ifStale) : undefined,
      });
    } catch (error: any) {
      console.error(error.message);
      process.exitCode = 1;
    }
  });

program
  .command('watch')
  .description('Watch for file changes and auto-rebuild')
  .argument('<path>', 'Directory to watch')
  .option('--debounce <ms>', 'Debounce interval in milliseconds', '3000')
  .option('--max-wait <ms>', 'Maximum delay before indexing continuous edits', '15000')
  .option('--timeout <s>', 'Kill a rebuild that runs longer than this many seconds (0 disables; default 600, or ASTRIA_REBUILD_TIMEOUT)')
  .action(watchCommand);

program
  .command('explain')
  .description('Explain a node and its connections')
  .argument('<node>', 'Node ID or label')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--json', 'Emit machine-readable JSON')
  .option('--relation <type>', 'Filter connections before ranking')
  .option('--budget <n>', 'Maximum tokens for the rendered page', String(DEFAULT_QUERY_BUDGET))
  .option('--cursor <n>', 'Continue at the record offset from the previous page', '0')
  .action(explainCommand);

program.command('explore')
  .description('Browse symbols, inspect changes and copy context in a terminal')
  .argument('[path]', 'Project root', '.')
  .action(async (root: string) => {
    try {
      if (!process.stdin.isTTY || !process.stdout.isTTY) throw new Error('Explorer needs a terminal. Use astria query or astria setup --dry-run in scripts.');
      const { explore } = await import('./explore.js');
      await explore(root);
    } catch (error) {
      console.error(error instanceof Error ? error.message : String(error));
      process.exitCode = 1;
    }
  });

const queries = [
  program.command('query').description('Find code, callers, dependencies, paths and change evidence'),
  program.command('context').description('Get a symbol definition, production callers, related tests and verified excerpts'),
  program.command('callers').description('Find incoming calls to a symbol'),
  program.command('callees').description('Find calls made by a symbol'),
  program.command('tests').description('Find related tests through indexed dependencies'),
  program.command('source').description('Read verified source around a definition'),
];
for (const command of queries) {
  const name = command.name() as QueryCommand;
  const search = name === 'query' || name === 'context';
  command
    .argument(search ? '<question>' : '<symbol>', search ? 'Search terms' : 'Node ID or label')
    .option('--graph <path>', 'Path to project root', '.')
    .option('--depth <n>', 'Override depth (calls 1, definitions 0, otherwise 2, or [query] depth in .astria.toml)')
    .option('--budget <n>', `Token budget for output (default ${DEFAULT_QUERY_BUDGET}, or [query] budget in .astria.toml)`)
    .option('--detail <level>', 'Fidelity tier: "high" keeps only EXTRACTED/DECLARED facts')
    .option('--cursor <n>', 'Continuation token from a previous truncated query', '0')
    .option('--view <level>', 'Evidence level: compact, signature or source', name === 'source' || name === 'context' ? 'source' : 'compact')
    .option('--seen <ref>', 'Skip source lines from a previous snippet reference (repeatable)', (value: string, previous: string[]) => [...previous, value], [] as string[])
    .option('--session <name>', 'Reuse verified source references within a named project task')
    .option('--json', 'Emit machine-readable JSON')
    .action((term, options) => queryCommand(term, options, name));
  if (search) command
    .option('--dfs', 'Use depth-first search instead of breadth-first')
    .option('--directed', 'Follow edges only in their stored direction (caller -> callee)')
    .option('--no-embed', 'Skip auto-merged embedding seeds even when the graph has vectors')
    .option('--seed <symbol>', 'Explicit starting node ID, label or source path (repeatable)', (value: string, previous: string[]) => [...previous, value], [] as string[]);
}

program
  .command('path')
  .description('Find shortest path between two nodes')
  .argument('<source>', 'Source node label')
  .argument('<target>', 'Target node label')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--directed', 'Follow edges only in their stored direction (caller -> callee)')
  .option('--detail <level>', 'Fidelity tier: "high" keeps only EXTRACTED/DECLARED facts')
  .option('--json', 'Emit machine-readable JSON')
  .option('--budget <n>', 'Maximum tokens for the rendered page', String(DEFAULT_QUERY_BUDGET))
  .option('--cursor <n>', 'Continue at the record offset from the previous page', '0')
  .action(pathCommand);

program
  .command('map')
  .description('Repo map: PageRank-ranked files with top symbols, within a token budget')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--budget <n>', 'Token budget for output', String(DEFAULT_QUERY_BUDGET))
  .option('--detail <level>', 'Fidelity tier: "high" keeps only EXTRACTED/DECLARED facts')
  .option('--json', 'Emit machine-readable JSON')
  .action(mapCommand);

program
  .command('affected')
  .description('Find potential consumers of a symbol in the indexed graph')
  .argument('<node>', 'Exact node ID, unambiguous label, or source file path')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--depth <n>', 'Maximum hops to traverse', '2')
  .option('--relation <type>', 'Only follow one relation (e.g. calls, imports, uses)')
  .option('--json', 'Emit machine-readable JSON')
  .option('--budget <n>', 'Maximum tokens for the rendered page', String(DEFAULT_QUERY_BUDGET))
  .option('--cursor <n>', 'Continue at the record offset from the previous page', '0')
  .action(affectedCommand);

program
  .command('god-nodes')
  .description('List the highest-degree hub nodes (CLI parity with the MCP god_nodes tool)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--json', 'Emit machine-readable JSON')
  .action(godNodesCommand);

program
  .command('communities')
  .description('List communities with labels, size, cohesion, and modularity (CLI parity with the MCP list_communities tool)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--json', 'Emit machine-readable JSON')
  .action(communitiesCommand);

program
  .command('health')
  .description('Code-health report: unreachable-symbol candidates, file cycles, hub concentration, staleness (heuristic score)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--json', 'Emit machine-readable JSON')
  .option('--min-score <n>', 'Exit non-zero when the health score is below this (CI gate)')
  .action(healthCommand);

program
  .command('risk')
  .description('Review changed declarations, consumers, tests and coverage from Git snapshots')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--staged', 'Only staged changes (git diff --cached) instead of the whole working tree')
  .option('--base <ref>', 'Review changes from the merge base with this Git reference')
  .option('--head <ref>', 'Review this Git revision instead of the working tree')
  .option('--json', 'Emit machine-readable JSON')
  .option('--strict', 'Fail on partial coverage as well as unavailable reviews')
  .option('--budget <n>', 'Maximum tokens for the rendered page', String(DEFAULT_QUERY_BUDGET))
  .option('--cursor <n>', 'Continue at the record offset from the previous page', '0')
  .action(riskCommand);

const exportsCmd = program
  .command('export')
  .enablePositionalOptions()
  .description('Export graph to JSON, HTML, GraphML, SVG, Cypher (Neo4j), or FalkorDB Cypher')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--out <file>', 'Output file', 'graph.json')
  .option('--format <type>', 'Export format: json, html, graphml, cypher, svg, falkordb', 'json')
  .option('--mode <mode>', 'HTML visualization mode: standard or large', 'standard')
  .option('--neo4j-push <url>', 'Push to a live Neo4j (bolt://host:port) instead of writing a file — pairs with --format cypher')
  .option('--neo4j-user <user>', 'Neo4j username (default: neo4j or NEO4J_USERNAME)')
  .option('--neo4j-pass <pass>', 'Neo4j password (default: NEO4J_PASSWORD)')
  .option('--redis-push <host:port>', 'Push FalkorDB Cypher to a live FalkorDB/Redis (host:port) — pairs with --format falkordb; requires redis-cli')
  .option('--graph-name <name>', 'FalkorDB graph name', 'astria')
  .action(exportCommand);

exportsCmd
  .command('callflow')
  .description('Mermaid call-flow diagram: what a node calls (or what calls it)')
  .argument('<node>', 'Node id, exact label, or bare name')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--depth <n>', 'Traversal depth', '2')
  .option('--direction <dir>', 'out (what it calls), in (what calls it), both', 'out')
  .option('--out <file>', 'Write the mermaid block to a file instead of stdout')
  .action(callflowCommand);

program
  .command('cluster-only')
  .description('Run cluster + analyze + report only (no extract/build)')
  .argument('<path>', 'Directory with existing graph')
  .option('--resolution <r>', 'Community granularity 0.0–1.0: higher values produce more, smaller communities', '0')
  .option('--exclude-hubs', 'Keep high-degree hub nodes out of propagation so they cannot glue communities together (hubs are attached to their strongest community afterwards)')
  .action((path: string, opts: { resolution: string; excludeHubs?: boolean }) => clusterCommand(path, { resolution: opts.resolution, excludeHubs: opts.excludeHubs }));

program
  .command('merge')
  .description('Merge two graphs into a new output graph (cross-repo by default: ids namespaced per root; --same-repo shares ids and errors on conflicts)')
  .argument('<pathA>', 'First project root')
  .argument('<pathB>', 'Second project root')
  .argument('<outPath>', 'Output project root')
  .option('--same-repo', 'Treat both inputs as one repository: no id namespacing; differing definitions under the same id fail the merge')
  .action(mergeCommand);

program
  .command('diff')
  .description('Compare two graphs and show differences')
  .argument('<pathA>', 'First project root')
  .argument('<pathB>', 'Second project root')
  .action(diffCommand);

program
  .command('history')
  .description('Show recent query history')
  .option('--limit <n>', 'Number of entries to show', '20')
  .option('--graph <path>', 'Path to project root', '.')
  .action(historyCommand);

program
  .command('mcp')
  .description('Run an MCP server exposing the graph to AI agents — stdio by default, or HTTP with --http')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--http', 'Serve MCP over HTTP (Streamable HTTP) instead of stdio — one server, many clients')
  .option('--host <addr>', 'HTTP bind address (default 127.0.0.1; non-loopback requires a token)')
  .option('--port <n>', 'HTTP port', '8620')
  .option('--token <token>', 'Bearer token for HTTP serving (default: ASTRIA_MCP_TOKEN; required off-loopback)')
  .option('--allow-origin <origin...>', 'Browser origins allowed to send HTTP requests, e.g. "http://localhost:5173" (requests with an Origin header are refused unless listed; native clients send none)')
  .option('--projects <paths...>', 'Additional projects to serve: "name=path" or "path" (project name defaults to the directory name)')
  .action(mcpCommand);

exportsCmd
  .command('tree')
  .description('Export a collapsible filesystem tree of all graph symbols (self-contained HTML)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--out <file>', 'Output HTML file', 'tree.html')
  .option('--max-children <n>', 'Max symbols shown per directory', '40')
  .action(treeCommand);

exportsCmd
  .command('wiki')
  .description('Export a Wikipedia-style markdown wiki (index.md + one article per community and god node)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--out <dir>', 'Output directory', '.astria/wiki')
  .option('--max-nodes <n>', 'Max key concepts listed per community article', '25')
  .option('--format <type>', 'markdown (wiki articles) or obsidian (vault: per-node notes + canvas)', 'markdown')
  .action(wikiCommand);

program
  .command('prs')
  .description('Map open pull requests onto the knowledge graph: CI state, review status, worktree mapping, ranked review queue, merge-order risk')
  .argument('[count]', 'Number of PRs to analyze', '20')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--conflicts', 'Flag shared changed/affected symbols for review coordination')
  .option('--triage', 'Compact per-PR triage lines instead of the full dashboard')
  .option('--queue', 'Print only the ranked review queue')
  .option('--json', 'Emit machine-readable JSON (ranked queue with all signals)')
  .action(prsCommand);

program
  .command('add')
  .description('Fetch a URL (arXiv paper, tweet, webpage, image, PDF) into ./raw, or save a transcript, and update the graph')
  .argument('[url]', 'URL to fetch (required unless --scip/--postgres/--transcript is given)')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--author <name>', 'Author recorded in the saved metadata')
  .option('--contributor <name>', 'Contributor recorded in the saved metadata')
  .option('--scip <file>', 'Ingest a simplified SCIP JSON index instead of fetching a URL')
  .option('--postgres <dsn>', 'Introspect a live PostgreSQL schema (requires psql on PATH) instead of fetching a URL')
  .option('--transcript <file>', 'Save a transcript (.md/.txt file, or - to read piped stdin) into .astria/transcripts/ and update the graph')
  .action(addCommand);

program
  .command('scip')
  .description('Register a compiler index (rust-analyzer or scip-typescript) so update binds calls to their definitions')
  .argument('[path]', 'Project root with an existing graph', '.')
  .option('--root <dir>', 'Directory to index (default: the project root); with --import, the directory the index was made for')
  .option('--import <file>', 'Register a SCIP index made elsewhere (e.g. in CI) instead of running an indexer')
  .option('--download', 'Let npx fetch @sourcegraph/scip-typescript when the project has not installed it')
  .option('--list', 'List the registered indexes instead of registering one')
  .option('--remove <id>', 'Forget a registered index instead of registering one')
  .option('--json', 'Emit machine-readable JSON')
  .action(scipCommand);

program
  .command('status')
  .description('Check freshness, active refreshes and build provenance')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--json', 'Emit machine-readable JSON')
  .option('--stats', 'Read only graph counts, types and extraction statistics')
  .action(opts => opts.stats ? statsCommand(opts) : statusCommand(opts));

program
  .command('usage')
  .description('Local context and usage statistics for MCP, CLI and Explorer')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--since <duration>', 'Window such as 24h, 7d or 30m', '7d')
  .option('--json', 'Emit machine-readable JSON')
  .action(usageCommand);

program
  .command('version')
  .description('Print the astria version')
  .option('--json', 'Emit machine-readable JSON')
  .action(versionCommand);

registerSetupCommand(program);
registerInstallCommand(program);
program.command('doctor')
  .description('Check the local index, runtime, agents and hooks')
  .option('--fix', 'Repair registered integrations and relink existing managed Git hooks')
  .option('--dry-run', 'Preview --fix without writing')
  .option('--graph <path>', 'Project root', '.')
  .option('--scope <scope>', 'project or user', 'project')
  .option('--json', 'Machine-readable report; exit 1 on errors')
  .option('--integrity', 'Inspect graph integrity and extraction coverage only')
  .action(opts => opts.integrity && !opts.fix && !opts.dryRun ? diagnoseCommand(opts) : doctorCommand(opts));
registerHookCommand(program);

const mergeDriverCmd = program
  .command('merge-driver')
  .description('Git merge driver for .astria/graph.json — union-merges parallel-branch graph commits instead of conflicting');

mergeDriverCmd
  .command('install')
  .description('Wire the driver into .gitattributes + git config (idempotent)')
  .action(() => {
    try {
      for (const msg of mergeDriverInstall(process.cwd())) {
        console.log(msg);
      }
    } catch (err: any) {
      console.error(err.message || err);
      process.exitCode = 1;
    }
  });

mergeDriverCmd
  .command('uninstall')
  .description('Remove the .gitattributes entries and git config the install step added')
  .action(() => {
    try {
      for (const msg of mergeDriverUninstall(process.cwd())) {
        console.log(msg);
      }
    } catch (err: any) {
      console.error(err.message || err);
      process.exitCode = 1;
    }
  });

mergeDriverCmd
  .command('run')
  .description('Invoked by git during a merge — do not call by hand')
  .argument('<base>', 'Base version path (%O)')
  .argument('<ours>', 'Ours version path, merged in place (%A)')
  .argument('<theirs>', 'Theirs version path (%B)')
  .allowUnknownOption(true)
  .action((base: string, ours: string, theirs: string) => {
    process.exitCode = mergeDriverRun(base, ours, theirs);
  });

program
  .command('digest')
  .description('Engineering digest from the graph: overview, health, hubs, communities, LLM spend — cron/CI friendly')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--out <file>', 'Write the markdown digest to a file instead of stdout')
  .option('--json', 'Emit machine-readable JSON')
  .action(digestCommand);

program
  .command('merge-gate')
  .description('Check freshness and coverage in CI, with optional score thresholds')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--max-age-hours <h>', 'Fail when the graph is older than this', '24')
  .option('--min-health <n>', 'Enforce a minimum health score (default advisory)')
  .option('--max-risk <n>', 'Enforce a maximum risk score (default advisory)')
  .option('--staged', 'Assess the staged diff only (git diff --cached)')
  .option('--base <ref>', 'Score the committed diff base...head (CI/PR mode — a clean checkout has no working-tree diff; e.g. --base origin/main)')
  .option('--head <ref>', 'Head ref of the range (default HEAD; requires --base)')
  .option('--json', 'Emit machine-readable JSON')
  .action(mergeGateCommand);


program
  .command('save-result')
  .description('Save a Q/A pair into the graph memory for future runs')
  .argument('<question>', 'The question that was asked')
  .option('--graph <path>', 'Path to project root', '.')
  .option('--answer <text>', 'The answer to record')
  .option('--answer-file <path>', 'Read the answer from a file')
  .option('--outcome <kind>', 'useful | dead_end | corrected')
  .option('--correction <text>', 'Corrections to the recorded answer')
  .option('--nodes <ids>', 'Comma-separated source node ids this answer cites')
  .action(saveResultCommand);

program
  .command('reflect')
  .description('Aggregate memory outcomes into .astria/reflections/LESSONS.md')
  .option('--graph <path>', 'Path to project root', '.')
  .action(reflectCommand);

const globalCmd = program
  .command('global')
  .description('Cross-repo global graph: merge many repo graphs into one queryable store');

globalCmd
  .command('add')
  .description('Merge a repo graph into the global store (idempotent by tag)')
  .argument('<path>', 'Repo root with a .astria directory')
  .option('--as <tag>', 'Repo tag (defaults to the directory name)')
  .action(globalAddCommand);

globalCmd
  .command('remove')
  .description('Remove a repo from the global graph')
  .argument('<tag>', 'Repo tag')
  .action(globalRemoveCommand);

globalCmd
  .command('list')
  .description('List repos registered in the global graph')
  .action(() => globalListCommand());

globalCmd
  .command('path')
  .description('Shortest path across repos in the global graph')
  .argument('<source>', 'Source node id or unique label')
  .argument('<target>', 'Target node id or unique label')
  .action(globalPathCommand);

program
  .command('hook-guard')
  .description('Editor PreToolUse guard (installed into .claude/settings.json) — internal use')
  .argument('<mode>', 'search | read | gemini')
  .allowUnknownOption(true)
  .action((mode: string) => {
    hookGuard(mode, process.argv.slice(4));
  });

if (require.main === module) {
  if (process.argv.length === 2) {
    if (process.stdin.isTTY && process.stdout.isTTY) void program.parseAsync(['explore'], { from: 'user' });
    else program.outputHelp();
  } else if (process.argv[2] === '--help-all') {
    program.setOptionValue('helpAll', true);
    program.outputHelp();
  } else void program.parseAsync();
}

export { program };
