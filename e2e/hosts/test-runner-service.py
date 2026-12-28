#!/usr/bin/env python3
"""Native service acceptance. Uses a uniquely named service; preserves no test services.
macOS uses a per-user LaunchAgent. Linux and Windows require service-install privileges,
except RUNNER_TEST_USER_SERVICE=1 on Windows, which tests the unprivileged current-user task.
Run after cargo build -p ferry-server -p ferry-runner.
"""
import json, os, platform, re, signal, socket, sqlite3, subprocess, sys, tempfile, time, urllib.request, http.cookiejar

sys.stdout.reconfigure(encoding="utf-8", errors="backslashreplace")
sys.stderr.reconfigure(encoding="utf-8", errors="backslashreplace")
from pathlib import Path
from contextlib import closing

runner = Path(os.environ.get('RUNNER_BINARY', 'target/debug/ferry-runner' + ('.exe' if os.name == 'nt' else ''))).resolve()
server_binary = Path(os.environ.get('FERRY_BINARY', 'target/debug/ferry-server' + ('.exe' if os.name == 'nt' else ''))).resolve()
def interrupted(signum, frame):
    raise TimeoutError('native acceptance exceeded its deadline')
if os.name != 'nt': signal.signal(signal.SIGTERM, interrupted)
system = platform.system()
name = 'ferry-runner-test-' + str(os.getpid())
windows_user = system == 'Windows' and os.environ.get('RUNNER_TEST_USER_SERVICE') == '1'
# RUNNER_TEST_CROSS_VERSION=1: RUNNER_BINARY is a previous release; stop after its
# own updater has activated the candidate built from this source.
cross_version = os.environ.get('RUNNER_TEST_CROSS_VERSION') == '1'
release_version = os.environ.get('RUNNER_RELEASE_VERSION')
class ServiceAcceptanceDone(Exception):
    pass
user = ['--user'] if windows_user or system == 'Darwin' and not os.environ.get('RUNNER_TEST_SYSTEM_SERVICE') else []

def command(*args, check=True):
    # Rust emits UTF-8; native service tools can emit a legacy code page.
    # Preserve undecodable bytes in diagnostics instead of losing stderr.
    result = subprocess.run([str(a) for a in args], capture_output=True,
                            text=True, encoding='utf-8', errors='backslashreplace', timeout=90,
                            **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name == 'nt' else {}))
    if check: assert result.returncode == 0, (args, result.stdout, result.stderr)
    return result

def service(action, *args, check=True):
    return command(runner, 'service', action, '--name', name, *user, *args, check=check)

def wait(test, label, seconds=35):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = test()
        if value: return value
        time.sleep(.15)
    raise AssertionError(label)

def pid():
    if system == 'Darwin':
        text = command('launchctl', 'print', f'gui/{os.getuid()}/{name}' if user else f'system/{name}', check=False).stdout
        found = re.search(r'\bpid = (\d+)', text)
    elif system == 'Linux':
        text = command('systemctl', 'show', name, '--property=MainPID', check=False).stdout
        found = re.search(r'MainPID=(\d+)', text)
    elif windows_user:
        # The task keeper restarts this supervisor, as SCM restarts the service.
        return supervisors()[0] if supervisors() else 0
    else:
        text = command('sc.exe', 'queryex', name, check=False).stdout
        found = re.search(r'PID\s*:\s*(\d+)', text)
    return int(found[1]) if found else 0

def processes():
    script = "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine | ConvertTo-Json -Compress"
    rows = json.loads(command('powershell.exe', '-NoProfile', '-NonInteractive', '-Command', script).stdout or '[]')
    return [row for row in rows if row.get('CommandLine')]

def supervisors():
    return [row['ProcessId'] for row in processes()
            if 'service supervise' in row['CommandLine'] and f'--name {name}' in row['CommandLine']]

def freeze_worker(supervisor):
    """Suspend the worker, so that the supervisor waits for it without end."""
    if os.name != 'nt':
        worker = int(command('pgrep', '-P', str(supervisor)).stdout.split()[0])
        os.kill(worker, signal.SIGSTOP)
        return
    import ctypes
    worker = next(row['ProcessId'] for row in processes()
                  if row['ParentProcessId'] == supervisor and 'service worker' in row['CommandLine'])
    kernel, native = ctypes.WinDLL('kernel32', use_last_error=True), ctypes.WinDLL('ntdll')
    kernel.OpenProcess.restype = ctypes.c_void_p
    # A LocalSystem worker can be opened only with the debug privilege.
    native.RtlAdjustPrivilege(20, 1, 0, ctypes.byref(ctypes.c_ubyte()))
    handle = kernel.OpenProcess(0x0800, False, worker)
    assert handle, ('open worker', ctypes.get_last_error())
    assert native.NtSuspendProcess(ctypes.c_void_p(handle)) == 0
    kernel.CloseHandle(ctypes.c_void_p(handle))

