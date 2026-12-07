# Context boundaries: astria vs OpenViking

Archived from `AGENTS.md` after the 2026-12-08 ablation: the hand-written
section did not improve answers and cost 194 always-on tokens. Kept here as
project policy for humans and for agents that open the docs deliberately.

astria indexes this repository's structure; OpenViking (when connected) holds
cross-project memory. They are complementary layers — never duplicate one into
the other.

1. Code facts belong in astria. Architecture, feature location, call paths, and
   change impact are graph queries (`repo_map`, `query`, `affected`). Do not
   ingest repository source into `viking://resources`: a prose copy of code
   goes stale and has no edges.
2. Intent facts belong in OpenViking. Decisions, rationale, workflows, and
   history are memory, not graph data. When a memory names code, store a
   `file:line` anchor so it points back to the graph.
3. Keep the pointer one-way (memory → graph). If a fact seems to exist in both
   stores, keep the code shape in astria and the reason in memory; copy
   neither.
