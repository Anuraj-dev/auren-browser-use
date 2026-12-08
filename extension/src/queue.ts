/** One action at a time per tab: a request holds its tab from its checks to its observation. */
const tails = new Map<number, Promise<unknown>>();

export function inTab<T>(tab: number, work: () => Promise<T>): Promise<T> {
  const prev = tails.get(tab) ?? Promise.resolve();
  const run = prev.then(work, work);
  const tail = run.catch(() => {});
  tails.set(tab, tail);
  tail.then(() => { if (tails.get(tab) === tail) tails.delete(tab); });
  return run;
}
