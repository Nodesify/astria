import { DEFAULT_QUERY_BUDGET } from '../defaults';
import { contextPage } from '../native';

export type PageOptions = { budget?: string; cursor?: string };

export function pageOptions(opts: PageOptions) {
  const budget = Number(opts.budget ?? DEFAULT_QUERY_BUDGET);
  const cursor = Number(opts.cursor ?? 0);
  if (!Number.isInteger(budget) || budget < 1 || budget > 100000 ||
      !Number.isInteger(cursor) || cursor < 0 || cursor > 0xffffffff) {
    throw new Error('Expected --budget 1..100000 and a nonnegative 32-bit --cursor');
  }
  return { budget, cursor };
}

export function writePage(text: string, opts: PageOptions) {
  const { budget, cursor } = pageOptions(opts);
  const page = contextPage(text, budget, cursor);
  process.stdout.write(page.text);
  return page;
}
