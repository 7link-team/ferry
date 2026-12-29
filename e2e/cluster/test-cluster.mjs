// Three-server Runner acceptance over NATS, or over Direct with FERRY_TEST_CLUSTER_TRANSPORT=direct (Linux and isolated shared SQL).
import { directDatabase, directLinks } from '../lib/direct-cluster.mjs';
import { builtBinary, evidence, launchBrowser } from '../lib/env.mjs';
import { compare, openStream, percentile } from '../lib/conversation-stream.mjs';
import { createInterface } from 'node:readline';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtemp,mkdir,readFile,writeFile,rm,open} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import {createServer as httpServer,request as httpRequest} from 'node:http';
import {createServer as netServer,createConnection} from 'node:net';

const direct=process.env.FERRY_TEST_CLUSTER_TRANSPORT==='direct';
if(direct&&process.platform!=='linux'){
  console.log('SKIP Direct cluster acceptance requires Linux');
  process.exit(0);
}
let links,database;
const work=await mkdtemp(join(tmpdir(),'cluster-acceptance-'));
const processes=[],logs=[],sockets=new Set();let gateway,browser,cookie='',failed=false;
const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
const until=async(check,label,seconds=45)=>{let last;for(let n=0;n<seconds*10;n++){try{if(await check())return;}catch(error){last=error;}await sleep(100);}throw new Error(`Timeout: ${label}; ${last?.message||''}`);};
const port=async()=>{const server=netServer();await new Promise(done=>server.listen(0,'127.0.0.1',done));const port=server.address().port;await new Promise(done=>server.close(done));return port;};
const launch=async(binary,args,env,name)=>{
  const log=await open(join(work,`${name}.log`),'w');logs.push(log);
  const child=spawn(resolve(binary),args,{env,cwd:work,stdio:['ignore',log.fd,log.fd],windowsHide:true});processes.push(child);
  child.on('error',error=>{child.launchError=error;});return child;
};
const stop=async child=>{if(child.exitCode!==null||child.signalCode!==null)return;child.kill();await Promise.race([new Promise(done=>child.once('exit',done)),sleep(45000)]);};
const api=async(origin,path,body,method=body===undefined?'GET':'POST',expected=200)=>{
  const response=await fetch(origin+'/api'+path,{method,headers:{'content-type':'application/json','X-Ferry-Request':'1',Cookie:cookie},...(body===undefined?{}:{body:JSON.stringify(body)}),signal:AbortSignal.timeout(40000)});
  if(response.headers.getSetCookie().length)cookie=response.headers.getSetCookie().map(value=>value.split(';')[0]).join('; ');
  const raw=await response.text();let value;try{value=raw?JSON.parse(raw):null;}catch{throw new Error(`${path}: invalid response`);}
  assert.equal(response.status,expected,`${path}: ${JSON.stringify(value)}`);return value;
};
const readiness=async origin=>{const response=await fetch(origin+'/api/ready',{signal:AbortSignal.timeout(5000)});return{status:response.status,...await response.json()};};
const dependency=async(component,operation)=>{
  const command=JSON.parse(process.env.FERRY_TEST_DEPENDENCY_CONTROL||'null');
  assert(Array.isArray(command)&&command.length&&command.every(part=>typeof part==='string'),'isolated dependency control command required');
  const child=spawn(command[0],[...command.slice(1),component,operation],{stdio:'inherit',windowsHide:true});
  await new Promise((done,reject)=>{child.once('error',reject);child.once('exit',code=>code===0?done():reject(new Error(`Dependency ${component} ${operation} failed: ${code}`)));});
};

// A11. Observe the actual Core NATS subject. PONG fences both subscription and inspection.
async function observeWakes(port,namespace,id){
  const subject=namespace+'.conversation.changed';
  const socket=createConnection({host:'127.0.0.1',port});
  sockets.add(socket);
  let size=null,count=0,pongs=0,invalid=false;
  socket.on('error',()=>{invalid=true;});
  createInterface({input:socket,crlfDelay:Infinity}).on('line',line=>{
    if(size!==null){
      if(Buffer.byteLength(line)!==size||!(line===id+'e'||line===id+'s'))invalid=true;
      count++;size=null;
    }else if(line.startsWith('MSG '+subject+' 1 ')){
      const parts=line.split(' ');
      if(parts.length!==4)invalid=true;
      size=Number(parts[3]);
    }else if(line==='PING')socket.write('PONG\r\n');
    else if(line==='PONG')pongs++;
    else if(!line.startsWith('INFO ')&&line!=='+OK')invalid=true;
  });
  socket.write(`CONNECT {"verbose":false}\r\nSUB ${subject} 1\r\nPING\r\n`);
  await until(()=>pongs===1,'conversation subject subscribed',5);
  return async()=>{
    socket.write('PING\r\n');
    await until(()=>pongs===2,'conversation subject drained',5);
    socket.destroy();
    assert(!invalid&&size===null&&count>0,'expected only conversation id and e/s on NATS');
    console.log('PASS A11 wake payloads',count);
  };
}

