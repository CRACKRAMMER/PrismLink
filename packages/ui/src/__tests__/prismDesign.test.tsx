import React from "react";
import { readFileSync } from "node:fs";
import { renderToStaticMarkup } from "react-dom/server";
import { parseConfig } from "@crackrammer/prism-design-react";
import { describe, expect, it } from "vitest";
import { cssVariableMapping, themes } from "../../tokens.json";
import { Button, Checkbox, Input, Modal, Select, Slider, Switch } from "../controls";
import { PrismUiProvider } from "../i18n";
import { prismConfig } from "../prismDesign";

describe("PrismDesign integration", () => {
  it("validates the provider configuration against the installed component library", () => {
    expect(parseConfig(prismConfig)).toEqual(prismConfig);
  });

  it("keeps the canonical colors and shadows aligned with tokens.json across light and dark modes", () => {
    const css = readFileSync(new URL("../tokens.css", import.meta.url), "utf8");
    for (const key of Object.keys(cssVariableMapping) as (keyof typeof cssVariableMapping)[]) {
      const variable = cssVariableMapping[key];
      const values = Array.from(css.matchAll(new RegExp(`^\\s*${variable}: ([^;]+);`, "gm")), m => m[1]);
      if (key.startsWith("shadow")) {
        expect(values, variable).toEqual([themes.light[key], themes.dark[key], themes.dark[key]]);
      } else {
        expect(values, variable).toEqual([`light-dark(${themes.light[key]}, ${themes.dark[key]})`]);
      }
    }
  });

  it("keeps a single masked field and preserves form attributes without a reveal action", () => {
    const html = renderToStaticMarkup(
      <Input type="password" visibilityToggle={false} nativeAppearance name="access" autoComplete="current-password" disabled />,
    );
    expect(html).toMatch(/^<input [^>]*\/>$/);
    expect(html).toContain('type="password"');
    expect(html).toContain('data-native-appearance="true"');
    expect(html).toContain('name="access"');
    expect(html).toContain('autoComplete="current-password"');
    expect(html).toContain('disabled=""');
    expect(html).not.toMatch(/tabindex|visibilitytoggle/i);
  });

  it.each(["light", "dark"] as const)("preserves native forms and a single label per setting in %s mode", (theme) => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialTheme={theme} initialLocale="en">
        <label>Audio<Switch defaultChecked /></label>
        <label>Video<Checkbox disabled /></label>
        <Select defaultValue="udp"><option value="udp">UDP</option></Select>
        <Slider min={2} max={120} defaultValue={60} />
        <Input type="file" multiple hidden />
        <Modal open={false} onClose={() => {}} label="Device" drawer>
          <Button>Cancel</Button>
        </Modal>
      </PrismUiProvider>,
    );
    expect(html).toContain(`data-pd-mode="${theme}"`);
    expect(html).toContain(`--pd-${theme}-accent:${themes[theme].accentPrimary}`);
    expect(html.match(/<label/g)).toHaveLength(2);
    expect(html).toMatch(/<label>Audio<input [^>]*role="switch"[^>]*checked=""/);
    expect(html).toMatch(/<label>Video<input [^>]*disabled=""/);
    expect(html).toContain('<option value="udp" selected="">UDP</option>');
    expect(html).toMatch(/<input [^>]*type="range"[^>]*value="60"/);
    expect(html).toMatch(/<input (?=[^>]*hidden="")[^>]*type="file"/);
    expect(html).toMatch(/<dialog [^>]*aria-label="Device"/);
    expect(html).toContain('data-placement="right"');
    expect(html).toMatch(/<button [^>]*type="button"/);
  });
});
