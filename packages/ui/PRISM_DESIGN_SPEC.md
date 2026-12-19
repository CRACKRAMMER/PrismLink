# Prism Family Design Specification (PrismLink Cross-Platform UI)

**React theme tokens** [`packages/ui/tokens.json`](./tokens.json) · **CSS entry** [`packages/ui/src/tokens.css`](./src/tokens.css) · **Native HUD mapping** [`crates/client-desktop/src/theme.rs`](../../crates/client-desktop/src/theme.rs)

---

## 1. Visual Identity & Cross-App Cohesion

The desktop launcher and Web client use the same [PrismDesign controls](./src/controls.tsx) and [provider](./src/i18n.tsx). The table gives the rendered React colors. [Android Compose](../../apps/android/app/src/main/java/com/crackrammer/prismlink/ui/Theme.kt) shares the five core colors. The native HUD retains its own contrast and transparency. The last column maps roles, not exact values. Translucent borders stay in CSS because the PrismDesign palette accepts opaque hex colors.

PrismLink implements the **Prism Family** precision-minimalist design language across Desktop Launcher, Lite Web, Native `egui` HUD, and Android Compose:

- **Obsidian Indigo Dark** (`#0b0d13` canvas, `#151822` surface, `#1f2433` elevated, `#6366f1` Indigo primary)
- **Crisp Slate Light** (`#f7f8fb` canvas, `#ffffff` surface, `#eceff5` elevated, `#4f46e5` Indigo primary)
- **System-First Defaults**: Both `theme` and `locale` default to `"system"`, tracking `prefers-color-scheme` and `navigator.language` live without FOUC while allowing instant manual overrides (`Dark` / `Light`, `简体中文` / `English`).
- **Original Product Emblem**: PrismLink uses its own **Interlocking Dual-Display Link** icon ([`PrismLinkLogo.tsx`](./src/components/PrismLinkLogo.tsx)) — two precision rounded viewport frames woven together (Remote Host in luminous cyan-sky `#38bdf8`, Local Client in crisp white-indigo `#ffffff → #5e6ad2`) around a shared optical relay node.

---

## 2. Semantic Token Table

| Token | CSS Variable | Light Value | Dark Value | Native `egui` (`HudPalette`) |
|---|---|---|---|---|
| Canvas | `--bg-canvas` | `#f7f8fb` | `#0b0d13` | `canvas_bg` |
| Sidebar | `--bg-sidebar` | `#f1f3f7` | `#0f1119` | — |
| Surface / Card | `--bg-surface` | `#ffffff` | `#151822` | `surface_bg` |
| Surface Hover | `--bg-surface-hover` | `#f9fafc` | `#1b1f2c` | — |
| Elevated / Popover | `--bg-elevated` | `#eceff5` | `#1f2433` | `elevated_bg` |
| Input Surface | `--bg-input` | `#ffffff` | `#0e1018` | `canvas_bg` |
| Border Subtle | `--border-subtle` | `rgb(15 23 42 / 0.075)` | `rgb(255 255 255 / 0.075)` | `hairline` |
| Border Strong | `--border-strong` | `rgb(15 23 42 / 0.145)` | `rgb(255 255 255 / 0.145)` | `hairline` |
| Text Primary | `--text-primary` | `#0f172a` | `#f3f4f8` | `text_primary` |
| Text Secondary | `--text-secondary` | `#475569` | `#a1a8ba` | `text_secondary` |
| Text Muted | `--text-muted` | `#64748b` | `#727b91` | `text_muted` |
| Accent Primary | `--accent-primary` | `#4f46e5` | `#6366f1` | `accent` |
| Accent Hover | `--accent-hover` | `#4338ca` | `#7477f5` | `accent` |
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

To publish a standalone `@prism/design-tokens` package consumed across Prism Family apps:
1. Promote [`packages/ui/tokens.json`](./tokens.json) to the shared monorepo/npm package `@prism/design-tokens`.
2. Generate Tailwind/CSS custom properties (`tokens.css`) plus Rust `const` palette structs (`theme.rs`) and Kotlin Compose tokens (`Theme.kt`) from `tokens.json` in a single build step.
3. Share the `PrismLogoBase` squircle geometry while rendering PrismLink's interlocking dual-display viewport frames and centered optical spark.
