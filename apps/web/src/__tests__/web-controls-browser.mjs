// Run after the Web production build. PLAYWRIGHT_PATH can point at an external installation.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const { chromium, firefox } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_PATH || "playwright");
const dist = resolve(process.env.WEB_DIST || fileURLToPath(new URL("../../dist/", import.meta.url)));

async function setup(browser, locale, width, hasTouch = false) {
  const page = await browser.newPage({ hasTouch, locale, viewport: { width, height: 768 }, reducedMotion: "reduce" });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    const { origin, pathname } = new URL(route.request().url());
    if (origin !== "https://web.invalid") return route.abort();
    if (pathname === "/api/status") {
      return route.fulfill({ json: {
        host_name: "Workstation-" + "x".repeat(64), platform_os: "linux",
        unattended_password_accepted: true, codecs: ["H.264", "AV1"], displays: [],
      } });
    }
    if (pathname.startsWith("/admin/api/")) return route.fulfill({ status: 503, json: { error: "Offline" } });
    const file = resolve(dist, ["/", "/admin"].includes(pathname) ? "index.html" : pathname.slice(1));
    if (file.startsWith(dist + sep) && existsSync(file)) return route.fulfill({ path: file });
    return route.fulfill({ status: 404, body: "{}" });
  });
  await page.addInitScript(value => localStorage.setItem("prismlink-locale", value), locale);
  return { page, errors };
}

// Verify ordered control messages over a local peer connection without a real Host.
async function checkInputRelease(browser) {
  const { page, errors } = await setup(browser, "en", 1280, true);
  await page.route("**/api/webrtc/offer", async route => {
    const sdp = await page.evaluate(async offer => {
      const peer = window.testPeer = new RTCPeerConnection({ iceServers: [] });
      window.controls = [];
      window.padEvents = [];
      peer.ondatachannel = ({ channel }) => {
        if (channel.label !== "prismlink-control") return;
        channel.onmessage = ({ data }) => {
          const msg = JSON.parse(data);
          if (msg.type.startsWith("gamepad_")) window.padEvents.push(msg);
          if (msg.type === "key") window.controls.push([msg.code, msg.pressed]);
          if (msg.type === "mouse_btn") window.controls.push([msg.button, msg.pressed]);
          if (msg.type === "view_only") window.controls.push([msg.type, msg.enabled]);
        };
      };
      const canvas = document.createElement("canvas");
      const ctx = canvas.getContext("2d");
      window.frameTimer = setInterval(() => ctx.fillRect(0, 0, 10, 10), 80);
      const stream = canvas.captureStream(12);
      await peer.setRemoteDescription({ type: "offer", sdp: offer });
      peer.addTrack(stream.getVideoTracks()[0], stream);
      await peer.setLocalDescription(await peer.createAnswer());
      if (peer.iceGatheringState !== "complete") {
        await new Promise(resolve => {
          peer.onicegatheringstatechange = () => {
            if (peer.iceGatheringState === "complete") resolve();
          };
          setTimeout(resolve, 2500);
        });
      }
      return peer.localDescription.sdp;
    }, route.request().postDataJSON().sdp);
    await route.fulfill({ json: { sdp } });
  });
  await page.goto("https://web.invalid/");
  await page.getByRole("tab", { name: "Unattended Password" }).click();
  const password = page.locator("input[type=password]");
  await password.fill("synthetic-test");
  await password.press("Enter");
  const video = page.locator("video");
  await page.waitForFunction(() => document.querySelector("video")?.videoWidth > 0);
  // Simulate two W3C gamepads, including a hole in the browser index list.
  await page.evaluate(() => {
    window.pad = { connected: true, buttons: [{ pressed: true, value: 1 }], axes: [1, 0] };
    window.pads = [window.pad, window.pad];
    Object.defineProperty(navigator, "getGamepads", { value: () => window.pads });
  });
  await page.waitForFunction(() => window.padEvents.some(p => p.slot === 1 && p.buttons === 1));
  await page.evaluate(() => { window.pads[0] = null; });
  await page.waitForFunction(() => window.padEvents.at(-1)?.type === "gamepad_detach");
  assert.deepEqual(await page.evaluate(() => window.padEvents.slice(-2).map(p => [p.slot, p.buttons ?? null])),
    [[0, 0], [0, null]]);
  await page.evaluate(() => { window.pads[0] = window.pad; });
  await page.waitForFunction(() => window.padEvents.at(-1)?.slot === 0 && window.padEvents.at(-1).buttons === 1);
  await video.tap();
  await page.waitForFunction(() => window.controls.length >= 2);
  await video.click();
  // End a drag outside the video, then keep another button and a key held.
  await video.dispatchEvent("mousedown", { button: 1, buttons: 4 });
  await page.locator("body").dispatchEvent("mouseup", { button: 1 });
  await page.keyboard.down("x");
  await video.dispatchEvent("mousedown", { button: 2, buttons: 2 });
  await page.getByRole("button", { name: "Files", exact: true }).click();
  await page.locator("#web-tab-controls").click();
  const toggle = page.getByRole("button", { name: "View-Only", exact: true });
  await toggle.click();
  await page.waitForFunction(() => window.controls.some(([k, v]) => k === "view_only" && v));
  assert.deepEqual(await page.evaluate(() => window.padEvents.filter(p => p.type === "gamepad_detach").map(p => p.slot)), [0, 1, 0]);
  await page.keyboard.up("x");
  await toggle.click();
  await page.waitForFunction(() => window.controls.some(([k, v]) => k === "view_only" && !v));
  assert.deepEqual(await page.evaluate(() => window.controls), [
    [1, true], [1, false], [1, true], [1, false], [2, true], [2, false], ["KeyX", true], [3, true],
    ["KeyX", false], [3, false], ["view_only", true], ["view_only", false],
  ]);
  await page.evaluate(() => {
    clearInterval(window.frameTimer);
    window.testPeer.close();
  });
  assert.deepEqual(errors, []);
  await page.close();
}

