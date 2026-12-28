import { isTypingSupportedThread, type NativeWeChatClient, type TypingMode } from "@agent-wechat/shared";
import { normalizeWeChatId } from "./access-control.ts";
import { ensureNativeHost } from "./native-host.ts";
import { sleepWithSignal, VOICE_RECORDING_MIN_HOLD_MS } from "./native-pacing.ts";
import { resolveWeChatAccount } from "./types.ts";

/** Minimum interval between outbound typing refreshes, matching packages/client-ui/src/use-typing-indicator.ts. */
export const TYPING_REFRESH_INTERVAL_MS = 5_000;

export type NativeTypingClient = Partial<Pick<NativeWeChatClient, "setThreadTyping">>;

/**
 * Resolve whether OpenClaw's `typingMode` disables typing for this config/agent.
 * Checks per-agent overrides (`agents.entries[agentId].typingMode` or
 * `agents.list[].typingMode`) before falling back to `agents.defaults.typingMode`.
 */
export function isOpenClawTypingDisabled(cfg: unknown, agentId?: string): boolean {
  const agents = (cfg as { agents?: unknown } | null | undefined)?.agents as
    | {
        defaults?: { typingMode?: unknown };
        entries?: Record<string, { typingMode?: unknown } | undefined>;
        list?: Array<{ id?: unknown; typingMode?: unknown } | undefined>;
      }
    | undefined;
  if (!agents || typeof agents !== "object") return false;
  if (agentId) {
    const entryMode = agents.entries?.[agentId]?.typingMode;
    if (typeof entryMode === "string") return entryMode === "never";
    if (Array.isArray(agents.list)) {
      const match = agents.list.find((item) => item && item.id === agentId);
      if (typeof match?.typingMode === "string") return match.typingMode === "never";
    }
  }
  return agents.defaults?.typingMode === "never";
}

/**
 * Send or clear a best-effort WeChat typing or voice-recording indicator for a
 * 1:1 personal peer. Unsupported threads and transport errors never throw so
 * typing never blocks or disrupts message delivery.
 */
export async function sendNativeTyping(
  client: NativeTypingClient,
  accountId: string,
  threadId: string,
  active: boolean,
  options?: { mode?: TypingMode; signal?: AbortSignal },
): Promise<boolean> {
  const target = normalizeWeChatId(threadId);
  if (!isTypingSupportedThread(target)) return false;
  if (typeof client.setThreadTyping !== "function") return false;
  try {
    const result = await client.setThreadTyping(accountId, target, active, options);
    return result?.delivered !== false;
  } catch {
    return false;
  }
}

export type NativeReplyTyping = {
  /** OpenClaw `dispatcherOptions.onReplyStart` callback (invoked on start and keepalive refresh). */
  onReplyStart: () => Promise<void>;
  /** OpenClaw `dispatcherOptions.onCleanup` callback (invoked on NO_REPLY or idle cleanup). */
  onCleanup: () => void;
  /** Records that a text message was delivered, which implicitly clears WeChat's typing indicator. */
  markTextDelivered: () => void;
  /** Wraps `beforeSend` for one attachment so typing/recording is emitted once before upload starts. */
  wrapAttachmentBeforeSend: (beforeSend: () => Promise<void>, audioAsVoice: boolean) => () => Promise<void>;
  /** Idempotently clears any active typing indicator at the end of a turn. */
  stop: () => Promise<void>;
};

/**
 * Per-turn typing lifecycle helper:
 * - starts and throttles typing refreshes via `onReplyStart` (`TYPING_REFRESH_INTERVAL_MS`)
 * - suppresses redundant `StopTyping` (`active: false`) once a text message has been delivered
 * - avoids flashing `"recording"` during instant pre-rendered voice uploads unless a bounded
 *   pre-send hold (`>= VOICE_RECORDING_MIN_HOLD_MS`) is configured
 * - clears idempotently via `onCleanup` and in the turn's `finally` block when no text was sent
 */
export function createNativeReplyTyping(params: {
  client: NativeTypingClient;
  accountId: string;
  threadId: string;
  disabled?: boolean;
  now?: () => number;
  voiceRecordingHoldMs?: number;
  sleep?: (ms: number, signal?: AbortSignal) => Promise<void>;
  signal?: AbortSignal;
}): NativeReplyTyping {
  const { client, accountId, threadId, disabled = false } = params;
  const now = params.now ?? Date.now;
  const sleep = params.sleep ?? sleepWithSignal;
  let activeMode: TypingMode | null = null;
  let lastSentAt: number | null = null;
  let textGeneration = 0;
  let stopped = false;
  let inFlightStart: Promise<void> | null = null;
  let stopPromise: Promise<void> | null = null;

  const start = async (mode: TypingMode): Promise<void> => {
    if (disabled || stopped) return;
    const generation = textGeneration;
    const prev = inFlightStart;
    const current = (async () => {
      if (prev) {
        await prev;
        if (stopped || generation !== textGeneration) return;
      }
      if (activeMode === mode && lastSentAt !== null && now() - lastSentAt < TYPING_REFRESH_INTERVAL_MS) {
        return;
      }
      const sent = await sendNativeTyping(client, accountId, threadId, true, { mode, signal: params.signal });
      if (sent && generation === textGeneration) {
        activeMode = mode;
        lastSentAt = now();
      }
    })();
    inFlightStart = current;
    await current;
  };

  const markTextDelivered = (): void => {
    textGeneration += 1;
    if (activeMode === "typing") {
      // Delivering a text message implicitly clears typing on WeChat.
      activeMode = null;
      lastSentAt = null;
    }
  };

  const stop = async (): Promise<void> => {
    stopped = true;
    if (stopPromise) {
      await stopPromise;
      return;
    }
    stopPromise = (async () => {
      await inFlightStart;
      const mode = activeMode;
      if (!mode) return;
      activeMode = null;
      lastSentAt = null;
      await sendNativeTyping(client, accountId, threadId, false, { mode });
    })();
    await stopPromise;
  };

  return {
    onReplyStart: () => start(activeMode ?? "typing"),
    onCleanup: () => {
      void stop();
    },
    markTextDelivered,
    wrapAttachmentBeforeSend: (beforeSend, audioAsVoice) => {
      let emitted = false;
      return async () => {
        await beforeSend();
        if (!emitted) {
          emitted = true;
          const holdMs =
            audioAsVoice && typeof params.voiceRecordingHoldMs === "number" && params.voiceRecordingHoldMs >= VOICE_RECORDING_MIN_HOLD_MS
              ? params.voiceRecordingHoldMs
              : 0;
          if (holdMs > 0) {
            await start("recording");
            if (!disabled && !stopped) {
              await sleep(holdMs, params.signal);
            }
          } else {
            // Pre-synthesized audio attachments start uploading already rendered, so keep normal
            // typing instead of flashing "recording" for a ~150ms upload RTT.
            await start("typing");
          }
        }
      };
    },
    stop,
  };
}

