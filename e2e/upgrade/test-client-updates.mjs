/** Verify built metadata, private reports, active sessions and absence of App update UI in the built Web UI. */
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";
import { evidence, launchBrowser, repo, servePage } from "../lib/env.mjs";

const dist = join(repo, "dist");
const html = await readFile(join(dist, "index.html"), "utf8");
const { version } = JSON.parse(await readFile(join(repo, "package.json"), "utf8"));
const build = html.match(/name="client-build" content="([a-f0-9]{64})"/)?.[1];
assert(build && html.includes(`name="client-version" content="${version}"`));
const hash = createHash("sha256");
const files = (await readdir(dist, { recursive: true })).map(path => path.replaceAll("\\", "/"));
for (const path of files.filter(path => /\.(js|css)$/.test(path)).sort()) {
  for (const bytes of [Buffer.from(path), await readFile(join(dist, path))]) {
    const length = Buffer.alloc(8);
    length.writeBigUInt64BE(BigInt(bytes.length));
    hash.update(length).update(bytes);
  }
}
assert.equal(build, hash.digest("hex"));
const user = { id: "1", name: "Admin", email: "admin@example.invalid", is_superadmin: true };
const client = { kind: "web", version, build, device: "Browser 123", os: "Linux", os_version: null,
  arch: "any", language: "en-US", changed_at: 1798243200000, changed_by: "1", source: "reported" };
const session = { id: "8", user_id: user.id, name: user.name, email: user.email, ip: "127.0.0.1", current: true,
  user_agent: "Chrome/123", seen_at: 1798243200000, created_at: 1798243200000, client };
const output = await evidence("client-updates");
const site = await servePage();
let browser;
try {
  browser = await launchBrowser({ headless: true });
  const context = await browser.newContext();
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  let authenticated = false, checks = 0;
  const reports = [], queries = [];
  const assertNoUpdates = async () => {
    await page.waitForLoadState("networkidle");
    assert.equal(await page.locator("[data-version-entry], [data-client-updates]").count(), 0);
    assert.equal(checks, 0, "the Web page must not request App update checks");
  };
  await page.route("**/api/**", async route => {
    const request = route.request();
    const url = new URL(request.url());
    const headers = await request.allHeaders();
    const report = headers["x-client-info"];
    if (report) reports.push({ path: url.pathname, data: JSON.parse(Buffer.from(report, "base64url").toString()) });
    const json = (value, status = 200) => route.fulfill({ json: value, status });
    switch (url.pathname) {
      case "/api/client-updates":
        checks++;
        return json({}, 404);
      case "/api/setup": return json({ required: false, has_users: true });
      case "/api/me": return authenticated ? json({ user, workspaces: [] }) : json({}, 401);
      case "/api/sessions/refresh": return json({}, 401);
      case "/api/profile/1":
      case "/api/platform/users/1": return json({ ...user, active: true });
      case "/api/platform/users/1/security": return json({ otp_enabled: false, tokens: [], sessions: [session] });
      case "/api/profile/sessions": return json({ items: [session] });
      case "/api/platform/monitor/sessions":
        queries.push(url.searchParams);
        return json({ items: [session], page: 1, page_size: 20, total: 10000 });
      default: return json({ items: [], total: 0, page: 1, page_size: 20 });
    }
  });
  await page.goto(site.origin + "/en-US/login");
  await page.locator('input[name="email"]').waitFor();
  await assertNoUpdates();
  assert(reports.some(item => item.path === "/api/me" && item.data.kind === "web" && item.data.build === build));
  authenticated = true;
  for (const locale of ["en-US", "zh-CN", "zh-TW", "ja-JP", "ko-KR", "ms-MY"]) {
    await page.goto(site.origin + "/" + locale + "/account");
    await page.getByRole("heading", { level: 1 }).first().waitFor();
    await assertNoUpdates();
    assert.equal(reports.filter(item => item.path === "/api/me").at(-1).data.language, locale);
  }
  await page.goto(site.origin + "/en-US/platform/monitor/logins?platform_sessions.kind=web&platform_sessions.version=" + version);
  for (const mode of ["history", "active"]) {
    if (mode === "active") await page.locator("[data-active-sessions]").click();
    for (const [width, height] of [[1280, 800], [900, 600]]) {
      await page.setViewportSize({ width, height });
      const footer = page.locator("[data-resource-list] [data-auto-table-footer]");
      await footer.waitFor();
      await page.evaluate(() => document.fonts.ready);
      await page.waitForFunction(() => !document.querySelector("[data-resource-list] button .animate-spin"));
      const difference = await footer.evaluate(node => {
        const main = node.closest("main");
        return node.getBoundingClientRect().bottom - main.getBoundingClientRect().bottom +
          parseFloat(getComputedStyle(main).paddingBottom);
      });
      assert(Math.abs(difference) <= 2, `${mode} footer at ${width}×${height} is off by ${difference}px`);
      const switcher = await page.locator("[data-active-sessions]").boundingBox();
      assert(switcher && switcher.height >= 44, `Session switcher at ${width}×${height} is too short`);
    }
  }
  await page.setViewportSize({ width: 320, height: 640 });
  await page.locator("[data-phone-row]").first().waitFor();
  assert.equal(queries.at(-1).get("kind"), "web");
  assert.equal(queries.at(-1).get("version"), version);
  assert.equal(queries.at(-1).get("page_size"), "20");
  assert((await page.locator("[data-phone-row]").first().innerText()).includes(version));
  assert(reports.every(item => ["/api/me", "/api/sessions/refresh"].includes(item.path)));
  await page.locator("[data-phone-row] button").first().click();
  await page.waitForURL(/\/platform\/users\/1/);
  const device = page.locator("details").filter({ hasText: build }).first();
  await device.locator("summary").click();
  assert((await device.innerText()).includes("Self-reported"));
  await page.screenshot({ path: join(output, "login-sessions.png") });
  assert.equal(await device.locator("xpath=ancestor::li[1]").getByRole("button").count(), 0);

  const native = { kind: "desktop", version: "1.0.0-beta", os: "Windows", arch: "x86_64" };
  await page.addInitScript(info => {
    const value = location.hash === "#pending" ? null : info;
    Object.defineProperty(window, "__CLIENT_SHELL__", { value });
  }, native);
  for (const shell of [native, null]) {
    const start = reports.length;
    // A hash-only change would keep the previous document and its initialization script state.
    await page.goto(site.origin + "/en-US/account?section=security" + (shell ? "" : "&probe=pending#pending"));
    await device.locator("summary").waitFor();
    await assertNoUpdates();
    const sent = reports.slice(start).filter(item => item.path === "/api/me");
    if (shell) assert.deepEqual(sent.map(item => item.data), [{ ...shell, language: "en-US" }]);
    else assert.equal(sent.length, 0);
    await device.locator("summary").click();
    assert((await device.innerText()).includes("Self-reported"));
  }
} finally {
  await browser?.close();
  await site.close();
}