async function check(browser, locale, width) {
  const { page, errors } = await setup(browser, locale, width);
  const fits = async selector => {
    const overflow = await page.locator(selector).evaluateAll(elements =>
      elements.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.outerHTML.slice(0, 128)));
    assert.deepEqual(overflow, []);
  };
  const selected = async id => {
    await page.locator(`#${id}[aria-selected="true"]:focus`).waitFor();
    assert.equal(await page.locator('[role="tab"][tabindex="0"]:visible').count(), 1);
    assert.equal(await page.getByRole("tabpanel").getAttribute("aria-labelledby"), id);
  };

  await page.goto("https://web.invalid/");
  await page.getByRole("tab").first().focus();
  await fits('.pl-web-landing, [role="tab"], .pl-web-presets button');
  await page.keyboard.press("ArrowRight");
  await selected("web-auth-password");
  await page.keyboard.press("Home");
  await selected("web-auth-pin");

  // A fresh document loads the built-in local preview without contacting a Host.
  await page.goto("https://web.invalid/?offline#preview=tools");
  await selected("web-tab-files");
  const dialog = page.locator("#web-tools-popover");
  const toolbar = page.getByRole("toolbar");
  const dockBox = await toolbar.boundingBox();
  const toolsBox = await dialog.boundingBox();
  assert.ok(toolsBox.y >= 0 && toolsBox.y + toolsBox.height <= dockBox.y);
  for (const [key, name] of [["ArrowRight", "text"], ["Home", "controls"], ["End", "chat"], ["ArrowRight", "controls"], ["ArrowLeft", "chat"]]) {
    await fits('#web-tools-popover, [role="tablist"], [role="tabpanel"], .pl-web-file-row');
    await page.keyboard.press(key);
    await selected("web-tab-" + name);
  }
  const input = dialog.locator("input[type=text]");
  await input.fill("offline 草稿");
  await input.press("Enter");
  assert.equal(await input.inputValue(), "offline 草稿");
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });

  const stop = toolbar.locator('button[tabindex="0"]:enabled');
  assert.equal(await stop.count(), 1);
  await stop.focus();
  await page.keyboard.press("End");
  await toolbar.locator('[data-dock-toggle][aria-expanded="true"]:focus').waitFor();
  for (const expanded of [false, true]) {
    await page.keyboard.press("Enter");
    await toolbar.locator(`[data-dock-toggle][aria-expanded="${expanded}"]:focus`).waitFor();
    assert.equal(await stop.count(), 1);
  }
  await page.keyboard.press("ArrowRight");
  assert.equal(await toolbar.locator("button:enabled").first().evaluate(el => el.matches(":focus")), true);
  const files = toolbar.locator('button[popovertargetaction="show"]');
  await files.press("Enter");
  await selected("web-tab-files");
  await page.keyboard.press("Escape");
  assert.equal(await files.evaluate(el => el.matches(":focus")), true);

  await page.goto("https://web.invalid/admin");
  const firstTab = page.getByRole("tab").first();
  await firstTab.waitFor();
  // Exercise sticky positioning independently of the amount of available Host data.
  await page.addStyleTag({ content: '[role="tabpanel"] { min-block-size: 150vh; }' });
  for (const w of [width, width === 320 ? 1160 : 320]) {
    await page.setViewportSize({ width: w, height: 768 });
    await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
    await page.waitForFunction(() => {
      const nav = document.querySelector("nav").getBoundingClientRect();
      const tabs = document.querySelector('[role="tablist"]').getBoundingClientRect();
      return scrollY > 0 && Math.abs(tabs.top - nav.bottom) < 1;
    });
    await firstTab.click({ trial: true });
    await fits("nav");
  }
  assert.deepEqual(errors, []);
  await page.close();
}

for (const engine of [chromium, firefox]) {
  const browser = await engine.launch();
  try {
    if (engine === chromium) {
      await checkInputRelease(browser);
      console.log("Chromium WebRTC input release passed");
    }
    for (const [locale, width] of [["en", 320], ["zh-CN", 320], ["en", 1160]]) {
      await check(browser, locale, width);
      console.log(engine.name(), locale, width, "Web controls passed");
    }
  } finally {
    await browser.close();
  }
}
