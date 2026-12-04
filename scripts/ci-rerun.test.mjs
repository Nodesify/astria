// Tests for ci-rerun.mjs: node --test "scripts/*.test.mjs"
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { cancelledBeforeStart, github, reasonToKeep, rerunCancelledBeforeStart } from './ci-rerun.mjs';

const REPO = 'Nodesify/astria';
const SHA = 'a'.repeat(40);
const NEXT = 'b'.repeat(40);
const OLDER = 'c'.repeat(40);

/// A job as the API describes it. `ran` picks between a job that reached a
/// runner and one that was cancelled before it did.
const job = (name, conclusion, ran = true) => ({
  name,
  conclusion,
  runner_name: ran ? 'GitHub Actions 12' : '',
  steps: ran ? [{ name: 'Set up job', conclusion: 'success' }] : [],
});
const neverStarted = name => job(name, 'cancelled', false);

const run = (overrides = {}) => {
  const theRun = { id: 1, event: 'push', status: 'completed', conclusion: 'failure', run_attempt: 1, head_branch: 'develop', head_sha: SHA, ...overrides };
  return { html_url: `https://github.com/${REPO}/actions/runs/${theRun.id}`, ...theRun };
};
const pullRequestRun = (overrides = {}) => run({ event: 'pull_request', pull_requests: [], ...overrides });

const atHead = { head: SHA, closed: false };
const keep = (theRun, jobs, anchor = atHead, maxAttempts = 5) => reasonToKeep(theRun, jobs, { maxAttempts, anchor });

