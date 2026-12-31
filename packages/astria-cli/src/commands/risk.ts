import { changeReview, ReviewOptions } from './change-review';

export async function riskCommand(opts: ReviewOptions & { json?: boolean; strict?: boolean }) {
  try {
    const report = changeReview(opts);
    if (opts.json) {
      console.log(JSON.stringify(report, null, 2));
    } else {
      console.log(report.text);
    }
    if (report.status === 'unavailable' || (opts.strict && !report.coverageComplete)) process.exitCode = 1;
  } catch (e: any) {
    const error = e.message || String(e);
    if (opts.json) {
      console.log(JSON.stringify({ schemaVersion: 2, status: 'unavailable', score: null, coverageComplete: false, error }));
    } else {
      console.error(`Review unavailable: ${error}`);
    }
    process.exitCode = 1;
  }
}
