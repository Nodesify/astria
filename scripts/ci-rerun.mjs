// Re-run CI runs that failed only because GitHub cancelled a queued job
// before a runner picked it up.
//
//   node scripts/ci-rerun.mjs             re-run what qualifies
//   node scripts/ci-rerun.mjs --dry-run   say what would be re-run, and do nothing
//
// GitHub-hosted macOS runners run short of capacity at times. A queued job
// that is "not acquired by Runner" after repeated attempts is cancelled with
// no runner and no step, and the run finishes as a failure. On a pull request
// that leaves a required check red with nothing wrong in the code, and it
// stays red until someone re-runs the job by hand.
// .github/workflows/ci-rerun.yml runs this each time CI finishes.
//
// A run is re-run only when every job of it that did not pass was cancelled
// that way. A run in which something ran and then failed is a real failure and
// is left alone, as is a run that has had its attempts or whose pull request
// or branch has moved on since. Re-running the failed jobs of a run keeps the
// jobs that passed as they are.
import { pathToFileURL } from 'node:url';

const API = 'https://api.github.com';
const PER_PAGE = 100;

/// A job that never reached a runner before GitHub cancelled it: it has no
/// runner and no step. A job that ran, even into its timeout or a manual
/// cancellation, has a runner and at least one step.
export function cancelledBeforeStart(job) {
  return job.conclusion === 'cancelled' && !job.runner_name && (job.steps ?? []).length === 0;
}

/// The reasons that need no lookup: a run that is not a finished failure, or
/// one that has had its attempts.
export function reasonAtAGlance(run, maxAttempts) {
  if (run.status !== 'completed' || run.conclusion !== 'failure') return 'did not finish as a failure';
  if (run.run_attempt >= maxAttempts) return `has had ${run.run_attempt} attempts`;
  return null;
}

const PASSED = new Set(['success', 'skipped', 'neutral']);

/// Why a finished run is left alone, or null when its failed jobs should be
/// re-run. `anchor` is where the run's pull request or branch stands now:
/// `head` is its current commit and `closed` says the pull request is no
/// longer open. It is null when neither exists any more.
export function reasonToKeep(run, jobs, { maxAttempts, anchor }) {
  const atAGlance = reasonAtAGlance(run, maxAttempts);
  if (atAGlance) return atAGlance;
  const unfinished = jobs.filter(job => !PASSED.has(job.conclusion));
  if (unfinished.length === 0) return 'has no job to re-run';
  const ran = unfinished.find(job => !cancelledBeforeStart(job));
  if (ran) return `has a job that ran: ${ran.name} finished as ${ran.conclusion}`;
  if (!anchor) return 'has no open pull request or branch to run for';
  if (anchor.closed) return 'belongs to a closed pull request';
  if (anchor.head !== run.head_sha) return 'has been superseded by a newer commit';
  return null;
}

/// Everything a list endpoint returns, one page at a time. `key` is the field
/// the endpoint keeps its rows in, for one that does not return the rows
/// themselves. With `optional`, a 404 is an empty list.
async function list(call, path, key, { optional = false } = {}) {
  const rows = [];
  for (let page = 1; page <= 20; page += 1) {
    const body = await call('GET', `${path}&page=${page}`, { optional });
    if (!body) break;
    const batch = key ? body[key] : body;
    rows.push(...batch);
    if (batch.length < PER_PAGE) break;
  }
  return rows;
}

/// The anchor for one run: where its pull request or branch is now. Null for
/// any other kind of event, and for a pull request or branch that is gone.
/// A run's own `pull_requests` list is not to be relied on (it is empty for
/// every run here of a closed pull request), so the pull request is found
/// through the run's commit.
async function anchorOf(call, repo, run) {
  if (run.event === 'pull_request') {
    const associated = await list(call, `/repos/${repo}/commits/${run.head_sha}/pulls?per_page=${PER_PAGE}`, undefined, { optional: true });
    const open = associated.filter(pull => pull.state === 'open');
    if (open.length === 0) return associated.length === 0 ? null : { head: associated[0].head.sha, closed: true };
    return { head: open[0].head.sha, closed: false };
  }
  if (run.event === 'push' && run.head_branch) {
    const branch = await call('GET', `/repos/${repo}/branches/${encodeURIComponent(run.head_branch)}`, { optional: true });
    return branch ? { head: branch.commit.sha, closed: false } : null;
  }
  return null;
}

