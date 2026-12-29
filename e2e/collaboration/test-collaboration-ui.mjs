import { launchBrowser } from '../lib/env.mjs';
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { preview } from "vite";

const output = resolve(process.env.LOCALAPPDATA || tmpdir(), "ferry-verification", "collaboration-ui");
await mkdir(output, { recursive: true });
const server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
const browser = await launchBrowser();
const permissions = ["conversations.read", "conversations.run", "conversations.create", "conversations.update", "members.update"];
const envelope = items => ({ items, total: items.length, page: 1, page_size: 20 });
try {
  for (const width of [1366, 900, 390]) {
    const page = await browser.newPage({ viewport: { width, height: 900 } });
    const errors = [];
    page.on("pageerror", error => errors.push(error.message));
    let submitted = false;
    let snoozed = false;
    let sharedMessage;
    let sharedRead;
    let accessChange;
    let conversationCreated;
    let invitation;
    let externalAgent;
    let externalAllowed = false;
    const now = Date.now();
    const room = {
      id: "2", kind: "group", viewer_id: "1", owner_id: "1", can_manage: true,
      title: "Collaboration room", state: "active", members: [{id:"1",name:"Owner"}],
      config: {name:"Coordinator",runtime:"api",model:"mock",cwd:""}, agent_id:"4", agents:[], messages:[], turns:[],
      version:1, members_version:"1", revision_id:"1", binding:null,
    };
    await page.route("**/api/**", async route => {
      const path = new URL(route.request().url()).pathname;
      const method = route.request().method();
      let value = envelope([]);
      if (path === "/api/me") value = {user:{id:"1",name:"Owner",email:"owner@example.invalid",is_superadmin:false},workspaces:[{id:"1",name:"Demo",slug:"demo",role_name:"Owner",permissions}]};
      else if (path === "/api/setup") value = {required:false};
      else if (path.endsWith("/preferences")) value = {default_page_size:20,dictionaries:{}};
      else if (path === "/api/workspaces/1/conversations") {
        if (method === "POST") {
          conversationCreated = route.request().postDataJSON();
          value = {id:"2"};
        } else {
          const q = new URL(route.request().url()).searchParams.get("q")?.toLowerCase() ?? "";
          value = envelope([room, {...room,id:"10",kind:"private",title:"Private conversation"}].filter(item => item.title.toLowerCase().includes(q)));
        }
      }
      else if (path === "/api/workspaces/1/ai-agents") value = envelope([{id:"4",name:"Coordinator"}]);
      else if (path.endsWith("/conversations/2")) value = {...room,
        action_cards:[{id:"3",title:"Proposed group",state:submitted?"submitted":"pending",targets:[{id:"4",name:"Coordinator"}],members:["Owner"],result_id:"9"}],
        reminders:[{id:"5",title:"Review result",state:snoozed?"scheduled":"due",due_at:now,triggered_at:now,version:1}],
      };
      else if (path.endsWith("/conversations/2/live")) value = {items:[],next:0,has_more:false,nodes:[],revision:"1"};
      else if (path.endsWith("/conversations/2/events")) value = {items:[],next:0,has_more:false};
      else if (path.endsWith("/action-cards/3/decisions")) {
        assert.deepEqual(route.request().postDataJSON(), {submit:true});
        submitted = true;
        value = {id:"9"};
      } else if (path.endsWith("/reminders/5")) {
        assert.equal(method, "PATCH");
        assert.deepEqual(route.request().postDataJSON(), {operation:"snooze",version:1});
        snoozed = true;
        value = {state:"scheduled"};
      } else if (path === "/api/workspaces/1/external-agents") {
        if (method === "POST") {
          externalAgent = {id:"11",name:route.request().postDataJSON().name,active:true};
          value = {agent:externalAgent,token:"test-only-token"};
        } else value = envelope(externalAgent ? [externalAgent] : []);
      } else if (path.endsWith("/conversations/2/external-agents")) {
        value = envelope(externalAllowed ? [externalAgent] : []);
      } else if (path.endsWith("/conversations/2/external-agents/11")) {
        externalAllowed = method === "PUT";
        value = {enabled:externalAllowed};
      } else if (path.endsWith("/conversations/2/shared-channels")) {
        if (method === "POST") {
          invitation = route.request().postDataJSON();
          value = {id:"12"};
        } else value = envelope(invitation ? [{id:"12",state:"pending",target_workspace:invitation.target_workspace}] : []);
      } else if (path === "/api/workspaces/1/shared-channels") {
        value = envelope([
          {id:"6",title:"Shared project",state:"active",can_open:true,version:1,member_ids:["1"],updated_at:now},
          {id:"13",title:"Partner invitation",state:accessChange ? "active" : "pending",can_open:false,version:1,member_ids:accessChange?.member_ids ?? []},
        ]);
      } else if (path.endsWith("/shared-channels/13") && method === "PATCH") {
        accessChange = route.request().postDataJSON();
        value = {id:"13"};
      } else if (path.endsWith("/shared-channels/6")) {
        value = {state:"active",viewer_id:"1",members:[{id:"1",name:"Owner"},{id:"2",name:"Partner"}],messages:[
          {id:"7",sender_name:"Partner",prompt:"Shared history",attachments:[],unread:!sharedRead},
          ...(sharedMessage ? [{id:"8",sender_name:"Owner",prompt:sharedMessage.prompt,attachments:[]}] : []),
        ]};
      } else if (path.endsWith("/shared-channels/6/messages")) {
        sharedMessage = route.request().postDataJSON();
        value = {id:"8"};
      } else if (path.endsWith("/shared-channels/6/read")) {
        sharedRead = route.request().postDataJSON();
        value = {ok:true};
      }
      await route.fulfill({json:value});
    });
    await page.goto(`${origin}/zh-CN/workspaces/1/conversations/2`);
    await page.getByRole("button", {name:"创建群聊",exact:true}).click();
    await page.getByRole("link", {name:"打开群聊",exact:true}).waitFor();
    await page.getByRole("button", {name:"延后一小时",exact:true}).click();
    await page.getByText("已安排", {exact:false}).waitFor();
    await page.screenshot({path:resolve(output,`cards-${width}.png`)});
    if (width < 768) await page.locator("[data-conversation-more]").click();
    await page.getByRole("button",{name:"共享到工作区",exact:true}).click();
    const invitationDialog = page.getByRole("dialog", {name:"共享到工作区"});
    await invitationDialog.getByRole("textbox",{name:"目标工作空间 ID"}).fill("3");
    await invitationDialog.getByRole("button",{name:"发送邀请",exact:true}).click();
    await invitationDialog.getByText("等待确认", {exact:true}).waitFor();
    assert.deepEqual(invitation, {target_workspace:"3"});
    assert(await invitationDialog.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
    await page.screenshot({path:resolve(output,`share-invitation-${width}.png`)});
    await page.keyboard.press("Escape");
    if (width < 768) await page.keyboard.press("Escape");
    if (width === 1366) {
      await page.getByRole("button", {name:"会话信息",exact:true}).click();
      const conversationInfo = page.getByRole("dialog", {name:"会话信息"});
      await conversationInfo.getByRole("button",{name:"外部智能体 Webhook",exact:true}).click();
      const memberDialog = page.getByRole("dialog", {name:"接入外部智能体"});
      await memberDialog.getByRole("textbox",{name:"外部智能体名称"}).fill("External fixture");
      await memberDialog.getByRole("button",{name:"创建身份",exact:true}).click();
      assert.equal(await memberDialog.getByRole("textbox",{name:"Bearer 凭证"}).inputValue(), "test-only-token");
      await memberDialog.getByRole("button",{name:"允许加入本群",exact:true}).click();
      await memberDialog.getByRole("button",{name:"从本群移除",exact:true}).waitFor();
      assert(externalAllowed);
      await page.screenshot({path:resolve(output,`external-agent-${width}.png`),mask:[memberDialog.getByRole("textbox",{name:"Bearer 凭据"})]});
      await page.keyboard.press("Escape");
      await memberDialog.waitFor({state:"hidden"});
      await conversationInfo.waitFor({state:"visible"});
      await page.keyboard.press("Escape");
      await conversationInfo.waitFor({state:"hidden"});
    }
    if (width < 768) await page.getByRole("button", {name:"会话列表",exact:true}).click();
    const navigation = page.getByRole("navigation", {name:"会话列表"});
    await navigation.getByRole("link", {name:/Collaboration room/}).waitFor();
    await navigation.getByRole("link", {name:/Private conversation/}).waitFor();
    assert.equal(await page.getByRole("button", {name:"共享频道",exact:true}).count(), 0);
    await navigation.getByRole("link", {name:/Partner invitation/}).click();
    await page.getByRole("button", {name:"管理访问成员",exact:true}).click();
    await page.getByRole("textbox", {name:/成员 ID/}).fill("2");
    await Promise.all([
      page.waitForResponse(response => response.request().method() === "PATCH" && response.url().endsWith("/shared-channels/13")),
      page.getByRole("button", {name:"确认成员",exact:true}).click(),
    ]);
    assert.deepEqual(accessChange, {version:1,member_ids:["2"]});
    if (width < 768) await page.getByRole("button", {name:"会话列表",exact:true}).click();
    await page.getByRole("textbox", {name:"搜索会话"}).fill("Shared project");
    await navigation.getByRole("link", {name:/Private conversation/}).waitFor({state:"hidden"});
    await navigation.getByRole("link", {name:/Shared project/}).click();
    await page.getByText("Shared history", {exact:true}).waitFor();
    const composer = page.locator("#shared-channel-message");
    await composer.fill("Shared reply");
    await composer.press("Enter");
    await page.getByText("Shared reply", {exact:true}).waitFor();
    assert.equal(sharedMessage.prompt, "Shared reply");
    assert.equal(sharedRead?.message_id, "7");
    assert.equal(await page.getByRole("dialog").count(), 0);
    assert(await page.locator("main").evaluate(node => node.scrollWidth <= node.clientWidth + 1));
    assert.deepEqual(errors, []);
    await page.screenshot({path:resolve(output,`shared-${width}.png`)});
    if (width < 768) await page.getByRole("button", {name:"会话列表",exact:true}).click();
    await page.getByRole("button", {name:"新建会话",exact:true}).first().click();
    const form = page.getByRole("dialog", {name:"新建会话"});
    await form.getByRole("combobox", {name:"审批模式",exact:true}).click();
    await page.getByRole("option", {name:"帮我批准",exact:true}).click();
    await page.screenshot({path:resolve(output,`approval-mode-${width}.png`)});
    await form.getByRole("combobox", {name:"智能体",exact:true}).click();
    await page.getByRole("option", {name:"Coordinator",exact:true}).click();
    await form.locator('button[type="submit"]').click();
    await form.waitFor({state:"hidden"});
    assert.equal(conversationCreated.approval_mode, "assisted");
    await page.close();
  }
} finally {
  await browser.close();
  await server.httpServer.close();
}
console.log(`PASS: action card, reminders and shared chat at Desktop, Pad and Phone widths. ${output}`);
