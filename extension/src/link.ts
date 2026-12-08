/** The native port to `abu host`: send responses and events. Set by background.ts once connected. */
let sender: ((msg: unknown) => void) | null = null;

export const setSender = (s: ((msg: unknown) => void) | null) => { sender = s; };

/** Pushes an event. `session` routes it to that session's connections; without it, to every connection. */
export function emit(event: string, params: Record<string, unknown>, session?: string) {
  const msg: Record<string, unknown> = { event, params };
  if (session) msg.session = session;
  sender?.(msg);
}
