import { repoMap } from '../native';
import { pageOptions } from './page';

export async function mapCommand(opts: {
  graph: string;
  budget: string;
  detail?: string;
  json?: boolean;
}) {
  try {
    const { budget } = pageOptions(opts);
    const result = repoMap(opts.graph, budget, opts.detail);
    if (opts.json) {
      console.log(JSON.stringify(result, null, 2));
      return;
    }
    process.stdout.write(result.text);
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
