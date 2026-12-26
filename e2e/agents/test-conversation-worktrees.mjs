/** Production Web UI with a stateful HTTP fixture. Git evidence comes from a fresh local repository. */
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { evidence, launchBrowser, servePage } from '../lib/env.mjs';

const shots = await evidence('conversation-worktrees');
const cwd = await mkdtemp(join(tmpdir(), 'conversation-worktrees-'));
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^GIT_/i.test(key)));
const git = (...args) => execFileSync('git', ['-c', 'core.hooksPath=disabled', ...args],
  { cwd, windowsHide: true, encoding: 'utf8', env: { ...env, GIT_CONFIG_NOSYSTEM:'1', GIT_CONFIG_GLOBAL:join(cwd,'no-config') } }).trim();
git('init', '--quiet');
await writeFile(join(cwd,'review.txt'), 'before\n');
git('add','review.txt');
git('-c','user.name=Tester','-c','user.email=test@example.invalid','commit','-qm','base');
const head = git('rev-parse','HEAD');
const tip = git('-c','user.name=Tester','-c','user.email=test@example.invalid','commit-tree',git('rev-parse','HEAD^{tree}'),'-p',head,'-m','tip');
await writeFile(join(cwd,'review.txt'), 'after\n');
git('add','review.txt');
const staged = { path:'review.txt', kind:'staged', binary:false, patch:git('diff','--cached','--no-ext-diff') };
assert(staged.patch.includes('+after'));
const locales = ['en-US','zh-CN','zh-TW','ja-JP','ko-KR','ms-MY'];
const strings = JSON.parse(await readFile(new URL('../../src/shared/i18n/locales/conversations.json', import.meta.url),'utf8'));
const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const server = await servePage(process.env.FERRY_UI_ORIGIN);
let browser;
try {
  browser = await launchBrowser();
  for (const locale of locales) {
    const t = key => strings[key][locales.indexOf(locale)];
    const page = await browser.newPage({locale,viewport:{width:1440,height:900}});
    page.setDefaultTimeout(12000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    const agents = ['7','8'].map((id,i) => ({id,name:'CLI '+id,runtime:'codex',host_id:'5',state:'enabled',
      room_agent_id:String(11+i),added_by:'1',visibility:'workspace'}));
    const room = {id:'2',title:'Worktrees',kind:'group',state:'active',viewer_id:'1',owner_id:'1',can_manage:true,
      members:[{id:'1',name:'Owner'}],agents:agents.map(a=>({...a,state:'active'})),messages:[],turns:[],version:1,
      revision_id:'1',members_version:'1',config:{name:'CLI',runtime:'codex',model:'',cwd:''},binding:null};
    const trees = ['23','22','21'].map((id,i)=>({id,host_id:'5',chat_agent_id:i===1?'12':'11',
      branch:'worktree/c2-a'+(i===1?'12':'11')+'-w'+id,head_oid:head,current:i<2,state:i===1?'failed':'ready',version:1}));
    for (const tree of trees) tree.recycle_supported = tree.id !== '22';
    const list = items => ({items,total:items.length,page:1,page_size:100});
    const checks = [];
    let conflict = false, loseResponse = false, occupied = false;
    const creates = [], writes = [], ordinary = [], cancellations = [];
    let created = false, old = false, count = 1;
    const permissions = ['conversations.read','conversations.create','conversations.run','conversations.update',
      'ai-agents.read','ai-agents.use','hosts.read','hosts.update','hosts.files'];
    await page.route('**/api/**', async route => {
      const req = route.request(), path = new URL(req.url()).pathname;
      const json = (value,status=200) => route.fulfill({json:value,status});
      if (path === '/api/me') return json({user:{id:'1',name:'Owner',email:'owner@example.invalid',is_superadmin:false},
        workspaces:[{id:'1',name:'Example',slug:'example',role_name:'Owner',permissions}]});
      if (path === '/api/setup') return json({required:false});
      if (path === '/api/profile/1') return json({id:'1',name:'Owner',email:'owner@example.invalid',version:1});
      if (path.endsWith('/preferences')) return json({default_page_size:20,dictionaries:{}});
      if (path.endsWith('/workflow-node-catalog')) return json({nodes:[]});
      if (path.endsWith('/ai-agents')) return json(list(agents));
      if (path.endsWith('/nodes')) return json(list([{id:'5',name:'Runner',state:'online',connection:'runner'}]));
      if (path.endsWith('/conversations')) {
        if (req.method()==='POST') { ordinary.push(req.postDataJSON()); return json({id:'2'},201); }
        return json(list(created?[room]:[]));
      }
      if (path.endsWith('/conversations/2')) return json(room);
      if (path.endsWith('/conversations/2/agents/11/removal-cancellations')) {
        cancellations.push([req.method(),req.postDataJSON()]);
        delete trees[0].removing;
        delete room.agents[0].removing;
        room.version++;
        return json({removing:false,version:++trees[0].version});
      }
      if (path.endsWith('/events')) return json({items:[],next:0,has_more:false});
      if (path.includes('/worktrees') && old) return json({},404);
      if (path.endsWith('/worktrees/probe')) {
        assert.deepEqual(req.postDataJSON(),{host_id:'5',agent_ids:['7','8'],cwd,start_ref:'HEAD'});
        return json({supported:true,head_oid:head,relative_dir:'',refs:[],probe_token:'proof'});
      }
      if (path.endsWith('/conversations/worktrees')) {
        creates.push(req.postDataJSON());
        if (creates.length===1) return route.abort('failed');
        created = true;
        return json({id:'2'},200);
      }
      if (path.endsWith('/2/worktrees')) {
        const id = new URL(req.url()).searchParams.get('refresh_head');
        if (id) {
          checks.push(id);
          const target = trees.find(tree=>tree.id===id);
          if (!target) return json({},404);
          if (target.head_oid !== tip) { target.head_oid=tip; target.version++; }
        }
        return json(list(trees));
      }
      if (path.endsWith('/23/diff')) return json({head_oid:head,index_token:'index',truncated:count>200,
        files:count===0?[]:[staged,...Array.from({length:Math.min(count,200)-1},(_,i)=>({
          path:'長い道/'.repeat(60)+i,kind:'untracked',binary:false}))]});
      if (path.includes('/worktrees/')) {
        const body = req.postDataJSON();
        writes.push({path,method:req.method(),body});
        if (writes.length===1) return route.abort('failed');
        const action = req.method()==='DELETE'?'remove':path.split('/').at(-1);
        const tree = trees.find(row=>path.includes('/worktrees/'+row.id));
        if (conflict) { conflict=false; return json({error:t('conversationExecution.head')},409); }
        if (loseResponse) { loseResponse=false; return route.abort('failed'); }
        tree.version++;
        const failure = action==='commit'?'busy':occupied?'occupied':'';
        occupied=false;
        if (!failure && action!=='remove') tree.state=action==='recycle'?'recycled':'ready';
        tree.operation = {operation_id:String(writes.length),action,state:failure?'failed':action==='remove'?'issued':'succeeded',
          version:tree.version,operation_version:2,...(failure && {error_code:failure}),...(action==='remove' && {recheck_only:true})};
        return json(tree.operation,202);
      }
      return json(req.method()==='GET'?list([]):{ok:true});
    });
    const start = async () => {
      await page.goto(server.origin+'/'+locale+'/workspaces/1/conversations');
      await page.getByRole('button',{name:t('newConversation'),exact:true}).first().click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('radio').nth(1).click();
      for (const agent of agents) await dialog.locator('[data-roster]').first().locator('li',{hasText:agent.name}).locator('input[type=checkbox]').check();
      await page.locator('[data-worktree-switch]').check();
      await page.locator('[data-worktree-host]').selectOption('5');
      await page.locator('[data-worktree-cwd]').fill(cwd);
      return dialog.locator('button[type=submit]').last();
    };
    const submit = await start();
    await page.locator('[data-worktree-preview]').waitFor();
    await submit.click();
    const resend = page.locator('[data-worktree-resend]');
    await resend.waitFor();
    assert.equal(creates.length,1);
    await resend.click();
    await page.locator('[data-worktrees]').click();
    assert.equal(creates.length,2);
    assert.deepEqual(creates[0],creates[1]);
    assert.match(creates[0].request_id,uuid);
    assert.deepEqual(creates[0].worktree,{probe_token:'proof',start_ref:'HEAD',start_oid:head});
    for (const key of ['agent_id','state','permission','native_session_id']) assert(!(key in creates[0]));
    const select = page.locator('[data-worktree-selection]');
    assert.equal(await select.inputValue(),'23');
    assert.equal(await select.locator('optgroup option').count(),1);
    await select.selectOption('22');
    await page.locator('[data-worktree-retry]').waitFor();
    await select.selectOption('21');
    await page.getByText(t('conversationExecution.history')+' · '+t('conversationExecution.ready'),{exact:true}).waitFor();
    await select.selectOption('23');
    const changes = page.locator('[data-worktree-diff]'), commit = page.locator('[data-worktree-commit]');
    const message = page.locator('[data-worktree-message]');
    const shot = async (width,name) => {
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await page.screenshot({path:join(shots,locale+'-'+width+'-'+name+'.png')});
    };
    for (const width of [1440,900,320]) {
      await page.setViewportSize({width,height:800});
      await page.evaluate(()=>{ document.documentElement.style.fontSize='120%'; });
      count=0;
      await changes.click();
      await page.locator('[data-worktree-files] h3').filter({hasText:'· 0'}).waitFor();
      await message.fill('review');
      assert(await commit.isDisabled());
      count=201;
      await changes.click();
      await page.getByText(t('conversationExecution.truncated'),{exact:true}).waitFor();
      assert(await commit.isDisabled());
      assert((await page.locator('[data-worktree-files] h3').textContent()).includes('200'));
      await shot(width,'truncated');
      count=1;
      await changes.click();
      await page.locator('[data-worktree-files] pre').waitFor();
      for (const text of ['', '😀'.repeat(501)]) { await message.fill(text); assert(await commit.isDisabled()); }
      await message.fill('review');
      await page.setViewportSize({width:800,height:width});
      assert.equal(await message.inputValue(),'review');
      assert.equal(await select.inputValue(),'23');
      await page.setViewportSize({width,height:800});
      await message.focus();
      await page.keyboard.press('Tab');
      await shot(width,'diff');
      await commit.click();
      const confirmation = page.getByRole('alertdialog');
      await confirmation.waitFor();
      for (const text of [head,'review.txt','review']) assert((await confirmation.innerText()).includes(text));
      await shot(width,'confirm');
      if (width!==320) await page.keyboard.press('Escape');
    }
    const confirm = page.locator('[data-worktree-confirm]');
    await confirm.click();
    await resend.waitFor();
    assert.equal(writes.length,1);
    await resend.click();
    await resend.waitFor({state:'detached'});
    assert.deepEqual(writes[0],writes[1]);
    assert.match(writes[0].body.request_id,uuid);
    assert.deepEqual(writes[0].body,{request_id:writes[0].body.request_id,version:1,message:'review',index_token:'index',head_oid:head});
    const control = action => page.locator('[data-worktree-cleanup='+action+']');
    const summary = page.locator('[data-worktree-summary]');
    const waitIdle = () => page.waitForFunction(()=>document.querySelector('[data-worktree-panel]')?.getAttribute('aria-busy')==='false');
    const reopen = async () => {
      await page.keyboard.press('Escape');
      await page.locator('[data-worktree-panel]').waitFor({state:'detached'});
      await page.locator('[data-worktrees]').click();
      await waitIdle();
    };
    const ask = async (action,tree) => {
      await control(action).focus();
      await page.keyboard.press('Enter');
      const dialog = page.getByRole('alertdialog');
      await dialog.waitFor();
      const text = await dialog.innerText();
      for (const value of [tree.branch,tree.head_oid,tree.id,tree.host_id,String(tree.version),
        t('conversationExecution.'+(action==='recycle'?'recycleHint':action))]) assert(text.includes(value),value);
      assert((await confirm.boundingBox()).height>=44);
    };
    const verify = (action,tree,version) => {
      const write = writes.at(-1);
      const check=action==='recheck';
      assert.equal(write.method,check?'DELETE':'POST');
      assert(write.path.endsWith('/worktrees/'+tree.id+(check?'':'/'+action)));
      assert.match(write.body.request_id,uuid);
      assert.deepEqual(write.body,{version,request_id:write.body.request_id,confirm:true,...(check && {recheck_only:true})});
    };
    await waitIdle();
    assert.deepEqual(checks,[]);
    for (const width of [1440,900,320]) {
      await page.setViewportSize({width,height:800});
      await select.selectOption('22');
      assert.equal(await control('recycle').count(),0);
      await select.selectOption('21');
      await control('head').click();
      await waitIdle();
      assert.equal(checks.at(-1),'21');
      assert((await summary.innerText()).includes(tip));
      assert.equal(await commit.count(),0);
      await shot(width,'history');
      await ask('recycle',trees[2]);
      await page.keyboard.press('Escape');
      await confirm.waitFor({state:'detached'});
      await select.selectOption('23');
      const tree=trees[0];
      await page.evaluate(()=>window.dispatchEvent(new Event('offline')));
      await page.waitForFunction(()=>document.querySelector('[data-worktree-cleanup=recycle]')?.disabled);
      await shot(width,'offline');
      await page.evaluate(()=>window.dispatchEvent(new Event('online')));
      await waitIdle();
      const version=tree.version;
      await ask('recycle',tree);
      await shot(width,'recycle');
      conflict=true;
      await confirm.click();
      await waitIdle();
      verify('recycle',tree,version);
      assert.equal(checks.at(-1),'23');
      assert.equal(await confirm.count(),0);
      assert((await summary.innerText()).includes(tip));
      await shot(width,'conflict');
      const fresh=tree.version;
      await ask('recycle',tree);
      loseResponse=true;
      await confirm.click();
      await resend.waitFor();
      const before=writes.length;
      assert.notEqual(writes.at(-1).body.request_id,writes.at(-2).body.request_id);
      await resend.click();
      await resend.waitFor({state:'detached'});
      await waitIdle();
      assert.equal(writes.length,before+1);
      assert.deepEqual(writes.at(-1),writes.at(-2));
      verify('recycle',tree,fresh);
      assert((await summary.innerText()).includes(t('conversationExecution.recycled')));
      assert.equal(await changes.count(),0);
      occupied=true;
      await ask('restore',tree);
      await confirm.click();
      await waitIdle();
      await page.getByText(t('conversationExecution.occupied'),{exact:true}).waitFor();
      const restoreVersion=tree.version;
      await ask('restore',tree);
      await page.setViewportSize({width:800,height:width});
      assert(await confirm.isVisible());
      await page.setViewportSize({width,height:800});
      await shot(width,'restore');
      await confirm.click();
      await waitIdle();
      verify('restore',tree,restoreVersion);
      assert.notEqual(writes.at(-1).body.request_id,writes.at(-2).body.request_id);
      assert((await summary.innerText()).includes(t('conversationExecution.ready')));
      const previous=tree.version;
      await ask('recheck',tree);
      await confirm.click();
      await waitIdle();
      verify('recheck',tree,previous);
      await reopen();
      assert((await summary.innerText()).includes(t('conversationExecution.recovering')));
      assert(await control('recycle').isDisabled());
      await shot(width,'recheck');
      for (const value of [false,undefined]) {
        tree.operation.recheck_only=value;
        await reopen();
        assert((await summary.innerText()).includes(t('conversationExecution.recovering')));
        assert(await control('recycle').isDisabled());
      }
      tree.operation.state='failed';
      tree.operation.error_code='unsafe';
      tree.version++;
      await reopen();
      await page.getByText(t('conversationExecution.unsafe'),{exact:true}).waitFor();
    }
    await page.setViewportSize({width:1440,height:900});
    room.agents[0].removing=true;
    trees[0].removing=true;
    const frozenVersion=++trees[0].version;
    room.version++;
    await page.reload();
    await page.locator('[data-worktrees]').waitFor();
    await page.locator('[data-conversation-header]').getByRole('button',{name:t('conversationMembers'),exact:true}).click();
    await page.getByRole('dialog').locator('li button',{hasText:agents[0].name}).click();
    await page.locator('[data-continue-removal]').waitFor();
    await page.locator('[data-cancel-removal]').click();
    assert.equal(cancellations.length,0);
    await page.locator('[data-confirm-cancel-removal]').click();
    await page.locator('[data-continue-removal]').waitFor({state:'detached'});
    assert.deepEqual(cancellations,[['POST',{worktree_id:'23',version:frozenVersion,confirm:true}]]);
    old=true; created=false;
    const plain = await start();
    await page.locator('[data-worktree-switch]').waitFor({state:'detached'});
    assert.equal(ordinary.length,0);
    await plain.click();
    await page.getByRole('dialog').waitFor({state:'detached'});
    assert.equal(ordinary.length,1);
    for (const key of ['worktree','host_id','cwd','request_id']) assert(!(key in ordinary[0]));
    assert.deepEqual(errors,[]);
    await page.close();
  }
  assert.equal(git('rev-parse','HEAD'),head);
  assert.equal(git('diff','--cached','--no-ext-diff'),staged.patch);
  console.log('Conversation worktree Web fixtures passed. Screenshots:',shots);
} finally {
  await browser?.close();
  await server.close();
}
