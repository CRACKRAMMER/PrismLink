import json
import unittest
from pathlib import Path

import sync_tokens


class SyncTokensTests(unittest.TestCase):
    def test_wcag_aa_contrast_passes_for_all_text_tokens(self):
        tokens = json.loads(sync_tokens.TOKENS_JSON.read_text(encoding="utf-8"))
        for mode in ("light", "dark"):
            theme = tokens["themes"][mode]
            for surface_key in ("bgCanvas", "bgSurface"):
                for text_key in ("textPrimary", "textSecondary", "textMuted"):
                    ratio = sync_tokens.contrast_ratio(theme[text_key], theme[surface_key])
                    self.assertGreaterEqual(
                        ratio,
                        4.5,
                        f"{mode}.{text_key} ({theme[text_key]}) on {surface_key} ({theme[surface_key]}) = {ratio:.2f}:1",
                    )

    def test_all_platform_targets_match_canonical_tokens_json(self):
        drifted = sync_tokens.sync_all(check=True)
        self.assertEqual(
            drifted,
            [],
            f"Drifted token files: {[str(p) for p in drifted]}. Run python3 scripts/sync_tokens.py.",
        )

    def test_rgb_and_argb_parsers(self):
        self.assertEqual(sync_tokens.format_rust_rgb("#8d96ad"), "RgbColor(0x8D, 0x96, 0xAD)")
        self.assertEqual(sync_tokens.format_kt_color("#526076"), "Color(0xFF526076)")
        self.assertEqual(sync_tokens.format_kt_color("rgb(15 18 26 / 0.88)"), "Color(0xE00F121A)")


if __name__ == "__main__":
    unittest.main()
