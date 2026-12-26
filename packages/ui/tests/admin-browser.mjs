// Run after building @prismlink/web. All network responses come from this fixture.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { resolve, sep } from "node:path";

const { chromium, firefox } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_PATH || "playwright");
const dist = resolve(process.env.WEB_DIST || fileURLToPath(new URL("../../../apps/web/dist", import.meta.url)));
const fixtures = {
  overview: {
    host_name: "Test workstation", short_fingerprint: "Test ID", host_id: "test", platform_os: "linux",
    admin_port: 48992, tcp_port: 48989, udp_port: 48990, local_addrs: ["192.0.2.1"],
    hardware_codecs: ["H.264"], displays: [], audio_outputs: [],
    active_sessions: ["1", "2"].map(id => ({
      session_id: id, client_name: `Sample ${id}`, peer_addr: "192.0.2.1", transport: "native-udp",
      link_profile: "LanDirect", connected_since_unix: 1800000000,
    })),
    settings: {
      host_name: "Test workstation", bind_ip: "0.0.0.0", tcp_port: 48989, udp_port: 48990,
      admin_port: 48992, web_port: 48991, max_bitrate_kbps: 40000, file_save_dir: "",
      file_rate_limit_mbps: 10, sw_crf: 22, sw_threads: 4, sw_vbv_ms: 80,
      apps: [], fec_min_parity_percent: 5,
    },
  },
  pin: {
    active: true, remaining_secs: 45, total_ttl_secs: 60, pin: "123456",
    qr_payload: "test-native", web_qr_payload: "test-web",
  },
};
const entries = Array.from({ length: 50 }, (_, i) => ({
  event: "connected", timestamp_unix: 1800000000 - i, client_name: "Workstation", peer_addr: "192.0.2.1",
  detail: i === 0 ? "x".repeat(180) : `Sample ${i}`,
}));