/// Look through the runs of `workflowIds` that finished since `since`, and
/// re-run the failed jobs of each failure `reasonToKeep` has nothing against.
/// Returns the ids of the runs re-run (in a dry run, of those that would have
/// been) and of the failures kept, with the count of runs that did not fail;
/// the reason each failure was kept goes to `say`. The list endpoint ignores
/// its `conclusion` filter and returns every finished run, so each run is
/// screened before anything is fetched for it. A run that cannot be re-run is
/// reported and the rest are still handled, then the failure is raised.
export async function rerunCancelledBeforeStart({ call, repo, workflowIds, since, maxAttempts, dryRun = false, say = () => {} }) {
  const outcome = { rerun: [], kept: [], notFailed: 0, couldNot: [] };
  for (const workflowId of workflowIds) {
    const created = encodeURIComponent(`>=${since}`);
    const runs = await list(call, `/repos/${repo}/actions/workflows/${workflowId}/runs?status=completed&created=${created}&per_page=${PER_PAGE}`, 'workflow_runs');
    for (const run of runs) {
      const atAGlance = reasonAtAGlance(run, maxAttempts);
      if (atAGlance) {
        if (run.conclusion !== 'failure') outcome.notFailed += 1;
        else {
          outcome.kept.push(run.id);
          say(`keep ${run.html_url}: it ${atAGlance}`);
        }
        continue;
      }
      const jobs = await list(call, `/repos/${repo}/actions/runs/${run.id}/jobs?filter=latest&per_page=${PER_PAGE}`, 'jobs');
      const kept = reasonToKeep(run, jobs, { maxAttempts, anchor: await anchorOf(call, repo, run) });
      if (kept) {
        outcome.kept.push(run.id);
        say(`keep ${run.html_url}: it ${kept}`);
        continue;
      }
      const names = jobs.filter(job => !PASSED.has(job.conclusion)).map(job => job.name).join(', ');
      if (dryRun) {
        outcome.rerun.push(run.id);
        say(`would re-run ${run.html_url}: ${names}`);
        continue;
      }
      try {
        await call('POST', `/repos/${repo}/actions/runs/${run.id}/rerun-failed-jobs`);
      } catch (error) {
        outcome.couldNot.push(run.id);
        say(`could not re-run ${run.html_url}: ${error.message}`);
        continue;
      }
      outcome.rerun.push(run.id);
      say(`re-ran ${run.html_url}: ${names}`);
    }
  }
  if (outcome.couldNot.length > 0) throw new Error(`Could not re-run ${outcome.couldNot.length} of ${outcome.rerun.length + outcome.couldNot.length} run(s): ${outcome.couldNot.join(', ')}.`);
  return outcome;
}

/// The GitHub REST API as `call(method, path)`, with `path` starting at
/// `/repos/`. Resolves to the response body, to null for a 404 when
/// `optional` is set, and rejects for every other error.
export async function github(token, method, path, { optional = false } = {}) {
  if (!path.startsWith('/repos/')) throw new Error(`Refusing a path that leaves the repository: ${path}`);
  const response = await fetch(`${API}${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      Accept: 'application/vnd.github+json',
      'X-GitHub-Api-Version': '2022-11-28',
    },
  });
  if (response.status === 404 && optional) return null;
  const text = await response.text();
  if (!response.ok) throw new Error(`${method} ${path} came back ${response.status}: ${text.slice(0, 200)}`);
  return text ? JSON.parse(text) : null;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const token = process.env.GH_TOKEN;
  const repo = process.env.GITHUB_REPOSITORY;
  if (!token || !repo) {
    console.error('Set GH_TOKEN to a token that can write actions on the repository, and GITHUB_REPOSITORY to that repository as owner/name.');
    process.exit(2);
  }
  const dryRun = process.argv.includes('--dry-run');
  const hours = Number(process.env.LOOKBACK_HOURS ?? 6);
  const { rerun, kept, notFailed } = await rerunCancelledBeforeStart({
    call: (method, path, options) => github(token, method, path, options),
    repo,
    workflowIds: (process.env.WORKFLOW_IDS ?? 'ci.yml').split(',').map(id => id.trim()).filter(Boolean),
    since: new Date(Date.now() - hours * 3_600_000).toISOString(),
    maxAttempts: Number(process.env.MAX_ATTEMPTS ?? 5),
    dryRun,
    say: message => console.log(message),
  });
  console.log(`${dryRun ? 'would re-run' : 're-ran'} ${rerun.length} run(s), kept ${kept.length} failure(s), and left ${notFailed} run(s) that did not fail.`);
}