// A local model makes real API turns independent of Runner control during the outage.
let heldAnswer, modelCalls=0;
const model=httpServer((req,res)=>{
  req.resume();
  req.on('end',async()=>{
    if(!req.url.endsWith('/chat/completions')){res.writeHead(404);res.end();return;}
    modelCalls++;
    if(heldAnswer){
      heldAnswer.requested=true;
      await heldAnswer.promise;
    }
    res.writeHead(200,{'content-type':'application/json'});
    res.end(JSON.stringify({id:'answer',object:'chat.completion',choices:[{index:0,finish_reason:'stop',
      message:{role:'assistant',content:'cluster receipt'}}],usage:{prompt_tokens:5,completion_tokens:5}}));
  });
});
const viewers=new Set();
async function conversation(writer,ws){
  if(!model.listening)await new Promise(done=>model.listen(0,'127.0.0.1',done));
  const root='/workspaces/'+ws;
  const {version,registration_enabled}=await api(writer,'/platform/settings/1');
  await api(writer,'/platform/settings/1',{version,registration_enabled,conversation_introduction_enabled:false},'PATCH');
  const role=await api(writer,root+'/roles',{name:'Cluster reader',permissions:['conversations.read']});
  const profile=await api(writer,root+'/ai-models',{name:'Cluster model',kind:'api',skip_check:true,state:'enabled',
    default_model:'m',connection:{name:'Cluster fixture',api_key:randomBytes(16).toString('hex'),protocol:'openai',
      base_url:`http://127.0.0.1:${model.address().port}/v1`,qps:1000,concurrency:10,monthly_limit_micros:0,prices:[]}},'POST',201);
  const agent=await api(writer,root+'/ai-agents',{name:'Cluster agent',model_profile_id:profile.id,model:'m',
    platform_role_id:role.id,owner_id:(await api(writer,'/me')).user.id,visibility:'workspace',state:'enabled',system_prompt:''},'POST',201);
  const {id}=await api(writer,root+'/conversations',{agent_id:agent.id,title:'Cross-node delivery'},'POST',201);
  const path=root+'/conversations/'+id;
  async function watch(origin,items=[]){
    const s=await openStream(origin+'/api'+path+'/changes?after='+items.length,{Cookie:cookie},AbortSignal.timeout(600000));
    viewers.add(s);
    function apply(page,at){
      assert(!page.reset);
      const times=[];
      for(const row of page.items){
        assert.equal(row.sequence,items.length+1,'A11 gap or duplicate');
        items.push(row);times.push(at-row.created_at);
      }
      assert.equal(page.next,items.length);
      return times;
    }
    apply(s.first,Date.now());
    async function receive(){
      const times=[];
      do{
        const {page,at}=await s.until('events',10000);
        times.push(...apply(page,at));
      }while(items.at(-1)?.event.type!=='finished');
      return times;
    }
    return {items,receive,close:s.close};
  }
  const send=(origin=writer)=>api(origin,path+'/turns',{prompt:'Reply briefly',attachments:[],client_id:crypto.randomUUID()},'POST',202);
  async function measure(peers){
    // Any scheduler can win the turn. At least one of two readers is always remote.
    const [turn,...samples]=await Promise.all([send(),...peers.map(p=>p.receive())]);
    for(const p of peers){
      assert.equal(p.items.at(-1).turn_id,turn.id);
      assert.equal(p.items.at(-2)?.event.text,'cluster receipt');
    }
    return samples[0].map((_,i)=>Math.max(...samples.map(t=>t[i])));
  }
  const history=cursor=>api(writer,path+'/events?after='+cursor);
  async function verify(items){
    const expected=[];
    for(;;){
      const page=await history(expected.length);
      expected.push(...page.items);
      if(!page.has_more)break;
      assert(page.items.length);
    }
    compare(items,expected);
  }
  return {id,watch,send,measure,verify,history};
}
try {
  const serverBinary=builtBinary('ferry-server');
  const runnerBinary=process.env.RUNNER_BINARY||builtBinary('ferry-runner');
  const natsCount=direct?0:Number(process.env.FERRY_TEST_NATS_NODES||1);
  assert(direct||[1,3].includes(natsCount),'test supports one or three NATS nodes');
  const brokerPorts=await Promise.all(Array.from({length:natsCount},()=>port()));
  const monitorPorts=await Promise.all(Array.from({length:natsCount},()=>port()));
  const routePorts=await Promise.all(Array.from({length:natsCount},()=>port()));
  const np=brokerPorts[0],ports=[await port(),await port(),await port()];
  const origins=ports.map(port=>`http://127.0.0.1:${port}`);
  const namespace='test_'+randomBytes(6).toString('hex');
  const env={...process.env,FERRY_MASTER_KEY:randomBytes(32).toString('hex'),FERRY_NATS_URL:`nats://127.0.0.1:${np}`,FERRY_NATS_REPLICAS:String(natsCount),FERRY_CLUSTER_NAMESPACE:namespace,FERRY_DATABASE_URL:process.env.FERRY_TEST_DATABASE_URL||`sqlite://${join(work,'shared.sqlite').replaceAll('\\','/')}?mode=rwc`};
  const brokers=[],brokerConfigs=[];
  const startBroker=async(index,label)=>launch(process.env.NATS_SERVER_BINARY||'nats-server',['-c',brokerConfigs[index]],process.env,`nats-${index}${label||''}`);
  for(let n=0;n<natsCount;n++){
    const config={server_name:`broker-${n}`,host:'127.0.0.1',port:brokerPorts[n],http:`127.0.0.1:${monitorPorts[n]}`,jetstream:{store_dir:join(work,`jetstream-${n}`)}};
    if(natsCount===3)config.cluster={name:namespace,host:'127.0.0.1',port:routePorts[n],routes:routePorts.filter((_,i)=>i!==n).map(p=>`nats://127.0.0.1:${p}`)};
    const path=join(work,`nats-${n}.json`);await writeFile(path,JSON.stringify(config));brokerConfigs.push(path);
    brokers.push(await startBroker(n));
  }
  const monitor=async(index,path)=>(await fetch(`http://127.0.0.1:${monitorPorts[index]}${path}`,{signal:AbortSignal.timeout(2000)})).json();
  await until(async()=>{
    for(let n=0;n<natsCount;n++){
      assert.equal(brokers[n].exitCode,null,`NATS ${n} must start`);
      if(!(await monitor(n,'/healthz')).status?.includes('ok'))return false;
      if(natsCount===3&&(await monitor(n,'/routez')).num_routes<2)return false;
    }return true;
  },'NATS private routes and health',60);
  const streams=async()=>{
    const items=[];
    for(let n=0;n<natsCount;n++){
      if(brokers[n].exitCode!==null||brokers[n].signalCode!==null)continue;
      const detail=await monitor(n,'/jsz?accounts=true&streams=true&config=true');
      for(const account of detail.account_details||[])for(const stream of account.stream_detail||[])if(stream.name.startsWith(`KV_${namespace}_`))items.push(stream);
    }return items;
  };
  const replicated=async()=>{
    const items=await streams();
    return ['owners','sessions','coordination'].every(suffix=>items.some(s=>s.name===`KV_${namespace}_${suffix}`&&s.config?.num_replicas===3&&s.cluster?.leader&&(s.cluster.replicas||[]).filter(r=>r.current&&!r.offline).length===2));
  };
  const servers=[];
  const members=['101','102','103',...(process.env.FERRY_TEST_CLUSTER_EXECUTIONS==='1'?['104']:[])];
  const memberKeys = direct ? members.map(() => {
    const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
    const { x, y } = publicKey.export({ format: 'jwk' });
    const point = Buffer.concat([Buffer.from([4]), Buffer.from(x, 'base64url'), Buffer.from(y, 'base64url')]);
    return { privateKey, publicKey: point.toString('hex') };
  }) : [];
  const serverEnv=n=>direct?{...env,FERRY_CLUSTER_LINK:links.directory(members[n]),FERRY_CLUSTER_MEMBER:members[n],FERRY_ARTIFACT_STORE:'cluster'}:env;
  const startServer=(n,{withLink=true,standby=false}={})=>launch(serverBinary,
    ['--data-dir',join(work,`server-${n}`),'--bind',`127.0.0.1:${ports[n]}`],
    {...(withLink?serverEnv(n):env),...(standby?{FERRY_STANDBY:'true'}:{})},`server-${n}`);
  const readyServer=async n=>until(async()=>{
    assert.equal(servers[n].exitCode,null,`server ${n} exited`);
    return (await readiness(origins[n])).status===200;
  },`server ${n} startup`,90);
  for(let n=0;n<3;n++)await mkdir(join(work,`server-${n}`));
  if(direct){
    assert.match(env.FERRY_DATABASE_URL,/^(postgres(?:ql)?|mysql):\/\//,'Direct acceptance requires isolated shared SQL');
    delete env.FERRY_NATS_URL;
    delete env.FERRY_CLUSTER_LINK;
    delete env.FERRY_CLUSTER_MEMBER;
    delete env.FERRY_STANDBY;
    env.FERRY_ARTIFACT_STORE='local';
    database=await directDatabase(env.FERRY_DATABASE_URL);
    env.FERRY_DATABASE_URL=database.url;
    links=await directLinks(work,members);
    const bootstrap=await startServer(0,{withLink:false});
    await until(async()=>(await api(origins[0],'/status')).ok,'schema startup');
    await stop(bootstrap);
    assert.equal(bootstrap.exitCode,0,'schema bootstrap must stop before starting Direct');
    await database.query(`
      INSERT INTO cluster_info (id,cluster_id,ca_certificate,spec) VALUES (1,'${namespace}','','{}');
      INSERT INTO cluster_nodes (id,name,role,state,place,public_key,certificate,host_token,host_id,paths) VALUES
      ${members.map((id,index)=>`(${id},'Member ${id}','${index===0?'database':'server'}','active','{}','${memberKeys[index].publicKey}','','',-1,'[]')`).join(',')};
    `);
    // directLinks replaces the node program, including its initial unprotected SQL route.
    const route = JSON.stringify({ protected: false, generation: namespace, primary: members[0] });
    await Promise.all(members.map(id => writeFile(join(links.directory(id), 'database-route.json'), route)));
  }
  for(let n=0;n<(direct?1:3);n++){
    servers[n]=await startServer(n);
    if(direct)await readyServer(n);
    else await until(async()=>{assert.equal(servers[n].exitCode,null,`server ${n} exited`);return(await api(origins[n],'/status')).ok;},`server ${n} startup`);
  }
  const A=origins[0],B=origins[1];
  await api(A,'/setup',{name:'Cluster admin',email:'cluster@example.invalid',password:'temporary-cluster-password',token:(await readFile(join(work,'server-0','setup-token'),'utf8')).trim()});
  const activation=async(n,ready=null)=>{
    // The same domain-separated bearer as the node program's membership calls.
    const secret=createHash('sha256').update('ferry node program\0').update(env.FERRY_MASTER_KEY.trim()).digest('hex');
    const id = members[n];
    const sent_at = Date.now();
    const payload = JSON.stringify({ id, ready, reason: null });
    const message = Buffer.from(['ferry-node-call', '/activation', id, sent_at, payload].join('\n'));
    const signature = sign('sha256', message, memberKeys[n].privateKey).toString('hex');
    const response=await fetch(A+'/api/internal/cluster/activation',{
      method:'POST',headers:{Authorization:`Bearer ${secret}`,'Content-Type':'application/json','X-Ferry-Request':'1'},
      body:JSON.stringify({id,sent_at,payload,signature}),signal:AbortSignal.timeout(40000),
    });
    const answer=await response.json();
    assert.equal(response.status,200,`activation for ${members[n]}: ${JSON.stringify(answer)}`);
    return answer;
  };
  const startStandby=async n=>{
    servers[n]=await startServer(n,{standby:true});
    await until(async()=>{
      const state=await readiness(origins[n]);
      return state.status===503&&!state.ready&&state.checks.database;
    },`server ${n} started in standby`,90);
  };
  const waitGrant=n=>until(async()=>(await activation(n)).allowed,`persistent activation grant for server ${n}`,90);
  const leaveStandby=async n=>{
    await stop(servers[n]);
    assert.equal(servers[n].exitCode,0,`standby server ${n} stopped before promotion`);
    servers[n]=await startServer(n);
    await readyServer(n);
    await activation(n,true);
  };
  if(direct){
    await startStandby(1);
    await startStandby(2);
    await waitGrant(1);
    assert.equal((await activation(2)).allowed,false,'C waits for B to acknowledge readiness');
    await leaveStandby(1);
    await waitGrant(2);
    await leaveStandby(2);
  }
  console.log(`PASS three independent server processes share SQL over ${direct?'Direct':'NATS'}`);
  const ws=(await api(B,'/workspaces',{name:'Cluster',slug:'cluster'})).id;
  const digest=bytes=>createHash('sha256').update(bytes).digest('hex');
  const assetStorage=async name=>{
    const graph={engine:'ferry-graph',schema:1,nodes:[{id:'start',name:'start',type:'core.trigger.manual',type_version:1,params:{input_schema:{type:'object',properties:{}}},position:[0,0]}],connections:[]};
    const workflow=(await api(A,`/workspaces/${ws}/workflows`,{name,definition:JSON.stringify(graph)},'POST',201)).id;
    const root=`/workspaces/${ws}/workflows/${workflow}/assets`;
    return {
      root, workflow,
      async upload(origin,bytes,expected=201,mime='application/octet-stream',filename='cluster.bin'){
        const data=new FormData();data.append('file',new Blob([bytes],{type:mime}),filename);
        const response=await fetch(origin+'/api'+root,{method:'POST',headers:{Cookie:cookie,'X-Ferry-Request':'1'},body:data,signal:AbortSignal.timeout(90000)});
        const body=await response.text();assert.equal(response.status,expected,body);return JSON.parse(body);
      },
      async read(origin,hash,expected=200,range){
        const response=await fetch(origin+'/api'+root+'/'+hash,{headers:{Cookie:cookie,...(range?{Range:range}:{})},signal:AbortSignal.timeout(90000)});
        assert.equal(response.status,expected);
        return {bytes:Buffer.from(await response.arrayBuffer()),contentRange:response.headers.get('content-range')};
      },
    };
  };
  if(direct){
    const assets=await assetStorage('Cluster files');
    const fileStatus=async()=> (await api(A,'/platform/monitor/nats')).files;
    const original=randomBytes(128*1024+17),originalHash=digest(original);
    assert.equal((await assets.upload(A,original)).asset,`sha256:${originalHash}`);
    for(const origin of [B,origins[2]])assert.equal(digest((await assets.read(origin,originalHash)).bytes),originalHash);

    const storedOn=async hash=>{
      assert.match(String(ws),/^\d+$/);
      assert.match(hash,/^[a-f0-9]{64}$/);
      const asset=await database.query(`SELECT id FROM assets WHERE workspace_id = ${ws} AND sha256 = '${hash}';`);
      assert.match(asset,/^\d+$/);
      const key=digest(`assets/${ws}/${hash}/${asset}`);
      const rows=await database.query(`SELECT c.node_id FROM file_copies c JOIN file_objects o ON c.object_id = o.id WHERE o.head_key = '${key}' AND c.state = 'durable' ORDER BY c.node_id;`);
      return rows.split(/\r?\n/).filter(Boolean);
    };
    assert((await storedOn(originalHash)).includes(members[0]),'the database host keeps the durable copy');
    console.log('PASS Direct cluster file upload on A and exact SHA-256 downloads on B and C');

    // Leave only the database host reachable for the initial confirmation. The
    // returning host must do real repair before the isolated server can read.
    links.set(members[0],members[1],'cut');
    await stop(servers[2]);
    assert(servers[2].exitCode!==null||servers[2].signalCode!==null,'third server stopped');
    const degraded=randomBytes(256*1024+44);
    degraded.write('RIFF');degraded.writeUInt32LE(degraded.length-8,4);
    degraded.write('WAVEfmt ',8);degraded.writeUInt32LE(16,16);
    degraded.writeUInt16LE(1,20);degraded.writeUInt16LE(1,22);
    degraded.writeUInt32LE(8000,24);degraded.writeUInt32LE(16000,28);
    degraded.writeUInt16LE(2,32);degraded.writeUInt16LE(16,34);
    degraded.write('data',36);degraded.writeUInt32LE(degraded.length-44,40);
    const degradedHash=digest(degraded);
    try{
      assert.equal((await assets.upload(A,degraded,201,'audio/wav','cluster.wav')).asset,`sha256:${degradedHash}`);
      assert.deepEqual(await storedOn(degradedHash),[members[0]]);
      assert((await fileStatus()).missing>0,'degraded upload reports missing replicas');
      await assets.read(B,degradedHash,503);
      await assets.read(B,'0'.repeat(64),404);

      await until(async()=> (await fileStatus()).hosts.some(host=>
        host.id===members[2]&&host.state==='offline'),'A observes C going offline');
      // Keep the offline topology through the source's five-second repair poll.
      await sleep(10000);
      servers[2]=await startServer(2);
      await readyServer(2);
      await until(async()=>(await storedOn(degradedHash)).includes(members[2]),'returning C repairs the missing durable copy',90);
      assert(!(await storedOn(degradedHash)).includes(members[1]),'B must serve this file through its peer');
      await until(async()=>digest((await assets.read(B,degradedHash)).bytes)===degradedHash,'B reads all repaired objects through C',90);
      const range=await assets.read(B,degradedHash,206,'bytes=65521-131131');
      assert.equal(range.contentRange,`bytes 65521-131131/${degraded.length}`);
      assert.deepEqual(range.bytes,degraded.subarray(65521,131132));
    }finally{links.set(members[0],members[1],null);}
    console.log('PASS degraded confirmation, unavailable versus missing, repair on return and exact media range through a peer');

    const confirmed=randomBytes(128*1024+3),confirmedHash=digest(confirmed);
    assert.equal((await assets.upload(B,confirmed)).asset,`sha256:${confirmedHash}`);
    const killed=Promise.withResolvers();
    servers[1].once('exit',killed.resolve);
    assert(servers[1].kill('SIGKILL'),'kill the accepting server immediately after confirmation');
    await killed.promise;
    assert.equal(digest((await assets.read(origins[2],confirmedHash)).bytes),confirmedHash);
    assert((await storedOn(confirmedHash)).includes(members[0]));
    servers[1]=await startServer(1);
    await readyServer(1);
    const settings=await api(A,'/platform/settings/1');
    assert.equal(settings.storage_kind,'cluster');
    assert.equal(settings.storage_source,'environment');
    const status=settings.storage_status.cluster;
    assert.equal(status.confirmation,'database_host');
    assert.equal(status.highly_available,false);
    assert.deepEqual(status.hosts.map(host=>String(host.id)).sort(),members.slice().sort());
    assert(Number.isSafeInteger(status.missing)&&status.missing>=0);
    console.log('PASS confirmed file survives accepting server kill and platform reports cluster storage policy');
  }
  const host=(await api(B,`/workspaces/${ws}/nodes`,{name:'Cluster Runner',connection:'runner',runner_auto_update:'off'},'POST',201)).id;
  const root=`/workspaces/${ws}/nodes/${host}`;
  const {token}=await api(B,`/workspaces/${ws}/runner-tokens`,{host_id:host},'POST',201);
  let controlPort=ports[0];
  const counts={control:0,sessions:0};
  // Control connections passing through the gateway, newest last; a test can
  // cut the Runner's side only, leaving the server holding a half-open socket.
  const controlPairs=[];
  gateway=httpServer((req,res)=>{
    const remote=httpRequest({host:'127.0.0.1',port:ports[1],method:req.method,path:req.url,headers:req.headers},reply=>{res.writeHead(reply.statusCode,reply.headers);reply.pipe(res);});
    remote.on('error',()=>{res.writeHead(502);res.end();});req.pipe(remote);
  });
  gateway.on('upgrade',(req,socket,head)=>{
    const control=req.url.startsWith('/api/runners/connect');counts[control?'control':'sessions']++;
    const upstream=createConnection({host:'127.0.0.1',port:control?controlPort:ports[2]});
    sockets.add(socket);sockets.add(upstream);for(const stream of [socket,upstream])stream.on('close',()=>sockets.delete(stream));
    upstream.on('connect',()=>{upstream.write(`${req.method} ${req.url} HTTP/1.1\r\n${Object.entries(req.headers).map(([key,value])=>`${key}: ${value}`).join('\r\n')}\r\n\r\n`);if(head.length)upstream.write(head);socket.pipe(upstream);upstream.pipe(socket);});
    upstream.on('error',()=>socket.destroy());socket.on('error',()=>{if(!socket.halfOpen)upstream.destroy();});socket.on('close',()=>{if(!socket.halfOpen)upstream.destroy();});upstream.on('close',()=>socket.destroy());
    if(control)controlPairs.push({socket,upstream});
  });
  await new Promise(done=>gateway.listen(0,'127.0.0.1',done));
  const runner=await launch(runnerBinary,['--server',`http://127.0.0.1:${gateway.address().port}`,'--token',token,'--state-dir',join(work,'runner-state')],process.env,'runner');
  await until(async()=>{if(runner.launchError)throw runner.launchError;assert.equal(runner.exitCode,null,'Runner exited before connecting');return(await api(B,root)).state==='online';},'Runner control on A');
  // The host reads online a moment before the node holding its connection is registered.
  await until(async()=>(await api(B,root+'/connection-tests',{})).ok,'first command across nodes',5);
  console.log('PASS command from B, control on A, dedicated session callback forced to C');
  {
    // A network path that cuts TLS mid-stream leaves the server unaware its
    // control connection is dead. The Runner must be accepted again at once,
    // not only after the old ownership lease expires (30 s).
    const pair=controlPairs.at(-1);assert(pair,'control connection through the gateway');
    const before=counts.control;pair.socket.halfOpen=true;pair.socket.destroy();
    const cutAt=Date.now();
    await until(async()=>counts.control>before&&(await api(B,root+'/connection-tests',{})).ok,'Runner reconnects after a half-open control connection',15);
    const seconds=(Date.now()-cutAt)/1000;
    // Before the takeover this took ~95 s (lease expiry plus backoff), the outage seen in production.
    assert(seconds<15,`Runner took ${seconds.toFixed(1)}s to be accepted again after a half-open control connection`);
    assert(!pair.upstream.destroyed,'the cut left the server side open, as a broken network path does');
    pair.upstream.destroy();
    console.log(`PASS Runner taken over after a half-open control connection in ${seconds.toFixed(1)}s (ownership lease is 30s)`);
  }
  const overview=n=>api(origins[n],'/platform/monitor/nats');
  const connected=async(a,b,value)=>(await overview(a)).peers?.[members[b]]?.connected===value;
  if(direct){
    await until(async()=> (await overview(1)).transport==='direct' &&
      await connected(1,0,true) && await connected(1,2,true),'Direct monitor reports connected peers',60);
    assert.equal((await overview(1)).peers[members[0]].name,'Member '+members[0]);
  }
  if(natsCount===3){
    await until(replicated,'three replicas of all Ferry KV buckets are current',90);
    const owners=(await streams()).find(s=>s.name===`KV_${namespace}_owners`&&s.cluster?.leader);
    const leader=Number(owners.cluster.leader.replace('broker-',''));
    assert(Number.isInteger(leader)&&leader>=0&&leader<3);
    await stop(brokers[leader]);
    await until(async()=>{
      const items=await streams();
      return items.some(s=>s.name===owners.name&&s.cluster?.leader&&s.cluster.leader!==owners.cluster.leader)&&(await api(B,root+'/connection-tests',{})).ok;
    },'Ferry commands recover through discovered peers after KV leader exits',90);
    assert.equal(runner.exitCode,null);
    brokers[leader]=await startBroker(leader,'-returned');
    await until(replicated,'returned NATS member catches up all three Ferry KV buckets',90);
    console.log('PASS three-node JetStream leader failure, real cross-instance command recovery and original-store replica catch-up');
  }
  if(process.env.FERRY_TEST_CLUSTER_EXECUTIONS==='1'){
    const workspaceRoot=`/workspaces/${ws}`;
    let limit=(await api(B,workspaceRoot+'/settings')).items.find(row=>row.key==='pipeline_concurrent_runs');
    assert(limit,'workspace concurrency setting');
    limit=await api(B,workspaceRoot+'/settings/'+limit.id,{version:limit.version,value:1},'PATCH');
    const marker=join(work,'execution-markers.txt').replaceAll('\\','/');
    const command=(label,hold)=>process.platform==='win32'
      ? `Add-Content -LiteralPath '${marker.replaceAll("'","''")}' -Value '${label}'; Write-Output ${label}_RUN_MARKER; Start-Sleep -Seconds ${hold}`
      : `printf '${label}\\n' >> '${marker.replaceAll("'","'\\''")}'; printf '${label}_RUN_MARKER\\n'; sleep ${hold}`;
    const pipeline=async(label,hold)=>(await api(B,workspaceRoot+'/pipelines',{
      name:`Cluster ownership ${label}`,definition_format:'github-actions',
      definition:JSON.stringify({on:'workflow_dispatch',jobs:{build:{'runs-on':'self-hosted',steps:[{run:command(label,hold)}]}}}),
      executor_bindings:[{job_id:'build',target_kind:'host',target_ref:host,image:'host'}],
    },'POST',201)).id;
    const start=async pipeline=>(await api(B,`${workspaceRoot}/pipelines/${pipeline}/runs`,{},'POST',201)).id;
    const state=id=>api(B,`${workspaceRoot}/pipeline-runs/${id}`);
    const output=async id=>(await api(B,`${workspaceRoot}/pipeline-runs/${id}/logs?after=0`)).items.map(row=>row.chunk).join('');
    const first=await start(await pipeline('FIRST',90));
    await until(async()=>(await output(first)).includes('FIRST_RUN_MARKER'),'first real Actions command',90);
    const second=await start(await pipeline('SECOND',0));
    // Starting another scheduler while a lease is live must not sweep the run.
    const fourthPort=await port(),fourthDir=join(work,'server-3');await mkdir(fourthDir);
    ports[3]=fourthPort;
    origins[3]=`http://127.0.0.1:${fourthPort}`;
    if(direct){
      await startStandby(3);
      await waitGrant(3);
      await leaveStandby(3);
    }else{
      const fourth=await startServer(3);
      servers.push(fourth);
      await until(async()=>{assert.equal(fourth.exitCode,null);return(await api(origins[3],'/status')).ok;},'fourth scheduler startup');
    }
    for(let n=0;n<32;n++){
      const [one,two]=await Promise.all([state(first),state(second)]);
      assert.equal(one.state,'running','a live leased run survives other scheduler startups and renews beyond 30s TTL');
      assert.equal(two.state,'queued','the workspace slot is global across all scheduler processes');
      await sleep(1000);
    }
    console.log('PASS four schedulers respect one workspace slot beyond lease TTL; startup preserves live ownership');
    await api(B,`${workspaceRoot}/pipeline-runs/${first}/cancellations`,{});
    await until(async()=>(await state(first)).state==='cancelled','first remote command cancellation',90);
    await until(async()=>(await state(second)).state==='succeeded','queued command starts after cleanup',90);
    assert.deepEqual((await readFile(marker,'utf8')).trim().split(/\r?\n/),['FIRST','SECOND'],'both remote side effects occur exactly once');
    assert((await output(second)).includes('SECOND_RUN_MARKER'));
    limit=await api(B,workspaceRoot+'/settings/'+limit.id,{version:limit.version,value:10},'PATCH');
    console.log('PASS cross-instance cancellation waits for remote cleanup and admits the next command exactly once');
  }
  await until(async()=>(await api(B,root+'/metrics?window_seconds=3600&step_seconds=5')).samples?.length>=2,'real monitor history');
  const history=await api(B,root+'/metrics?window_seconds=3600&step_seconds=5');
  assert(history.samples.length>=2);assert(history.samples.every((sample,index,all)=>!index||sample.sampled_at>all[index-1].sampled_at));
  console.log('PASS B reads actual timestamped monitor history collected on A');
  const remoteDirectory=join(work,'files').replaceAll('\\','/').replace(/^[a-zA-Z]:/,'');
  await mkdir(join(work,'files'));
  const remotePath=remoteDirectory+'/payload.bin';
  const payload=randomBytes(2*1024*1024+123);
  const upload=await fetch(B+'/api'+root+'/files/content?path='+encodeURIComponent(remotePath),{method:'PUT',headers:{Cookie:cookie,'X-Ferry-Request':'1'},body:payload,signal:AbortSignal.timeout(40000)});
  assert(upload.ok,`upload: ${await upload.text()}`);
  const download=await fetch(B+'/api'+root+'/files/content?path='+encodeURIComponent(remotePath),{headers:{Cookie:cookie},signal:AbortSignal.timeout(40000)});
  assert(download.ok);const actual=Buffer.from(await download.arrayBuffer());assert.equal(createHash('sha256').update(actual).digest('hex'),createHash('sha256').update(payload).digest('hex'));
  assert((await api(B,root+'/files?path='+encodeURIComponent(remoteDirectory))).items.some(file=>file.name==='payload.bin'));
  console.log('PASS cross-instance streaming upload/download beyond 2 MiB, exact SHA256 and directory listing');
  browser=await launchBrowser();
  const context=await browser.newContext();await context.addCookies(cookie.split('; ').map(value=>{const at=value.indexOf('=');return{name:value.slice(0,at),value:value.slice(at+1),url:B};}));
  if(direct){
    const settings=await context.newPage(),screens=await evidence('cluster-files');
    for(const [locale,width,kind,policy,caveat] of [
      ['en-US',1280,'Cluster files','One durable copy on the database host','Not highly available'],
      ['zh-CN',900,'集群文件','数据库主机须保存一份','非高可用'],
      ['ms-MY',320,'Fail kluster','Satu salinan tahan lama pada hos pangkalan data','Tiada ketersediaan tinggi'],
    ]){
      await settings.setViewportSize({width,height:900});
      await settings.goto(B+`/${locale}/platform/settings/1/edit?section=${encodeURIComponent('文件存储')}`);
      const selector=settings.getByRole('combobox').filter({hasText:kind});
      await selector.waitFor({state:'visible'});
      assert(await selector.isDisabled(),`${locale} cluster file storage is read-only`);
      await settings.getByText(policy,{exact:true}).waitFor({state:'visible'});
      await settings.getByText(caveat,{exact:true}).waitFor({state:'visible'});
      assert(await settings.evaluate(()=>document.documentElement.scrollWidth<=document.documentElement.clientWidth),`${locale} page fits ${width}px`);
      await settings.screenshot({path:join(screens,`${locale}-${width}.png`)});
    }
    await settings.close();
    console.log('PASS localized read-only cluster file settings at Desktop, Pad and Phone widths');
  }
  const page=await context.newPage();await page.goto(B+'/api/status');
  await page.evaluate(path=>{window.framesReceived='';window.terminalClosed=false;window.terminal=new WebSocket(path);window.terminal.binaryType='arraybuffer';window.terminal.onmessage=event=>{const text=typeof event.data==='string'?event.data:new TextDecoder().decode(event.data);window.framesReceived+=text;if(text.includes('\x1b[6n'))window.terminal.send(new TextEncoder().encode('\x1b[1;1R'));};window.terminal.onclose=()=>{window.terminalClosed=true;};},B.replace('http:','ws:')+'/api'+root+'/terminal-sessions');
  await until(()=>page.evaluate(()=>window.terminal.readyState===WebSocket.OPEN),'browser terminal on B');
  const command=process.platform==='win32'?`powershell -NoProfile -Command "Write-Output ('CLUSTER_' + (2+3))"\r`:'printf "CLUSTER_%s\\n" $((2+3))\r';
  await page.evaluate(command=>window.terminal.send(new TextEncoder().encode(command)),command);
  await until(()=>page.evaluate(()=>window.framesReceived.includes('CLUSTER_5')),'actual shell output');
  console.log('PASS real interactive terminal across B/A/C');
  const other=(await api(B,'/workspaces',{name:'Other',slug:'other'})).id;
  await api(B,`/workspaces/${other}/nodes/${host}/metrics?window_seconds=300&step_seconds=5`,undefined,'GET',404);
  console.log('PASS workspace isolation before cluster forwarding');
  if(!direct&&process.env.FERRY_TEST_CLUSTER_DEPENDENCIES==='1'){
    assert.equal(env.FERRY_ARTIFACT_STORE,'s3','dependency acceptance requires actual S3');
    assert.match(env.FERRY_DATABASE_URL,/^(postgres|mysql):\/\//,'dependency acceptance requires shared SQL');
    const assets=await assetStorage('Cluster shared S3');
    const assetBytes=randomBytes(128*1024+17),asset=await assets.upload(A,assetBytes),assetHash=asset.asset.slice(7);
    const readAsset=async(origin,expected=200)=>{
      const {bytes}=await assets.read(origin,assetHash,expected);
      if(expected===200)assert.deepEqual(bytes,assetBytes);
    };
    await readAsset(origins[2]);
    const range=await assets.read(B,assetHash,206,'bytes=0-63');
    assert.deepEqual(range.bytes,assetBytes.subarray(0,64));
    await api(B,`/workspaces/${other}/workflows/${assets.workflow}/assets/${assetHash}`,undefined,'GET',404);
    console.log('PASS real S3 upload on A, byte-exact download on C, range on B and cross-workspace rejection');
    const retryBytes=randomBytes(777);
    try{
      await dependency('s3','stop');
      await readAsset(B,409);
      await assets.upload(B,retryBytes,409);
    }finally{await dependency('s3','start');}
    await readAsset(origins[2]);
    const retried=await assets.upload(B,retryBytes);
    assert.equal(retried.asset,'sha256:'+createHash('sha256').update(retryBytes).digest('hex'));
    console.log('PASS S3 outage reports failure; same-store recovery preserves bytes and failed upload can be retried');
    const rejectedSlug='sql-outage-'+randomBytes(5).toString('hex');
    try{
      await dependency('database','stop');
      for(const origin of [A,B]){
        const response=await fetch(origin+`/api/workspaces/${ws}/nodes/${host}`,{headers:{Cookie:cookie},signal:AbortSignal.timeout(45000)});
        await response.arrayBuffer();assert(response.status>=500&&response.status<600,'SQL outage must not return fabricated successful data');
      }
      const rejected=await fetch(B+'/api/workspaces',{method:'POST',headers:{Cookie:cookie,'content-type':'application/json','X-Ferry-Request':'1'},body:JSON.stringify({name:'Rejected during SQL outage',slug:rejectedSlug}),signal:AbortSignal.timeout(45000)});
      await rejected.arrayBuffer();assert(rejected.status>=500&&rejected.status<600,'SQL outage must not report a successful write');
      for(const origin of [A,B]){
        await until(async()=>{const state=await readiness(origin);return state.status===503&&!state.ready&&!state.checks.database;},'readiness turns off during the SQL outage',60);
        assert.equal((await fetch(origin+'/api/status',{signal:AbortSignal.timeout(5000)})).status,200,'liveness never depends on SQL');
      }
    }finally{await dependency('database','start');}
    await until(async()=>(await api(B,root)).id===host,'pooled SQL connections recover with original identity',90);
    for(const origin of [A,B])await until(async()=>(await readiness(origin)).status===200,'readiness returns with the database',60);
    assert(!(await api(B,'/me')).workspaces.some(row=>row.slug===rejectedSlug),'rejected write must not appear after recovery');
    await until(async()=>{assert.equal(runner.exitCode,null,'Runner must keep retrying after a transient database outage');return(await api(B,root+'/connection-tests',{})).ok;},'Runner command recovers after database restart',90);
    await readAsset(origins[2]);
    for(const server of servers)assert.equal(server.exitCode,null,'database outage does not terminate a Ferry process');
    console.log('PASS shared SQL outage is explicit; original identities, Runner command and S3 file recover without Ferry restart');
  }
  // Start a fresh live terminal if an earlier dependency fault closed it, so
  // the full-broker-outage assertion cannot pass on a stale closed flag.
  // Database recovery is eventual across pools, ownership and ID leases. Retry
  // a failed terminal handshake, then require actual shell output from the same
  // connection that will be tested during the full broker outage below.
  const recoveryCommand=process.platform==='win32'?`powershell -NoProfile -Command "Write-Output ('RECOVERED_' + (2+3))"\r`:'printf "RECOVERED_%s\\n" $((2+3))\r';
  await page.evaluate(({path,command})=>{
    window.terminal.onclose=null;window.terminal.close();window.terminalClosed=false;
    window.recoveryFrames='';window.recoveryAttempt=0;
    window.openRecoveryTerminal=()=>{
      window.recoveryAttempt++;window.recoveryFrames='';
      const socket=new WebSocket(path);window.terminal=socket;socket.binaryType='arraybuffer';
      socket.onopen=()=>socket.send(new TextEncoder().encode(command));
      socket.onmessage=event=>{
        const text=typeof event.data==='string'?event.data:new TextDecoder().decode(event.data);
        window.recoveryFrames+=text;
        if(text.includes('\x1b[6n'))socket.send(new TextEncoder().encode('\x1b[1;1R'));
      };
      socket.onclose=()=>{window.terminalClosed=true;};
    };window.openRecoveryTerminal();
  },{path:B.replace('http:','ws:')+'/api'+root+'/terminal-sessions',command:recoveryCommand});
  await until(()=>page.evaluate(()=>{
    if(window.terminal.readyState===WebSocket.OPEN&&window.recoveryFrames.includes('RECOVERED_5'))return true;
    if(window.terminal.readyState===WebSocket.CLOSED)window.openRecoveryTerminal();
    return false;
  }),'actual terminal shell recovers before full broker outage',90);
  console.log('PASS fresh terminal executes real shell after dependency recovery; attempts',await page.evaluate(()=>window.recoveryAttempt));
  const chat=await conversation(B,ws);
  const inspect=direct?links.observeWakes(chat.id):await observeWakes(np,namespace,chat.id);
  const peers=await Promise.all([chat.watch(A),chat.watch(origins[2])]);
  const normal=[];
  for(let i=0;i<20;i++)normal.push(...await chat.measure(peers));
  if(direct)assert(inspect(),'Direct wakes contain only the conversation ID and state flag');
  else await inspect();
  const p95=percentile(normal,95);
  assert(p95<=250,`A11 remote p95 ${p95} ms`);
  console.log('PASS A11 remote p95 ms',p95);
  await page.evaluate(()=>{window.terminalClosed=false;});
  async function directFaults(){
    const waitLinks=label=>until(async()=>await connected(1,0,true)&&await connected(1,2,true),label,45);
    const waitCommand=label=>until(async()=>(await api(B,root+'/connection-tests',{})).ok,label,90);
    const exited=child=>child.exitCode!==null||child.signalCode!==null;
    const boot=async n=>(await database.query(
      `SELECT name FROM cluster_leases WHERE name LIKE 'node.${members[n]}.%';`
    )).split('\n').filter(Boolean);
    const currentBoot=async n=>{
      const names=await boot(n);
      assert.equal(names.length,1);
      return names[0];
    };
    const restart=async(n,previous)=>{
      servers[n]=await startServer(n);
      await readyServer(n);
      assert.notEqual(await currentBoot(n),previous,'the restarted member has a new boot');
    };
    const openTerminal=async()=>{
      await page.evaluate(()=>{
        window.terminal.onclose=null;window.terminal.close();window.terminalClosed=false;
        window.openRecoveryTerminal();
      });
      await until(()=>page.evaluate(()=>{
        if(window.terminal.readyState===WebSocket.OPEN&&window.recoveryFrames.includes('RECOVERED_5'))return true;
        if(window.terminal.readyState===WebSocket.CLOSED)window.openRecoveryTerminal();
        return false;
      }),'real shell output over restored Direct session',90);
    };

    links.set(members[1],members[2],'cut');
    await until(()=>connected(1,2,false),'a cut Direct link is disconnected',25);
    assert(await connected(1,0,true),'the other link keeps working');
    await chat.measure(peers);
    links.set(members[1],members[2],null);
    await waitLinks('cut link recovers');
    await openTerminal();

    links.set(members[1],members[2],'stall');
    await until(()=>connected(1,2,false),'silent Direct link expires',25);
    await until(()=>page.evaluate(()=>window.terminalClosed),'silent link loss closes its terminal',40);
    links.set(members[1],members[2],null);
    await waitLinks('stalled link recovers');
    await openTerminal();

    for(let a=0;a<members.length;a++)for(let b=a+1;b<members.length;b++)links.set(members[a],members[b],'cut');
    await until(async()=>await connected(1,0,false)&&await connected(1,2,false),'all Direct links report disconnected');
    const fallback=[];
    for(let i=0;i<4;i++)fallback.push(...await chat.measure(peers));
    assert(percentile(fallback,100)<=2000,'SQL fallback delivers conversation changes during a partition');
    for(const peer of peers)await chat.verify(peer.items);
    await until(()=>page.evaluate(()=>window.terminalClosed),'partition closes the remote terminal',35);
    assert.equal((await readiness(B)).status,200,'SQL and local readiness survive a link partition');
    for(let a=0;a<members.length;a++)for(let b=a+1;b<members.length;b++)links.set(members[a],members[b],null);
    await waitLinks('all Direct links recover');
    await waitCommand('Runner command works after all Direct links recover');

    const beforeRestart=await currentBoot(2);
    peers[1].close();
    await stop(servers[2]);
    await until(()=>exited(servers[2]),'third server stops');
    await restart(2,beforeRestart);
    await waitLinks('third member rejoins under a new boot');
    await openTerminal();

    const beforePause=await currentBoot(0);
    const slug='stale-owner-'+randomBytes(5).toString('hex');
    const paused=servers[0];
    assert(paused.kill('SIGSTOP'));
    try{
      await sleep(40000);
      const marker=join(work,'stale-owner-command');
      const staleCommand=fetch(A+'/api'+root+'/commands',{method:'POST',headers:{Cookie:cookie,
        'Content-Type':'application/json','X-Ferry-Request':'1'},
        body:JSON.stringify({command:`touch '${marker.replaceAll("'","'\\''")}'`,timeout_seconds:5}),
        signal:AbortSignal.timeout(8000)}).then(reply=>reply.status,()=>0);
      const attempted=fetch(A+'/api/workspaces',{method:'POST',headers:{Cookie:cookie,
        'Content-Type':'application/json','X-Ferry-Request':'1'},
        body:JSON.stringify({name:'Stale Direct owner',slug}),signal:AbortSignal.timeout(8000)})
        .then(reply=>reply.status,()=>0);
      await sleep(100);
      paused.kill('SIGCONT');
      const [status,commandStatus]=await Promise.all([attempted,staleCommand]);
      assert(status===0||status>=500,`expired server accepted a write: ${status}`);
      assert(commandStatus===0||commandStatus>=500,`expired server accepted a Runner command: ${commandStatus}`);
      await assert.rejects(readFile(marker),{code:'ENOENT'});
      await until(()=>exited(paused),'expired server exits by itself after SIGCONT',20);
    }finally{if(!exited(paused))paused.kill('SIGCONT');}
    assert(!(await api(B,'/me')).workspaces.some(workspace=>workspace.slug===slug));
    await restart(0,beforePause);
    await waitLinks('paused member returns with a new boot');
    await waitCommand('Runner recovers after expired owner restarts');
    await openTerminal();

    const originalControl=counts.control;
    try{
      database.block(true);
      await sleep(10000);
      assert.equal(await page.evaluate(()=>window.terminal.readyState),1);
      assert.equal(counts.control,originalControl);
    }finally{database.block(false);}
    await waitCommand('Runner command works after a ten-second SQL outage');
    assert.equal(counts.control,originalControl,'Runner kept the original control connection');
    await page.evaluate(()=>{
      window.recoveryFrames='';
      window.terminal.send(new TextEncoder().encode('printf "SQL_%s\\n" $((2+3))\r'));
    });
    await until(()=>page.evaluate(()=>window.recoveryFrames.includes('SQL_5')),'original terminal works after short SQL outage');

    const previous=await Promise.all(servers.map((_,n)=>currentBoot(n)));
    const calls=modelCalls;
    heldAnswer=Promise.withResolvers();
    let interrupted;
    try{
      interrupted=await chat.send();
      await until(()=>heldAnswer.requested,'a real turn started before the long SQL outage');
      assert.equal(modelCalls,calls+1);
      database.block(true);
      const start=Date.now();
      await until(()=>servers.every(exited),'all Direct servers exit on sustained SQL loss',45);
      await sleep(Math.max(0,60000-(Date.now()-start)));
    }finally{
      database.block(false);
      heldAnswer.resolve();
      heldAnswer=undefined;
    }
    for(let n=0;n<servers.length;n++)await restart(n,previous[n]);
    await waitLinks('Direct links restored after the database returns');
    await waitCommand('Runner reconnects after all servers restart');
    assert.match(interrupted.id,/^\d+$/);
    await until(async()=>(await database.query(
      `SELECT state FROM ai_turns WHERE id=${interrupted.id};`
    ))==='interrupted','the interrupted turn is settled without replay',90);
    assert.equal(modelCalls,calls+1,'the interrupted turn was not sent to the model again');
    // The SSE connection from A ended with its old process. Reopen from its
    // cursor before the common owner failover and replay scenario.
    const restored=await chat.watch(A,peers[0].items);
    peers[0].close();
    peers[0]=restored;
    console.log('PASS Direct link faults, restart, expired owner fencing and short/long SQL outages');
  }
  if(direct){
    await directFaults();
    peers[1].close();
  }else{
  for(const broker of brokers)await stop(broker);
  assert(brokers.every(b=>b.exitCode!==null||b.signalCode!==null));
  async function offlineDelivery(){
    const offline=Date.now(),fallback=[];
    do{fallback.push(...await chat.measure(peers));}while(Date.now()-offline<30000);
    const worst=percentile(fallback,100);
    assert(worst<=2000,`A11 offline max ${worst} ms`);
    console.log('PASS A11 NATS offline ms, max delay ms',Date.now()-offline,worst);
    for(const peer of peers)await chat.verify(peer.items);
    peers[1].close();
  }
  await Promise.all([offlineDelivery(),until(()=>page.evaluate(()=>window.terminalClosed),'terminal closes on broker failure',35)]);
  await until(async()=>(await readiness(B)).checks.cluster===false,'readiness shows the lost cluster connection',60);
  {const state=await readiness(B);assert.equal(state.status,200);assert.equal(state.ready,true,'pages keep working without NATS');}
  for(let n=0;n<natsCount;n++)brokers[n]=await startBroker(n,'-restarted');
  if(natsCount===3)await until(replicated,'three-node broker full restart restores replicated KV stores',90);
  await until(async()=>{try{return(await api(B,root+'/connection-tests',{})).ok;}catch{return false;}},'broker restart and Runner control recovery',90);
  await until(async()=>(await readiness(B)).checks.cluster===true,'readiness shows the restored cluster connection',60);
  assert.equal(runner.exitCode,null);
  console.log('PASS broker failure closes live streams; broker restart restores commands with the same Runner identity');
  }
  await chat.measure([peers[0]]);
  await page.evaluate(path=>{window.terminalClosed=false;window.terminal=new WebSocket(path);window.terminal.onclose=()=>{window.terminalClosed=true;};},B.replace('http:','ws:')+'/api'+root+'/terminal-sessions');
  await until(()=>page.evaluate(()=>window.terminal.readyState===WebSocket.OPEN),'new terminal after broker recovery');
  // Owner failover: only this isolated server process is stopped.
  controlPort=ports[1];
  const stopping=stop(servers[0]);
  // On Unix graceful shutdown waits for open HTTP bodies to drain.
  peers[0].close();
  await stopping;
  assert(servers[0].exitCode!==null||servers[0].signalCode!==null);
  await until(()=>page.evaluate(()=>window.terminalClosed),'terminal visibly closes after owner loss',35);
  await until(async()=>{try{return(await api(B,root+'/connection-tests',{})).ok;}catch{return false;}},'Runner reconnects to B after owner lease expiry',75);
  assert.equal(runner.exitCode,null);assert(counts.control>=2&&counts.sessions>=4);
  console.log('PASS owner process failure closes terminal; Runner reconnects and commands recover without affinity');
  const cursor=peers[0].items.length;
  const missed=await chat.send();
  await until(async()=>(await chat.history(cursor))
    .items.some(row=>row.turn_id===missed.id&&row.event.type==='finished'),'commit during viewer outage');
  const resumed=await chat.watch(origins[2],peers[0].items);
  assert(resumed.items.length>cursor,'A11 initial replay missing');
  await chat.measure([resumed]);
  await chat.verify(resumed.items);
  resumed.close();
  console.log('PASS A11 A to C cursor replay and subsequent live delivery',cursor);
  await api(B,root+'/connection-credentials',{},'POST');
  await until(async()=>(await api(B,root)).state==='offline','cross-instance credential reset');
  console.log('PASS credential rotation disconnects the old Runner');
  if(process.env.OLD_SERVER_BINARY&&!direct){
    // Only P0 can claim this turn. Hold its upstream answer until a P1 reader is live.
    await Promise.all(servers.slice(1).map(stop));
    assert(servers.every(s=>s.exitCode!==null||s.signalCode!==null));
    const restart=async(binary,n)=>{
      const dir=join(work,'mixed-'+n);await mkdir(dir);
      const child=await launch(binary,['--data-dir',dir,'--bind',`127.0.0.1:${ports[n]}`],env,'mixed-'+n);
      await until(async()=>child.exitCode===null&&(await api(origins[n],'/status')).ok,'mixed node '+n);
    };
    await restart(process.env.OLD_SERVER_BINARY,1);
    heldAnswer=Promise.withResolvers();
    try{
      const turn=await chat.send();
      await until(()=>heldAnswer.requested,'P0 scheduler executing turn',10);
      await restart(serverBinary,2);
      const mixed=await chat.watch(origins[2],resumed.items);
      heldAnswer.resolve();
      const max=percentile(await mixed.receive(),100);
      assert(max<=2000,`A11 P0 writer max ${max} ms`);
      assert.equal(mixed.items.at(-1).turn_id,turn.id);
      assert.equal(mixed.items.at(-2)?.event.text,'cluster receipt');
      await chat.verify(mixed.items);
      mixed.close();
      console.log('PASS A11 old writer to new viewer max ms',max);
    }finally{heldAnswer.resolve();}
  }else console.log('A11 mixed version not run (set OLD_SERVER_BINARY)');
  console.log('PASS cluster acceptance');
} catch(error) {
  failed=true;
  for(const name of ['runner','server-0','server-1','server-2','nats-0','nats-1','nats-2']){
    const diagnostic=await readFile(join(work,`${name}.log`),'utf8').catch(()=>'(no log)');
    console.error(`${name} diagnostics:\n${diagnostic.replace(/[a-f0-9]{32,}/gi,'[redacted]').slice(-12000)}`);
  }
  console.error('Cluster acceptance failed; isolated logs:',work);throw error;
} finally {
  for(const viewer of viewers)viewer.close();
  if(model.listening){model.close();model.closeAllConnections();}
  if(browser)await browser.close();
  for(const socket of sockets)socket.destroy();
  if(gateway)await new Promise(done=>gateway.close(done));
  if(links)await links.close();
  if(database)await database.close();
  for(const child of processes.reverse())await stop(child);
  for(const log of logs)await log.close();
  if(process.env.KEEP_CLUSTER_TEST_DATA==='1')console.log('Cluster acceptance evidence:',work);
  if(!failed&&process.env.KEEP_CLUSTER_TEST_DATA!=='1'){
    assert(resolve(work).startsWith(resolve(tmpdir())+'/')||resolve(work).startsWith(resolve(tmpdir())+'\\'));
    assert(work.includes('cluster-acceptance-'));
    await rm(work,{recursive:true,force:true});
  }
}
