---
description: Review Git changes, consumers, related tests and coverage
---

Run `astria risk` for working changes, `astria risk --staged` for the index or
`astria risk --base <ref>` for a PR. No prior build or update is needed.
Report changed declarations, surviving consumers, related tests and the
strongest source anchors. Identify missing coverage explicitly, including
when the command exits 1. The score is a triage heuristic.
