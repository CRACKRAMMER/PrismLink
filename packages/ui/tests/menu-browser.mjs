// Run after both production builds. See apps/android/README.md for emulator setup.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { existsSync } from "node:fs";
import { resolve, sep } from "node:path";
import { execFileSync } from "node:child_process";

const { chromium, firefox } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_PATH || "playwright");
const apps = fileURLToPath(new URL("../../../apps/", import.meta.url));
const serial = process.env.ANDROID_SERIAL;
const android = process.argv.includes("--android");
const adb = (...args) => execFileSync("adb", ["-s", serial, ...args], { encoding: "utf8" }).trim();

async function check(page, target) {
  const failures = [];
  page.setDefaultTimeout(15000);
  page.on("pageerror", error => failures.push(error.message));
  // Keep the Web client and launcher offline. Only the test host advertises password login.
  await page.route("**/*", route => {
    const { hostname, pathname } = new URL(route.request().url());
    if (!["web.invalid", "launcher.invalid"].includes(hostname)) return route.abort();
    if (hostname === "web.invalid" && pathname === "/api/status") {
      return route.fulfill({ json: {
        host_name: "Test", platform_os: "linux", unattended_password_accepted: true, codecs: ["H.264"], displays: [],
      } });
    }
    const dir = resolve(apps, hostname === "web.invalid" ? "web" : "desktop-launcher", "dist");
    const file = resolve(dir, pathname === "/" ? "index.html" : pathname.slice(1));
    if (file.startsWith(dir + sep) && existsSync(file)) return route.fulfill({ path: file });
    return route.fulfill({ status: 404, body: "{}" });
  });
  await page.addInitScript(() => {
    localStorage.setItem("prismlink-locale", "en");
    localStorage.setItem("prismlink-preview-client-settings-v7", JSON.stringify({
      profiles: Array.from({length: 16}, (_, i) => ({
        id: String(i), name: "Sample " + i, video: { width: 1280, height: 720, fps: 60, bitrate_kbps: 8000 },
      })),
    }));
  });

  await page.goto("https://web.invalid/");
  const tab = page.getByRole("tab", { name: "Unattended Password" });
  await tab.click();
  const field = page.locator('input[type="password"]');
  await field.fill("demo");
  assert.equal(await field.getAttribute("data-native-appearance"), "true");
  assert.equal(await field.inputValue(), "demo");
  assert.equal(await field.count(), 1);
  await page.getByRole("tab", { name: "6-Digit PIN" }).click();
  assert.equal(await field.count(), 0);
  console.log(target, "Web password / PIN passed");

  await page.goto("https://launcher.invalid/");
  const trigger = page.locator('button[aria-haspopup="listbox"]').first();
  const panel = page.getByRole("dialog", { name: "Select Profile" });
  const search = panel.locator("input").first();
  await trigger.waitFor();
  await page.addStyleTag({content: "* { animation: none !important; transition: none !important; }"});
  const sizes = android ? [null] : [1160, 390, 320];
  for (const width of sizes) {
    if (width) await page.setViewportSize({width, height: 720});
    for (const direction of ["ltr", "rtl"]) {
      for (const space of [null, 230, 229]) {
        await trigger.evaluate((el, { direction, space }) => {
          const view = window.visualViewport;
          document.documentElement.dir = direction;
          // Position the real trigger to exercise both sides of the flip threshold.
          Object.assign(el.style, {
            position: "fixed", zIndex: 900, width: "200px", height: "32px",
            top: (space === null ? 65 : view.height - space - 48) + "px",
            left: Math.max(10, view.width / 2 - 100) + "px",
          });
        }, { direction, space });
        await trigger.click();
        await panel.waitFor();
        await panel.getByRole("button", {name:"Rename Sample 0", exact:true}).waitFor();
        const verify = async () => {
          await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
          const { a, p, placement, w, h } = await panel.evaluate(el => ({
            a: document.querySelector('button[aria-haspopup="listbox"]').getBoundingClientRect().toJSON(),
            p: el.getBoundingClientRect().toJSON(), placement: el.dataset.placement,
            w: visualViewport.width, h: visualViewport.height,
          }));
          const close = (actual, expected) =>
            assert(Math.abs(actual - expected) <= 1, JSON.stringify({actual, expected, target, direction, space, a, p, w, h}));
          const top = space === 229 && a.top - 16 > h - a.bottom - 16;
          assert.equal(placement, top ? "top" : "bottom");
          close(p.width, Math.min(352, w - 20));
          close(p.left, Math.max(10, Math.min(w - 10 - p.width, direction === "rtl" ? a.left : a.right - p.width)));
          close(top ? p.bottom : p.top, top ? a.top - 6 : a.bottom + 6);
          assert(p.height <= 401 && p.top >= 9 && p.bottom <= h - 9);
          return p.height;
        };
        const fullHeight = await verify();
        await search.fill("no-such-profile");
        await panel.getByText("No matching profiles").waitFor();
        assert((await verify()) < fullHeight);
        await search.fill("");
        await panel.getByRole("button", { name:"Rename Sample 0", exact:true }).click();
        await page.keyboard.press("Escape");
        await panel.waitFor();
        assert(await search.evaluate(el => el === document.activeElement));
        await page.keyboard.press("Escape");
        await panel.waitFor({state: "detached"});
        assert(await trigger.evaluate(el => el === document.activeElement));
      }
    }
    console.log(target, width ?? "device viewport", "6 placement + filter + rename/Escape cases passed");
  }
  assert.deepEqual(failures, []);
}

if (android) {
  assert.match(serial ?? "", /^emulator-\d+$/);
  assert.equal(adb("shell", "getprop", "ro.kernel.qemu"), "1");
  const pid = adb("shell", "pidof", "org.prismlink.ui.smoke");
  assert.match(pid, /^\d+$/);
  const port = adb("forward", "tcp:0", "localabstract:webview_devtools_remote_" + pid);
  try {
    const browser = await chromium.connectOverCDP("http://127.0.0.1:" + port, { noDefaults: true });
    try {
      const [page] = browser.contexts()[0].pages();
      try {
        assert.match(await page.evaluate(() => navigator.userAgent), /Android/);
        await check(page, "Android WebView " + browser.version());
      } finally {
        await page.unrouteAll({behavior: "wait"});
      }
    } finally {
      await browser.close();
    }
  } finally {
    adb("forward", "--remove", "tcp:" + port);
  }
} else {
  for (const engine of [chromium, firefox]) {
    const browser = await engine.launch();
    try {
      await check(await browser.newPage(), engine.name());
    } finally {
      await browser.close();
    }
  }
}
