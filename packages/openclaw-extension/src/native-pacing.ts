/** Minimum humanized turnaround delay (ms) before delivering a reply to an inbound turn. */
export const REPLY_TURNAROUND_MIN_MS = 400;
/** Maximum base humanized turnaround delay (ms) before adding length-aware reading/typing floor. */
export const REPLY_TURNAROUND_MAX_MS = 900;
/** Reading contribution per inbound character (ms). */
export const REPLY_READ_MS_PER_CHAR = 8;
/** Maximum reading contribution (ms) for long inbound messages. */
export const REPLY_READ_CAP_MS = 600;
/** Typing contribution per outbound character (ms). */
export const REPLY_TYPE_MS_PER_CHAR = 12;
/** Maximum typing contribution (ms) for long outbound replies. */
export const REPLY_TYPE_CAP_MS = 1_200;
/** Combined cap (ms) on length-aware reading + typing floor so UX remains responsive. */
export const REPLY_LENGTH_FLOOR_CAP_MS = 1_500;

/** Minimum jittered delay (ms) between consecutive outbound bubbles (attachments or trailing caption). */
export const INTER_BUBBLE_MIN_MS = 350;
/** Maximum jittered delay (ms) between consecutive outbound bubbles (attachments or trailing caption). */
export const INTER_BUBBLE_MAX_MS = 750;

/** Minimum jittered delay (ms) between consecutive queued backlog turns. */
export const INTER_TURN_MIN_MS = 500;
/** Maximum jittered delay (ms) between consecutive queued backlog turns. */
export const INTER_TURN_MAX_MS = 1_200;

/** Minimum pre-send recording hold (ms) required before emitting a "recording" voice indicator. */
export const VOICE_RECORDING_MIN_HOLD_MS = 1_000;

export type NativePacing = {
  /** Clock function returning current epoch milliseconds. */
  now?: () => number;
  /** Random source returning a number in [0, 1). */
  random?: () => number;
  /** Abort-aware sleep function; tests may inject a no-op or recorder. */
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
  /** Disable all pacing delays when true (convenient for deterministic unit tests). */
  disabled?: boolean;
};

/** Zero-delay pacing preset for fast, deterministic unit tests. */
export const DISABLED_NATIVE_PACING: NativePacing = Object.freeze({ disabled: true });

let defaultNativePacing: NativePacing = {};

/**
 * Override the process-default pacing (primarily for tests going through high-level
 * outbound wrappers) and return a restore callback.
 */
export function setDefaultNativePacing(pacing?: NativePacing): () => void {
  const previous = defaultNativePacing;
  defaultNativePacing = pacing ?? {};
  return () => {
    defaultNativePacing = previous;
  };
}

/** Resolve explicit per-call pacing or fall back to the active default. */
export function resolveNativePacing(pacing?: NativePacing): NativePacing {
  return pacing ?? defaultNativePacing;
}

/** Abort-aware timer sleep that cleans up its timer when aborted. */
export function sleepWithSignal(ms: number, signal?: AbortSignal): Promise<void> {
  signal?.throwIfAborted();
  if (ms <= 0) return Promise.resolve();
  return new Promise<void>((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** Sample an integer delay uniformly in [minMs, maxMs]. */
export function sampleJitteredMs(minMs: number, maxMs: number, random: () => number = Math.random): number {
  const low = Math.max(0, Math.floor(minMs));
  const high = Math.max(low, Math.floor(maxMs));
  if (high === low) return low;
  const clamped = Math.min(Math.max(random(), 0), 0.999999999999);
  return low + Math.floor(clamped * (high - low + 1));
}

/**
 * Compute the minimum humanized turnaround floor (ms) for a reply:
 * jittered base (400-900 ms) plus a bounded reading + typing floor (capped at 1,500 ms).
 */
export function computeReplyTurnaroundFloorMs(inboundTextLength: number, outboundTextLength: number, random: () => number = Math.random): number {
  const base = sampleJitteredMs(REPLY_TURNAROUND_MIN_MS, REPLY_TURNAROUND_MAX_MS, random);
  const readFloor = Math.min(Math.max(0, Math.floor(inboundTextLength)) * REPLY_READ_MS_PER_CHAR, REPLY_READ_CAP_MS);
  const typeFloor = Math.min(Math.max(0, Math.floor(outboundTextLength)) * REPLY_TYPE_MS_PER_CHAR, REPLY_TYPE_CAP_MS);
  return base + Math.min(readFloor + typeFloor, REPLY_LENGTH_FLOOR_CAP_MS);
}

/**
 * Wait any remaining time needed to satisfy the minimum humanized reply turnaround floor.
 * Slow model turns that already exceeded the floor return immediately with 0 ms waited.
 */
export async function waitReplyTurnaround(params: {
  startedAt: number;
  inboundTextLength: number;
  outboundTextLength: number;
  pacing?: NativePacing;
  signal?: AbortSignal;
}): Promise<number> {
  const active = resolveNativePacing(params.pacing);
  if (active.disabled) {
    params.signal?.throwIfAborted();
    return 0;
  }
  const now = active.now ?? Date.now;
  const random = active.random ?? Math.random;
  const sleep = active.sleep ?? sleepWithSignal;
  const floorMs = computeReplyTurnaroundFloorMs(params.inboundTextLength, params.outboundTextLength, random);
  const elapsed = Math.max(0, now() - params.startedAt);
  const remaining = Math.max(0, floorMs - elapsed);
  if (remaining > 0) {
    await sleep(remaining, params.signal);
  }
  return remaining;
}

/** Wait a jittered inter-bubble delay (350-750 ms) between consecutive outbound messages. */
export async function waitInterBubbleDelay(pacing?: NativePacing, signal?: AbortSignal): Promise<number> {
  const active = resolveNativePacing(pacing);
  if (active.disabled) {
    signal?.throwIfAborted();
    return 0;
  }
  const delay = sampleJitteredMs(INTER_BUBBLE_MIN_MS, INTER_BUBBLE_MAX_MS, active.random ?? Math.random);
  await (active.sleep ?? sleepWithSignal)(delay, signal);
  return delay;
}

/** Wait any remaining jittered inter-turn delay (500-1,200 ms) when draining queued backlog turns. */
export async function waitInterTurnDelay(lastTurnCompletedAt: number | null, pacing?: NativePacing, signal?: AbortSignal): Promise<number> {
  const active = resolveNativePacing(pacing);
  if (active.disabled || lastTurnCompletedAt === null) {
    signal?.throwIfAborted();
    return 0;
  }
  const now = active.now ?? Date.now;
  const target = sampleJitteredMs(INTER_TURN_MIN_MS, INTER_TURN_MAX_MS, active.random ?? Math.random);
  const elapsed = Math.max(0, now() - lastTurnCompletedAt);
  const remaining = Math.max(0, target - elapsed);
  if (remaining > 0) {
    await (active.sleep ?? sleepWithSignal)(remaining, signal);
  }
  return remaining;
}
