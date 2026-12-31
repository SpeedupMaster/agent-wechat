---
"@agent-wechat/cli": patch
"@agent-wechat/rust-crates": patch
---

Align native protocol metadata, transport reuse, and media preparation with the Linux desktop client: default `computerName` to the host OS hostname or a stable per-install fallback, honor server-supplied long-link heartbeat intervals, align VoIP parameters and raw LZ4 block compression, reuse and rotate MMTLS short-link tickets across prelogin and active push connections, order C2C CDN fields with payloads last and skip redundant post-upload CDN readback downloads, limit receipt-time auto-downloads to previews, standard images, stickers, and voices across live and recent catch-up messages, and reset catch-up tracking across push reconnects.
