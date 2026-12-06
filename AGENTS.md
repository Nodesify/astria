## astria

This project has an astria knowledge graph at .astria/.
Access it through whichever path your agent has:
- MCP (when an astria MCP server is connected): repo_map, query_graph, explain,
  get_neighbors, shortest_path, affected, god_nodes, list_communities,
  graph_stats, health.
- CLI (works everywhere): astria map, query, explain, path, affected.

Always-on behaviors:
1. Prefer the graph over repeated text searches for architecture questions, feature
   location, cross-file logic flow, and change impact; orient with repo_map (or map,
   or .astria/graph_report.md), and run affected <node> before changing a shared symbol.
2. Before running grep/ripgrep to locate code, try astria query first --
   it answers with file:line provenance in one call against the already-built graph.
3. After modifying code, run astria update . (AST-only, no API cost) so the
   graph stays fresh; queries then report accurate staleness metadata.

Where slash-skills are supported (Claude Code, ZCode), /astria loads the full usage skill.
<!-- astria:managed -->

## Context boundaries: astria vs OpenViking

astria indexes this repository's structure; OpenViking (when connected) holds
cross-project memory. They are complementary layers — never duplicate one into
the other.

1. Code facts belong in astria. Architecture, feature location, call paths, and
   change impact are graph queries (repo_map, query, affected). Do not ingest
   repository source into viking://resources: a prose copy of code goes stale
   and has no edges.
2. Intent facts belong in OpenViking. Decisions, rationale, workflows, and
   history are memory, not graph data. When a memory names code, store a
   file:line anchor so it points back to the graph.
3. Keep the pointer one-way (memory -> graph). If a fact seems to exist in both
   stores, keep the code shape in astria and the reason in memory; copy neither.
