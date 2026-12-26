#!/usr/bin/env python3
"""T4 live acceptance. All children/containers are owned and cleaned by this run."""
import concurrent.futures
import http.cookiejar
import json
import io
import re
import zipfile
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid

CHECKS = 0
FAILURES = []


def check(label, condition, detail=''):
    global CHECKS
    CHECKS += 1
    if not condition:
        FAILURES.append(label)
    print(f'  {"ok" if condition else "FAIL"} {label}' + (f': {detail}' if detail else ''), flush=True)


def command(args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs).stdout


def port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def eventually(fn, seconds=30):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = fn()
        if value:
            return value
        time.sleep(.1)
    raise AssertionError('condition did not become true in time')


def main():
    global CHECKS
    work = Path(tempfile.mkdtemp(prefix='pipeline-check-'))
    name = 'pipeline-check-' + uuid.uuid4().hex[:12]
    server_port, ssh_port, git_port = port(), port(), port()
    base = f'http://127.0.0.1:{server_port}/api'
    processes = []
    files = []
    sample_stop = threading.Event()
    samples = {'runner': [], 'ssh': []}
    sample_errors = []
    sampler = None
    secret = 'private-' + uuid.uuid4().hex
    variable_secrets = []
    username = 'user-' + uuid.uuid4().hex
    root_dir = '/tmp/' + name
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
    platform_opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def api(path, body=None, method=None, status=200, client=None):
        req = urllib.request.Request(base + path, data=None if body is None else json.dumps(body).encode(),
                                     headers={'Content-Type': 'application/json', 'X-Ferry-Request': '1', 'Accept-Language': 'zh-CN'},
                                     method=method or ('POST' if body is not None else 'GET'))
        try:
            with (client or opener).open(req, timeout=15) as response:
                code, raw = response.status, response.read()
        except urllib.error.HTTPError as e:
            code, raw = e.code, e.read()
        if code != status:
            raise AssertionError(f'{method or req.method} {path}: HTTP {code}, wanted {status}: {raw[:300]!r}')
        return json.loads(raw) if raw else None

    def launch(args, log, env=None):
        output = open(work / log, 'wb')
        files.append(output)
        p = subprocess.Popen(args, stdout=output, stderr=output, env=env, creationflags=subprocess.CREATE_NO_WINDOW if os.name=='nt' else 0, stdin=subprocess.PIPE if "--desktop-control" in args else None)
        processes.append(p)
        return p

    def create(resource, body, ws='ops'):
        resource = {'hosts':'nodes', 'host-groups':'node-groups'}.get(resource, resource)
        return api(f'/workspaces/{workspace_ids[ws]}/{resource}', body, status=201)['id']

    def pipeline(host, steps, ws='ops', repo=None, target_kind='host', artifacts=None):
        workdir=root_dir+'/${{ github.run_number }}'
        replacements={'{{run}}':'${{ github.run_number }}','{{branch}}':'${{ github.ref_name }}',
                      '{{commit}}':'${{ github.sha }}','{{repo_url}}':'${{ env.FERRY_REPOSITORY_URL }}'}
        def expression(value):
            for token, replacement in replacements.items(): value=value.replace(token,replacement)
            return value
        action_steps=[{'name':'Prepare fixture directory','run':'mkdir -p "'+workdir+'"','shell':'sh'}]
        for step in steps:
            converted={'name':expression(step['name']),'run':expression(step['run']),'shell':'sh','working-directory':workdir}
            if 'timeout_seconds' in step: converted['timeout-minutes']=max(1,(step['timeout_seconds']+59)//60)
            action_steps.append(converted)
        for index,path in enumerate(artifacts or []):
            action_steps.append({'name':'Publish fixture '+str(index),'uses':'actions/upload-artifact@v4','if':'success()',
                'with':{'name':'fixture-'+str(index),'path':workdir+'/'+path,'if-no-files-found':'error'}})
        workflow={'jobs':{'build':{'runs-on':'self-hosted','env':{'BUILD_VALUE':'env-${{ github.ref_name }}-${{ github.run_number }}'},'steps':action_steps}}}
        return create('pipelines', {'name':'live-'+uuid.uuid4().hex[:8], 'target_kind':target_kind,
            'target_ref':host,'repository_id':repo if repo is not None else repo_id,
            'definition_format':'github-actions','definition':json.dumps(workflow),
            'executor_bindings':[{'job_id':'build','target_kind':target_kind,'target_ref':host,'image':'host'}]}, ws)

    def trigger(pid, ws='ops', values=None):
        return api(f'/workspaces/{workspace_ids[ws]}/pipelines/{pid}/runs', body=values, method='POST', status=201)

    def detail(rid, ws='ops'):
        row=api(f'/workspaces/{workspace_ids[ws]}/pipeline-runs/{rid}')
        row['action_steps']=row['steps']
        # Step rows are named "<job> / <step>"; drop the fixture's own setup and archive steps.
        bare=lambda step: step['name'].split(' / ',1)[-1]
        row['steps']=[step for step in row['steps'] if bare(step) not in ('Prepare fixture directory','Prepare workspace') and not bare(step).startswith('Publish fixture ') and not bare(step).startswith('Archive ')]
        return row

    def done(rid, seconds=30):
        def poll():
            row = detail(rid)
            return row if row['state'] not in ('running', 'queued', 'cancelling') else None
        return eventually(poll, seconds)

    def logs(rid):
        after, items = 0, []
        while True:
            row = api(f'/workspaces/{workspace_ops}/pipeline-runs/{rid}/logs?after={after}')
            if not row['items']:
                assert row['next_seq'] == after
                break
            assert all(i['seq'] > after for i in row['items'])
            items.extend(row['items'])
            after = row['next_seq']
        return items

    def local_or_ssh(kind, script):
        args = ['sh', '-c', script] if kind == 'runner' else ['docker', 'exec', name, 'sh', '-c', script]
        return command(args).decode()

    def sample():
        while not sample_stop.is_set():
            for kind in samples:
                try:
                    args = ['ps', '-axww', '-o', 'pid=,args='] if kind == 'runner' else [
                        'docker', 'exec', name, 'ps', '-axww', '-o', 'pid=,args=']
                    samples[kind].append(command(args).decode())
                except Exception as e:
                    sample_errors.append(type(e).__name__)
            sample_stop.wait(.08)

    try:
        dockerfile = b'''FROM alpine:3.21
RUN apk add --no-cache openssh-server openssh-sftp-server coreutils git git-daemon python3 procps nodejs \
 && adduser -D -s /bin/sh ferry \
 && echo 'ferry:ferry-test' | chpasswd \
 && printf '%s\\n' 'HostKey /etc/ssh/ssh_host_ed25519_key' 'PasswordAuthentication yes' 'PermitRootLogin no' 'Subsystem sftp /usr/lib/ssh/sftp-server' > /etc/ssh/sshd_config
CMD ["sh", "-c", "ssh-keygen -q -t ed25519 -N '' -f /etc/ssh/ssh_host_ed25519_key && exec /usr/sbin/sshd -D -e"]
'''
        print('== building local SSH + Git fixture', flush=True)
        command(['docker', 'build', '-q', '-t', 'pipeline-live-test', '-'], input=dockerfile)
        command(['git', 'init', '-b', 'main', str(work / 'source')])
        (work / 'source' / 'payload.txt').write_text('local-private-repository\n')
        (work / 'source' / 'build.sh').write_text('set -eu\nmkdir -p output\ncat payload.txt > output/result.txt\ngit rev-parse HEAD >> output/result.txt\n')
        command(['git', '-C', str(work / 'source'), 'add', 'payload.txt', 'build.sh'])
        command(['git', '-C', str(work / 'source'), '-c', 'user.name=fixture', '-c',
                 'user.email=fixture@example.invalid', 'commit', '-m', 'fixture'])
        commit = command(['git', '-C', str(work / 'source'), 'rev-parse', 'HEAD']).decode().strip()
        command(['git', 'clone', '--bare', str(work / 'source'), str(work / 'private.git')])
        (work / 'auth.json').write_text(json.dumps({'username': username, 'secret': secret}))
        os.chmod(work / 'auth.json', 0o600)
        command(['docker', 'run', '-d', '--name', name, '-p', f'127.0.0.1:{ssh_port}:22',
                 '-p', f'127.0.0.1:{git_port}:{git_port}', 'pipeline-live-test'])
        command(['docker', 'exec', name, 'mkdir', '-p', '/srv/git'])
        command(['docker', 'cp', str(work / 'private.git'), name + ':/srv/git/private.git'])
        command(['docker', 'cp', str(work / 'auth.json'), name + ':/srv/auth.json'])
        command(['docker', 'cp', 'e2e/lib/pipeline-git-http.py', name + ':/srv/git_fixture.py'])
        command(['docker', 'exec', name, 'git', 'config', '--global', '--add', 'safe.directory', '/srv/git/private.git'])
        command(['docker', 'exec', '-d', name, 'python3', '/srv/git_fixture.py', '/srv/git', '/srv/auth.json', str(git_port)])
        repo_url = f'http://127.0.0.1:{git_port}/private.git'
        def git_ready():
            try:
                opener.open(repo_url + '/info/refs', timeout=1)
            except urllib.error.HTTPError as e:
                return e.code == 401
            except OSError:
                return False
        eventually(git_ready)
        check('1 unauthenticated private HTTP Git denied', git_ready(), 'HTTP 401')
        env = dict(os.environ, FERRY_DATA_DIR=str(work / 'data'), FERRY_BIND=f'127.0.0.1:{server_port}')
        env.pop('FERRY_DATABASE_URL', None)
        if os.environ.get('FERRY_TEST_DATABASE_URL'):
            env['FERRY_DATABASE_URL'] = os.environ['FERRY_TEST_DATABASE_URL']
        server = launch(['target/debug/ferry-server', '--desktop-control'], 'server.log', env)
        def ready():
            if server.poll() is not None:
                raise AssertionError((work / 'server.log').read_text())
            try:
                return api('/status')['ok']
            except OSError:
                return False
        eventually(ready)
        command(['python3', 'e2e/platform/test-setup.py', base, str(work / 'data')])
        api('/sessions', {'email':'platform-fixture@example.invalid', 'password':'temporary-platform-password'}, client=platform_opener)
        api('/users', {'email': 'test@example.invalid', 'password': 'correct-horse-battery', 'name': 'test'})
        api('/platform/settings/1', status=403)
        check('workspace actor cannot manage platform settings', True)
        workspace = api('/workspaces', {'name': 'ops', 'slug': 'ops'})
        workspace_ops = workspace['id']
        workspace_other = api('/workspaces', {'name': 'other', 'slug': 'other'})['id']
        workspace_ids = dict(ops=workspace_ops, other=workspace_other)
        group = create('host-groups', {'name': 'execution-group'})
        runner = create('hosts', {'name': 'real-runner', 'connection': 'runner', 'group_id': group})
        token = api(f'/workspaces/{workspace_ops}/runner-tokens', {'host_id': runner}, status=201)['token']
        launch(['target/debug/ferry-runner', '--server', base[:-4], '--token', token,
                '--state-dir', str(work / 'runner')], 'runner.log')
        eventually(lambda: api(f'/workspaces/{workspace_ops}/nodes/' + runner)['state'] == 'online')
        ssh_cred = create('credentials', {'name': 'ssh', 'kind': 'password', 'username': 'ferry', 'secret': 'ferry-test'})
        ssh = create('hosts', {'name': 'real-ssh', 'connection': 'ssh', 'address': '127.0.0.1',
                              'port': ssh_port, 'username': 'ferry', 'credential_id': ssh_cred, 'group_id': group})
        eventually(lambda: api(f'/workspaces/{workspace_ops}/nodes/' + ssh + '/connection-tests', method='POST')['ok'])
        cred = create('credentials', {'name': 'git', 'kind': 'password', 'username': username, 'secret': secret})
        repo_id = create('repositories', {'name': 'private', 'url': repo_url, 'default_branch': 'main', 'credential_id': cred})
        sampler = threading.Thread(target=sample, daemon=True)
        sampler.start()
        all_runs, successful, deleted_run_logs = [], [], {}
        if os.environ.get('FERRY_TEST_ACTIONS'):
            import runpy
            runpy.run_path(str(Path(__file__).with_name('test-actions-execution.py')))['accept'](dict(globals(), **locals()))
            workflow = """name: Real Actions build
on: workflow_dispatch
jobs:
  compile:
    runs-on: self-hosted
    outputs:
      proof: ${{ steps.build.outputs.proof }}
    steps:
      - uses: actions/checkout@v4
      - id: build
        run: |
          sh build.sh
          echo proof=compiled >> "$GITHUB_OUTPUT"
          echo ACTIONS_COMPILE_OK
      - uses: actions/upload-artifact@v4
        with:
          name: compiled
          path: output/result.txt
          if-no-files-found: error
  verify:
    needs: compile
    runs-on: self-hosted
    steps:
      - uses: actions/checkout@v4
      - run: |
          test '${{ needs.compile.outputs.proof }}' = compiled
          sh build.sh
          echo ACTIONS_VERIFY_OK
      - uses: actions/download-artifact@v4
        with:
          name: compiled
          path: received
      - run: cmp output/result.txt received/result.txt && echo ACTIONS_ARTIFACT_OK
"""
            actions_body={'name':'Actions on two hosts','repository_id':repo_id,'target_kind':'host','target_ref':runner,
                'definition_format':'github-actions','definition':workflow,
                'executor_bindings':[{'job_id':'compile','target_kind':'host','target_ref':runner,'image':'host'},{'job_id':'verify','target_kind':'host','target_ref':ssh,'image':'host'}],
                'graph_layout':{'compile':{'x':10,'y':20},'verify':{'x':350,'y':20}}}
            actions_id=create('pipelines',actions_body)
            saved=api(f'/workspaces/{workspace_ops}/pipelines/'+actions_id)
            check('Actions YAML and executor bindings persist',saved['definition']==workflow and saved['definition_format']=='github-actions' and len(saved['executor_bindings'])==2)
            actions_run=trigger(actions_id)['id'];all_runs.append(actions_run)
            actions_result=done(actions_run, 180)
            check('actual Actions jobs execute on runner and SSH with dependency outputs',actions_result['state']=='succeeded',str(actions_result.get('jobs')))
            action_logs=''.join(item['chunk'] for item in logs(actions_run))
            check('Actions step logs persist and are readable remotely','ACTIONS_COMPILE_OK' in action_logs and 'ACTIONS_VERIFY_OK' in action_logs)
            if actions_result['state']!='succeeded':raise AssertionError(action_logs)
            check('Actions artifact is archived and downloaded on another host',len(actions_result['artifacts'])==1 and 'ACTIONS_ARTIFACT_OK' in action_logs)

            matrix_workflow="""name: matrix failure
on: workflow_dispatch
jobs:
  matrix:
    runs-on: self-hosted
    strategy:
      fail-fast: false
      matrix:
        value: [good, bad]
    steps:
      - id: check
        run: |
          if [ '${{ matrix.value }}' = bad ]; then sleep 1; exit 7; fi
          echo MATRIX_GOOD
"""
            matrix_id=create('pipelines',dict(actions_body,name='Matrix status',definition=matrix_workflow,executor_bindings=[],graph_layout={}))
            matrix_run=trigger(matrix_id)['id'];all_runs.append(matrix_run)
            matrix_result=done(matrix_run)
            check('matrix failure is reflected in job and step status',matrix_result['state']=='failed' and matrix_result['steps'][0]['state']=='failed',str(matrix_result['steps']))

            for target,label in [(runner,'runner'),(ssh,'ssh')]:
                cancel_workflow="name: cancel\non: workflow_dispatch\njobs:\n  hold:\n    runs-on: self-hosted\n    steps:\n      - run: sleep 120 & child=$!; echo ACTIONS_CHILD_PID=$child; wait\n"
                cancel_id=create('pipelines',dict(actions_body,name='Cancel Actions '+label,definition=cancel_workflow,executor_bindings=[],target_ref=target,graph_layout={}))
                cancel_run=trigger(cancel_id)['id'];all_runs.append(cancel_run)
                def live_pid():
                    text=''.join(item['chunk'] for item in logs(cancel_run))
                    import re
                    match=re.search(r'\[hold\] ACTIONS_CHILD_PID=(\d+)',text)
                    return int(match.group(1)) if match else None
                child=eventually(live_pid)
                check(label+' Actions logs arrive while command is running',detail(cancel_run)['state']=='running')
                api(f'/workspaces/{workspace_ops}/pipeline-runs/'+cancel_run+'/cancellations',method='POST')
                cancelled=done(cancel_run)
                check(label+' Actions cancellation waits for terminal job state',cancelled['state']=='cancelled' and all(j['state'] not in ('queued','running') for j in cancelled['jobs']))
                if label=='runner':
                    try:os.kill(child,0);alive=True
                    except ProcessLookupError:alive=False
                else:
                    alive=subprocess.run(['docker','exec',name,'sh','-c',f'kill -0 {child} 2>/dev/null'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL).returncode==0
                check(label+' Actions cancellation actually stops descendant',not alive)

        # New path: provider connection -> choose visible repo in build -> real private checkout/build.
        for provider in ['github','gitlab','gitee','gitea','codeup']:
            connection=api(f'/workspaces/{workspace_ops}/repository-providers/'+provider+'/connections',{'token':secret,'username':'connected-git-user','base_url':f'http://127.0.0.1:{git_port}','api_url':f'http://127.0.0.1:{git_port}','organization':'fixture'})
            selected=connection['items'][0]
            selection=dict(selected,provider=provider,credential_id=connection['credential_id'])
            no_checkout={'workdir':root_dir+'/binding-{{run}}','steps':[{'name':'binding','run':'true'}]}
            bound=create('pipelines',{'name':'Connected binding '+provider,'target_kind':'host','target_ref':runner,'repository_selection':selection,'definition':json.dumps(no_checkout)})
            bound_repo=api(f'/workspaces/{workspace_ops}/pipelines/'+bound)['repository_id']
            check(provider+' pipeline materializes connected repository without a separate create',bound_repo!='0')
            definition={'workdir':root_dir+'/connected-{{run}}','steps':[{'name':'Checkout','checkout':True,'timeout_seconds':30},{'name':'Build checked-in script','run':'sh build.sh'}],'artifacts':['output/result.txt']}
            for kind, host in [('runner',runner),('ssh',ssh)]:
                pid=create('pipelines',{'name':'Connected '+provider+' '+kind,'target_kind':'host','target_ref':host,'repository_selection':selection,'definition':json.dumps(definition)})
                check(provider+' '+kind+' pipeline reuses exact repository binding',api(f'/workspaces/{workspace_ops}/pipelines/'+pid)['repository_id']==bound_repo)
                rid=trigger(pid)['id'];all_runs.append(rid)
                result=done(rid)
                check(provider+' '+kind+' actual private checkout and build succeeds',result['state']=='succeeded',str(result['steps']))
                payload=local_or_ssh(kind,'cat '+root_dir+'/connected-'+str(result['number'])+'/output/result.txt')
                check(provider+' '+kind+' build output comes from selected Git commit',payload=='local-private-repository\n'+commit+'\n' and len(result['artifacts'])==1)
                failed=trigger(pid,values={'branch':'missing-fixture-branch'})['id'];all_runs.append(failed)
                bad=done(failed)
                check(provider+' '+kind+' failed checkout prevents build',bad['state']=='failed' and bad['steps'][0]['state']=='failed' and bad['steps'][1]['state']=='skipped')


        # Atomic source binding: validation/stale writes never leave orphan repositories.
        counts=lambda: api(f'/workspaces/{workspace_ops}/repositories')['total']
        before=counts()
        selection=dict(selection,name='Never materialized',url=repo_url+'-not-created')
        source_body={'name':'Invalid bound build','target_kind':'host','target_ref':runner,'repository_selection':selection,'definition':'{}'}
        api(f'/workspaces/{workspace_ops}/pipelines',source_body,status=400)
        check('invalid pipeline rolls back newly bound repository',counts()==before)
        existing=api(f'/workspaces/{workspace_ops}/pipelines/'+pid)
        api(f'/workspaces/{workspace_ops}/pipelines/'+pid,dict(existing,version=0,repository_selection=selection),method='PATCH',status=409)
        check('stale pipeline update creates no repository',counts()==before)
        foreign=create('hosts',{'name':'foreign-runner','connection':'runner'},'other')
        api(f'/workspaces/{workspace_other}/pipelines',dict(source_body,target_ref=foreign,definition=json.dumps(definition)),status=400)
        check('cross-workspace platform selection rejected',api(f'/workspaces/{workspace_other}/repositories')['total']==0)
        api(f'/workspaces/{workspace_ops}/pipelines',{'name':'No source checkout','target_kind':'host','target_ref':runner,'definition':json.dumps(definition)},status=400)
        invalid_credential=create('credentials',{'name':'Revoked checkout credential','kind':'password','username':username,'secret':'invalid-fixture-token'})
        invalid_repo=create('repositories',{'name':'Revoked checkout repository','url':repo_url,'credential_id':invalid_credential,'default_branch':'main'})
        for kind, host in [('runner',runner),('ssh',ssh)]:
            body={'name':'Checkout edge '+kind,'target_kind':'host','target_ref':host,'repository_id':repo_id,'definition':json.dumps(definition)}
            rejected=create('pipelines',dict(body,name='Invalid checkout credential '+kind,repository_id=invalid_repo))
            rejected_run=trigger(rejected)['id'];all_runs.append(rejected_run)
            rejected_result=done(rejected_run)
            check(kind+' invalid Git credential fails checkout and skips build',rejected_result['state']=='failed' and rejected_result['steps'][1]['state']=='skipped')
            edge=create('pipelines',body)
            rid=trigger(edge,values={'commit':commit,'branch':'missing-branch-ignored-for-commit'})['id'];all_runs.append(rid)
            check(kind+' checkout explicit commit succeeds',done(rid)['state']=='succeeded')
            for value in ["main; touch INJECTED", "$(touch INJECTED)", "-c core.sshCommand=touch"]:
                rid=trigger(edge,values={'branch':value})['id'];all_runs.append(rid)
                failed=done(rid)
                check(kind+' shell-sensitive branch is treated as data',failed['state']=='failed' and failed['steps'][1]['state']=='skipped')
                check(kind+' branch did not execute shell code',local_or_ssh(kind,'test ! -e '+root_dir+'/connected-'+str(failed['number'])+'/INJECTED && echo safe').strip()=='safe')
            occupied=root_dir+'/occupied-'+kind
            local_or_ssh(kind,'mkdir -p '+occupied+' && echo preserved > '+occupied+'/keep')
            busy=dict(definition,workdir=occupied)
            occupied_id=create('pipelines',dict(body,name='Nonempty workdir '+kind,definition=json.dumps(busy)))
            rid=trigger(occupied_id)['id'];all_runs.append(rid)
            check(kind+' nonempty checkout fails without deleting data',done(rid)['state']=='failed' and local_or_ssh(kind,'cat '+occupied+'/keep').strip()=='preserved')

        # Managed build variables must be consumed, not merely editable in CRUD.
        global_var=create('variables',{'name':'build-token','scope':'global','kind':'secret','value':'global-build-secret'})
        build_var=create('variables',{'name':'build-token','scope':'build','kind':'secret','value':'module-build-secret'})
        def pipeline_limit(value):
            current=api('/platform/settings/1', client=platform_opener)
            api('/platform/settings/1', {
                'version':current['version'],
                'registration_enabled':current['registration_enabled'],
                'public_url':current.get('public_url'),
                'preview_domain':current.get('preview_domain'),
                'resource_limits':{'pipeline_concurrent_runs':value},
            }, method='PATCH', client=platform_opener)
        for kind, host in [('runner',runner),('ssh',ssh)]:
            value='build-secret-'+uuid.uuid4().hex+"' $HOME {{run}}\nsecond-line"
            variable_secrets.append(value)
            variable_secrets.append(value.split('\n')[0])
            # Check value through a digest: no secret literal appears in commands.
            import hashlib
            digest=hashlib.sha256(value.encode()).hexdigest()
            build=pipeline(host,[{'name':'variables','run':f'test "$(printf %s "$TOKEN" | python3 -c \'import sys,hashlib;print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())\' )" = {digest}; result=$?; printf "%s" "$TOKEN"; printf "%s" "$TOKEN" >&2; exit $result'}])
            object_var=create('variables',{'name':'build-token','scope':'build','scope_ref':build,'kind':'secret','value':value})
            definition=json.loads(api(f'/workspaces/{workspace_ops}/pipelines/'+build)['definition'])
            definition['jobs']['build']['env']['TOKEN']="${{ secrets['build-token'] }}"
            row=api(f'/workspaces/{workspace_ops}/pipelines/'+build); row['definition']=json.dumps(definition)
            api(f'/workspaces/{workspace_ops}/pipelines/'+build,row,method='PATCH')
            marker=root_dir+'/variables-'+kind
            # Default capacity is unlimited. Explicitly queue behind one active run.
            previous_limit=api('/platform/settings/1', client=platform_opener)['resource_limits']['pipeline_concurrent_runs']
            pipeline_limit(1)
            try:
                blocker=pipeline(host,[{'name':'hold queue','run':f'mkdir -p {root_dir}; touch {marker}-entered; while [ ! -f {marker}-release ]; do sleep 0.1; done'}])
                blocked=trigger(blocker)['id']; all_runs.append(blocked)
                eventually(lambda: local_or_ssh(kind, f'if [ -f {marker}-entered ]; then echo yes; fi').strip()=='yes')
                rid=trigger(build)['id']; all_runs.append(rid)
                check(kind+' variable run waits in queue',detail(rid)['state']=='queued')
                rotated=api(f'/workspaces/{workspace_ops}/variables/'+object_var); rotated['value']='rotated-'+kind
                api(f'/workspaces/{workspace_ops}/variables/'+object_var,rotated,method='PATCH')
                local_or_ssh(kind,f'touch {marker}-release')
                done(blocked)
            finally:
                pipeline_limit(previous_limit)
            result=done(rid); output=''.join(v['chunk'] for v in logs(rid))
            check(kind+' managed variables prefer pipeline scope and preserve literal bytes',result['state']=='succeeded')
            # Secrets delivered to the worker are masked there as "***" (GitHub's
            # mask); anything else is redacted by the server as "[REDACTED]".
            check(kind+' managed variables redact stdout/stderr before storage',value not in output and value.split('\n')[0] not in output and ('[REDACTED]' in output or '***' in output))
            check(kind+' variable provenance records scope and original version',result['variables'][0]['scope_ref']==build and result['variables'][0]['version']==1)
            check(kind+' run API never exposes encrypted or plaintext variable snapshots','variable_snapshot' not in json.dumps(result) and value not in json.dumps(result))
            api(f'/workspaces/{workspace_ops}/variables/'+object_var,method='DELETE',status=409)
            check(kind+' referenced build variable cannot be deleted',True)
            # The captured value is encrypted at rest, not embedded in the run definition.
            if not os.environ.get('FERRY_TEST_DATABASE_URL'):
                import sqlite3
                dbfiles=list((work/'data').glob('*.sqlite'))
                assert len(dbfiles)==1,dbfiles
                with sqlite3.connect(dbfiles[0]) as db:
                    saved=db.execute('SELECT definition, variable_snapshot FROM pipeline_runs WHERE id=?',(int(rid),)).fetchone()
                check(kind+' history keeps encrypted variable snapshot',bool(saved[1]) and value not in ''.join(saved))
            definition['jobs']['build']['env']['TOKEN']="${{ secrets['missing-token'] }}"
            definition['jobs']['build']['steps']=[{'name':'undefined variable','run':'test -z "$TOKEN"','shell':'sh'}]
            row=api(f'/workspaces/{workspace_ops}/pipelines/'+build); row['definition']=json.dumps(definition)
            api(f'/workspaces/{workspace_ops}/pipelines/'+build,row,method='PATCH')
            undefined=trigger(build)['id'];all_runs.append(undefined)
            check(kind+' undefined Actions secret resolves to empty string',done(undefined)['state']=='succeeded')
            api(f'/workspaces/{workspace_ops}/variables/'+object_var,method='DELETE',status=204)
            # Definition ACLs also govern historical logs. Capture bytes while
            # the definition still exists so the later secret scan covers them.
            for run_id in [rid, undefined]:
                deleted_run_logs[run_id] = logs(run_id)
            api(f'/workspaces/{workspace_ops}/pipelines/'+build,method='DELETE',status=204)
        api(f'/workspaces/{workspace_ops}/variables/'+build_var,method='DELETE',status=204)
        api(f'/workspaces/{workspace_ops}/variables/'+global_var,method='DELETE',status=204)

        # Keep each credential process observable long enough for ps sampling.
        # The old ASKPASS path includes the username in Git's password-prompt argv.
        # Git's ! prefix marks a shell helper. Decode its quoted executable path
        # before wrapping the file; the configuration value itself is not a path.
        helper_path = '''helper=$(python3 -c 'import os, shlex; value=os.environ.get("GIT_CONFIG_VALUE_1") or os.environ["GIT_ASKPASS"]; print(shlex.split(value[1:])[0] if value.startswith("!") else value)')'''
        success_steps = [
            {'name': 'clone', 'run': 'set -e; ' + helper_path + '; mv "$helper" "$helper.real"; printf \'#!/bin/sh\\nsleep 0.5\\nexec "%s.real" "$@"\\n\' "$helper" > "$helper"; chmod 700 "$helper"; git clone --depth 1 -b {{branch}} {{repo_url}} .; echo CLONE_OK; sleep 1'},
            {'name': 'build {{run}}', 'run': 'set -e; test "$BUILD_VALUE" = "env-main-{{run}}" && cat payload.txt && test "$(git rev-parse HEAD)" = "{{commit}}" && git rev-parse HEAD && printf "BUILD_OK\\n"; printf "BUILD_STDERR\\n" >&2'}]
        for kind, host in [('runner', runner), ('ssh', ssh)]:
            print('== ' + kind, flush=True)
            pid = pipeline(host, success_steps, artifacts=["payload.txt"])
            run = trigger(pid, values={'branch': 'main', 'commit': commit}); rid = run['id']; all_runs.append(rid)
            row = done(rid); entries = logs(rid); text = ''.join(i['chunk'] for i in entries)
            if row['state'] != 'succeeded':
                print(text, flush=True)
            successful.append(text)
            check(f'{2 if kind == "runner" else 3} {kind} two steps succeed',
                  row['state'] == 'succeeded' and [s['state'] for s in row['steps']] == ['succeeded'] * 2,
                  f"state={row['state']}, steps={[s['state'] for s in row['steps']]}")
            check(f'1 {kind} authenticated clone contains actual Git commit', commit in text and 'local-private-repository' in text)
            check(f'{kind} complete ordered stdout/stderr and incremental cursor',
                  all(t in text for t in ['CLONE_OK', 'BUILD_OK', 'BUILD_STDERR'])
                  and [i['seq'] for i in entries] == list(range(1, len(entries) + 1))
                  and [i['step_index'] for i in entries if i['step_index']>=0] == sorted(i['step_index'] for i in entries if i['step_index']>=0),
                  f"seq={[i['seq'] for i in entries]}")
            check(f'{kind} workdir and env applied', local_or_ssh(kind, f'cat {root_dir}/{run["number"]}/payload.txt').strip() == 'local-private-repository')
            artifacts = row['artifacts']
            check(kind+' successful build archives declared output with content hash', len(artifacts)==1 and artifacts[0]['path'].endswith('.zip') and len(artifacts[0]['sha256'])==64)
            artifact=artifacts[0]
            check(kind+' run detail names its pipeline, target host and trigger user',
                  row['pipeline_name'] == api(f'/workspaces/{workspace_ops}/pipelines/'+row['pipeline_id'])['name'] and row['triggered_by_name'] == 'test'
                  and (row['host_id'] == '0' or row['host_name'] == api(f'/workspaces/{workspace_ops}/nodes/'+row['host_id'])['name']))
            listed=api(f'/workspaces/{workspace_ops}/pipeline-artifacts?run_id='+row['id'])['items']
            check(kind+' artifact list names the pipeline and run number', [(a['pipeline_name'], a['run_number']) for a in listed] == [(row['pipeline_name'], row['number'])])
            with opener.open(base+f'/workspaces/{workspace_ops}/pipeline-artifacts/'+artifact['id']+'/content') as response:
                archived=response.read()
            import hashlib
            check(kind+' artifact download matches original bytes and sha256', zipfile.ZipFile(io.BytesIO(archived)).read('payload.txt').strip()==b'local-private-repository' and hashlib.sha256(archived).hexdigest()==artifact['sha256'] and len(archived)==artifact['size'])
            local_or_ssh(kind, f"printf changed > {root_dir}/{run['number']}/payload.txt")
            with opener.open(base+f'/workspaces/{workspace_ops}/pipeline-artifacts/'+artifact['id']+'/content') as response:
                check(kind+' archived output is independent of mutable build directory', response.read()==archived)
            missing=trigger(pipeline(host,[{'name':'build','run':'true'}],artifacts=['missing.bin']))['id']; all_runs.append(missing)
            missing_row=done(missing)
            check(kind+' missing declared artifact fails the build without publishing partial output',missing_row['state']=='failed' and missing_row['artifacts']==[])
            bad_credential = create('credentials', {'name': 'denied-'+kind, 'kind': 'password', 'username': username, 'secret': secret+'-wrong'})
            bad_repository = create('repositories', {'name': 'denied-'+kind, 'url': repo_url, 'credential_id': bad_credential})
            denied = trigger(pipeline(host, success_steps, repo=bad_repository))['id']; all_runs.append(denied)
            rejected = done(denied)
            check(kind+' invalid credentials fail without interactive fallback', rejected['state']=='failed' and rejected['steps'][0]['state']=='failed')

            # Deliberately echo the password on both streams from FILE contents;
            # the test itself never injects it into any command's argv.
            leak_steps = [{'name': 'redaction', 'run': helper_path + '; d=$(dirname "$helper"); cat "$d/password"; cat "$d/password" >&2; stat -c %a "$d/password" 2>/dev/null || stat -f %Lp "$d/password"; sleep 1; exit 7'},
                          {'name': 'must skip', 'run': 'echo SHOULD_NOT_RUN; touch forbidden'}]
            # Converted legacy steps retain their exact exit status, unlike a
            # native Actions workflow whose result contract has no exit code.
            legacy_failure=create('pipelines', {'name':'Legacy failure '+kind,'target_kind':'host','target_ref':host,
                'repository_id':repo_id,'definition':json.dumps({'workdir':root_dir+'/{{run}}','steps':leak_steps})})
            check(kind+' legacy failure fixture converts on write',api(f'/workspaces/{workspace_ops}/pipelines/'+legacy_failure)['definition_format']=='github-actions')
            rid = trigger(legacy_failure)['id']; all_runs.append(rid)
            row = done(rid); text = ''.join(i['chunk'] for i in logs(rid))
            check(f'4 {kind} failure stops next step', row['state'] == 'failed' and
                  [s['state'] for s in row['steps']] == ['failed', 'skipped'] and row['steps'][0]['exit_code'] == 7
                  and 'SHOULD_NOT_RUN' not in text,
                  f"state={row['state']}, steps={[s['state'] for s in row['steps']]}, exit={row['steps'][0]['exit_code']}")
            check(f'4 {kind} skipped command has no side effect', local_or_ssh(kind, f'if [ -e {root_dir}/{row["number"]}/forbidden ]; then echo present; else echo absent; fi').strip() == 'absent')
            check(f'7 {kind} failed stdout/stderr redacted and credential mode 600',
                  secret not in text and text.count('[REDACTED]') >= 2 and '600' in text)
            rid = trigger(pipeline(host, [{'name': 'timeout', 'run': 'sleep 90', 'timeout_seconds': 1},
                                          {'name': 'skip', 'run': 'echo SHOULD_NOT_RUN'}]))['id']; all_runs.append(rid)
            started=time.monotonic()
            row = done(rid,seconds=85)
            check(f'5 {kind} second timeout rounds up to one Actions minute',time.monotonic()-started>=55)
            check(f'5 {kind} timeout distinct from ordinary failure', row['state'] == 'failed' and
                  # As on GitHub, a step past timeout-minutes fails; unlike an
                  # ordinary failure it has no exit status (the run lasted the full minute).
                  [s['state'] for s in row['steps']] == ['failed', 'skipped'] and row['steps'][0]['exit_code'] is None,
                  f"state={row['state']}, step={row['steps'][0]['state']}, exit={row['steps'][0]['exit_code']}")
            rid = trigger(pipeline(host, [{'name': 'cancel', 'run': 'echo started; sleep 5'},
                                          {'name': 'skip', 'run': 'echo SHOULD_NOT_RUN'}]))['id']; all_runs.append(rid)
            eventually(lambda: detail(rid)['steps'][0]['state'] == 'running')
            time.sleep(.4)
            api(f'/workspaces/{workspace_ops}/pipeline-runs/{rid}/cancellations', method='POST')
            row = done(rid)
            check(f'6 {kind} running cancellation', row['state'] == 'cancelled' and
                  [s['state'] for s in row['steps']] == ['cancelled', 'skipped'],
                  f"state={row['state']}, steps={[s['state'] for s in row['steps']]}")
            # Synchronize on a following run: final cancel state can precede cleanup.
            rid = trigger(pipeline(host, [{'name': 'barrier', 'run': 'true'}]))['id']; all_runs.append(rid)
            done(rid)
            check(f'7 {kind} temporary credential directories removed after success/failure/timeout/cancel',
                  local_or_ssh(kind, 'find /tmp -maxdepth 1 -name "pipeline-credentials-*" -type d') == '')
        check('3 runner and SSH Git/build results match', all(all(marker in text for marker in [commit, 'CLONE_OK', 'BUILD_OK', 'BUILD_STDERR']) for text in successful))
        grouped = pipeline(group, [{'name': 'group {{run}}', 'run': 'echo GROUP_OK'}], target_kind='host-group')
        selected = trigger(grouped); all_runs.append(selected['id'])
        row = done(selected['id'])
        check('group chooses one online host and snapshots it', row['state'] == 'succeeded' and row['host_id'] == runner
              and row['steps'][0]['name'].split(' / ', 1)[-1] == 'group ' + str(row['number']), 'selected runner; expanded step name')
        empty_group = create('host-groups', {'name': 'empty'})
        empty = pipeline(empty_group, [{'name': 'empty', 'run': 'true'}], target_kind='host-group')
        api(f'/workspaces/{workspace_ops}/pipelines/' + empty + '/runs', method='POST', status=400)
        check('empty group refuses execution', True, 'HTTP 400')
        pid = pipeline(runner, [{'name': 'number', 'run': 'true'}])
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            runs = list(pool.map(lambda _: trigger(pid), range(4)))
        all_runs.extend(r['id'] for r in runs)
        check('concurrent workspace sequence allocation', len({r['number'] for r in runs}) == 4,
              f"numbers={sorted(r['number'] for r in runs)}")
        for r in runs:
            done(r['id'])
        # Chunk boundary and cursor coverage use > 200 fragments, forcing pagination.
        rid = trigger(pipeline(runner, [{'name': 'large log', 'run': "python3 -c 'print(\"界\" * 300000)'"}] * 4))['id']
        all_runs.append(rid); done(rid); entries = logs(rid)
        check('large UTF-8 logs chunked and paginated without loss', len(entries) > 200 and
              ''.join(line+'\n' for line in re.findall(r'(?m)^\[build\] (界+)\n', ''.join(i['chunk'] for i in entries))) == ('界' * 300000 + '\n') * 4, f'chunks={len(entries)}')
        other_host = create('hosts', {'name': 'other-host', 'connection': 'runner'}, 'other')
        other_repo = create('repositories', {'name': 'other-repo', 'url': repo_url}, 'other')
        definition = json.dumps({'workdir': '/tmp/test', 'steps': [{'name': 'test', 'run': 'true'}]})
        for label, target, repo in [('repository', runner, other_repo), ('host', other_host, repo_id)]:
            body = {'name': 'cross', 'definition': definition, 'target_kind': 'host', 'target_ref': target, 'repository_id': repo}
            response = api(f'/workspaces/{workspace_ops}/pipelines', body, status=400)
            check(f'8 cross-workspace {label} refused', '当前工作空间' in response['error'], 'HTTP 400')
        for suffix, method in [('', 'GET'), ('/logs?after=0', 'GET'), ('/cancellations', 'POST')]:
            api(f'/workspaces/{workspace_other}/pipeline-runs/' + all_runs[0] + suffix, method=method, status=404)
            check('run scope isolation ' + method + suffix, True, 'HTTP 404')
        own = pipeline(other_host, [{'name': 'other', 'run': 'true'}], ws='other', repo=other_repo)
        foreign = trigger(own, 'other')
        check('workspace numbering starts independently', foreign['number'] == 1, f'number={foreign["number"]}')
        history = api(f'/workspaces/{workspace_ops}/pipeline-runs?state=succeeded&sort=-number&page_size=2')
        check('history shared list envelope/filter/order', len(history['items']) == 2 and history['page_size'] == 2
              and history['items'][0]['number'] > history['items'][1]['number'])
        check('run list names the pipeline and the trigger user next to their IDs',
              all(item['pipeline_name'] == api(f'/workspaces/{workspace_ops}/pipelines/'+item['pipeline_id'])['name']
                  and item['triggered_by_name'] == 'test' for item in history['items']))
        sample_stop.set(); sampler.join(10)
        check('7 process sampler executed on both real hosts', not sample_errors and
              all(len(v) >= 10 for v in samples.values()), f"samples={ {k: len(v) for k,v in samples.items()} }")
        for kind, data in samples.items():
            joined = '\n'.join(data)
            check(f'7 {kind} target ps contains no credential plaintext', secret not in joined and username not in joined and all(value not in joined for value in variable_secrets)
                  and ('/workflow/' in joined or '/step' in joined), f'samples={len(data)}, observed step argv={"/workflow/" in joined or "/step" in joined}, username absent={username not in joined}, password absent={secret not in joined}')
        activity = json.dumps(api(f'/workspaces/{workspace_ops}/activity?page_size=200'))
        all_text = ''.join(i['chunk'] for rid in all_runs
                           for i in (deleted_run_logs[rid] if rid in deleted_run_logs else logs(rid)))
        check('7 all stored logs and activity omit credential plaintext',
              all(value not in text for value in [secret, username, *variable_secrets] for text in [activity, all_text]))
        check('server log contains no credential plaintext', secret not in (work / 'server.log').read_text())
        # A real in-flight command must finish before the owned server exits.
        # File barriers keep this deterministic instead of relying on command timing.
        for kind, host in [('runner', runner), ('ssh', ssh)]:
            marker = root_dir + '/drain-' + kind
            rid = trigger(pipeline(host, [{'name': 'drain', 'run':
                f'touch {marker}.started; while [ ! -f {marker}.release ]; do sleep 0.1; done; echo DRAIN_COMPLETED'}, {'name': 'after drain', 'run': 'echo NEXT_STEP_COMPLETED'}]))['id']
            eventually(lambda: local_or_ssh(kind, f'test -f {marker}.started && echo ready || true').strip() == 'ready')
            server.stdin.close()
            def stopped_accepting():
                try:
                    api('/me')
                    return False
                except AssertionError as error:
                    return 'HTTP 503' in str(error)
            eventually(stopped_accepting)
            check(kind + ' drain waits for active work', server.poll() is None)
            check(kind + ' drain keeps the process reported as alive', api('/status')['ok'])
            local_or_ssh(kind, f'touch {marker}.release')
            check(kind + ' graceful server exit', server.wait(timeout=45) == 0)
            server = launch(['target/debug/ferry-server', '--desktop-control'], 'server-restart-' + kind + '.log', env)
            def restarted():
                try: return api('/status')['ok']
                except OSError: return False
            eventually(restarted)
            row = detail(rid)
            check(kind + ' active run persisted as succeeded after restart', row['state'] == 'succeeded'
                  and all(marker in ''.join(i['chunk'] for i in logs(rid)) for marker in ['DRAIN_COMPLETED', 'NEXT_STEP_COMPLETED']))
        if os.environ.get('FERRY_TEST_ACTIONS') == '1':
            restart_workflow = "name: interrupted\non: workflow_dispatch\njobs:\n  hold:\n    runs-on: self-hosted\n    steps:\n      - run: echo RESTART_RUNNING; sleep 120\n  later:\n    needs: hold\n    runs-on: self-hosted\n    steps:\n      - run: echo SHOULD_NOT_RUN\n"
            restart_id = create('pipelines', dict(actions_body, name='Interrupted Actions', definition=restart_workflow, executor_bindings=[], graph_layout={}))
            def runner_reconnected():
                try:
                    return api(f'/workspaces/{workspace_ops}/nodes/'+runner+'/connection-tests', method='POST')['ok']
                except AssertionError:
                    return False
            eventually(runner_reconnected)
            interrupted = trigger(restart_id)['id']
            def restart_started():
                output = ''.join(item['chunk'] for item in logs(interrupted))
                assert detail(interrupted)['state'] not in ('failed', 'cancelled'), output
                return 'RESTART_RUNNING' in output
            eventually(restart_started)
            server.kill()
            server.wait(timeout=10)
            server = launch(['target/debug/ferry-server', '--desktop-control'], 'server-actions-recovery.log', env)
            eventually(restarted)
            recovered = done(interrupted)
            states = [job['state'] for job in recovered['jobs']]
            check('restart finalizes interrupted Actions jobs and skips queued jobs', recovered['state']=='failed' and sorted(states)==['failed', 'skipped'], str(states))
        # A real read-only membership exercises permission gates, not a mock Scope.
        owner_opener = opener
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
        api('/users', {'email': 'viewer@example.invalid', 'password': 'correct-horse-battery', 'name': 'viewer'})
        api('/workspace-memberships', {'code': workspace['join_code']})
        viewer_id = api('/me')['user']['id']
        viewed_run = all_runs[0]
        check('workspace read permission alone does not expose private runs',
              api(f'/workspaces/{workspace_ops}/pipeline-runs')['total'] == 0)
        api(f'/workspaces/{workspace_ops}/pipeline-runs/{viewed_run}', status=403)
        viewer_opener = opener
        opener = owner_opener
        viewed_pipeline = detail(viewed_run)['pipeline_id']
        api(f'/workspaces/{workspace_ops}/pipelines/{viewed_pipeline}/acl',
            {'user_id': viewer_id, 'role': 'view'}, status=201)
        opener = viewer_opener
        for suffix in ['', '/' + all_runs[0], '/' + all_runs[0] + '/logs?after=0']:
            api(f'/workspaces/{workspace_ops}/pipeline-runs' + suffix)
            check('read-only user can read run ' + suffix, True, 'HTTP 200')
        api(f'/workspaces/{workspace_ops}/pipelines/' + pid + '/runs', method='POST', status=403)
        check('trigger requires pipelines.run', True, 'HTTP 403')
        api(f'/workspaces/{workspace_ops}/pipeline-runs/' + all_runs[0] + '/cancellations', method='POST', status=403)
        check('cancel requires pipelines.run', True, 'HTTP 403')
        check('minimum acceptance check count', CHECKS >= 39, f'checks={CHECKS + 1}, minimum=40')
        print(f'\n{CHECKS - len(FAILURES)} passed, {len(FAILURES)} failed, 0 skipped', flush=True)
        return 1 if FAILURES else 0
    finally:
        sample_stop.set()
        if sampler:
            sampler.join(10)
        for p in reversed(processes):
            p.terminate()
        for p in reversed(processes):
            try:
                p.wait(timeout=20)
            except subprocess.TimeoutExpired:
                p.kill(); p.wait()
        for f in files:
            f.close()
        subprocess.run(['docker', 'rm', '-f', name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        shutil.rmtree(root_dir, ignore_errors=True)
        # Failures retain private diagnostic files; no secrets printed to console.
        if FAILURES or __import__('sys').exc_info()[0] is not None:
            print('diagnostics: ' + str(work))
        else:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == '__main__':
    raise SystemExit(main())
