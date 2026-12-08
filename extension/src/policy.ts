/** The site lists and limits the host sends (policy.set). Until they arrive, nothing may be acted on. */
export interface Policy {
  allow: string[];
  block: string[];
  upload_dirs: string[];
  idle_detach: number;
}

let policy: Policy | null = null;

export const setPolicy = (p: Policy | null) => { policy = p; };
export const getPolicy = () => policy;

/** Whether a page at `url` may be acted on: http(s) and about:blank only, block wins, a non-empty allow limits. */
export function allows(url: string): boolean {
  if (!policy) return false;
  if (url === "about:blank") return true;
  let host: string;
  try {
    const u = new URL(url);
    if (u.protocol !== "http:" && u.protocol !== "https:") return false;
    host = u.hostname.toLowerCase().replace(/\.$/, "");
  } catch {
    return false;
  }
  const covers = (pat: string) => host === pat || host.endsWith("." + pat);
  if (policy.block.some(covers)) return false;
  return policy.allow.length === 0 || policy.allow.some(covers);
}
