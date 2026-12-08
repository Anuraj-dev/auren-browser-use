/** Errors the protocol names (docs/protocol.md, Errors). */
export type Applied = "no" | "yes" | "unknown";

export class AbuError extends Error {
  constructor(
    readonly code: string,
    message: string,
    readonly applied?: Applied,
    readonly data?: unknown,
  ) {
    super(message);
  }
}

export const fail = (code: string, message: string, applied?: Applied, data?: unknown): never => {
  throw new AbuError(code, message, applied, data);
};

/** The error as the protocol sends it. Anything that isn't an AbuError is a bug (`internal`). */
export function wire(e: unknown, acting: boolean): { code: string; message: string; applied?: Applied; data?: unknown } {
  if (e instanceof AbuError) {
    const out: { code: string; message: string; applied?: Applied; data?: unknown } = { code: e.code, message: e.message };
    if (acting) out.applied = e.applied ?? "no";
    if (e.data !== undefined) out.data = e.data;
    return out;
  }
  const out: { code: string; message: string; applied?: Applied } = {
    code: "internal",
    message: "internal error in the extension: " + String(e instanceof Error ? e.message : e).slice(0, 200),
  };
  if (acting) out.applied = "unknown";
  return out;
}
