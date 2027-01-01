# Compare change reviews

Use at least ten distinct changes across at least two repositories. The
question is whether Astria helps a reviewer catch real consumers at an
acceptable cost. Freeze the base, head, expected consumers and budget before
either review. Keep labels and the answer key away from both reviewers.

## Candidate changes

These are candidates only. Prefer new work when reviewers have already seen
the answer. For example, exclude the public README walkthrough from a blind run.

| Astria base | Head | What to trace |
| --- | --- | --- |
| `abc5093` | `45be7b0` | Code using exact TypeScript path aliases |
| `212bb38` | `abc5093` | Method resolution across typed receiver scopes |
| `f4e606e` | `1d3ff0c` | Query ranking that uses corpus-relative paths |
| `7f71e93` | `10872c4` | Call binding from a compiler index |
| `eda1916` | `228bdc6` | Go interface dispatch and inherited methods |

For the second repository, select real changes to a shared function
signature, a re-export, a renamed module, a deleted API and a method called
through an interface. Replace any candidate that has no verifiable consumer.
Record the repository and immutable range for each selection in
`bench-work/`. Keep private code and raw observations out of version control.

## Review protocol

1. Have a maintainer label consumers and their locations on each revision.
   Record which missed callers would matter at runtime. Freeze this evidence.
2. Alternate the order of normal editor/search access (`search`) and the same
   access with Astria (`astria`). Use fresh sessions, the same agent, task,
   revisions, instructions and time limit. Mark a comparison missing if a
   mandatory integration makes the baseline impossible.
3. Choose `cold` when Astria builds its first index or `warm` when it starts
   with an index. Give both observations the same setup label. Include setup,
   graph refresh, waiting and source verification in elapsed time.
4. Grade answers against the frozen labels without revealing the tool used.
   For each verified consumer that search missed and Astria found, record a
   stable source reference (revision, path, line) in `confirmedFinds`. Use
   an empty array when none qualifies. Review newly missed consumers and
   false positives individually, even if the counts balance out.

## Local records

Write one JSON object per line in `bench-work/reviews.jsonl`. The pair key
is `repo`, `task` (base..head plus a repetition ID) and `setup`. Use the
same key for both modes. The following illustrates the format with fictional
data only.

```jsonl
{"repo":"example","task":"base..head#1","setup":"cold","mode":"search","outcome":"completed","elapsedMs":10000,"missedConsumers":1,"falsePositives":0,"tokens":400,"stalls":0,"staleAnswers":0}
{"repo":"example","task":"base..head#1","setup":"cold","mode":"astria","outcome":"completed","elapsedMs":9000,"missedConsumers":0,"falsePositives":0,"tokens":420,"stalls":0,"staleAnswers":0,"confirmedFinds":["head:src/client.ts:42"]}
```

Record total model input tokens across every turn in `tokens`, including follow-up tool reads. Use the same accounting convention for both modes and record cache hits separately. Do not use the bytes or token counts of the tool response as a substitute. Use nonnegative integers. Count a stale answer only when its cited source
is out of date. For `failed` or `timeout`, keep the metadata and elapsed
time (the full budget for timeouts). Retain any known metrics and reason in
the raw record. Leave a missing observation absent.

```sh
node scripts/agent-ablation/review-outcomes.mjs bench-work/reviews.jsonl
```

The script lists missing and failed comparisons under `incomplete`. Inspect
their cost and causes alongside completed pairs. Differences subtract
search from Astria. Time saved is `100 * (searchMs - astriaMs) / searchMs`
per completed pair. Positive savings favor Astria. A zero baseline has null
savings and stays out of the median. Check the sample sizes and medians by
repository and setup. Repetitions of one change still count as one change.

The report separates elapsed-time savings from `medianInputTokenSavingsPercent`. The latter uses pairs with zero misses and false positives on both sides and positive baseline input. Report `correctTokenPairs` alongside that median. The proposed token goal is at least 25% median savings without worse review times, new misses or false positives. The small case list alone cannot establish savings.

## Decision after 30 days

Consider continued internal maintenance if paired median savings reach 20%
without new misses or false positives, or if reviewers confirm meaningful
omissions on at least two distinct changes at an acceptable verification
cost. Compare the benefit with monthly maintenance time. Incomplete or
biased samples leave the decision open.

Use `astria usage --since 30d --json` for local MCP call counts and timing
only. An explicit client label distinguishes voluntary calls, required
rules and automatic triggers. Keep all other calls unknown. CLI reviews
need their own records above. Neither these counts nor package downloads
identify users. Track external reuse separately through independently
verified repeat use by other teams.