const HEARTBEAT_THROTTLE_MAX_ENTRIES = 512;
const heartbeatTypingLastSent = new Map<string, number>();

function heartbeatThrottleKey(accountId: string, threadId: string): string {
  return `${accountId}\0${threadId}`;
}

function isHeartbeatTypingThrottled(throttle: Map<string, number>, key: string, currentNow: number): boolean {
  const last = throttle.get(key);
  return last !== undefined && currentNow - last < TYPING_REFRESH_INTERVAL_MS;
}

function recordHeartbeatTypingSent(throttle: Map<string, number>, key: string, currentNow: number): void {
  throttle.delete(key);
  throttle.set(key, currentNow);
  if (throttle.size > HEARTBEAT_THROTTLE_MAX_ENTRIES) {
    const oldest = throttle.keys().next().value;
    if (oldest !== undefined) throttle.delete(oldest);
  }
}

type HeartbeatTypingDeps = {
  resolveHost?: typeof ensureNativeHost;
  now?: () => number;
  throttle?: Map<string, number>;
};

async function runHeartbeatTyping(
  params: {
    cfg: unknown;
    to: string;
    accountId?: string | null;
    active: boolean;
  },
  deps?: HeartbeatTypingDeps,
): Promise<void> {
  const target = normalizeWeChatId(params.to);
  if (!isTypingSupportedThread(target)) return;
  if (params.active && isOpenClawTypingDisabled(params.cfg)) return;
  const account = resolveWeChatAccount(params.cfg as Record<string, unknown>, params.accountId ?? undefined);
  if (!account?.enabled || !account.native) return;
  const now = deps?.now ?? Date.now;
  const throttle = deps?.throttle ?? heartbeatTypingLastSent;
  const key = heartbeatThrottleKey(account.native.accountId, target);
  if (params.active) {
    if (isHeartbeatTypingThrottled(throttle, key, now())) return;
  } else {
    throttle.delete(key);
  }
  try {
    const { client } = await (deps?.resolveHost ?? ensureNativeHost)(account.native);
    const sent = await sendNativeTyping(client, account.native.accountId, target, params.active);
    if (params.active && sent) {
      recordHeartbeatTypingSent(throttle, key, now());
    }
  } catch {
    // Heartbeat typing is best-effort.
  }
}

export function sendWeChatHeartbeatTyping(params: { cfg: unknown; to: string; accountId?: string | null }, deps?: HeartbeatTypingDeps): Promise<void> {
  return runHeartbeatTyping({ ...params, active: true }, deps);
}

export function clearWeChatHeartbeatTyping(params: { cfg: unknown; to: string; accountId?: string | null }, deps?: HeartbeatTypingDeps): Promise<void> {
  return runHeartbeatTyping({ ...params, active: false }, deps);
}

export async function sendWeChatHeartbeatTypingGuarded(
  params: {
    cfg: unknown;
    to: string;
    accountId?: string | null;
    signal: AbortSignal;
    assertPlatformSendAuthorized: () => void;
  },
  deps?: HeartbeatTypingDeps,
): Promise<void> {
  params.signal.throwIfAborted();
  params.assertPlatformSendAuthorized();
  const target = normalizeWeChatId(params.to);
  if (!isTypingSupportedThread(target)) return;
  if (isOpenClawTypingDisabled(params.cfg)) return;
  const account = resolveWeChatAccount(params.cfg as Record<string, unknown>, params.accountId ?? undefined);
  if (!account?.enabled || !account.native) return;
  const { client } = await (deps?.resolveHost ?? ensureNativeHost)(account.native);
  params.signal.throwIfAborted();
  params.assertPlatformSendAuthorized();
  const now = deps?.now ?? Date.now;
  const throttle = deps?.throttle ?? heartbeatTypingLastSent;
  const key = heartbeatThrottleKey(account.native.accountId, target);
  if (isHeartbeatTypingThrottled(throttle, key, now())) return;
  const sent = await sendNativeTyping(client, account.native.accountId, target, true, { signal: params.signal });
  if (sent) {
    recordHeartbeatTypingSent(throttle, key, now());
  }
  params.signal.throwIfAborted();
}
