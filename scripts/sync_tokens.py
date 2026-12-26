#!/usr/bin/env python3
"""Synchronize PrismLink's canonical design tokens (`packages/ui/tokens.json`) into:
  - `packages/ui/src/tokens.css` (CSS light-dark() custom properties)
  - `crates/client-desktop/src/theme.rs` (egui HudPalette RGB constants)
  - `apps/android/app/src/main/java/com/crackrammer/prismlink/ui/Theme.kt` (Compose PrismColors)

Usage:
  python3 scripts/sync_tokens.py          # write updates in-place
  python3 scripts/sync_tokens.py --check  # exit non-zero on any drift (CI gate)
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOKENS_JSON = ROOT / "packages/ui/tokens.json"
TOKENS_CSS = ROOT / "packages/ui/src/tokens.css"
RUST_THEME = ROOT / "crates/client-desktop/src/theme.rs"
ANDROID_THEME = ROOT / "apps/android/app/src/main/java/com/crackrammer/prismlink/ui/Theme.kt"

CSS_START = "  /* BEGIN GENERATED COLOR TOKENS (scripts/sync_tokens.py) */"
CSS_END = "  /* END GENERATED COLOR TOKENS */"
RUST_START = "    // BEGIN GENERATED PALETTE (scripts/sync_tokens.py)"
RUST_END = "    // END GENERATED PALETTE"
KT_START = "// BEGIN GENERATED COLORS (scripts/sync_tokens.py)"
KT_END = "// END GENERATED COLORS"


def parse_hex_rgb(value: str) -> tuple[int, int, int]:
    m = re.fullmatch(r"#([0-9a-fA-F]{6})", value.strip())
    if not m:
        raise ValueError(f"Expected 6-digit hex color, got: {value!r}")
    h = m.group(1)
    return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)


def parse_css_color_argb(value: str) -> int:
    s = value.strip()
    if s.startswith("#"):
        r, g, b = parse_hex_rgb(s)
        return (0xFF << 24) | (r << 16) | (g << 8) | b
    m = re.fullmatch(r"rgb\(\s*(\d+)\s+(\d+)\s+(\d+)\s*/\s*([0-9.]+)\s*\)", s)
    if m:
        r, g, b = int(m.group(1)), int(m.group(2)), int(m.group(3))
        a = max(0, min(255, round(float(m.group(4)) * 255)))
        return (a << 24) | (r << 16) | (g << 8) | b
    raise ValueError(f"Unsupported color format for Compose ARGB: {value!r}")


def format_kt_color(value: str) -> str:
    return f"Color(0x{parse_css_color_argb(value):08X})"


def format_rust_rgb(value: str) -> str:
    r, g, b = parse_hex_rgb(value)
    return f"RgbColor(0x{r:02X}, 0x{g:02X}, 0x{b:02X})"


def relative_luminance(hex_color: str) -> float:
    r, g, b = parse_hex_rgb(hex_color)
    def chan(c: int) -> float:
        v = c / 255.0
        return v / 12.92 if v <= 0.03928 else ((v + 0.055) / 1.055) ** 2.4
    return 0.2126 * chan(r) + 0.7152 * chan(g) + 0.0722 * chan(b)


def contrast_ratio(fg: str, bg: str) -> float:
    l1 = relative_luminance(fg)
    l2 = relative_luminance(bg)
    hi, lo = max(l1, l2), min(l1, l2)
    return (hi + 0.05) / (lo + 0.05)


def generate_css_block(tokens: dict) -> str:
    light = tokens["themes"]["light"]
    dark = tokens["themes"]["dark"]
    mapping = tokens["cssVariableMapping"]
    lines = [CSS_START]
    for key, var_name in mapping.items():
        if key in ("shadowCard", "shadowModal"):
            continue
        lines.append(f"  {var_name}: light-dark({light[key]}, {dark[key]});")
    lines.append(CSS_END)
    return "\n".join(lines)


def generate_rust_block(tokens: dict) -> str:
    dark = tokens["themes"]["dark"]
    light = tokens["themes"]["light"]
    return "\n".join([
        RUST_START,
        "    pub const fn for_theme(theme: HudTheme) -> Self {",
        "        match theme {",
        "            HudTheme::Dark => Self {",
        f"                canvas_bg: {format_rust_rgb(dark['bgCanvas'])},",
        f"                surface_bg: {format_rust_rgb(dark['bgSurface'])},",
        f"                elevated_bg: {format_rust_rgb(dark['bgElevated'])},",
        "                hairline: RgbColor(0x2D, 0x35, 0x4C),",
        f"                text_primary: {format_rust_rgb(dark['textPrimary'])},",
        f"                text_secondary: {format_rust_rgb(dark['textSecondary'])},",
        f"                text_muted: {format_rust_rgb(dark['textMuted'])},",
        f"                accent: {format_rust_rgb(dark['accentPrimary'])},",
        f"                accent_fg: {format_rust_rgb(dark['accentFg'])},",
        f"                status_lan: {format_rust_rgb(dark['statusLan'])},",
        f"                status_p2p: {format_rust_rgb(dark['statusP2p'])},",
        f"                status_derp: {format_rust_rgb(dark['statusDerp'])},",
        f"                status_danger: {format_rust_rgb(dark['statusDanger'])},",
        "                glass_alpha: 232,",
        "            },",
        "            HudTheme::Light => Self {",
        f"                canvas_bg: {format_rust_rgb(light['bgCanvas'])},",
        f"                surface_bg: {format_rust_rgb(light['bgSurface'])},",
        f"                elevated_bg: {format_rust_rgb(light['bgElevated'])},",
        "                hairline: RgbColor(0xD8, 0xDF, 0xEC),",
        f"                text_primary: {format_rust_rgb(light['textPrimary'])},",
        f"                text_secondary: {format_rust_rgb(light['textSecondary'])},",
        f"                text_muted: {format_rust_rgb(light['textMuted'])},",
        f"                accent: {format_rust_rgb(light['accentPrimary'])},",
        f"                accent_fg: {format_rust_rgb(light['accentFg'])},",
        f"                status_lan: {format_rust_rgb(light['statusLan'])},",
        f"                status_p2p: {format_rust_rgb(light['statusP2p'])},",
        f"                status_derp: {format_rust_rgb(light['statusDerp'])},",
        f"                status_danger: {format_rust_rgb(light['statusDanger'])},",
        "                glass_alpha: 242,",
        "            },",
        "        }",
        "    }",
        RUST_END,
    ])


def generate_kt_block(tokens: dict) -> str:
    dark = tokens["themes"]["dark"]
    light = tokens["themes"]["light"]
    return "\n".join([
        KT_START,
        "val ObsidianDarkColors = PrismColors(",
        f"    canvasBg = {format_kt_color(dark['bgCanvas'])},",
        f"    sidebarBg = {format_kt_color(dark['bgSidebar'])},",
        f"    cardSurface = {format_kt_color(dark['bgSurface'])},",
        f"    elevatedSurface = {format_kt_color(dark['bgElevated'])},",
        f"    hudGlass = {format_kt_color(dark['bgHudGlass'])},",
        "    hairlineBorder = Color(0xFF262C3E),",
        f"    accentPrimary = {format_kt_color(dark['accentPrimary'])},",
        f"    accentSoft = {format_kt_color(dark['accentSoft'])},",
        f"    accentFg = {format_kt_color(dark['accentFg'])},",
        f"    statusLan = {format_kt_color(dark['statusLan'])},",
        f"    statusP2p = {format_kt_color(dark['statusP2p'])},",
        f"    statusDerp = {format_kt_color(dark['statusDerp'])},",
        f"    statusOffline = {format_kt_color(dark['statusOffline'])},",
        f"    statusDanger = {format_kt_color(dark['statusDanger'])},",
        f"    textPrimary = {format_kt_color(dark['textPrimary'])},",
        f"    textSecondary = {format_kt_color(dark['textSecondary'])},",
        f"    textMuted = {format_kt_color(dark['textMuted'])},",
        ")",
        "",
        "val AlabasterLightColors = PrismColors(",
        f"    canvasBg = {format_kt_color(light['bgCanvas'])},",
        f"    sidebarBg = {format_kt_color(light['bgSidebar'])},",
        f"    cardSurface = {format_kt_color(light['bgSurface'])},",
        f"    elevatedSurface = {format_kt_color(light['bgElevated'])},",
        f"    hudGlass = {format_kt_color(light['bgHudGlass'])},",
        "    hairlineBorder = Color(0xFFD8DEE8),",
        f"    accentPrimary = {format_kt_color(light['accentPrimary'])},",
        f"    accentSoft = {format_kt_color(light['accentSoft'])},",
        f"    accentFg = {format_kt_color(light['accentFg'])},",
        f"    statusLan = {format_kt_color(light['statusLan'])},",
        f"    statusP2p = {format_kt_color(light['statusP2p'])},",
        f"    statusDerp = {format_kt_color(light['statusDerp'])},",
        f"    statusOffline = {format_kt_color(light['statusOffline'])},",
        f"    statusDanger = {format_kt_color(light['statusDanger'])},",
        f"    textPrimary = {format_kt_color(light['textPrimary'])},",
        f"    textSecondary = {format_kt_color(light['textSecondary'])},",
        f"    textMuted = {format_kt_color(light['textMuted'])},",
        ")",
        KT_END,
    ])


def replace_section(content: str, start: str, end: str, replacement: str, path: Path) -> str:
    s_idx = content.find(start)
    e_idx = content.find(end)
    if s_idx == -1 or e_idx == -1 or e_idx < s_idx:
        raise RuntimeError(f"Missing generated markers ({start!r} .. {end!r}) in {path}")
    return content[:s_idx] + replacement + content[e_idx + len(end):]


def sync_all(check: bool = False, root: Path = ROOT) -> list[Path]:
    tokens_path = root / "packages/ui/tokens.json"
    tokens = json.loads(tokens_path.read_text(encoding="utf-8"))

    # Enforce WCAG AA (>= 4.5:1) contrast for all text tokens on their primary surfaces.
    for theme_name in ("light", "dark"):
        th = tokens["themes"][theme_name]
        for text_key in ("textPrimary", "textSecondary", "textMuted"):
            ratio = contrast_ratio(th[text_key], th["bgSurface"])
            if ratio < 4.5:
                raise RuntimeError(
                    f"WCAG AA contrast failure: {theme_name}.{text_key} ({th[text_key]}) "
                    f"on bgSurface ({th['bgSurface']}) is {ratio:.2f}:1 (< 4.5:1)"
                )

    targets = [
        (root / "packages/ui/src/tokens.css", CSS_START, CSS_END, generate_css_block(tokens)),
        (root / "crates/client-desktop/src/theme.rs", RUST_START, RUST_END, generate_rust_block(tokens)),
        (
            root / "apps/android/app/src/main/java/com/crackrammer/prismlink/ui/Theme.kt",
            KT_START,
            KT_END,
            generate_kt_block(tokens),
        ),
    ]
    drifted: list[Path] = []
    for path, start, end, block in targets:
        original = path.read_text(encoding="utf-8")
        updated = replace_section(original, start, end, block, path)
        if updated != original:
            drifted.append(path)
            if not check:
                path.write_text(updated, encoding="utf-8")
    return drifted


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Sync PrismLink design tokens across CSS, Rust, and Android.")
    parser.add_argument("--check", action="store_true", help="Fail if any target file is out of sync.")
    args = parser.parse_args(argv)
    drifted = sync_all(check=args.check)
    if args.check and drifted:
        print("Design tokens drifted in:", file=sys.stderr)
        for p in drifted:
            print(f"  - {p.relative_to(ROOT)}", file=sys.stderr)
        print("Run `python3 scripts/sync_tokens.py` to regenerate.", file=sys.stderr)
        return 1
    if drifted:
        print("Synchronized design tokens into:")
        for p in drifted:
            print(f"  - {p.relative_to(ROOT)}")
    else:
        print("All design token targets are in sync with packages/ui/tokens.json.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
