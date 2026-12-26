import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PrismUiProvider } from "@prismlink/ui";
import { ClipboardPopupApp } from "../ClipboardPopupApp";

describe("ClipboardPopupApp", () => {
  it("renders accessible combobox/listbox shell inside PrismUiProvider", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <ClipboardPopupApp />
      </PrismUiProvider>,
    );
    expect(html).toContain("PrismLink 剪贴板历史");
    expect(html).toContain('role="combobox"');
    expect(html).toContain('role="listbox"');
    expect(html).toContain("Esc 关闭");
  });
});
