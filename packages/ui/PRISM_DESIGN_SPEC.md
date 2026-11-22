# Prism Family Design Specification (PrismLink × PrismRay Alignment)

**Version**: `1.0.0` · **Canonical Token File**: [`packages/ui/tokens.json`](./tokens.json) · **CSS Entry**: [`packages/ui/src/tokens.css`](./src/tokens.css) · **Native HUD Mapping**: [`crates/client-desktop/src/theme.rs`](../../crates/client-desktop/src/theme.rs)

---

## 1. Visual Identity & Cross-App Cohesion

PrismLink and **PrismRay** (`../ProxyClient`) belong to the same **Prism Family** desktop suite (Linear / Raycast-inspired precision minimalism). Both apps share:

- **Obsidian Indigo Dark** (`#0d0e11` canvas, `#141519` surface, `#1c1e24` elevated, `#5e6ad2` Indigo primary)
- **Crisp Slate Light** (`#f8f9fa` canvas, `#ffffff` surface, `#eef0f4` elevated, `#4f46e5` Indigo primary)
- **System-First Defaults**: Both `theme` and `locale` default to `"system"`, tracking `prefers-color-scheme` and `navigator.language` live without FOUC while allowing instant manual overrides (`Dark` / `Light`, `简体中文` / `English`).
- **Distinct Product Emblem (Independent from PrismRay)**: PrismLink uses its own **Interlocking Dual-Display Link** icon ([`PrismLinkLogo.tsx`](./src/components/PrismLinkLogo.tsx)) — two precision rounded viewport frames woven together (Remote Host in luminous cyan-sky `#38bdf8`, Local Client in crisp white-indigo `#ffffff → #5e6ad2`) around a shared optical relay node — keeping visual palette harmony without copying PrismRay's triangular prism mark.

---

## 2. Semantic Token Table

| Token | CSS Variable | Light Value | Dark Value | Native `egui` (`HudPalette`) |
|---|---|---|---|---|
| Canvas | `--bg-canvas` | `#f8f9fa` | `#0d0e11` | `canvas_bg` |
| Sidebar | `--bg-sidebar` | `#f1f3f5` | `#111217` | — |
| Surface / Card | `--bg-surface` | `#ffffff` | `#141519` | `surface_bg` |
| Surface Hover | `--bg-surface-hover` | `#f4f6f8` | `#181a20` | — |
| Elevated / Popover | `--bg-elevated` | `#eef0f4` | `#1c1e24` | `elevated_bg` |
| Input Surface | `--bg-input` | `#ffffff` | `#101217` | `canvas_bg` |
| Border Subtle | `--border-subtle` | `rgb(0 0 0 / 0.08)` | `rgb(255 255 255 / 0.08)` | `hairline` |
| Border Strong | `--border-strong` | `rgb(0 0 0 / 0.14)` | `rgb(255 255 255 / 0.14)` | `hairline` |
| Text Primary | `--text-primary` | `#111827` | `#f3f4f6` | `text_primary` |
| Text Secondary | `--text-secondary` | `#4b5563` | `#9ca3af` | `text_secondary` |
| Text Muted | `--text-muted` | `#6b7280` | `#6b7280` | `text_muted` |
| Accent Primary | `--accent-primary` | `#4f46e5` | `#5e6ad2` | `accent` |
| Accent Hover | `--accent-hover` | `#4338ca` | `#6d78e0` | `accent` |
| Accent Foreground | `--accent-fg` | `#ffffff` | `#ffffff` | `accent_fg` |
| LAN Direct | `--status-lan` | `#059669` | `#10b981` | `status_lan` |
| Tailscale P2P | `--status-p2p` | `#0284c7` | `#38bdf8` | `status_p2p` |
| DERP Warning | `--status-derp` | `#d97706` | `#f59e0b` | `status_derp` |
| Danger / Destructive | `--status-danger` | `#dc2626` | `#ef4444` | `status_danger` |

---

## 3. Typography, Radii & Motion

- **UI Font Stack (Zero Bundled CJK Binaries)**: `"Inter", -apple-system, BlinkMacSystemFont, "PingFang SC", "Noto Sans CJK SC", "Microsoft YaHei UI", "Hiragino Sans GB", system-ui, sans-serif` (`13px` base body, `14px` section headings, `20px` page titles).
- **Mono Telemetry Stack**: `"JetBrains Mono", "Cascadia Code", "Noto Sans Mono CJK SC", ui-monospace, monospace` with `font-variant-numeric: tabular-nums`.
- **Corner Radii**: `4px` (`sm`, badges/checkboxes), `6px` (`md`, buttons/inputs), `10px` (`lg`, cards/sections), `12px` (`xl`, modals/drawers), `999px` (`pill`).
- **Motion**: `150ms cubic-bezier(0.16, 1, 0.3, 1)` gated inside `@media (prefers-reduced-motion: no-preference)`.

---

## 4. Cross-Platform Control Primitives

### 4.1 Custom Vector Checkboxes (`.pl-check` & `prism_checkbox`)
Linux WebKitGTK renders native `accent-color` checkboxes using oversized GTK theme glyphs that can clip or protrude outside rounded corners. Both UI surfaces therefore render explicit geometric vectors:
- **Web / Tauri (`.pl-check`)**: `appearance: none`, `16×16px`, `border-radius: 4px`, `display: inline-grid; place-content: center`, and a centered `::before` checkmark drawn via SVG `mask` filled with `var(--accent-fg)` (plus `forced-colors: active` `Highlight` / `HighlightText` compliance).
- **Native `egui` HUD (`prism_checkbox`)**: `16×16` rounded square (`CornerRadius::same(4)`) with crisp anti-aliased 2-segment vector polyline checkmark centered cleanly inside with `3.5px` inner padding.

### 4.2 Streaming HUD Tiers
1. **Hidden (`hidden`)**: Zero `egui` pass overhead during streaming.
2. **Status Dot (`status_dot`)**: Minimal semantic link dot + live FPS pill (`99px` radius).
3. **Micro Pill (`micro_pill`)**: Compact link badge + FPS + RTT + bitrate.
4. **Detailed Bar (`detailed_bar`)**: Compact 5-stage latency strip (`Cap / Enc / Net / Dec / Ren`) + FPS + bitrate.
5. **Expanded Control Center**: Full Prism-themed tabbed drawer with Quick Controls, HUD Position/Style/Opacity controls, and Advanced 5-Stage Waterfall Telemetry (with explicit software-encoder bottleneck hint when `is_software_encoder = true`).

---

## 5. Future Shared Package Extraction Path

To publish a standalone `@prism/design-tokens` package consumed by both PrismRay and PrismLink:
1. Promote [`packages/ui/tokens.json`](./tokens.json) to the shared monorepo/npm package `@prism/design-tokens`.
2. Generate both Tailwind v4 `@theme` blocks (for PrismRay) and pure CSS custom properties (`tokens.css` for PrismLink) plus Rust `const` palette structs (`theme.rs`) from `tokens.json` in a single build step.
3. Share the `PrismLogoBase` squircle + faceted prism geometry while letting each product layer its signature refraction beam (PrismRay's split spectrum ray vs. PrismLink's bidirectional stream beam).
