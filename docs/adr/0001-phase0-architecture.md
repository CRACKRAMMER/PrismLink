# ADR 0001 — Phase 0 Protocol, Cryptography, Zero-Copy Traits & Workspace Architecture

- **Status**: Accepted (Phase 0 Frozen)
- **Date**: 2026-11-21

## 1. Control & Media Encryption (TLS 1.3 RFC 5705 EKM -> AES-128-GCM UDP)
- Rather than implementing a custom Noise_IK state machine or binding dual Ed25519/X25519 keys, PrismLink authenticates both Host and Client over **strict TLS 1.3 TCP** using self-signed Ed25519 X.509 certificates directly derived from each node's persistent Ed25519 `IdentityKeypair` (`NodeId = BLAKE3(pubkey)[0..16]`).
- Immediately after TLS 1.3 mutual authentication, both endpoints call RFC 5705 / RFC 8446 §7.5 `export_keying_material` (`label = "EXPORTER-prismlink-udp-v1"`, `context = "prismlink-udp-aes128gcm-v1"`, 48 bytes) to derive:
  - `c2s_key` (16B), `s2c_key` (16B)
  - `c2s_nonce_salt` (4B, MSB forced 0), `s2c_nonce_salt` (4B, MSB forced 1)
  - `session_id` (64-bit `u64` big-endian)
- UDP packets use `aes-gcm::Aes128Gcm` with the 20-byte cleartext outer header (`version | pkt_type | flags | session_id | packet_seq`) bound in full as AEAD AAD and an **RFC 6479 64-bit sliding anti-replay window** (check before decrypt, commit only after tag verification).

## 2. UDP Encapsulation Overhead & SIMD-Aligned Video RS-FEC (FEC-then-Encrypt)
- Universal UDP overhead: **36 bytes** (`20B` outer header + `16B` AES-128-GCM tag).
- **24-byte media inner header** is used exclusively on `ChannelId::VideoDown` (total video overhead = **60 bytes**).
  - **LAN Direct** (`<= 1420B`): video shard = **`1344B`** (`21 * 64B`, 64B/32B aligned; wire UDP = `1404B`).
  - **Tailscale P2P** (`<= 1180B`): video shard = **`1120B`** (`35 * 32B`, 32B aligned; wire UDP = `1180B`).
  - **Tailscale DERP** (`<= 1150B`): video shard = **`1088B`** (`17 * 64B`, 64B/32B aligned; wire UDP = `1148B`).
- Lightweight inner headers (`4–8B`) are used for `AudioDown` / `VoiceUp` (`8B`), `HighFreqInput` (`8B`), `DiscreteInput` (`8B` + 0-RTT piggyback redundancy + 32-bit SACK), and `HapticsDown` (`4B`).
- **FEC-then-Encrypt**: Plaintext video frames are chunked into GF(2^8) RS-FEC sub-blocks (`<= 48` data shards/block, each prefixed with a 4-byte unpadded length) via `reed-solomon-simd`, and every shard is independently encrypted with AES-128-GCM. Receivers drop duplicates/replays and verify GCM tags *before* feeding shards into `reed-solomon-simd`, preventing spoofed-packet FEC poisoning.

## 3. Workspace Compilation Hygiene & Main Thread Ownership
- Root `Cargo.toml` is a pure Virtual Workspace.
- `host-linux`, `host-windows`, and `host-macos` are self-gated library crates whose OS-specific dependencies live strictly under `[target.'cfg(target_os = "...")'.dependencies]`, compiling as zero-dependency stubs on non-target platforms so `cargo check --workspace` and `cargo test --workspace` pass on all 3 OSes.
- `crates/host-bin` produces the unified `prismlink-host` executable without `#[tokio::main]`, handing main-thread ownership directly to `platform::run_host(config)` so macOS AppKit/ScreenCaptureKit, Windows Service/Win32 message pumps, and Linux Wayland sessions own the OS main thread.
- Video/audio zero-copy hot paths run on dedicated synchronous OS threads (`VideoPipelineFactory: Send + Sync` constructs `!Send` GPU pipelines inside the media thread), bridging platform-agnostic `EncodedPacket` over bounded lock-free channels to `tokio`.
