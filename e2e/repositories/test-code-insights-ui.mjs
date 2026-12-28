/** Browser acceptance for insight creation, memberships and author mapping. Run npm run build first. */

async function chooseNative(control, value) {
  await control.waitFor();
  await control.page().waitForFunction(({ element, expected }) => !element.disabled && [...element.options].some(option => option.value === expected), { element: await control.elementHandle(), expected: value });
  const index = await control.evaluate((element, expected) => [...element.options].findIndex(option => option.value === expected), value);
  assert(index >= 0, `Missing option ${value}`);
  await control.selectOption(value);
  assert.equal(await control.inputValue(), value, 'Native selection must persist');
}

import { launchBrowser } from '../lib/env.mjs';
import assert from "node:assert/strict";
import { readFileSync } from 'node:fs';
import { mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { createServer, preview } from "vite";

const output = resolve(process.env.LOCALAPPDATA || tmpdir(), "ferry-verification", "code-insights-ui");
await mkdir(output, { recursive: true });
const sourceMode = process.env.CODE_INSIGHTS_UI_SOURCE === "1";
const liveOrigin = process.env.CODE_INSIGHTS_UI_URL;
const server = liveOrigin ? undefined : sourceMode ? await createServer({ server: { host: "127.0.0.1", port: 0, open: false } }) : await preview({ preview: { host: "127.0.0.1", port: 0 } });
if (sourceMode && server) await server.listen();
const origin = (liveOrigin || server.resolvedUrls.local[0]).replace(/\/$/, "");
const browser = await launchBrowser();
const page = await browser.newPage({ viewport: { width: 1366, height: 900 } });
const permissions = [
  "code-insights.read",
  "code-insights.create",
  "code-insights.update",
  "code-insights.sync",
  "repositories.read",
];
const errors = [];
const writes = [];
const repositoryRequests = [];
let repositoryMode = 'normal';
let releaseRepository;
page.on("pageerror", (error) => errors.push(error.message));
let insight = {
  id: "31",
  name: "Engineering",
  enabled: true,
  update_mode: "scheduled",
  schedule: "0 */4 * * *",
  timezone: "",
  full_history: false,
  initial_days: 90,
  reconcile_minutes: 1440,
  repositories: [
    {
      connection_id: "11",
      provider: "github",
      repository: "https://git.example.invalid/team/project.git",
      pipeline_id: "",
    },
  ],
  aliases: [
    {
      email: "alice@example.invalid",
      nickname: "Alice",
      contributor_id: "123",
    },
  ],
  version: 1,
  sources: [],
};
await page.route("**/api/**", async (route) => {
  const req = route.request();
  const path = new URL(req.url()).pathname.slice(4);
  let body = { items: [], total: 0, page: 1, page_size: 100 };
  if (path === "/me")
    body = {
      user: { id: "1", name: "Operator", is_superadmin: true },
      workspaces: [
        {
          id: "2",
          slug: "ops",
          name: "Operations",
          permissions,
          role_name: "Owner",
        },
      ],
    };
  if (path === "/setup") body = { required: false, has_users: true };
  if (path.endsWith("/preferences"))
    body = { default_page_size: 20, dictionaries: {} };
  if (path === "/workspaces/2/code-connections")
    body = {
      items: [
        { id: "11", name: "Codeup team", provider: "codeup", state: "connected" },
        { id: "12", name: "Git source", provider: "git", state: "connected" },
      ],
      total: 2,
      page_size: 200,
    };
  if (path === "/workspaces/2/code-connections/11/repositories") {
    const repositoryPage = Number(new URL(req.url()).searchParams.get('page') || 1);
    repositoryRequests.push(repositoryPage);
    if (repositoryMode === 'slow') {
      await new Promise(resolve => { releaseRepository = resolve; });
      await route.abort().catch(() => {});
      return;
    }
    if (repositoryMode === 'error') {
      await route.fulfill({ status: 502, json: { error: 'Provider unavailable' } });
      return;
    }
    if (repositoryMode === 'secondPageError' && repositoryPage === 2) {
      await route.fulfill({ status: 502, json: { error: 'Second page unavailable' } });
      return;
    }
    if (repositoryMode === 'empty') {
      await route.fulfill({ json: { items: [], has_more: false } });
      return;
    }
    const names = repositoryPage === 1 ? ['team/project', 'team/mobile/library'] : ['team/mobile/app', 'other/service'];
    body = {
      items: names.map(full_name => ({ name: full_name.split('/').at(-1), full_name, url: `https://git.example.invalid/${full_name}.git`, default_branch: 'main' })),
      has_more: repositoryPage === 1,
    };
  }
  if (path === "/workspaces/2/pipelines") assert.fail("Insight collection must not request business pipelines");
  if (path === "/workspaces/2/code-insights/31") body = insight;
  if (
    ["POST", "PATCH"].includes(req.method()) &&
    path.includes("/code-insights")
  ) {
    const data = req.postDataJSON();
    writes.push({ method: req.method(), path, data });
    insight = { ...insight, ...data, version: insight.version + 1 };
    body = { id: "31" };
  }
  await route.fulfill({ json: body });
});
try {
  await page.goto(origin + "/zh-CN/workspaces/2/code-insights/new");
  const submit = page.getByRole("button", { name: "创建", exact: true });
  await submit.waitFor();
  assert.equal(await submit.isDisabled(), true);
  assert.equal(await page.getByLabel("作者昵称映射").count(), 0);
  await page.locator('input[name="name"]').fill("Engineering");
  const connection = page.getByLabel("仓库连接", { exact: true });
  repositoryMode = 'slow';
  await connection.click();
  await page.keyboard.press('Home');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  assert.equal(await connection.inputValue(), '11', 'Real mouse/keyboard selection must retain the connection');
  await page.locator('[role="status"]').filter({ hasText: '正在读取可见仓库' }).waitFor();
  await chooseNative(connection, '12');
  await page.getByLabel('Git 仓库地址', { exact: true }).fill('https://git.example.invalid/team/pending.git');
  await page.waitForFunction(() => [...document.querySelectorAll('button')].some(button => button.textContent.includes('加入洞察') && !button.disabled));
  releaseRepository();
  repositoryMode = 'empty';
  await chooseNative(connection, '11');
  await page.getByText('此连接没有可访问的仓库。请检查授权范围，或更换连接后重试。', { exact: true }).waitFor();
  repositoryMode = 'error';
  await connection.locator('..').getByRole('button').click();
  await page.getByRole('alert').filter({ hasText: 'Provider unavailable' }).waitFor();
  repositoryMode = 'secondPageError';
  const refreshConnection=connection.locator('..').getByRole('button');
  assert.equal((await refreshConnection.textContent()).trim(),'','Refresh has an icon without an outside text button');
  assert.equal(await refreshConnection.evaluate(element=>!!element.closest('[data-slot="select-refresh"]')?.querySelector('select[aria-label="仓库连接"]')),true,'Refresh is embedded beside its corresponding select');
  await refreshConnection.click();
  await page.getByRole('alert').filter({ hasText: 'Second page unavailable' }).waitFor();
  assert.equal(await page.getByRole('button',{name:'选择仓库',exact:true}).isDisabled(),true,'A failed later page must not expose a partial repository list');
  assert.equal(await page.getByLabel('仓库分组', { exact: true }).isDisabled(), true);
  repositoryMode = 'normal';
  await refreshConnection.click();
  await chooseNative(page.getByLabel("仓库连接", { exact: true }), "11");
  const repositoryPicker=page.getByRole('button',{name:'选择仓库',exact:true});
  await page.waitForFunction(()=>!document.querySelector('button[aria-label="选择仓库"]')?.disabled);
  assert.equal(await connection.inputValue(),'11','Refresh retains the selected connection');
  assert.equal(writes.length,0,'Refreshing a connection cannot submit the form');
  assert.equal(await page.getByRole('button',{name:'加入洞察',exact:true}).count(),0,'Platform checkbox selection adds immediately without an extra add action');
  await repositoryPicker.click();
  await page.getByRole('menuitemcheckbox',{name:'team/project',exact:true}).click();
  await page.getByText("已加入 1 个仓库", { exact: true }).first().waitFor();
  await page.getByRole('menuitemcheckbox',{name:'team/mobile/library',exact:true}).click();
  await page.getByText('已加入 2 个仓库',{exact:true}).first().waitFor();
  await page.getByRole('menuitemcheckbox',{name:'team/mobile/library',exact:true}).click();
  await page.getByText('已加入 1 个仓库',{exact:true}).first().waitFor();
  await page.getByRole('textbox',{name:'搜索仓库',exact:true}).fill('mobile');
  assert.equal(await page.getByRole('menuitemcheckbox',{name:'team/project',exact:true}).count(),0);
  await page.getByRole('menuitemcheckbox',{name:'选择当前结果（2）',exact:true}).click();
  await page.getByText('已加入 3 个仓库',{exact:true}).first().waitFor();
  await page.keyboard.press('Escape');
  assert(repositoryRequests.includes(2), 'Repository pages are loaded automatically');
  assert.equal(await page.getByRole('button', { name: '加载更多仓库', exact: true }).count(), 0);
  const group = page.getByLabel('仓库分组', { exact: true });
  assert.deepEqual(await group.locator('option').evaluateAll(options => options.map(option => option.value)), ['', 'other', 'team', 'team/mobile']);
  await chooseNative(group, 'team/mobile');
  await repositoryPicker.click();
  assert.deepEqual(await page.getByRole('menuitemcheckbox').allTextContents(),['team/mobile 下全部仓库','选择当前结果（2）','team/mobile/library','team/mobile/app']);
  assert.equal(await page.getByRole('textbox',{name:'搜索仓库',exact:true}).inputValue(),'','Changing group resets the repository search');
  const selectGroup=page.getByRole('menuitemcheckbox',{name:'选择当前结果（2）',exact:true});
  assert.equal(await selectGroup.getAttribute('aria-checked'),'true');
  await selectGroup.click();
  await page.getByText('已加入 1 个仓库',{exact:true}).first().waitFor();
  await selectGroup.click();
  await page.getByText('已加入 3 个仓库', { exact: true }).first().waitFor();
  await page.keyboard.press('Escape');
  await chooseNative(group,'team');
  await repositoryPicker.click();
  await page.getByRole('menuitemcheckbox',{name:'team/project',exact:true}).click();
  await page.getByRole('menuitemcheckbox',{name:'选择当前结果（3）',exact:true}).click();
  await page.keyboard.press('Escape');
  await page.getByText('已加入 3 个仓库',{exact:true}).first().waitFor();
  await page.waitForFunction(() => document.querySelector('button[type="submit"]')?.disabled === false);
  assert.equal(
    await submit.isEnabled(),
    true,
    "Platform repository does not require a pipeline",
  );
  await chooseNative(page.getByLabel("仓库连接", { exact: true }), "12");
  assert.equal(await page.getByLabel('仓库分组', { exact: true }).count(), 0, 'Plain Git has no provider namespace selector');
  await page
    .getByLabel("Git 仓库地址", { exact: true })
    .fill("https://git.example.invalid/team/other.git");
  await page.getByRole("button", { name: "加入洞察", exact: true }).click();
  await page.waitForFunction(() => document.querySelector('button[type="submit"]')?.disabled === false);
  assert.equal(
    await submit.isEnabled(),
    true,
    "Plain Git saves without a business pipeline or host",
  );
  await page.waitForFunction(() => document.querySelector('button[type="submit"]')?.disabled === false);
  assert.equal(await submit.isEnabled(), true);
  await chooseNative(connection,'11');
  assert.equal(await group.inputValue(),'','Changing the connection resets its namespace filter');
  await page.waitForFunction(()=>!document.querySelector('button[aria-label="选择仓库"]')?.disabled);
  await repositoryPicker.click();
  await page.getByRole('menuitemcheckbox',{name:'other/service',exact:true}).click();
  await page.getByRole('menuitemcheckbox',{name:'other/service',exact:true}).click();
  await page.keyboard.press('Escape');
  await page.getByText('已加入 4 个仓库',{exact:true}).first().waitFor();
  assert.equal(await page.locator('[aria-label^="分析流水线"]').count(),0,'Repository selection has no business pipeline controls');
  assert.equal(writes.length,0,'Repository selections do not submit the insight');
  for (const width of [1366, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 900 });
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth + 1,
      ),
      `No overflow at ${width}px`,
    );
    await page.evaluate(() =>
      document.querySelectorAll("*").forEach((element) => {
        if (element.scrollTop) element.scrollTop = 0;
      }),
    );
    await page.screenshot({ path: `${output}/create-${width}.png` });
  }
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.getByRole('combobox', { name: /^更新方式/ }).click();
  await page.getByRole('option', { name: '事件更新', exact: true }).click();
  assert.equal(
    await page.locator('input[aria-label="Cron 表达式"]').count(),
    0,
  );
  await page.locator('input[name="reconcile_minutes"]').waitFor();
  await submit.click();
  await page.waitForURL("**/code-insights");
  assert.equal(writes[0].data.repositories.length, 4);
  assert.deepEqual(writes[0].data.repositories.map(row => row.repository).sort(), ['team/project', 'team/mobile/library', 'team/mobile/app', 'https://git.example.invalid/team/other.git'].sort());
  assert.equal(writes[0].data.repositories.find(row=>row.repository==='team/mobile/library').pipeline_id,'');
  assert.equal(writes[0].data.repositories.find(row=>row.connection_id==='12').pipeline_id,'');
  assert.deepEqual(writes[0].data.aliases, []);
  assert.equal(writes[0].data.update_mode, "event");

  const originalName = insight.name;
  insight.name = "LongCodeInsightName".repeat(20);
  const input = await page.context().newCDPSession(page);
  for (const [locale, width, touch = false] of [["zh-CN", 1366], ["ms-MY", 900], ["en-US", 320], ["zh-CN", 1366, true]]) {
    await input.send("Emulation.setTouchEmulationEnabled", { enabled: touch });
    await page.setViewportSize({ width, height: 900 });
    await page.goto(origin + "/" + locale + "/workspaces/2/code-insights/31?analysis_report=analyzer");
    assert.equal(await page.evaluate(() => matchMedia("(pointer: coarse)").matches), touch);
    const heading = page.locator("[data-resource-heading]").filter({ has: page.getByRole("heading", { name: insight.name }) });
    await heading.waitFor();
    const edit = heading.locator('a[href*="/31/edit"]');
    const clone = heading.locator('a[href*="copy=31"]');
    assert(await edit.isVisible() && await clone.isVisible(), "Edit and clone belong in the record heading");
    const layout = await heading.evaluate(header => {
      const title = header.querySelector("h2").getBoundingClientRect();
      const links = [...header.querySelectorAll("a")].map(link => link.getBoundingClientRect());
      return {
        sameRow: links.every(link => Math.abs((link.top + link.bottom) - (title.top + title.bottom)) <= 2),
        separated: links.every(link => link.left >= title.right),
        tapSize: links.every(link => link.width >= 44 && link.height >= 44),
        overflow: document.documentElement.scrollWidth > innerWidth + 1,
      };
    });
    assert(layout.sameRow && layout.separated && !layout.overflow,
      "Invalid detail heading at " + width + "px (" + locale + "): " + JSON.stringify(layout));
    if (touch || width < 1200) assert(layout.tapSize, "Each touch action must measure at least 44×44");
    const refresh = page.locator('[data-slot="refresh-control"]:visible');
    await refresh.waitFor();
    const toolbar = await refresh.evaluate(control => {
      const tab = document.querySelector('[role="tab"][aria-selected="true"]');
      const tabsViewport = tab.closest('[role="tablist"]').parentElement.getBoundingClientRect();
      const selected = tab.getBoundingClientRect();
      const actions = control.getBoundingClientRect();
      return {
        sameRow: Math.abs(actions.top + actions.bottom - selected.top - selected.bottom) <= 4,
        separated: actions.left >= tabsViewport.right,
        selectedVisible: selected.left >= tabsViewport.left - 1 && selected.right <= tabsViewport.right + 1,
        tapSize: [...control.querySelectorAll('button')].every(button => button.offsetWidth >= 44 && button.offsetHeight >= 44),
      };
    });
    assert(toolbar.sameRow && toolbar.separated && toolbar.selectedVisible,
      "Invalid report toolbar at " + width + "px (" + locale + "): " + JSON.stringify(toolbar));
    if (touch || width < 1200) assert(toolbar.tapSize, "Refresh targets must measure at least 44×44");
    await refresh.getByRole('button').first().click();
    await refresh.getByRole('button').last().click();
    await page.getByRole('menu').waitFor();
    await page.keyboard.press('Escape');
    await page.screenshot({ path: output + "/analysis-heading-" + width + (touch ? "-touch" : "") + ".png" });
  }
  await input.send("Emulation.setTouchEmulationEnabled", { enabled: false });
  await input.detach();
  insight.name = originalName;
  await page.setViewportSize({ width: 1366, height: 900 });

  insight.aliases = [
    {
      email: "alice@example.invalid",
      nickname: "Alice",
      contributor_id: "123",
    },
  ];
  const savedAliases = insight.aliases;
  insight.aliases = [...savedAliases, ...Array.from({ length: 24 }, (_, index) => ({
    name: index === 0 ? "LongName".repeat(22) : `Contributor ${index}`,
    email: `contributor-${index}@example.invalid`,
    nickname: `Alias ${index}`,
  }))];
  await page.goto(origin + "/zh-CN/workspaces/2/code-insights/31?tab=authors");
  const aliasTable = page.getByRole("table").filter({ has: page.getByRole("columnheader", { name: "提交邮箱" }) });
  await aliasTable.getByText("Alias 23", { exact: true }).waitFor();
  for (const width of [1366, 900, 390, 320]) {
    await page.setViewportSize({ width, height: 900 });
    const layout = await aliasTable.evaluate(table => {
      const headings = [...table.tHead.rows[0].cells].map(cell => cell.getBoundingClientRect().left);
      const rows = [...table.tBodies[0].rows];
      return {
        rows: rows.length,
        aligned: rows.every(row => [...row.cells].every((cell, index) =>
          Math.abs(cell.getBoundingClientRect().left - headings[index]) < 1)),
        overflow: document.documentElement.scrollWidth > innerWidth + 1,
      };
    });
    assert.deepEqual(layout, { rows: 25, aligned: true, overflow: false });
    await page.screenshot({ path: `${output}/author-table-${width}.png` });
  }
  insight.aliases = savedAliases;
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.goto(origin + "/zh-CN/workspaces/2/code-insights/31?tab=authors");
  assert.equal(await page.locator("input,textarea,select").count(),0);
  await page.getByRole("link", {name: "\u7f16\u8f91", exact:true}).click();
  await page.getByLabel("统一昵称 1", { exact: true }).fill("Alice combined");
  assert.equal(await page.locator("textarea").count(), 0);
  const save = page.getByRole("button", { name: "保存", exact: true });
  await Promise.all([
    page.waitForResponse(
      (r) =>
        r.url().endsWith("/code-insights/31") && r.request().method() === "GET",
    ),
    save.click(),
  ]);
  assert(page.url().endsWith("?tab=authors"), "Save stays on mapping tab");
  assert.equal(writes.at(-1).data.aliases[0].contributor_id, "123");
  assert.equal(writes.at(-1).data.aliases[0].nickname, "Alice combined");
  await page.getByRole("link", {name:"\u7f16\u8f91",exact:true}).click();
  await page.getByRole("button", { name: "在第 1 行下方添加映射", exact: true }).click();
  await page.waitForFunction(
    () => document.querySelector('button[type="submit"]')?.disabled === false,
  );
  assert.equal(await save.isEnabled(), true, "Empty nicknames are optional");
  await page
    .getByLabel("提交邮箱 2", { exact: true })
    .fill("alice2@example.invalid");
  await page.getByLabel("统一昵称 2", { exact: true }).fill("Alice combined");
  assert.equal(await save.isEnabled(), true);
  for (const width of [1366, 390, 320]) {
    await page.setViewportSize({ width, height: 900 });
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth + 1,
      ),
    );
    await page.screenshot({ path: `${output}/authors-${width}.png` });
  }
  const nextVersion = insight.version;
  await Promise.all([
    page.waitForResponse(r => r.url().endsWith('/code-insights/31') && r.request().method() === 'GET'),
    save.click(),
  ]);
  assert.equal(writes.at(-1).data.version, nextVersion, 'Second save uses refreshed optimistic-lock version');
  assert.equal(writes.at(-1).data.aliases.length, 2);
  await page.goto(origin + '/zh-CN/workspaces/2/code-insights/new');
  await page.locator('input[name="name"]').fill('Dynamic scope');
  await chooseNative(page.getByLabel('仓库连接', {exact:true}), '11');
  await chooseNative(page.getByLabel('仓库分组', {exact:true}), 'team/mobile');
  await page.getByRole('button', {name:'选择仓库',exact:true}).click();
  await page.getByRole('menuitemcheckbox', {name:'team/mobile 下全部仓库',exact:true}).click();
  for (const path of ['team/mobile/app','team/mobile/library']) {
    const item=page.getByRole('menuitemcheckbox',{name:path,exact:true});
    assert.equal(await item.getAttribute('aria-checked'),'true');
    assert.equal(await item.getAttribute('aria-disabled'),'true');
  }
  await page.keyboard.press('Escape');
  await Promise.all([
    page.waitForResponse(response=>response.url().endsWith('/code-insights')&&response.request().method()==='POST'),
    page.getByRole('button',{name:'创建',exact:true}).click(),
  ]);
  assert.deepEqual(writes.at(-1).data.repositories,[{connection_id:'11',repository:'team/mobile/*',all_repositories:false,pipeline_id:'',provider:'codeup'}]);

  const catalog=JSON.parse(readFileSync(new URL('../../src/shared/i18n/locales/insight-domain.json',import.meta.url),'utf8'));
  const locales=['en-US','zh-CN','zh-TW','ja-JP','ko-KR','ms-MY'];
  const order=['en-US','zh-TW','ja-JP','ko-KR','ms-MY'];
  const label=(key,locale)=>locale==='zh-CN'?key:catalog[key][order.indexOf(locale)];
  for(const locale of locales)for(const width of [1366,320]) {
    await page.setViewportSize({width,height:900});
    await page.goto(`${origin}/${locale}/workspaces/2/code-insights/new`);
    const mode=page.locator('[data-auto-field="update_mode"] [data-slot="select-trigger"]');
    await mode.waitFor();
    const before=await mode.boundingBox();
    await mode.click();
    await page.getByRole('option',{name:label('事件更新',locale),exact:true}).click();
    const after=await mode.boundingBox();
    assert(Math.abs(before.width-after.width)<1,`${locale}/${width}: intrinsic width covers both options without jumping`);
    const sizing=await mode.evaluate(element=>{
      const style=getComputedStyle(element),canvas=document.createElement('canvas'),context=canvas.getContext('2d');context.font=style.font;
      // Include the actual placeholder/unknown-value text reserved by AutoForm,
      // which can be longer than either option in languages such as Japanese.
      const labels=element.querySelector('[data-sizer]').getAttribute('data-sizer').split('\n');
      const longest=Math.max(...labels.map(text=>context.measureText(text).width));
      const value=element.querySelector('[data-slot="select-value"]');
      return{width:element.getBoundingClientRect().width,parent:element.closest('[data-auto-fields]').getBoundingClientRect().width,longest,chrome:parseFloat(style.paddingLeft)+parseFloat(style.paddingRight)+16+parseFloat(style.columnGap)+2,clipped:value.scrollWidth>value.clientWidth+1};
    });
    assert(sizing.width<=Math.min(sizing.parent,Math.max(128,sizing.longest+sizing.chrome))+4,`${locale}/${width}: a short choice must not fill an entire form column: ${JSON.stringify(sizing)}`);
    assert.equal(sizing.clipped,false,`${locale}/${width}: selected label remains readable`);
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),`${locale}/${width}: form has no horizontal overflow`);
    if(locale==='zh-CN')await page.screenshot({path:`${output}/strategy-compact-${width}.png`});
  }
  // Refresh real mounted dashboards while requests are deliberately held open.
  let reportVersion = 1, reportReads = 0, holdReports = false;
  let releaseReports;
  let reportGate = Promise.resolve();
  await page.route('**/code-insights/31/reports/**', async route => {
    reportReads++;
    if (holdReports) await reportGate;
    const kind = new URL(route.request().url()).pathname.split('/').at(-1);
    const items = kind === 'overview'
      ? [{ id: 'totals', projects: reportVersion * 4, commits: reportVersion * 100, additions: 100, deletions: 20, effectives: 80 }]
      : Array.from({ length: 10 }, (_, index) => ({ id: String(index), repository: `team/project-${index}`, name: `Author ${index}`, effectives: reportVersion * 100 - index, commits: 100, additions: 80, deletions: 20 }));
    await route.fulfill({ json: { items, total: items.length, page: 1, page_size: 20 } });
  });
  insight.repository_count = 4;
  insight.sources = [{ repository: 'team/project', state: 'complete', synced_at: Date.now() }];
  // Desktop dashboard: the phone shell (previous loop ended at 320px) hides the breadcrumb.
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.clock.install();
  await page.goto(origin + '/zh-CN/workspaces/2/code-insights/31');
  await page.locator('ol').first().waitFor();
  assert.equal(await page.getByRole('region', { name: '分析任务状态', exact: true }).isVisible(), false, 'The dashboard does not carry the sync status');
  const markReading = () => page.evaluate(() => {
    const panel = document.querySelector('[role="tabpanel"][data-state="active"]');
    panel.scrollTop = 650;
    window.readingPanel = panel;
    window.readingOffset = panel.scrollTop;
    window.readingChart = document.querySelector('ol');
    return window.readingOffset;
  });
  assert(await markReading() > 300, 'Fixture must actually scroll the reading panel');
  const viewBar = page.getByLabel('报告维度');
  assert(await viewBar.evaluate(element => element.getBoundingClientRect().bottom <= window.readingPanel.getBoundingClientRect().top),
    'The report controls remain above the reading panel while it scrolls');
  await page.getByRole('tab', { name: '贡献排名', exact: true }).waitFor();
  holdReports = true;
  reportGate = new Promise(resolve => { releaseReports = resolve; });
  const beforeReports = reportReads;
  await viewBar.getByRole('button', { name: '刷新', exact: true }).click();
  await page.waitForTimeout(250);
  assert(reportReads > beforeReports, 'Refresh requests report data');
  assert(await page.evaluate(() => document.querySelector('ol') === window.readingChart), 'Existing chart remains mounted during refresh');
  assert(await page.evaluate(() => Math.abs(window.readingPanel.scrollTop - window.readingOffset) <= 1), 'Pending refresh cannot move the reading position');
  reportVersion = 2;
  holdReports = false;
  releaseReports();
  await page.getByText('200', { exact: true }).first().waitFor();
  assert(await page.evaluate(() => Math.abs(window.readingPanel.scrollTop - window.readingOffset) <= 1), 'Data update retains reading position');
  reportVersion = 3;
  insight.repository_count = 12;
  insight.sources[0].synced_at += 15000;
  await page.clock.runFor(15000);
  await page.getByText('300', { exact: true }).first().waitFor();
  assert(await page.evaluate(() => Math.abs(window.readingPanel.scrollTop - window.readingOffset) <= 1), 'A sync published while the dashboard is open refreshes it in place');
  await page.getByRole('tab', { name: '配置与同步', exact: true }).click();
  const taskStatus = page.getByRole('region', { name: '分析任务状态', exact: true });
  await taskStatus.getByText('12 仓库', { exact: false }).waitFor();
  await taskStatus.locator('summary').filter({ hasText: '各仓库覆盖与任务状态' }).click();
  await taskStatus.getByRole('button', { name: '定时刷新', exact: true }).click();
  await page.getByRole('menuitem', { name: '关闭自动刷新', exact: true }).click();
  await page.getByRole('tab', { name: '贡献排名', exact: true }).click();
  await page.getByText('300', { exact: true }).first().waitFor();
  await page.waitForTimeout(250);
  reportVersion = 4;
  insight.sources[0].synced_at += 15000;
  const pausedReportReads = reportReads;
  await page.clock.runFor(45000);
  assert.equal(reportReads, pausedReportReads, 'Pausing automatic refresh stops report polling');
  await page.getByRole('tab', { name: '配置与同步', exact: true }).click();
  assert(await taskStatus.locator('details').first().evaluate(element => element.open), 'Diagnostics expansion survives switching tabs');
  await page.evaluate(() => { for (const element of document.querySelectorAll('*')) if (element.scrollTop) element.scrollTop = 0; });
  await page.screenshot({ path: `${output}/refresh-controls-mobile.png` });
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.screenshot({ path: `${output}/refresh-controls-desktop.png` });
  await page.getByRole('tab', { name: '贡献排名', exact: true }).click();
  await page.getByRole('tab', { name: '分析器', exact: true }).click();
  await page.getByText('Author 0', { exact: true }).first().waitFor();
  for (const region of ['条件过滤', '贡献者统计', '提交日志']) await page.getByLabel(region, { exact: true }).waitFor();
  const columns = await page.evaluate(() => ['条件过滤', '贡献者统计', '提交日志'].map(label => Math.round(document.querySelector(`[aria-label="${label}"]`).getBoundingClientRect().left)));
  assert(columns[0] < columns[1] && columns[1] < columns[2], `Analyzer columns run filters, statistics, commit log from left to right: ${columns}`);
  await page.screenshot({ path: `${output}/analyzer-desktop.png`, fullPage: true });
  await page.evaluate(() => { window.readingTable = document.querySelector('table'); });
  await page.getByRole('button', { name: '刷新', exact: true }).last().click();
  assert(await page.evaluate(() => document.querySelector('table') === window.readingTable), 'Report refresh keeps the table mounted');
  await page.screenshot({ path: `${output}/refresh-preserves-reading.png` });
  insight.aliases = [{ email: "alice@example.invalid", nickname: "Alice combined", contributor_id: "123" }];
  await page.goto(origin + '/zh-CN/workspaces/2/code-insights/31?tab=authors');
  permissions.splice(permissions.indexOf('code-insights.update'), 1);
  await page.reload();
  await page.getByText('Alice combined', { exact: true }).first().waitFor();
  assert.equal(await page.locator('input').count(), 0, 'Read-only members cannot edit mappings');
  assert.equal(await page.getByRole('button', { name: '保存', exact: true }).count(), 0);
  assert.deepEqual(errors, []);
  console.log(
    "PASS: insight creation, pagination/multi-select/groups/retry, six-locale mobile layout, schedules, author mapping; manual and automatic data refresh preserve charts, reading scroll, expanded diagnostics and filters; dynamic repository total, pause and table identity",
  );
} finally {
  await browser.close();
  if (sourceMode && server) await server.close();
  else if (server) await new Promise((resolve, reject) => server.httpServer.close(error => error ? reject(error) : resolve()));
}
