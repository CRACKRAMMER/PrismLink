import type { PrismConfig } from "@crackrammer/prism-design-react";
import { themes, typography } from "../tokens.json";

function palette(theme: (typeof themes)["light"]) {
  return {
    canvas: theme.bgCanvas,
    surface: theme.bgSurface,
    accent: theme.accentPrimary,
    text: theme.textPrimary,
    muted: theme.textSecondary,
  };
}

// The palette accepts opaque RGB only. Alpha borders and gradients stay in tokens.css.
export const prismConfig = {
  version: 1,
  variables: {
    light: palette(themes.light),
    dark: palette(themes.dark),
    fontSize: typography.bodySizePx,
    height: 34,
    radius: 8,
    duration: 150,
  },
  components: { Button: { defaults: { effect: "none" } } },
} satisfies PrismConfig;
