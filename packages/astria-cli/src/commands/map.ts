import { measure } from '../usage';
import { repoMap } from '../native';
import { pageOptions } from './page';

export async function mapCommand(opts: {
  graph: string;
  budget: string;
  detail?: string;
  json?: boolean;
}) {
  try {
    measure(opts.graph, 'cli', 'map', () => {
      const { budget } = pageOptions(opts);
      const result = repoMap(opts.graph, budget, opts.detail);
      if (opts.json) {
        console.log(JSON.stringify(result, null, 2));
      } else process.stdout.write(result.text);
      return result;
    });
  } catch (e: any) {
    console.error(`Error: ${e.message || e}`);
    process.exitCode = 1;
  }
}
