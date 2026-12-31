# Agent WeChat

English | [简体中文](README.zh-CN.md)

<a href="https://trendshift.io/repositories/202471"><img src="https://trendshift.io/api/badge/repositories/202471" alt="thisnick/agent-wechat on Trendshift" width="250" height="55"></a>

**Open source standalone native WeChat daemon, CLI, and HTTP API for AI agents and automation.**

开源微信原生守护进程：支持命令行（CLI）、HTTP/WebSocket API 与 Docker（`agent-wechat-native`），无需运行官方微信。

Use WeChat from the terminal, HTTP/WebSocket API, or a Docker container — without running the official WeChat app. Based on the official WeChat for Linux implementation, Agent WeChat brings full WeChat client features to CLI, API, and your own automation or AI agents.

[Get started](#get-started) · [Why Agent WeChat](#why-agent-wechat) · [Features](#whats-supported) · [Documentation](https://thisnick.github.io/agent-wechat/) · [Downloads](https://github.com/thisnick/agent-wechat/releases)

## See it in action

https://github.com/user-attachments/assets/62a60a63-18c3-40c0-a450-31c80e4d6070

Official WeChat client chatting with Agent WeChat.

![Agent WeChat desktop client showing quoted replies and photo sharing; other chats are blurred](docs/public/demo/desktop.jpg)

## Why Agent WeChat

- **No official app or RPA.** Talks to WeChat directly in Rust — no GUI clicking, accessibility scraping, VNC containers, or Windows DLL/memory hooks that break on client updates.
- **Complete API and CLI access to your WeChat account.** Covers everyday WeChat features end to end: DMs, groups, original photos & video, voice notes, Channels, stickers, voice & video calls, Moments, Favorites, transfers, and contact privacy.
- **Feature parity for automation.** `wx` CLI, HTTP/WebSocket API, and the standalone `agent-wechat-native` container share one backend — adding finer control for scripts and agents (JSON CLI, event streams, scoped API tokens, headless media calls, offline profile reads).
- **Compatible with official Linux profiles.** Reads and writes supported WeChat for Linux profiles in place (while the official app is closed), or runs standalone.
- **Embeddable in Rust, WebAssembly, and Node.js.** Need full low-level control? Use the pure-Rust, `wasm32`-compatible `wechat-protocol` crate directly in Node.js/WebAssembly or your own native app without running a daemon.

## Get started

### CLI, HTTP API and Docker (`agent-wechat-native`)

```bash
npm install -g --allow-scripts=@agent-wechat/cli @agent-wechat/cli
wx serve
```

In a second terminal, sign in (or pass `--official` to attach a backed-up, closed WeChat for Linux profile):

```bash
wx auth login
wx chats list
wx messages send CHAT_ID --text "Hello from wx"
wx moments list --limit 10
wx favorites list --limit 10
wx events --watch
```

See [install options](https://thisnick.github.io/agent-wechat/start/install/) (pnpm, binaries, Docker), [CLI usage](https://thisnick.github.io/agent-wechat/use/read/), [HTTP API](https://thisnick.github.io/agent-wechat/api/overview/), and [server hosting](https://thisnick.github.io/agent-wechat/start/run/). Install FFmpeg on the daemon host for voice and video (included in `agent-wechat-native`).

## What's supported

| Area | Capabilities |
| --- | --- |
| **Messages & rich content** | DMs and groups; text, quotes, `@mentions`, link/music cards, contact cards, locations, Group Notes (`接龙`), pats (`拍一拍`), recalls, Official Account articles as Markdown, Mini Program lookup and package download, WeCom media, and forwarding (1–100 messages or chat histories). |
| **Media & Channels** | Compressed or original-resolution images (including tall screenshots) and videos; files; native SILK voice notes (>60 s playback); inline HTTP Range video & WeChat Channels streaming; automatic download cache. |
| **Voice & video calls** | 1:1 and group voice & video calls via `wx calls`; headless synthetic/file call sessions via `wx calls session` and Calls WebSocket. |
| **Moments & Favorites** | Browse feeds & albums, post with privacy controls, like/comment/reply, and download media; create/edit rich Favorites notes (up to 200 MiB attachments), manage tags, and export media. |
| **Contacts, groups & stickers** | Friend requests, remarks, labels, star/block, per-contact Moments privacy; group creation/member/setting management; pin, mute, and Minimized Groups; animated custom stickers and free official packs. |
| **Payments** | Track transfer and red-packet status updates in place; accept or return pending transfers, and inspect or open ordinary red packets. |
| **Official Linux profiles** | Read and write supported WeChat for Linux profiles in place (one writer at a time, while closed), plus offline `wx profiles` inspection without a daemon or network. |

Search covers locally stored history. Paid sticker packs are unsupported. See the full [documentation](https://thisnick.github.io/agent-wechat/) for per-feature details and limits.

## Architecture & libraries

```mermaid
flowchart LR
  Web[Web UI] --> API[HTTP, SSE & Calls WS]
  CLI[wx CLI] --> API
  Agents[Custom agents & scripts] --> API
  subgraph Host[Your device or server]
    API --> Daemon[Rust daemon / wechat-hub]
    Daemon --> Profile[(WeChat profile)]
    Daemon --> Store[(Credentials, jobs & events)]
  end
  Custom[Rust / Node.js WASM apps] --> Crates[wechat-protocol & crates]
  Daemon --> Crates
  Crates <--> WeChat[WeChat servers]
```

Want to build directly on the protocol without running the daemon? Use the published [crates.io](https://crates.io/crates/wechat-protocol) libraries:

- **`wechat-protocol`** — async, pure Rust (no OpenSSL), compiles to **`wasm32-unknown-unknown`** with pluggable transports so you can run it in **Node.js / WebAssembly** or your own native app.
- **`wechat-profile`**, **`wechat-calls`**, **`wechat-media`**, **`wechat-platform`** — official Linux profile I/O, call sessions/Opus/PCM, and media/sticker utilities.
- **`wechat-hub`** — embed the full `wx serve` backend inside your own Rust binary.

Read the [architecture guide](https://thisnick.github.io/agent-wechat/how-it-works/architecture/) and [Rust libraries guide](https://thisnick.github.io/agent-wechat/api/rust/).

## Built with Agent WeChat

- [LiteTalk (小而美)](https://github.com/teest114514/LiteTalk) — SwiftUI iPhone client connecting directly to WeChat without an always-on hub.
- [whochats](https://github.com/bbkingisking/whochats) — lightweight Rust/GPUI desktop client built on Agent WeChat's backend.

## Try it without an account

Run the client UI locally against the built-in simulator with synthetic chats and media:

```bash
pnpm install --frozen-lockfile
pnpm client:dev
```

Using Agent WeChat? [Share what you're building](https://github.com/thisnick/agent-wechat/discussions/954) or vote in the [use-case](https://github.com/thisnick/agent-wechat/discussions/955) and [setup](https://github.com/thisnick/agent-wechat/discussions/956) polls (nothing reports telemetry). To contribute, start with [AGENTS.md](AGENTS.md) and the [build guide](https://thisnick.github.io/agent-wechat/contribute/build/). Demo sources live in [docs/demo/video](docs/demo/video/README.md) and [docs/demo/gallery](docs/demo/gallery/README.md).

## Contributors

<a href="https://github.com/thisnick/agent-wechat/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=thisnick/agent-wechat" alt="Contributors" />
</a>

## License

Agent WeChat is released under the [MIT License](LICENSE). You can use, change, share and sell it, including in commercial products, as long as you keep the copyright and license notice. It comes with no warranty, and the authors aren't liable for problems that come from using it.

The license covers this code, not WeChat itself:

- Agent WeChat is an independent project. It isn't made or endorsed by Tencent.
- WeChat's own terms still apply to your account, and WeChat may restrict accounts that use unofficial clients.

Third-party notices are in [THIRD_PARTY_NOTICES.txt](packages/cli/THIRD_PARTY_NOTICES.txt) and [OFL.txt](docs/demo/video/fonts/OFL.txt).
