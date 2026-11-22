# PrismLink Wire Protocol RFC (v1)

## 1. Identity & Cryptographic Handshake
- **Node Identity (`HostID` / `ClientID`)**: `BLAKE3(Ed25519_VerifyingKey)` (32 bytes, human-readable 16-char fingerprint). Completely decoupled from IP addresses.
- **Control Plane (TCP, default `48989`)**: Mandatory **TLS 1.3** mutual authentication carrying ephemeral self-signed X.509 certificates wrapping each peer's persistent Ed25519 key. Zero plaintext fallback on any network (including LAN).
- **Pairing / Trust**:
  1. Persistent TOML trust store (`authorized_clients.toml`).
  2. Default-enabled Tailscale LocalAPI `WhoIs` same-account auto-trust (strictly excluding shared nodes; overridable with `--require-pin-always`).
  3. One-time 6-digit TOFU pairing PIN (60s TTL, constant-time comparison, immediate consumption).
- **UDP Session Key Derivation (RFC 5705 EKM)**:
  After TLS 1.3 completes, both peers call `export_keying_material` with label `EXPORTER-prismlink-udp-v1` to derive independent directional keys (`c2s_key[16]`, `s2c_key[16]`), directional 4-byte nonce salts (`c2s_salt[4]`, `s2c_salt[4]`), and a 64-bit `SessionID`.

## 2. Encrypted UDP Framing (`AES-128-GCM`, default `48990`)
Every UDP data packet uses **FEC-then-Encrypt**:
```text
+-------------------------------------------------------------------+
| OuterHeader (20 bytes, plaintext AAD)                             |
|   [0]     version_type : u8  (high nibble = v1, low nibble = type)|
|   [1]     flags        : u8                                       |
|   [2..4]  reserved     : u16                                      |
|   [4..12] session_id   : u64 BE (IP-independent path migration)   |
|   [12..20] packet_seq  : u64 BE (strictly monotonic nonce counter)|
+-------------------------------------------------------------------+
| Encrypted Inner Payload (AES-128-GCM ciphertext)                  |
|   Nonce = directional_salt[4] || packet_seq[8]                    |
|   AAD   = OuterHeader[0..20]                                      |
+-------------------------------------------------------------------+
| GCM Authentication Tag (16 bytes)                                 |
+-------------------------------------------------------------------+
```
- **Replay Protection**: RFC 6479 64-bit sliding replay window rejecting duplicate or overly stale `packet_seq` values before decrypting or processing.
- **Socket Buffers**: Host & Client request `SO_RCVBUF`/`SO_SNDBUF` >= 4–8 MiB via `socket2` to absorb 4K IDR bursts without kernel drops.

## 3. Link Profile MTU Invariants (Hard Limits)
| Link Profile | Strict Max Encrypted UDP Datagram | FEC Shard Cap | Bitrate Range | RS-FEC Parity | Mouse Coalesce |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **LAN Direct** | **<= 1420 B** | 1360 B | 15–150 Mbps | 5% | 0.5–1.0 ms |
| **Tailscale P2P** | **<= 1180 B** (WireGuard MTU 1280 safe) | 1120 B | 10–60 Mbps | 10%–20% | 1.5–2.0 ms |
| **Tailscale DERP** | **<= 1150 B** | 1090 B | 5–15 Mbps | 20% | 4.0 ms |

## 4. Channel Multiplexing
| ChannelId | Transport | Purpose |
| :--- | :--- | :--- |
| `0x01` `ControlSignaling` | TLS 1.3 TCP (Priority 0) | Protobuf handshake, Capability Negotiation (`hw_444` vs `sw_444`), Reconfigure, PLI, ASR UTF-8 Inject |
| `0x02` `VideoDown` | Encrypted UDP + RS-FEC | Video frames (`VideoShardHeader` 24B + RS-FEC shards). **Never retransmits expired frames**; gaps trigger PLI IDR. |
| `0x03` `AudioDown` | Encrypted UDP | Multi-channel Opus (`2.0`/`5.1`/`7.1`, 48 kHz, In-Band FEC + PLC, 8B `AudioInnerHeader`). |
| `0x04` `HighFreqInput` | Encrypted UDP | Compact batched relative mouse, scroll, gamepad analog sticks/triggers, 6-axis IMU. |
| `0x05` `VoiceUp` | Encrypted UDP | Full-duplex AEC3-processed 48 kHz mono Opus uplink to Host virtual microphone. |
| `0x06` `DiscreteInput` | Encrypted UDP (0-RTT piggyback) | Discrete key press/release, mouse buttons, gamepad button bitmask with 16-bit SACK bitmap. |
| `0x07` `Clipboard` | TLS 1.3 TCP (Priority 2, <= 2 MiB/s) | SHA-256 anti-loop lightweight Offers + Lazy Fetch chunks on actual paste. |
| `0x08` `VirtualDisplay` | TLS 1.3 TCP (Priority 1) | `CreateVirtualDisplay` / `DestroyVirtualDisplay` triggering pipeline hot-restart + immediate IDR. |
| `0x09` `HapticsDown` | Encrypted UDP | 12-byte dual-motor + adaptive trigger rumble feedback. |

## 5. Built-In Lite WebRTC Gateway (`str0m`)
- Embedded static Vite UI served via `rust-embed` on HTTP/HTTPS (`--enable-web --web-port 48991`).
- Signaling: `POST /api/webrtc/offer` protected by one-time 6-digit PIN + per-IP sliding-window brute-force limiter (`429 Too Many Requests` after 5 failures / 60s).
- Media reuse: fans out live hardware-encoded packets when a native client is active; spins up an on-demand H.264/AV1 + Opus pipeline when browser clients connect standalone.
