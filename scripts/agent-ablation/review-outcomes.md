# Compare change reviews

Choose real shared-symbol changes from multiple projects. Freeze each Git
range and have a maintainer label actual consumers before either review.
Keep agent, instructions, budget and repository revision fixed. Alternate
the order of normal editor/search access and the same access with Astria.
Start fresh sessions. Include setup, graph refresh and source verification
in elapsed time. Keep failures at the time limit and count stalls. Grade
consumer lists against the same labels without revealing the tool used.

Record two JSON lines per unique task and repetition. Use mode `search` or
`astria`. Supply a string `task` and nonnegative integer counts for
`missedConsumers`, `falsePositives`, `elapsedMs`, `tokens`, `stalls` and
`staleAnswers`. Record stale answers only when cited source is out of date.
Keep raw observations locally in bench-work/.

Run `node scripts/agent-ablation/review-outcomes.mjs bench-work/reviews.jsonl`.
Negative differences favor Astria. Inspect paired results by repository
and cold or warm setup separately before drawing general conclusions.
