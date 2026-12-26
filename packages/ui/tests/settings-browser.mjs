// Test the offline launcher preview after building @prismlink/desktop-launcher.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium, firefox } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_PATH || "playwright");
const dist = resolve(process.env.LAUNCHER_DIST || fileURLToPath(new URL("../../../apps/desktop-launcher/dist", import.meta.url)));
const preview = "prismlink-preview-client-settings-v7";
const { version: installed } = createRequire(import.meta.url)("../../../apps/desktop-launcher/package.json");

async function servePreview(page, locale) {
  await page.route("**/*", route => {
    const { origin, pathname } = new URL(route.request().url());
    if (origin !== "https://launcher.invalid") return route.abort();
    const file = resolve(dist, pathname === "/" ? "index.html" : pathname.slice(1));
    return file.startsWith(dist + sep) && existsSync(file) ? route.fulfill({ path: file }) : route.abort();
  });
  await page.addInitScript(language => {
    localStorage.setItem("prismlink-locale", language);
    localStorage.setItem("prismlink.autoUpdateCheck", "0");
  }, locale);
  await page.goto("https://launcher.invalid/");
}

async function check(browser, locale) {
  const page = await browser.newPage({ viewport: { width: 1160, height: 780 }, locale, reducedMotion: "reduce" });
  const errors = [];
  page.setDefaultTimeout(30000);
  page.on("pageerror", err => errors.push(err.message));
  await servePreview(page, locale);
  const search = page.getByRole("searchbox", { name: /Search settings|搜索设置项/ });

  const version = page.locator(".pl-sidebar button[title]").filter({ hasText: /v\d+\./ });
  const card = page.locator("#prismlink-updates-card");
  for (const fromSearch of [false, true]) {
    if (fromSearch) await search.fill("unmatched-filter");
    await version.click();
    await card.getByText(/Up to Date|已是最新版本/).waitFor();
    assert.equal(await search.inputValue(), "");
    assert.equal(await card.evaluate(el => {
      const { top, bottom } = el.getBoundingClientRect();
      return el === document.activeElement && top >= 0 && bottom <= innerHeight + 1;
    }), true);
  }
  await page.evaluate(() => {
    let cbId = 0;
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" } },
      transformCallback: () => ++cbId,
      unregisterCallback: () => {},
      invoke: async cmd => {
        if (cmd === "check_app_update") throw new Error("offline fixture");
        if (cmd === "plugin:event|listen") return ++cbId;
      },
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    };
  });
  await version.click();
  await page.locator(".pl-toast-error").filter({ hasText: /无法检查更新|Couldn’t check/ }).waitFor();
  assert.equal(await page.locator(".pl-toast-error").filter({ hasText: /offline fixture|设置操作失败|Settings Error/ }).count(), 0);
  await card.getByText(/错误详情|Error details/).click();
  await card.getByText("offline fixture").waitFor();
  await page.evaluate(() => {
    delete window.__TAURI_INTERNALS__;
    delete window.__TAURI_EVENT_PLUGIN_INTERNALS__;
  });
  await version.click();
  await card.getByText(/Up to Date|已是最新版本/).waitFor();
  await page.evaluate(key => {
    const original = Storage.prototype.setItem;
    Storage.prototype.setItem = function(k, v) {
      if (k === key) throw new Error("Preview storage unavailable");
      original.call(this, k, v);
    };
    const remove = Storage.prototype.removeItem;
    Storage.prototype.removeItem = function(k) {
      if (k === key) throw new Error("Preview storage unavailable");
      remove.call(this, k);
    };
  }, preview);
  const reset = page.getByRole("button", { name: /Reset Controller|重置主控/ });
  await reset.click();
  await page.getByRole("button", { name: /Confirm Reset|再次点击确认重置/ }).click();
  await page.locator(".pl-toast-error").filter({ hasText: /Preview storage unavailable/ }).waitFor();
  await page.locator('.pl-toast-announcements [role="alert"]')
    .filter({ hasText: "Preview storage unavailable" }).waitFor({ state: "attached" });
  assert.equal(await reset.isEnabled(), true);
  await page.evaluate(current_version => {
    localStorage.setItem("prismlink.lastUpdateResult", JSON.stringify({
      current_version, latest_version: "99.0.0", has_update: true,
      status: "update_available", mode: "desktop", platform: "linux", checked_at: "",
    }));
  }, installed);
  await page.goto("https://launcher.invalid/#settings");
  await page.reload();
  const includePreview = card.getByRole("checkbox", { name: /Include Pre-releases|包含预览版/ });
  await includePreview.check();
  assert.equal(await card.getByText(/99\.0\.0/).count(), 0);
  await version.click();
  await card.getByText(/99\.0\.0/).waitFor();
  assert.equal(await includePreview.isChecked(), false);
  assert.deepEqual(errors, []);
  await page.close();
}
async function checkSmallWindow(browser, locale) {
  const page = await browser.newPage({ viewport: { width: 820, height: 580 }, locale });
  const errors = [];
  page.on("pageerror", err => errors.push(err.message));
  await servePreview(page, locale);
  const version = page.locator(".pl-sidebar button[title]").filter({ hasText: /v\d+\./ });
  const card = page.locator("#prismlink-updates-card");
  await version.waitFor();
  await page.evaluate(() => {
    let cbId = 0;
    window.__TAURI_INTERNALS__ = {
      metadata: { currentWindow: { label: "main" } },
      transformCallback: () => ++cbId,
      unregisterCallback: () => {},
      invoke: async cmd => {
        if (cmd === "check_app_update") return new Promise((_, reject) => {
          window.failUpdate = () => reject(new Error("offline fixture"));
        });
        if (cmd === "plugin:event|listen") return ++cbId;
      },
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    };
  });
  for (const moveAway of [false, true]) {
    await version.click();
    await page.waitForFunction(() => Boolean(window.failUpdate));
    if (moveAway) await page.locator(".pl-main-scroll").evaluate(el => { el.scrollTop = 0; });
    await page.evaluate(() => {
      window.failUpdate();
      delete window.failUpdate;
    });
    await card.getByText(/错误详情|Error details/).waitFor();
    if (moveAway) {
      assert.equal(await page.locator(".pl-main-scroll").evaluate(el => el.scrollTop), 0);
    } else {
      assert.equal(await card.evaluate(el => el.getBoundingClientRect().bottom <= innerHeight + 1), true);
    }
  }
  assert.deepEqual(errors, []);
  await page.close();
}

for (const engine of [chromium, firefox]) {
  const browser = await engine.launch();
  try {
    for (const locale of ["en", "zh-CN"]) {
      await check(browser, locale);
      await checkSmallWindow(browser, locale);
      console.log(engine.name(), locale, "settings OK");
    }
  } finally {
    await browser.close();
  }
}