async function check(browser, locale) {
  const page = await browser.newPage({ locale, viewport: { width: 320, height: 760 }, reducedMotion: "reduce" });
  page.setDefaultTimeout(25000);
  const errors = [];
  const zh = locale === "zh-CN";
  const empty = zh ? "暂无审计事件记录" : "No audit log entries recorded yet";
  const loading = zh ? "正在读取审计日志…" : "Loading audit log…";
  page.on("pageerror", e => errors.push(e.message));
  await page.addInitScript(value => localStorage.setItem("prismlink-locale", value), locale);
  let respond;
  const failure = { status: 503, json: { error: "Test offline" } };
  let audit = new Promise(resolve => { respond = resolve; });
  let update = failure;
  const sent = [];
  const history = [];
  const files = [];
  const overview = structuredClone(fixtures.overview);
  overview.active_sessions[0].permissions = { allow_keyboard_mouse: false, allow_file_transfer: true };
  overview.active_sessions[1].permissions = { view_only: true, allow_file_transfer: true };
  await page.route("**/*", async route => {
    const { origin, pathname } = new URL(route.request().url());
    if (origin !== "https://host.invalid") return route.abort();
    if (pathname === "/admin/api/overview") return route.fulfill({ json: overview });
    if (pathname === "/admin/api/files/send") {
      const request = route.request().postDataJSON();
      files.push(request);
      return route.fulfill({ json: { session_id: request.session_id, transfer_started: true, sha256: "abcd" } });
    }
    if (pathname === "/admin/api/chat" || pathname.endsWith("/chat")) {
      if (route.request().method() === "GET") {
        if (pathname === "/admin/api/chat") {
          return route.fulfill({
            json: {
              messages: history,
              participants: overview.active_sessions.map((s) => ({
                session_id: s.session_id,
                client_name: s.client_name,
                transport: s.transport,
                is_controller: true,
              })),
              idle_clear_secs: 300,
            },
          });
        }
        return route.fulfill({ json: history });
      }
      if (route.request().method() === "DELETE") {
        const cleared = history.length;
        history.length = 0;
        return route.fulfill({ json: { cleared } });
      }
      const { text } = route.request().postDataJSON();
      sent.push({ pathname, text });
      if (sent.length === 1) return route.fulfill(failure);
      history.push({ message_id: history.length + 1, sender_name: "Host", text, from_host: true, timestamp_unix: 1800000001 });
      return route.fulfill({ json: history.at(-1) });
    }
    if (pathname === "/admin/api/audit") return route.fulfill(await audit);
    if (pathname === "/admin/api/config/export") return route.fulfill(failure);
    if (pathname === "/admin/api/update-check") return route.fulfill(update);
    if (pathname.startsWith("/admin/api/")) {
      return route.fulfill({ json: fixtures[pathname.split("/").at(-1)] ?? [] });
    }
    const file = resolve(dist, pathname === "/admin" ? "index.html" : pathname.slice(1));
    return file.startsWith(dist + sep) && existsSync(file) ? route.fulfill({ path: file }) : route.abort();
  });
  const noOverflow = async () => {
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  };
  await page.goto("https://host.invalid/admin#audit");
  const section = page.locator(".pl-audit");
  const refresh = section.getByRole("button");
  const rows = section.locator("tbody tr");
  const warning = section.getByRole("alert");
  await section.getByText(loading, { exact: true }).waitFor();
  assert.equal(await refresh.isDisabled(), true);
  assert.equal(await section.getByText(empty).count(), 0);
  respond(failure);
  await warning.waitFor();
  assert.equal(await section.getByText(empty).count(), 0);
  assert.match(await refresh.innerText(), /重试|Retry/);
  audit = { json: [] };
  await refresh.click();
  await section.getByText(empty).waitFor();
  assert.equal(await warning.count(), 0);
  audit = { json: entries };
  await refresh.click();
  await section.getByText("Sample 49", { exact: true }).waitFor();
  assert.equal(await rows.count(), entries.length);
  await noOverflow();
  assert.equal(await section.locator(".pl-table-wrap").evaluate(el => el.scrollWidth <= el.clientWidth + 1), true);
  audit = failure;
  await refresh.click();
  await warning.waitFor();
  assert.equal(await rows.count(), entries.length);
  const globalRefresh = page.locator(".pl-admin-console > header button");
  audit = new Promise(resolve => { respond = resolve; });
  const earlier = page.waitForResponse(res => res.url().endsWith("/admin/api/audit") && res.status() === 200);
  await globalRefresh.click();
  await section.getByText(loading, { exact: true }).waitFor();
  assert.equal(await rows.count(), entries.length);
  audit = failure;
  await globalRefresh.click();
  await warning.waitFor();
  assert.equal(await rows.count(), entries.length);
  respond({ json: [] });
  await earlier;
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  assert.equal(await rows.count(), entries.length);
  const region = page.locator('.pl-toast-announcements [role="alert"]');
  const initial = await region.elementHandle();
  await page.getByRole("button", { name: /Export JSON|导出 Host JSON/ }).click();
  const toast = page.locator(".pl-toast-error").filter({ hasText: "Test offline" });
  await toast.waitFor();
  await region.filter({ hasText: "Test offline" }).waitFor({ state: "attached" });
  assert.equal(await region.evaluate((node, original) => node === original, initial), true);
  assert.equal(await region.locator("button").count(), 0);
  assert.equal(await toast.locator('[role="alert"],[role="status"],[aria-live]').count(), 0);
  await toast.locator(".pl-toast-close").click();
  await toast.waitFor({ state: "detached" });
  assert.equal(await region.textContent(), "");
  const tabs = page.locator(".pl-tablist");
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
  await tabs.locator('[aria-selected="true"]').focus();
  for (const [key, id] of [
    ["Home", "pair"], ["ArrowLeft", "health"], ["ArrowRight", "pair"], ["ArrowRight", "chat"],
    ["ArrowRight", "network"], ["ArrowRight", "capture"], ["ArrowRight", "peripherals"],
    ["ArrowRight", "ops"], ["End", "health"],
  ]) {
    await page.keyboard.press(key);
    await tabs.locator(`#admin-tab-${id}[aria-selected=true]:focus`).waitFor();
    assert.equal(await tabs.locator('[tabindex="0"]').count(), 1);
    const geometry = await page.evaluate(() => ({
      navbar: document.querySelector(".pl-web-admin-bar").getBoundingClientRect().bottom,
      tabs: document.querySelector(".pl-tablist-sticky").getBoundingClientRect().toJSON(),
      panel: document.querySelector(".pl-admin-console > [role=tabpanel]").getBoundingClientRect().top,
    }));
    assert.ok(geometry.tabs.top >= geometry.navbar - 1 && geometry.panel >= geometry.tabs.bottom - 1, JSON.stringify(geometry));
    await noOverflow();
  }
  const checkButton = page.getByRole("button", { name: /Check for Updates|检查更新/ });
  const preview = page.getByRole("checkbox", { name: /Include Pre-releases|包含预览版/ });
  await preview.check();
  update = { json: {
    current_version: "1.0.0", latest_version: "1.1.0-rc.1", status: "update_available", has_update: true,
    prerelease: true, platform: "linux", mode: "host", checked_at: "",
  } };
  await checkButton.click();
  await page.getByText(/1\.1\.0-rc\.1/).first().waitFor();
  assert.equal(await page.evaluate(() => localStorage.getItem("prismlink.lastUpdateResult")), null);
  await preview.uncheck();
  await page.getByText(/1\.1\.0-rc\.1/).first().waitFor({ state: "detached" });
  update = failure;
  await checkButton.click();
  const updatePanel = page.locator('[role="tabpanel"]');
  await updatePanel.getByText(/检查失败|Check Failed/).waitFor();
  assert.equal(await updatePanel.getByText(/Test offline/).isVisible(), false);
  await updatePanel.getByText(/错误详情|Error details/).click();
  await updatePanel.getByText(/Test offline/).waitFor();
  await noOverflow();
  await page.locator("#admin-tab-chat").click();
  const reply = page.getByRole("textbox", { name: /Send message to room|向会议室发送消息/ });
  await reply.fill("草稿");
  await reply.dispatchEvent("keydown", { key: "Enter", isComposing: true });
  await reply.dispatchEvent("keydown", { key: "Enter", repeat: true });
  await page.locator("#admin-tab-health").click();
  await page.locator("#admin-tab-chat").click();
  assert.equal(await reply.inputValue(), "草稿");
  assert.equal(sent.length, 0);
  const failedSend = page.waitForResponse(res => res.url().endsWith("/admin/api/chat") && res.status() === 503);
  await reply.press("Enter");
  await failedSend;
  assert.equal(await reply.inputValue(), "草稿");
  await page.getByRole("button", { name: /^(Send|发送)$/ }).click();
  await page.getByRole("log").getByText(/草稿/).waitFor();
  assert.equal(await reply.inputValue(), "");
  assert.deepEqual(sent, Array(2).fill({ pathname: "/admin/api/chat", text: "草稿" }));
  await noOverflow();
  await tabs.locator("#admin-tab-peripherals").click();
  const pathInput = page.getByLabel(zh ? "本机文件路径" : "Local file path", { exact: true });
  const recipient = page.getByLabel(zh ? "文件接收会话" : "File recipient", { exact: true });
  const push = page.getByRole("button", { name: zh ? "立即推送" : "Push File", exact: true });
  overview.active_sessions.push({
    ...overview.active_sessions[0], session_id: "3", client_name: "Web", transport: "webrtc-str0m", is_controller: true,
  });
  const web = recipient.locator('option[value="3"]');
  await web.waitFor({ state: "attached" });
  assert.equal(await web.isDisabled(), true);
  assert.match(await web.textContent(), /下载|download/);
  overview.active_sessions.pop();
  await pathInput.fill("/tmp/file.txt");
  assert.equal(await push.isDisabled(), true);
  assert.equal(await recipient.locator('option[value="2"]').isDisabled(), true);
  await recipient.selectOption("1");
  await push.click();
  await page.waitForFunction(() => document.querySelector("input[placeholder='/tmp/sample.bin']")?.value === "");
  assert.deepEqual(files, [{ path: "/tmp/file.txt", session_id: "1" }]);
  await pathInput.fill("/tmp/next.txt");
  overview.active_sessions.shift();
  // The one remaining recipient becomes eligible. Never retarget an existing draft.
  overview.active_sessions[0].permissions = { allow_file_transfer: true, view_only: false };
  await recipient.locator('option[value="1"]:disabled').waitFor({state: "attached"});
  assert.equal(await push.isDisabled(), true);
  assert.equal(await pathInput.inputValue(), "/tmp/next.txt");
  assert.equal(await recipient.locator('option[value="2"]').isDisabled(), false);
  assert.equal(await recipient.inputValue(), "1");
  await recipient.selectOption("2");
  await push.click();
  await page.waitForFunction(() => document.querySelector("input[placeholder='/tmp/sample.bin']")?.value === "");
  assert.deepEqual(files, [{ path: "/tmp/file.txt", session_id: "1" }, { path: "/tmp/next.txt", session_id: "2" }]);
  await noOverflow();
  assert.deepEqual(errors, []);
  await page.close();
}

for (const engine of [chromium, firefox]) {
  const browser = await engine.launch();
  try {
    for (const locale of ["en", "zh-CN"]) {
      await check(browser, locale);
      console.log(engine.name(), locale, "admin OK");
    }
  } finally {
    await browser.close();
  }
}
