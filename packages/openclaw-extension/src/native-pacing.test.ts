import assert from "node:assert/strict";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import type { PluginRuntime } from "openclaw/plugin-sdk/core";
import { stopNativeHost } from "./native-host.ts";
import { startNativeMonitor } from "./native-monitor-service.ts";
import {
  computeReplyTurnaroundFloorMs,
  DISABLED_NATIVE_PACING,
  INTER_BUBBLE_MAX_MS,
  INTER_BUBBLE_MIN_MS,
  INTER_TURN_MAX_MS,
  INTER_TURN_MIN_MS,
  REPLY_LENGTH_FLOOR_CAP_MS,
  REPLY_TURNAROUND_MAX_MS,
  REPLY_TURNAROUND_MIN_MS,
  sampleJitteredMs,
  sleepWithSignal,
  waitInterBubbleDelay,
  waitInterTurnDelay,
  waitReplyTurnaround,
} from "./native-pacing.ts";
import { setWeChatRuntime } from "./runtime.ts";
import { resolveWeChatAccount } from "./types.ts";

test("sampleJitteredMs and computeReplyTurnaroundFloorMs enforce humanized bounds and length cap", () => {
  assert.equal(sampleJitteredMs(400, 900, () => 0), 400);
  assert.equal(sampleJitteredMs(400, 900, () => 0.999999), 900);
  assert.equal(sampleJitteredMs(400, 900, () => -5), 400);
  assert.equal(sampleJitteredMs(400, 900, () => 2), 900);

  assert.equal(computeReplyTurnaroundFloorMs(0, 0, () => 0), REPLY_TURNAROUND_MIN_MS);
  assert.equal(computeReplyTurnaroundFloorMs(0, 0, () => 0.999999), REPLY_TURNAROUND_MAX_MS);
  assert.equal(computeReplyTurnaroundFloorMs(10_000, 10_000, () => 0), REPLY_TURNAROUND_MIN_MS + REPLY_LENGTH_FLOOR_CAP_MS);
  assert.equal(computeReplyTurnaroundFloorMs(10_000, 10_000, () => 0.999999), REPLY_TURNAROUND_MAX_MS + REPLY_LENGTH_FLOOR_CAP_MS);
});

test("waitReplyTurnaround, waitInterBubbleDelay, waitInterTurnDelay and sleepWithSignal honor clock, disabled preset, and abort signal", async () => {
  const sleeps: number[] = [];
  const pacing = {
    now: () => 1_100,
    random: () => 0,
    sleep: async (ms: number) => {
      sleeps.push(ms);
    },
  };

  assert.equal(
    await waitReplyTurnaround({ startedAt: 1_000, inboundTextLength: 10, outboundTextLength: 10, pacing }),
    REPLY_TURNAROUND_MIN_MS + 80 + 120 - 100,
  );
  assert.equal(await waitInterBubbleDelay(pacing), INTER_BUBBLE_MIN_MS);
  assert.equal(await waitInterTurnDelay(null, pacing), 0);
  assert.equal(await waitInterTurnDelay(1_050, pacing), INTER_TURN_MIN_MS - 50);
  assert.equal(await waitInterTurnDelay(1_050, { ...pacing, random: () => 0.999999 }), INTER_TURN_MAX_MS - 50);
  assert.equal(await waitInterTurnDelay(0, pacing), 0);
  assert.deepEqual(sleeps, [500, INTER_BUBBLE_MIN_MS, INTER_TURN_MIN_MS - 50, INTER_TURN_MAX_MS - 50]);

  assert.equal(await waitReplyTurnaround({ startedAt: 1_000, inboundTextLength: 10, outboundTextLength: 10, pacing: DISABLED_NATIVE_PACING }), 0);
  assert.equal(await waitInterBubbleDelay(DISABLED_NATIVE_PACING), 0);
  assert.equal(await waitInterTurnDelay(1_050, DISABLED_NATIVE_PACING), 0);

  const controller = new AbortController();
  const reason = new Error("aborted during sleep");
  const sleeping = sleepWithSignal(60_000, controller.signal);
  controller.abort(reason);
  await assert.rejects(sleeping, (error) => error === reason);
});

