import { measure } from '../usage';
import { writePage, type PageOptions } from './page';
import { nativeReview, ReviewOptions } from './change-review';

export async function riskCommand(opts: PageOptions & ReviewOptions & { json?: boolean; strict?: boolean }) {
  try {
    measure(opts.graph, 'cli', 'risk', () => {
      const report = nativeReview(opts, opts.json ? 'json' : 'text');
      const page = opts.json ? undefined : writePage(report.output, opts);
      if (opts.json) console.log(report.output);
      if (report.unavailable || (opts.strict && !report.coverageComplete)) process.exitCode = 1;
      return { ...page, failed: report.unavailable };
    });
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