def visible_agent_windows():
    """Visible top-level windows owned by the agent tree or its console host."""
    import ctypes
    from ctypes import wintypes
    rows = processes()
    agent = {row['ProcessId'] for row in rows if f'--name {name}' in row['CommandLine']}
    agent |= {row['ParentProcessId'] for row in rows if row['ProcessId'] in agent}
    found = []
    user32 = ctypes.windll.user32
    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if user32.IsWindowVisible(hwnd) and owner.value in agent:
            found.append(owner.value)
        return True
    user32.EnumWindows(each, 0)
    return found

# Hosted Windows runners grant other accounts write access to their Temp tree.
# A privileged service must live under an administrator-controlled parent.
with tempfile.TemporaryDirectory(prefix='runner-service-',
                                 dir=os.environ['LOCALAPPDATA'] if windows_user else os.environ['ProgramFiles'] if system == 'Windows' else None) as tmp:
    root = Path(tmp)
    state = root/'state with spaces'
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    origin = f'http://127.0.0.1:{port}'
    env = dict(os.environ, FERRY_DATA_DIR=str(root/'server'), FERRY_BIND=f'127.0.0.1:{port}')
    if os.environ.get('RUNNER_TEST_ACTIONS') == '1':
        # Upgrade fixtures copy the server away from its bundled workers.
        env['ACTIONS_WORKER_DIR'] = str(Path(os.environ.get('ACTIONS_WORKER_DIR', 'target/debug/actions-workers')).resolve())
        worker_os = {'Linux':'linux', 'Darwin':'darwin', 'Windows':'windows'}[system]
        worker_arch = {'x86_64':'amd64', 'AMD64':'amd64', 'aarch64':'arm64', 'arm64':'arm64'}[platform.machine()]
        worker = Path(env['ACTIONS_WORKER_DIR']) / f'actions-worker-{worker_os}-{worker_arch}{".exe" if os.name == "nt" else ""}'
        assert worker.is_file(), f'Build the Actions worker before upgrade acceptance: {worker}'
    env.pop('FERRY_DATABASE_URL', None)
    log = (root/'server.log').open('w')
    server = subprocess.Popen([str(server_binary)], env=env, stdout=log, stderr=log,
                              **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name == 'nt' else {}))
    jar = http.cookiejar.CookieJar()
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar))
    def api(path, body=None, method=None):
        request = urllib.request.Request(origin+'/api'+path, data=json.dumps(body).encode() if body is not None else None, headers={'Content-Type':'application/json','X-Ferry-Request':'1'})
        if method: request.method = method
        with client.open(request, timeout=10) as response: return json.load(response)
    try:
        def ready():
            try: return api('/status')['ok']
            except OSError: return False
        wait(ready, 'server startup')
        if release_version:
            assert api('/status')['version'] == os.environ['RUNNER_RELEASE_CANDIDATE_VERSION'], 'wrong fixture server version'
        api('/setup', {'name':'Service Test','email':'service@example.invalid','password':'temporary-service-password','token':(root/'server/setup-token').read_text().strip()})
        def automatic_updates(enabled):
            settings = api('/platform/settings/1')
            api('/platform/settings/1', {'version':settings['version'], 'registration_enabled':settings['registration_enabled'], 'runner_auto_update':enabled}, method='PATCH')
        # Manual upgrade assertions must not race the production default-on policy.
        automatic_updates(False)
        workspace_service = api('/workspaces', {'name':'Service','slug':'service'})['id']
        host = api(f'/workspaces/{workspace_service}/nodes', {'name':'Managed runner','connection':'runner'})['id']
        enrollment = api(f'/workspaces/{workspace_service}/runner-tokens', {'host_id':host})
        token = enrollment['token']
        token_path = f'/workspaces/{workspace_service}/runner-tokens/'+enrollment['id']
        assert api(token_path)['state']=='pending'
        # Registration can consume a token before the host transaction fails.
        # Such an interrupted enrollment must eventually permit regeneration.
        interrupted_token = api(f'/workspaces/{workspace_service}/runner-tokens', {})
        interrupted_path = f'/workspaces/{workspace_service}/runner-tokens/' + interrupted_token['id']
        with closing(sqlite3.connect(root/'server/ferry.sqlite')) as fixture_db:
            fixture_db.execute('UPDATE runner_tokens SET used_at=?, expires_at=? WHERE id=?',
                               (int(time.time()*1000), int(time.time()*1000)-1, interrupted_token['id']))
            fixture_db.commit()
        assert api(interrupted_path)['state']=='expired', 'consumed but unbound token must expire'
        for script in ['install.sh','install.ps1']:
            with urllib.request.urlopen(origin+'/api/runners/'+script) as response:
                assert response.headers['Content-Type'].startswith('text/') and len(response.read())>100
        def refused(url, code, bearer=None, authenticated=False):
            headers={'Authorization':'Bearer '+bearer} if bearer else {}
            request=urllib.request.Request(origin+'/api'+url,headers=headers)
            try:
                (client if authenticated else urllib.request.build_opener(urllib.request.ProxyHandler({}))).open(request)
            except urllib.error.HTTPError as error:
                assert error.code==code,(url,error.code,code)
            else: raise AssertionError('expected rejection: '+url)
        refused(token_path,401)
        refused('/runners/install/invalid',401,'bad')
        refused('/runners/install/invalid',400,token)
        workspace_other_bootstrap = api('/workspaces', {'name':'Other bootstrap tenant','slug':'other-bootstrap'})['id']
        refused(f'/workspaces/{workspace_other_bootstrap}/runner-tokens/'+enrollment['id'],404,authenticated=True)
        if system == 'Windows':
            unsafe = root/'unsafe-state'
            unsafe.mkdir()
            command('icacls.exe', unsafe, '/grant', '*S-1-5-32-545:(OI)(CI)M')
            rejected = service('install', '--server', origin, '--token', token,
                               '--state-dir', unsafe, check=False)
            assert rejected.returncode != 0, 'must reject user-writable service state'
            assert not (unsafe/'service.json').exists(), 'unsafe install must not persist credentials'
        service('install', '--server', origin, '--token', token, '--state-dir', state)
        assert (state / ('ferry-runner-service.exe' if system == 'Windows' else 'ferry-runner-service')).is_file(), 'fresh supervisor must identify Ferry'
        host_path = f'/workspaces/{workspace_service}/nodes/'+host
        if windows_user:
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                assert not visible_agent_windows(), 'current-user agent must not show a window'
                time.sleep(.2)
        wait(lambda: api(host_path)['state']=='online', 'service should enrol automatically')
        if windows_user:
            import runpy
            ws_module = runpy.run_path(str(Path(__file__).resolve().parents[1]/'lib'/'ws-probe.py'))
            identity_terminal = ws_module['Ws'](origin.replace('http://','ws://')+'/api'+host_path+'/terminal-sessions', '; '.join(f'{cookie.name}={cookie.value}' for cookie in jar))
            seen = bytearray()
            def read_terminal(seconds):
                for opcode, data in identity_terminal.frames(seconds):
                    if opcode == ws_module['BINARY']:
                        seen.extend(data)
                        if b'\x1b[6n' in data:
                            identity_terminal.send(ws_module['BINARY'], b'\x1b[1;1R')
            read_terminal(3)
            identity_terminal.send(ws_module['BINARY'], b'whoami & echo PROFILE=%USERPROFILE% & echo PATH-END=%PATH%=END\r\n')
            def identity_ready():
                read_terminal(1)
                return b'=END' in seen
            wait(identity_ready, 'current-user terminal output', seconds=20)
            identity_terminal.close()
            text = bytes(seen).decode('utf-8', 'replace').lower()
            expected_user = command('whoami').stdout.strip().lower()
            assert expected_user in text and 'nt authority\\system' not in text, text[-2000:]
            assert 'profile=' + os.environ['USERPROFILE'].lower() in text, text[-2000:]
            user_path = command('powershell.exe', '-NoProfile', '-Command', "[Environment]::GetEnvironmentVariable('Path','User')").stdout.strip().split(';')[0].lower()
            assert not user_path or user_path in text, (user_path, text[-2000:])
            assert not visible_agent_windows(), 'terminal session must not show an agent window'
            print('PASS current-user terminal runs as the installing user with user profile and PATH, without windows', flush=True)
        status = api(token_path)
        assert status['state']=='connected' and status['host_id']==host and status['host_state']=='online'
        refused('/runners/install/x86_64-unknown-linux-gnu',401,token)
        update_path = host_path+'/runner-updates'
        wait(lambda: api(update_path)['ready'], 'supervisor must confirm authenticated worker readiness')
        if release_version:
            from hashlib import file_digest

            original = (state/'runner.json').read_bytes()
            installed = state / ('ferry-runner-service.exe' if system == 'Windows' else 'ferry-runner-service')

            def verify_release(binary, version):
                def connected():
                    status = api(update_path)
                    return (status['ready'] and status['supported'] and status['agent_version'] == version
                            and api(host_path)['state'] == 'online')

                wait(connected, f'native service ready on exact version {version}', seconds=90)
                with installed.open('rb') as actual, binary.open('rb') as expected:
                    assert file_digest(actual, 'sha256').digest() == file_digest(expected, 'sha256').digest()
                assert (state/'runner.json').read_bytes() == original, 'native replacement changed host identity'
                assert api(token_path)['host_id'] == host

            def replace_release(binary, version):
                previous_pid = wait(pid, 'service PID before native replacement')
                command(binary, 'service', 'install', '--name', name, *user, '--server', origin,
                        '--token', 'unused-token', '--state-dir', state)
                wait(lambda: pid() not in (0, previous_pid), 'native replacement starts a new supervisor')
                verify_release(binary, version)

            verify_release(runner, release_version)
            print(f'PASS native service installs signed Runner {release_version}', flush=True)
            if os.environ.get('RUNNER_RELEASE_CANDIDATE'):
                candidate = Path(os.environ['RUNNER_RELEASE_CANDIDATE']).resolve(strict=True)
                candidate_version = os.environ['RUNNER_RELEASE_CANDIDATE_VERSION']
                replace_release(candidate, candidate_version)
                print(f'PASS native in-place upgrade {release_version} -> {candidate_version}', flush=True)
                replace_release(runner, release_version)
                print(f'PASS native reinstall rollback {candidate_version} -> {release_version}', flush=True)
            service('uninstall')
            wait(lambda: pid() == 0, 'uninstalled release service stops')
            assert (state/'runner.json').read_bytes() == original, 'native uninstall discarded host identity'
            raise ServiceAcceptanceDone()
        assert api(update_path)['supported'] is True
        invalid_update = api(update_path, {'version':'9.9.9','manifest':'{}','signature':'invalid'})
        assert invalid_update['state'] == 'draining'
        wait(lambda: api(update_path)['update']['state']=='failed', 'invalid signature must reject update')
        assert api(host_path)['state']=='online', 'invalid update must preserve current runner'
        print('PASS authenticated readiness and rejected update preserve live service', flush=True)
        original = (state/'runner.json').read_bytes()
        original_version = api(update_path)['agent_version']
        if os.environ.get('RUNNER_TEST_AUTO_UPDATE') == 'rollback':
            automatic_updates(True)
            wait(lambda: api(update_path)['update'] and api(update_path)['update']['state']=='rolled_back', 'automatic broken candidate must roll back', seconds=150)
            result = api(update_path)
            assert result['target_version'] == '9.9.10'
            assert result['agent_version'] == original_version
            assert result['update']['auto']['attempts'] == 1
            journal = json.loads((state/'versions.json').read_text())
            assert journal['pending'] is None and journal['failed_version'] == '9.9.10'
            assert (state/'runner.json').read_bytes() == original
            request_id = result['update']['request']
            time.sleep(25)
            assert api(update_path)['update']['request'] == request_id, 'failed activation target must not be automatically retried'
            automatic_updates(False)
            print('PASS real automatic activation rollback preserves identity and suppresses failed target retries', flush=True)
        if os.environ.get('RUNNER_UPGRADE_FIXTURES') and os.environ.get('RUNNER_TEST_AUTO_UPDATE') != 'rollback':
            fixtures = Path(os.environ['RUNNER_UPGRADE_FIXTURES'])
            def upgrade(version):
                body = {'version':version, 'manifest':(fixtures/(version+'.json')).read_text(), 'signature':(fixtures/(version+'.json.sig')).read_text().strip()}
                result = api(update_path, body)
                assert result['state']=='draining'
                return result
            actions_run = None
            if os.environ.get('RUNNER_TEST_ACTIONS') == '1':
                import shlex
                def marker(name): return shlex.quote(str(root/name))
                workflow = f"""name: upgrade drain acceptance
on: workflow_dispatch
jobs:
  build:
    runs-on: self-hosted
    steps:
      - run: |
          pwd > {marker('build.workdir')}
          touch {marker('build.started')}
          while [ ! -f {marker('build.release')} ]; do sleep 0.1; done
          echo TASK_ARTIFACT > proof.txt
          echo BUILD_FINISHED
      - uses: actions/upload-artifact@v4
        with:
          name: proof
          path: proof.txt
          if-no-files-found: error
  verify:
    needs: build
    runs-on: self-hosted
    steps:
      - uses: actions/download-artifact@v4
        with:
          name: proof
          path: received
      - run: |
          grep TASK_ARTIFACT received/proof.txt
          pwd > {marker('verify.workdir')}
          touch {marker('verify.started')}
          while [ ! -f {marker('verify.release')} ]; do sleep 0.1; done
          echo VERIFY_FINISHED
"""
                def pipeline(document, jobs):
                    return api(f'/workspaces/{workspace_service}/pipelines', {'name':'upgrade acceptance',
                        'target_kind':'host','target_ref':host,'definition_format':'github-actions','definition':document,
                        'executor_bindings':[{'job_id':job,'target_kind':'host','target_ref':host,'image':'host'} for job in jobs]})['id']
                def trigger(pipeline_id):
                    return api(f'/workspaces/{workspace_service}/pipelines/'+pipeline_id+'/runs', {})['id']
                def run_status(run): return api(f'/workspaces/{workspace_service}/pipeline-runs/'+run)
                def run_logs(run): return ''.join(item['chunk'] for item in api(f'/workspaces/{workspace_service}/pipeline-runs/'+run+'/logs?after=0')['items'])
                print('Starting Actions task before upgrade', flush=True)
                actions_run = trigger(pipeline(workflow, ['build','verify']))
                def build_started():
                    status = run_status(actions_run)
                    assert status['state'] not in ('failed','cancelled'), run_logs(actions_run)
                    return (root/'build.started').exists()
                wait(build_started, 'first Actions job starts before upgrade', seconds=120)
            import runpy
            ws_module = runpy.run_path(str(Path(__file__).resolve().parents[1]/'lib'/'ws-probe.py'))
            terminal = ws_module['Ws'](origin.replace('http://','ws://')+'/api'+host_path+'/terminal-sessions', '; '.join(f'{cookie.name}={cookie.value}' for cookie in jar))
            def terminal_output(seconds):
                output = bytearray()
                for opcode, data in terminal.frames(seconds):
                    if opcode == ws_module['BINARY']:
                        output.extend(data)
                        # ConPTY asks its terminal emulator for the cursor position.
                        # Unlike xterm.js, this raw WebSocket client must reply itself.
                        if b'\x1b[6n' in output:
                            terminal.send(ws_module['BINARY'], b'\x1b[1;1R')
                    elif opcode == ws_module['TEXT']:
                        print('Terminal control:', repr(data), flush=True)
                return bytes(output)
            initial_output = terminal_output(2)
            if platform.system() == 'Windows':
                for _ in range(4):
                    if re.search(rb'[A-Za-z]:\\[^\r\n]*>', initial_output):
                        break
                    initial_output += terminal_output(2)
                assert re.search(rb'[A-Za-z]:\\[^\r\n]*>', initial_output), 'native service terminal must emit a working-directory prompt'
                assert b'systemprofile' not in initial_output.lower(), 'native service terminal must not start in systemprofile'
                assert b'serviceprofiles' not in initial_output.lower(), 'native service terminal must not start in a service profile'
                print('PASS native Windows service terminal starts outside service profiles', flush=True)
            print('Terminal initial output:', repr(initial_output), flush=True)
            if os.environ.get('RUNNER_TEST_AUTO_UPDATE') == 'success':
                (fixtures/'invalid-auto-signature').touch()
                automatic_updates(True)
                wait(lambda: api(update_path)['update']['state']=='retrying', 'automatic invalid signature must be rejected before dispatch', seconds=60)
                assert 'HostAgent release verification failed' in api(update_path)['update']['message'], 'must reject invalid signature after a complete HTTPS response'
                assert api(update_path)['agent_version'] == original_version
                assert api(update_path)['ready']
                terminal.send(ws_module['BINARY'], b'echo SIGNATURE-REJECTION-CONTINUES\r\n')
                assert b'SIGNATURE-REJECTION-CONTINUES' in terminal_output(3)
                journal = state/'versions.json'
                assert not journal.exists() or json.loads(journal.read_text()).get('pending') is None
                (fixtures/'invalid-auto-signature').unlink()
                print('PASS automatic discovery rejects invalid signature while native service remains usable', flush=True)
                wait(lambda: api(update_path)['update']['state']=='draining', 'automatic exact-server upgrade enters drain after persisted backoff', seconds=90)
                assert api(update_path)['target_version'] == '9.9.9'
                assert api(update_path)['update']['auto']['attempts'] >= 2
            else:
                upgrade('9.9.9')
            time.sleep(.5)
            assert api(update_path)['update']['state']=='draining', 'upgrade must wait for existing terminal'
            terminal.send(ws_module['BINARY'], b'echo DRAIN-CONTINUES\r\n')
            output = terminal_output(3)
            print('Terminal drain output:', repr(output), flush=True)
            assert b'DRAIN-CONTINUES' in output, 'active terminal must remain usable during drain'
            assert api(update_path)['update']['state']=='draining'
            terminal.close()
            print('PASS upgrade waits for active terminal without interrupting output', flush=True)
            if actions_run:
                assert api(update_path)['update']['state']=='draining'
                later_workflow = f"name: later task\non: workflow_dispatch\njobs:\n  later:\n    runs-on: self-hosted\n    steps:\n      - run: touch {marker('later.started')}\n"
                print('Creating competing Actions task while upgrade drains', flush=True)
                later_pipeline = pipeline(later_workflow, ['later'])
                cancelled_run = trigger(later_pipeline)
                api(f'/workspaces/{workspace_service}/pipeline-runs/'+cancelled_run+'/cancellations', {})
                wait(lambda: run_status(cancelled_run)['state']=='cancelled', 'waiting task cancels without entering upgrading host')
                later_run = trigger(later_pipeline)
                assert not (root/'later.started').exists()
                print('Releasing first Actions job', flush=True)
                (root/'build.release').touch()
                wait(lambda: (root/'verify.started').exists(), 'later job in reserved task can execute while upgrade is waiting', seconds=120)
                assert api(update_path)['update']['state']=='draining', 'upgrade must wait through dependent job and artifact transfer'
                assert not (root/'later.started').exists(), 'new task must not overtake pending upgrade'
                (root/'verify.release').touch()
                wait(lambda: run_status(actions_run)['state']=='succeeded', 'complete Actions run before upgrade', seconds=120)
                output=run_logs(actions_run)
                assert 'BUILD_FINISHED' in output and 'VERIFY_FINISHED' in output and 'TASK_ARTIFACT' in output
                assert len(run_status(actions_run)['artifacts'])==1
                for workdir_marker in ['build.workdir','verify.workdir']:
                    assert not Path((root/workdir_marker).read_text().strip()).exists(), 'job private directory cleanup must finish'
                print('PASS whole Actions run drains across jobs, artifacts, logs and cleanup; later task stays blocked', flush=True)

            wait(lambda: api(update_path)['update']['state']=='succeeded', 'signed version upgrade', seconds=120)
            assert api(update_path)['agent_version']=='9.9.9'
            if actions_run:
                wait(lambda: run_status(later_run)['state']=='succeeded', 'queued task runs after confirmed upgrade', seconds=120)
                assert (root/'later.started').exists()

            journal = json.loads((state/'versions.json').read_text())
            assert journal['current']['version']=='9.9.9' and journal['pending'] is None
            assert (state/'runner.json').read_bytes()==original
            print('PASS signed update downloads over TLS and confirms real new-version handshake', flush=True)
            if cross_version:
                print('PASS previous-release service activates the candidate through its own updater', flush=True)
                raise ServiceAcceptanceDone()
            if os.environ.get('RUNNER_TEST_AUTO_UPDATE') == 'success':
                assert api(update_path)['update']['auto']['attempts'] >= 2
                print('PASS automatic upgrade drains busy native service and activates exact server version', flush=True)
                automatic_updates(False)
            completed_update = api(update_path)['update']
            server.terminate()
            server.wait(timeout=30)
            server = subprocess.Popen([str(server_binary)], env=env, stdout=log, stderr=log,
                                      **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name == 'nt' else {}))
            wait(ready, 'server restart with existing data', seconds=90)
            wait(lambda: api(update_path)['ready'], 'managed agent reconnects after server restart', seconds=60)
            assert api(update_path)['update']==completed_update, 'server restart must preserve completed upgrade status'
            print('PASS server restart preserves upgrade result and reconnects managed agent', flush=True)

            if os.environ.get('RUNNER_TEST_AUTO_UPDATE') != 'success':
                for version in ['9.9.10', '9.9.11']:
                    upgrade(version)
                    wait(lambda: api(update_path)['update']['state']=='rolled_back', 'failed candidate must roll back', seconds=120)
                    assert api(update_path)['agent_version']=='9.9.9'
                    journal = json.loads((state/'versions.json').read_text())
                    assert journal['current']['version']=='9.9.9' and journal['failed_version']==version
                    assert (state/'runner.json').read_bytes()==original
                    # The supervisor says why; the restarted worker reports it to the server.
                    wait(lambda: api(update_path)['update'].get('reason'), 'rollback reason reaches the server', seconds=60)
                print('PASS invalid executable and wrong-version health check restore confirmed version', flush=True)
                upgrade('9.9.12')
                def pending_activation():
                    try:
                        return json.loads((state/'versions.json').read_text()).get('pending') is not None
                    except PermissionError:
                        # MoveFileEx can briefly leave the replaced journal delete-pending
                        # on Windows. Keep polling within the existing activation deadline.
                        if system != 'Windows': raise
                        return False
                wait(pending_activation, 'pending activation journal', seconds=120)
                server.terminate()
                server.wait(timeout=30)
                server = subprocess.Popen([str(server_binary)], env=env, stdout=log, stderr=log)
                wait(ready, 'server restart during pending activation', seconds=90)
                restored = api(update_path)['update']
                assert restored['version']=='9.9.12' and restored['state'] in ('updating', 'unknown')
                interrupted = pid()
                assert interrupted > 1, 'must identify actual supervisor before crash injection'
                if system=='Windows': command('taskkill','/PID',str(interrupted),'/F')
                else: os.kill(interrupted, 9)
                wait(lambda: pid() not in (0, interrupted), 'native manager restarts interrupted supervisor')
                wait(lambda: api(update_path)['update']['state']=='rolled_back', 'interrupted switch must recover old version', seconds=120)
                journal = json.loads((state/'versions.json').read_text())
                assert journal['current']['version']=='9.9.9' and journal['pending'] is None
                assert journal['failed_version']=='9.9.12'
                assert (state/'runner.json').read_bytes()==original
                print('PASS supervisor crash during unconfirmed activation rolls back after native restart', flush=True)
                upgrade('9.9.13')
                wait(lambda: (fixtures/'slow.started').exists(), 'signed download begins before server restart')
                server.terminate()
                server.wait(timeout=30)
                server = subprocess.Popen([str(server_binary)], env=env, stdout=log, stderr=log)
                wait(ready, 'server restart during download', seconds=90)
                wait(lambda: api(update_path)['update']['state']=='failed', 'interrupted download reconciles healthy old worker', seconds=60)
                assert api(update_path)['agent_version']=='9.9.9' and api(update_path)['ready']
                (fixtures/'slow.release').touch()
                assert json.loads((state/'versions.json').read_text())['pending'] is None
                assert (state/'runner.json').read_bytes()==original
                print('PASS restart during download cancels preparation and confirms original worker', flush=True)

                # Fault injection after stopping the actual service: a confirmed
                # installation can be damaged between boots, not only while pending.
                saved_journal = (state/'versions.json').read_bytes()
                installed = state/'versions'/journal['current']['digest']/('ferry-runner.exe' if system=='Windows' else 'ferry-runner')
                service('stop')
                wait(lambda: pid()==0, 'stop before damaging confirmed version')
                saved_binary = installed.read_bytes()
                saved_mode = installed.stat().st_mode
                for fault in ['missing', 'corrupt'] + (['nonexecutable'] if system!='Windows' else []):
                    (state/'versions.json').write_bytes(saved_journal)
                    installed.write_bytes(saved_binary)
                    installed.chmod(saved_mode)
                    if fault=='missing': installed.unlink()
                    elif fault=='corrupt': installed.write_bytes(b'corrupt confirmed payload')
                    else: installed.chmod(0o600)
                    service('start')
                    wait(lambda: api(update_path)['ready'] and api(update_path)['agent_version']==original_version,
                         'damaged confirmed version must recover bootstrap: '+fault, seconds=60)
                    recovered = json.loads((state/'versions.json').read_text())
                    assert recovered['current'] is None and recovered['pending'] is None
                    assert recovered['failed_version']=='9.9.9'
                    assert (state/'runner.json').read_bytes()==original
                    service('stop')
                    wait(lambda: pid()==0, 'stop recovered bootstrap')
                installed.write_bytes(saved_binary)
                installed.chmod(saved_mode)
                service('start')
                wait(lambda: api(update_path)['ready'], 'bootstrap restarts after fault tests')
                print('PASS missing/corrupt/unlaunchable confirmed version recovers bootstrap identity', flush=True)

        first = wait(pid, 'service PID')
        assert first > 1, 'must identify actual service before lifecycle checks'
        # Reinstall must not restart a running agent or change its identity.
        service('install', '--server', origin, '--token', 'unused-token', '--state-dir', state)
        assert pid()==first, 'reinstall interrupted running service'
        assert (state/'runner.json').read_bytes()==original
        collision = service('install', '--server', origin, '--token', 'unused-token', '--state-dir', root/'other-state', check=False)
        assert collision.returncode != 0, 'same service name must not be redirected to a new state directory'
        assert pid()==first, 'rejected install must leave current service running'
        print('PASS native service starts, enrols and safely reinstalls', flush=True)
        if system=='Windows': command('taskkill','/PID',str(first),'/F')
        else: os.kill(first, 9)
        wait(lambda: pid() not in (0,first), 'service manager should restart crashed agent')
        wait(lambda: api(host_path)['state']=='online', 'restarted agent should reconnect')
        assert (state/'runner.json').read_bytes()==original
        print('PASS crash recovery retains host identity', flush=True)
        service('stop')
        wait(lambda: pid()==0, 'service stops')
        time.sleep(6)
        assert pid()==0, 'intentional stop must not auto-restart'
        service('start')
        wait(pid, 'service starts again after stop')
        wait(lambda: api(host_path)['state']=='online', 'restarted service reconnects')
        assert (state/'runner.json').read_bytes()==original
        print('PASS explicit stop/start preserves identity', flush=True)
        # An old Runner that never finishes stopping must not hold the installer:
        # visible countdown, forced stop of its own processes only, then replacement.
        stuck = pid()
        freeze_worker(stuck)
        bystander = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(300)'],
                                     **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name == 'nt' else {}))
        try:
            fresh = api(f'/workspaces/{workspace_service}/runner-tokens', {'host_id':host})['token']
            began = time.monotonic()
            replaced = service('install', '--server', origin, '--token', fresh, '--state-dir', state, '--rebind', '--stop-timeout', '5')
            took = time.monotonic() - began
            print(replaced.stdout, flush=True)
            assert 5 <= took < 40, f'stop deadline was not kept: {took:.1f}s'
            assert '强制结束' in replaced.stdout and '[1/3] 停止旧 Runner 服务：已强制停止' in replaced.stdout, replaced.stdout
            # The service manager itself must have left the whole wait to the installer.
            assert re.search(rf'强制结束该服务自己的进程：.*\b{stuck}\(', replaced.stdout), ('main process ended early', replaced.stdout)
            assert '[3/3] 启动 Runner 服务：已启动' in replaced.stdout, replaced.stdout
            assert '\r' not in replaced.stdout and '\x1b' not in replaced.stdout, 'plain output must not contain terminal codes'
            assert fresh not in replaced.stdout + replaced.stderr, 'token printed'
            assert bystander.poll() is None, 'unrelated process was killed'
        finally:
            bystander.kill()
            bystander.wait()
        wait(lambda: pid() not in (0, stuck), 'replaced service runs')
        wait(lambda: api(host_path)['state']=='online' and (state/'runner.json').exists(), 'replaced service reconnects')
        original = (state/'runner.json').read_bytes()
        print('PASS an unresponsive old service is replaced after a visible deadline', flush=True)
        service('uninstall')
        wait(lambda: pid()==0, 'uninstalled service should finish stopping')
        assert (state/'runner.json').read_bytes()==original, 'uninstall must preserve identity data'
        print('PASS uninstall removes only service registration', flush=True)
    except ServiceAcceptanceDone:
        pass
    except Exception:
        try:
            server_log = root/'server.log'
            print('Server log:', server_log.read_text(encoding='utf-8', errors='replace')[-12000:], flush=True)
            if 'update_path' in locals(): print('Upgrade status:', json.dumps(api(update_path)), flush=True)
            if locals().get('actions_run'): print('Actions diagnostics:', json.dumps(run_status(actions_run)), run_logs(actions_run), flush=True)
            for filename in ['versions.json', 'service.log']:
                path = state/filename
                if path.exists(): print(filename, path.read_text(encoding='utf-8', errors='replace')[-12000:], flush=True)
            if system == 'Linux': print(command('journalctl', '-u', name, '--no-pager', '-n', '60', check=False).stdout, flush=True)
        except Exception as diagnostic: print('Diagnostic error:', type(diagnostic).__name__, flush=True)
        raise
    finally:
        # A failed assertion must not leave the fixture's own file barriers
        # holding an Actions job while systemd correctly waits for graceful stop.
        for filename in ['build.release','verify.release']:
            (root/filename).touch()
        try:
            if 'terminal' in locals(): terminal.close()
            service('uninstall', check=False)
            wait(lambda: pid()==0, 'test service cleanup stops supervisor')
        finally:
            server.terminate()
            try: server.wait(timeout=30)
            finally: log.close()