test("startNativeMonitor paces queued backlog turns with inter-turn delays", async (t) => {
  const stateDir = mkdtempSync(join(tmpdir(), "wechat-monitor-pacing-"));
  const streams: Array<import("node:http").ServerResponse> = [];
  const nowIso = new Date().toISOString();
  const messages = new Map([
    [
      "m1",
      {
        id: "m1",
        accountId: "native-pacing",
        threadId: "wxid_peer",
        senderId: "wxid_peer",
        serverId: "1001",
        type: 1,
        direction: "incoming",
        body: "first",
        createdAt: nowIso,
        version: "1",
        media: [],
      },
    ],
    [
      "m2",
      {
        id: "m2",
        accountId: "native-pacing",
        threadId: "wxid_peer",
        senderId: "wxid_peer",
        serverId: "1002",
        type: 1,
        direction: "incoming",
        body: "second",
        createdAt: nowIso,
        version: "1",
        media: [],
      },
    ],
  ]);
  const initialEvents = [
    {
      accountId: "native-pacing",
      cursor: "1",
      kind: "message.committed",
      createdAt: nowIso,
      data: { messageId: "m1", threadId: "wxid_peer", origin: "live", direction: "incoming" },
    },
    {
      accountId: "native-pacing",
      cursor: "2",
      kind: "message.committed",
      createdAt: nowIso,
      data: { messageId: "m2", threadId: "wxid_peer", origin: "live", direction: "incoming" },
    },
  ];
  const json = (res: import("node:http").ServerResponse, body: unknown) => {
    res.setHeader("Content-Type", "application/json");
    res.end(JSON.stringify(body));
  };
  const server = createServer((req, res) => {
    if (req.url === "/v1/status") {
      return json(res, {
        serverId: "monitor-pacing-fixture",
        version: {
          product: "agent-wechat",
          backend: "native",
          apiVersion: 1,
          version: "4.0.0",
          capabilities: ["serve", "events", "profile-read", "text-send", "native-login"],
        },
      });
    }
    if (req.url === "/v1/accounts/native-pacing") {
      return json(res, { id: "native-pacing", authenticated: true, connection: "online", ownUsername: "wxid_self" });
    }
    if (req.url?.startsWith("/v1/accounts/native-pacing/events/stream")) {
      res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache" });
      res.write(": open\n\n");
      streams.push(res);
      return;
    }
    if (req.url === "/v1/accounts/native-pacing/consumers/openclaw/ack") return json(res, {});
    if (req.url?.startsWith("/v1/accounts/native-pacing/events")) {
      const url = new URL(req.url, "http://127.0.0.1");
      const after = BigInt(url.searchParams.get("after") ?? "0");
      const items = initialEvents.filter((event) => BigInt(event.cursor) > after);
      return json(res, { items, nextCursor: items.at(-1)?.cursor ?? String(after) });
    }
    if (req.url?.startsWith("/v1/accounts/native-pacing/messages/")) {
      const msg = messages.get(req.url.slice("/v1/accounts/native-pacing/messages/".length));
      if (msg) return json(res, msg);
    }
    if (req.url === "/v1/accounts/native-pacing/sends" && req.method === "POST") {
      return json(res, {
        id: "send-1",
        accountId: "native-pacing",
        destination: "wxid_peer",
        state: "accepted",
        localMessageId: "out-1",
        serverId: "101",
      });
    }
    res.writeHead(404).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");

  const cfg: Record<string, unknown> = {
    channels: {
      "agent-wechat": {
        dmPolicy: "open",
        allowFrom: ["*"],
        native: {
          mode: "external",
          endpoint: `http://127.0.0.1:${address.port}`,
          accountId: "native-pacing",
          token: "synthetic-native-token-".repeat(3),
          consumerStateDir: stateDir,
          readPolicy: "never",
        },
      },
    },
  };
  const account = resolveWeChatAccount(cfg);
  assert.ok(account);

  const timeline: string[] = [];
  const sleeps: number[] = [];
  let clock = 10_000;
  const runtime = {
    config: { current: () => cfg },
    channel: {
      commands: { shouldHandleTextCommands: () => false, isControlCommandMessage: () => false, shouldComputeCommandAuthorized: () => false },
      pairing: { readAllowFromStore: async () => [] },
      inbound: {
        ingress: {
          resolveStable: async () => ({ ingress: { admission: "dispatch", reasonCode: "fixture" }, activationAccess: {}, commandAccess: {} }),
        },
      },
      routing: { resolveAgentRoute: () => ({ agentId: "main", sessionKey: "agent:main:agent-wechat:default:direct:wxid_peer", accountId: "default" }) },
      session: { resolveStorePath: () => join(stateDir, "sessions.json"), recordInboundSession: async () => {} },
      reply: {
        resolveEnvelopeFormatOptions: () => ({}),
        formatAgentEnvelope: ({ body }: { body: string }) => body,
        finalizeInboundContext: (ctx: Record<string, unknown>) => ctx,
        dispatchReplyWithBufferedBlockDispatcher: async (params: {
          ctx: { Body?: string };
          dispatcherOptions: { deliver: (payload: { text?: string }) => Promise<void> };
        }) => {
          timeline.push(`dispatch:${String(params.ctx.Body ?? "")}`);
          clock += 2_500;
          await params.dispatcherOptions.deliver({ text: "ok" });
        },
      },
    },
  };
  setWeChatRuntime(runtime as unknown as PluginRuntime);

  const abort = new AbortController();
  t.after(async () => {
    abort.abort();
    for (const stream of streams) stream.destroy();
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
    await stopNativeHost();
    rmSync(stateDir, { recursive: true, force: true });
  });

  const monitor = startNativeMonitor({
    account,
    abortSignal: abort.signal,
    runtime,
    setStatus: () => {},
    log: {},
    cfg,
    pacing: {
      now: () => clock,
      random: () => 0.5,
      sleep: async (ms) => {
        sleeps.push(ms);
        clock += ms;
        timeline.push(`sleep:${ms}`);
      },
    },
  });

  const deadline = Date.now() + 5000;
  while (timeline.filter((entry) => entry.startsWith("dispatch:")).length < 2) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for backlog drain: ${JSON.stringify(timeline)}`);
    await new Promise((resolve) => setTimeout(resolve, 10));
  }

  assert.equal(sleeps.length, 1);
  assert.ok(sleeps[0] >= INTER_TURN_MIN_MS && sleeps[0] <= INTER_TURN_MAX_MS, `expected inter-turn wait, got ${sleeps[0]}`);
  assert.deepEqual(timeline, ["dispatch:first", `sleep:${sleeps[0]}`, "dispatch:second"]);

  abort.abort();
  await monitor;
});