// A stand-in for the GitHub API. GET looks `route` up in the tables built from
// the arguments; a POST to re-run is recorded, and fails for a run in
// `cannotRerun`. Every call lands in `calls`.
function api({ runs = {}, jobs = {}, commitPulls = {}, branches = {}, cannotRerun = [] } = {}) {
  const routes = {};
  const paged = rows => query => rows.slice((Number(query.page) - 1) * 100, Number(query.page) * 100);
  for (const [workflow, list] of Object.entries(runs)) {
    routes[`GET /repos/${REPO}/actions/workflows/${workflow}/runs`] = query => ({ total_count: list.length, workflow_runs: paged(list)(query) });
  }
  for (const [id, list] of Object.entries(jobs)) routes[`GET /repos/${REPO}/actions/runs/${id}/jobs`] = { total_count: list.length, jobs: list };
  for (const [sha, list] of Object.entries(commitPulls)) routes[`GET /repos/${REPO}/commits/${sha}/pulls`] = paged(list);
  for (const [name, sha] of Object.entries(branches)) routes[`GET /repos/${REPO}/branches/${name}`] = { name, commit: { sha } };
  const calls = [];
  const call = async (method, path, { optional = false } = {}) => {
    const [route, search] = path.split('?');
    const query = Object.fromEntries(new URLSearchParams(search));
    calls.push({ method, route, query });
    if (method === 'POST') {
      if (cannotRerun.includes(Number(route.match(/runs\/(\d+)\//)[1]))) throw new Error(`POST ${path} came back 403: Resource not accessible by integration`);
      return null;
    }
    const respond = routes[`${method} ${route}`];
    if (!respond) {
      if (optional) return null;
      throw new Error(`${method} ${path} came back 404: Not Found`);
    }
    return typeof respond === 'function' ? respond(query) : respond;
  };
  return { calls, call };
}

// Seven failures, of which two qualify and five do not for one reason each,
// and one run that did not fail and has no jobs defined. As the API returns
// them, the pull request runs do not list their pull request.
const WORLD = {
  runs: { 'ci.yml': [
    run({ id: 11 }),
    run({ id: 12, head_branch: 'feature' }),
    pullRequestRun({ id: 13 }),
    pullRequestRun({ id: 14, head_sha: OLDER }),
    run({ id: 15, event: 'workflow_dispatch', head_branch: 'main' }),
    run({ id: 16 }),
    run({ id: 17, run_attempt: 5 }),
    run({ id: 18, conclusion: 'success' }),
  ] },
  jobs: {
    11: [job('test (windows-latest)', 'success'), neverStarted('test (macos-latest)'), job('docs-sync', 'success')],
    12: [neverStarted('cli-test (macos-latest)')],
    13: [neverStarted('test (macos-latest)'), job('test (macos-latest)', 'success')],
    14: [neverStarted('test (macos-latest)')],
    15: [neverStarted('test (macos-latest)')],
    16: [neverStarted('test (macos-latest)'), job('deny', 'failure')],
    17: [neverStarted('test (macos-latest)')],
  },
  commitPulls: {
    [SHA]: [{ number: 7, state: 'open', head: { sha: SHA } }],
    [OLDER]: [{ number: 8, state: 'closed', head: { sha: OLDER } }],
  },
  branches: { develop: SHA, feature: NEXT },
};
const SINCE = '2026-12-04T06:00:00.000Z';
const look = (world, options = {}) => rerunCancelledBeforeStart({ call: world.call, repo: REPO, workflowIds: ['ci.yml'], since: SINCE, maxAttempts: 5, ...options });
const posts = world => world.calls.filter(call => call.method === 'POST').map(call => call.route);

test('a job cancelled before a runner took it is told apart from one that ran', () => {
  assert.equal(cancelledBeforeStart(neverStarted('test (macos-latest)')), true);
  // Cancelled, but on a runner: something stopped it as it ran.
  assert.equal(cancelledBeforeStart(job('test (macos-latest)', 'cancelled')), false);
  // A job that did not start for another reason is not ours to retry.
  assert.equal(cancelledBeforeStart(job('deny', 'failure', false)), false);
});

test('a run whose only unfinished jobs never started is re-run', () => {
  assert.equal(keep(run(), [neverStarted('test (macos-latest)')]), null);
  assert.equal(keep(run(), [job('test (windows-latest)', 'success'), neverStarted('test (macos-latest)')]), null);
  // Both macOS jobs of the run, beside a job that passed.
  assert.equal(keep(run(), [neverStarted('test (macos-latest)'), neverStarted('cli-test (macos-latest)'), job('npm-audit', 'success')]), null);
  assert.equal(keep(run({ run_attempt: 4 }), [neverStarted('test (macos-latest)')]), null);
});

test('a run in which something ran and did not pass is a real failure', () => {
  assert.equal(keep(run(), [job('deny', 'failure')]), 'has a job that ran: deny finished as failure');
  assert.equal(keep(run(), [job('test (windows-latest)', 'timed_out')]), 'has a job that ran: test (windows-latest) finished as timed_out');
  // Cancelled on a runner, beside a job that never started.
  assert.equal(keep(run(), [neverStarted('test (macos-latest)'), job('deny', 'cancelled')]), 'has a job that ran: deny finished as cancelled');
});

test('a run is left alone when there is nothing to gain from another attempt', () => {
  // The list endpoint returns finished runs whatever their conclusion.
  assert.equal(keep(run({ conclusion: 'success' }), [neverStarted('test (macos-latest)')]), 'did not finish as a failure');
  assert.equal(keep(run({ conclusion: 'cancelled' }), [neverStarted('test (macos-latest)')]), 'did not finish as a failure');
  assert.equal(keep(run({ status: 'in_progress', conclusion: '' }), [neverStarted('test (macos-latest)')]), 'did not finish as a failure');
  assert.equal(keep(run({ run_attempt: 5 }), [neverStarted('test (macos-latest)')]), 'has had 5 attempts');
  assert.equal(keep(run(), [job('test (windows-latest)', 'success'), job('publish', 'skipped')]), 'has no job to re-run');
  assert.equal(keep(run(), [neverStarted('test (macos-latest)')], null), 'has no open pull request or branch to run for');
  assert.equal(keep(run(), [neverStarted('test (macos-latest)')], { head: SHA, closed: true }), 'belongs to a closed pull request');
  assert.equal(keep(run(), [neverStarted('test (macos-latest)')], { head: NEXT, closed: false }), 'has been superseded by a newer commit');
});

test('re-runs only the runs whose unfinished jobs never started, and only their failed jobs', async () => {
  const world = api(WORLD);
  const said = [];
  const outcome = await look(world, { say: line => said.push(line) });
  assert.deepEqual(outcome.rerun, [11, 13]);
  assert.deepEqual(outcome.kept, [12, 14, 15, 16, 17]);
  assert.deepEqual(outcome.notFailed, 1);
  assert.deepEqual(posts(world), [
    `/repos/${REPO}/actions/runs/11/rerun-failed-jobs`,
    `/repos/${REPO}/actions/runs/13/rerun-failed-jobs`,
  ]);
  assert.deepEqual(said, [
    `re-ran https://github.com/${REPO}/actions/runs/11: test (macos-latest)`,
    `keep https://github.com/${REPO}/actions/runs/12: it has been superseded by a newer commit`,
    `re-ran https://github.com/${REPO}/actions/runs/13: test (macos-latest)`,
    `keep https://github.com/${REPO}/actions/runs/14: it belongs to a closed pull request`,
    `keep https://github.com/${REPO}/actions/runs/15: it has no open pull request or branch to run for`,
    `keep https://github.com/${REPO}/actions/runs/16: it has a job that ran: deny finished as failure`,
    `keep https://github.com/${REPO}/actions/runs/17: it has had 5 attempts`,
  ]);
  // Nothing was fetched for the run that did not fail: the stand-in has no
  // jobs for it, and would have refused.
  assert.equal(world.calls.some(call => call.route === `/repos/${REPO}/actions/runs/18/jobs`), false);
});

test('asks for the runs that finished since the cutoff, with each failure\'s latest jobs', async () => {
  const world = api(WORLD);
  await look(world);
  const [list] = world.calls;
  assert.equal(list.route, `/repos/${REPO}/actions/workflows/ci.yml/runs`);
  assert.deepEqual(list.query, { status: 'completed', created: `>=${SINCE}`, per_page: '100', page: '1' });
  assert.equal(world.calls[1].route, `/repos/${REPO}/actions/runs/11/jobs`);
  assert.equal(world.calls[1].query.filter, 'latest');
});

test('a dry run re-runs nothing, and says what it would have', async () => {
  const world = api(WORLD);
  const said = [];
  const outcome = await look(world, { dryRun: true, say: line => said.push(line) });
  assert.deepEqual(outcome.rerun, [11, 13]);
  assert.deepEqual(posts(world), []);
  assert.equal(said[0], `would re-run https://github.com/${REPO}/actions/runs/11: test (macos-latest)`);
  assert.equal(said.filter(line => line.startsWith('would re-run')).length, 2);
});

test('looks through every workflow it is given', async () => {
  const world = api({ ...WORLD, runs: { ...WORLD.runs, 'release.yml': [run({ id: 21, event: 'push', head_branch: 'v1.0.0' })] }, jobs: { ...WORLD.jobs, 21: [job('build (macos-latest)', 'failure')] } });
  const outcome = await rerunCancelledBeforeStart({ call: world.call, repo: REPO, workflowIds: ['ci.yml', 'release.yml'], since: SINCE, maxAttempts: 5 });
  assert.deepEqual(outcome.rerun, [11, 13]);
  assert.equal(world.calls.filter(call => call.route.includes('/workflows/release.yml/runs')).length, 1);
  assert.equal(world.calls.some(call => call.route === `/repos/${REPO}/actions/runs/21/jobs`), true);
});

test('follows the pages of a list', async () => {
  const many = Array.from({ length: 150 }, (_, i) => run({ id: 1000 + i }));
  const world = api({ runs: { 'ci.yml': many }, jobs: Object.fromEntries(many.map(theRun => [theRun.id, [job('deny', 'failure')]])) });
  const { rerun } = await look(world);
  assert.deepEqual(rerun, []);
  const pages = world.calls.filter(call => call.route.endsWith('/runs')).map(call => call.query.page);
  assert.deepEqual(pages, ['1', '2']);
  assert.equal(world.calls.filter(call => call.route.endsWith('/jobs')).length, 150);
});

test('a run that cannot be re-run is reported, the rest are still handled, and the failure is raised', async () => {
  const world = api({ ...WORLD, cannotRerun: [11] });
  const said = [];
  await assert.rejects(look(world, { say: line => said.push(line) }), /Could not re-run 1 of 2 run\(s\): 11\./);
  assert.deepEqual(posts(world), [
    `/repos/${REPO}/actions/runs/11/rerun-failed-jobs`,
    `/repos/${REPO}/actions/runs/13/rerun-failed-jobs`,
  ]);
  assert.equal(said[0], `could not re-run https://github.com/${REPO}/actions/runs/11: POST /repos/${REPO}/actions/runs/11/rerun-failed-jobs came back 403: Resource not accessible by integration`);
});

test('a pull request run is found through its commit, not the run\'s own list of pull requests', async () => {
  const world = api({
    runs: { 'ci.yml': [pullRequestRun({ id: 31 })] },
    jobs: { 31: [neverStarted('test (macos-latest)')] },
    commitPulls: { [SHA]: [{ number: 9, state: 'open', head: { sha: SHA } }] },
  });
  assert.deepEqual((await look(world)).rerun, [31]);
  assert.deepEqual(world.calls.map(call => call.route), [
    `/repos/${REPO}/actions/workflows/ci.yml/runs`,
    `/repos/${REPO}/actions/runs/31/jobs`,
    `/repos/${REPO}/commits/${SHA}/pulls`,
    `/repos/${REPO}/actions/runs/31/rerun-failed-jobs`,
  ]);
});

test('a commit that heads several pull requests counts as open while any of them is', async () => {
  const world = api({
    runs: { 'ci.yml': [pullRequestRun({ id: 32 })] },
    jobs: { 32: [neverStarted('test (macos-latest)')] },
    commitPulls: { [SHA]: [{ number: 5, state: 'closed', head: { sha: SHA } }, { number: 9, state: 'open', head: { sha: NEXT } }] },
  });
  const said = [];
  const outcome = await look(world, { say: line => said.push(line) });
  // Open, but it has taken more commits since the run.
  assert.deepEqual(outcome.rerun, []);
  assert.deepEqual(outcome.kept, [32]);
  assert.equal(said[0], `keep https://github.com/${REPO}/actions/runs/32: it has been superseded by a newer commit`);
});

test('a branch or pull request that is gone leaves its run alone', async () => {
  const gone = { runs: { 'ci.yml': [run({ id: 41, head_branch: 'deleted-branch' }), pullRequestRun({ id: 42 })] }, jobs: { 41: [neverStarted('test (macos-latest)')], 42: [neverStarted('test (macos-latest)')] } };
  const world = api(gone);
  assert.deepEqual((await look(world)).rerun, []);
  assert.deepEqual(posts(world), []);
});

test('github(): a 404 is null when optional, and an error otherwise', async () => {
  const real = globalThis.fetch;
  const asked = [];
  globalThis.fetch = async (url, init) => {
    asked.push({ url, init });
    return new Response(null, { status: 404 });
  };
  try {
    assert.equal(await github('t', 'GET', `/repos/${REPO}/branches/gone`, { optional: true }), null);
    await assert.rejects(github('t', 'GET', `/repos/${REPO}/pulls/1`), /came back 404/);
  } finally {
    globalThis.fetch = real;
  }
  // Asked of the API host only, with the repository path and the token.
  assert.equal(asked[0].url, `https://api.github.com/repos/${REPO}/branches/gone`);
  assert.equal(asked[0].init.headers.Authorization, 'Bearer t');
  // Nothing was sent for the path that refused.
  await assert.rejects(github('t', 'GET', 'https://evil.example/repos'), /Refusing a path that leaves the repository/);
  assert.equal(asked.length, 2);
});

test('github(): the body is parsed, and an empty one is null', async () => {
  const real = globalThis.fetch;
  globalThis.fetch = async url => new Response(url.endsWith('/pulls/9') ? '{"state":"open"}' : '', { status: url.endsWith('/pulls/9') ? 200 : 201 });
  try {
    assert.deepEqual(await github('t', 'GET', `/repos/${REPO}/pulls/9`), { state: 'open' });
    assert.equal(await github('t', 'POST', `/repos/${REPO}/actions/runs/9/rerun-failed-jobs`), null);
  } finally {
    globalThis.fetch = real;
  }
});
