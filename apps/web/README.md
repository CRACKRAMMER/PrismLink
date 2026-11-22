# PrismLink Lite Web Client & Host Admin Console (`apps/web`)

Browser-based Lite Streaming Client and local-only Host `/admin` Management Console built with TypeScript, React, and Vite, embedded directly into `prismlink-host` via `rust-embed`.

## Architecture
- **Frontend**: TypeScript + React + Vite + `@prismlink/ui` shared design system
- **Transport**: Host built-in sans-I/O `str0m` WebRTC gateway sharing the same hardware/software-encoded video & audio pipeline
- **Features**:
  - Lite Web streaming client (`http://<HOST_IP>:48991` or `https://<host>.ts.net:48991`): Pointer Lock mouse/keyboard, bidirectional clipboard, and browser `getUserMedia` microphone (HTTPS via `tailscale cert` recommended)
  - Local-only Host `/admin` management console (`http://127.0.0.1:48992/admin`): Pairing PIN & QR, live session telemetry, Host encoder/audio/input settings, environment diagnostics, and audit log

## Build & Development
```bash
# Install workspace dependencies from repo root
pnpm install --frozen-lockfile

# Type-check & build production bundle (embedded by prismlink-host)
pnpm --filter @prismlink/web typecheck
pnpm --filter @prismlink/web build

# Local frontend dev server
pnpm --filter @prismlink/web dev
```
