#!/usr/bin/env python3
"""Real signed service upgrade, rollback, and automatic activation acceptance.
Fixture CA trust is embedded only in copied test sources; OS trust is never changed.
RUNNER_TEST_AUTO_ONLY=1 reruns automatic scenarios after separate manual acceptance.
RUNNER_RELEASE_CANDIDATE selects the exact signed asset install/reinstall matrix
after the workflow has verified both release catalogs and their binary digests.
"""
import functools, hashlib, http.server, json, os, platform, re, shutil, ssl, subprocess, sys, tempfile, threading, time
from pathlib import Path

repo = Path.cwd()
npm = 'npm.cmd' if os.name == 'nt' else 'npm'
exe = '.exe' if os.name == 'nt' else ''
openssl = shutil.which('openssl') or 'C:/Program Files/Git/usr/bin/openssl.exe'
system = platform.system()
def run(*args, **kwargs):
    if os.name == 'nt': kwargs.setdefault('creationflags', subprocess.CREATE_NO_WINDOW)
    kwargs.setdefault('stdout', sys.stdout)
    kwargs.setdefault('stderr', sys.stderr)
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


if os.environ.get('RUNNER_RELEASE_CANDIDATE'):
    candidate = Path(os.environ['RUNNER_RELEASE_CANDIDATE']).resolve(strict=True)
    candidate_version = os.environ['RUNNER_RELEASE_CANDIDATE_VERSION']
    baseline = Path(os.environ['RUNNER_RELEASE_BASELINE']).resolve(strict=True)
    baseline_version = os.environ['RUNNER_RELEASE_BASELINE_VERSION']
    assert candidate != baseline and candidate_version != baseline_version, 'need distinct signed releases'
    harness = repo/'e2e/hosts/test-runner-service.py'
    env = dict(os.environ, RUNNER_BINARY=str(candidate), RUNNER_RELEASE_VERSION=candidate_version)
    env.pop('RUNNER_RELEASE_CANDIDATE')
    run(sys.executable, harness, env=env)
    replacement = dict(env, RUNNER_BINARY=str(baseline), RUNNER_RELEASE_VERSION=baseline_version,
                       RUNNER_RELEASE_CANDIDATE=str(candidate))
    run(sys.executable, harness, env=replacement)
    sys.exit(0)


with tempfile.TemporaryDirectory(prefix='runner-upgrade-') as temp:
    root = Path(temp)
    def sign(*args):
        run(npm, 'exec', 'tauri', 'signer', *args, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    sign('generate', '--', '--ci', '--password', '', '--write-keys', root/'key')
    env = dict(os.environ, RUNNER_UPDATE_PUBLIC_KEY=(root/'key.pub').read_text(encoding='utf-8').strip())
    # Keep debug assertions while keeping fixture payloads within the updater limit.
    env['CARGO_PROFILE_DEV_DEBUG'] = '0'
    # OpenSSL 1.1 appends -addext to configured v3_ca extensions, producing
    # duplicate basicConstraints. Use a fixture-owned config on every OS.
    (root/'ca.cnf').write_text('[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n', encoding='utf-8')
    run(openssl, 'req', '-x509', '-newkey', 'rsa:2048', '-keyout', root/'ca.key', '-out', root/'ca.crt', '-days', '1', '-nodes', '-subj', '/CN=Runner CI root', '-config', root/'ca.cnf', stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    run(openssl, 'req', '-new', '-newkey', 'rsa:2048', '-keyout', root/'tls.key', '-out', root/'tls.csr', '-nodes', '-subj', '/CN=localhost', stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    (root/'tls.ext').write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n', encoding='utf-8')
    run(openssl, 'x509', '-req', '-in', root/'tls.csr', '-CA', root/'ca.crt', '-CAkey', root/'ca.key', '-CAcreateserial', '-out', root/'tls.crt', '-days', '1', '-extfile', root/'tls.ext', stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    # Source and binaries are isolated; production executables are never overwritten.
    fixture_target = repo/'target/runner-upgrade-fixture'
    source = root/'source'
    for crate in ['runner', 'protocol', 'sandbox']:
        shutil.copytree(repo/'crates'/crate, source/'crates'/crate)
    # Runner embeds these shared assets without compiling the server crate.
    shared_inputs = ['desktop/tauri.conf.json', 'sandbox-seccomp.json', 'scripts/postgres-init.sh',
                     'crates/server/src/i18n']
    for name in shared_inputs:
        (source/name).parent.mkdir(parents=True, exist_ok=True)
        if (repo/name).is_dir():
            shutil.copytree(repo/name, source/name)
        else:
            shutil.copy2(repo/name, source/name)
    shutil.copy2(repo/'Cargo.lock', source/'Cargo.lock')
    manifest = (repo/'Cargo.toml').read_text(encoding='utf-8').replace('"crates/server", ', '').replace(', "crates/desktop-updater"', '')
    update_source = source/'crates/runner/src/update.rs'
    update_text = update_source.read_text(encoding='utf-8')
    builder = 'reqwest::Client::builder()'
    assert builder in update_text
    certificate = '.add_root_certificate(reqwest::Certificate::from_pem(include_bytes!("fixture-ca.crt"))?)'
    shutil.copy2(root/'ca.crt', update_source.parent/'fixture-ca.crt')
    update_source.write_text(update_text.replace(builder, builder + certificate), encoding='utf-8')
    (source/'Cargo.toml').write_text(manifest, encoding='utf-8')
    run('cargo', 'build', '--offline', '--manifest-path', source/'Cargo.toml', '--target-dir', fixture_target, '-p', 'ferry-runner', env=env)
    built = fixture_target/'debug'/('ferry-runner'+exe)
    baseline = root/('baseline'+exe)
    shutil.copy2(built, baseline)
    original_main = (source/'crates/runner/src/main.rs').read_text(encoding='utf-8')
    for version, filename, stall in [('9.9.9', 'candidate', False), ('9.9.12', 'stalled', True)]:
        (source/'Cargo.toml').write_text(re.sub(r'^version = "[^"]+"$', f'version = "{version}"', manifest, count=1, flags=re.M))
        (source/'crates/runner/src/main.rs').write_text(original_main.replace('fn main() -> anyhow::Result<()> {', 'fn main() -> anyhow::Result<()> { std::thread::sleep(std::time::Duration::from_secs(120));') if stall else original_main, encoding='utf-8')
        run('cargo', 'build', '--offline', '--manifest-path', source/'Cargo.toml', '--target-dir', fixture_target, '-p', 'ferry-runner', env=env)
        shutil.copy2(built, root/filename)
    shutil.copy2(baseline, built)
    # RUNNER_UPGRADE_FROM=vX.Y.Z: also build that release's runner from its own
    # source, with the same fixture key and CA, to upgrade across versions.
    previous_ref = os.environ.get('RUNNER_UPGRADE_FROM', '').strip()
    previous = None
    if previous_ref:
        assert re.fullmatch(r'v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?', previous_ref), previous_ref
        if subprocess.run(['git', 'rev-parse', '--verify', '--quiet', previous_ref+'^{commit}'], stdout=subprocess.DEVNULL).returncode != 0:
            run('git', 'fetch', '--depth=1', 'origin', 'tag', previous_ref)
        import io, tarfile
        previous_inputs = subprocess.check_output(
            ['git', 'ls-tree', '--name-only', previous_ref, '--', *shared_inputs], text=True,
        ).splitlines()
        archive = subprocess.check_output([
            'git', 'archive', '--format=tar', previous_ref, 'Cargo.toml', 'Cargo.lock',
            'crates/runner', 'crates/protocol', 'crates/sandbox', *previous_inputs,
        ])
        previous_source = root/'previous-source'
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(previous_source, filter='data')
        previous_manifest = (previous_source/'Cargo.toml').read_text(encoding='utf-8')
        previous_manifest = re.sub(r'^members = \[.*\]$', 'members = ["crates/protocol", "crates/runner", "crates/sandbox"]', previous_manifest, count=1, flags=re.M)
        (previous_source/'Cargo.toml').write_text(previous_manifest, encoding='utf-8')
        previous_update = previous_source/'crates/runner/src/update.rs'
        previous_text = previous_update.read_text(encoding='utf-8')
        assert builder in previous_text, 'previous release must use the same update client'
        shutil.copy2(root/'ca.crt', previous_update.parent/'fixture-ca.crt')
        previous_update.write_text(previous_text.replace(builder, builder + certificate), encoding='utf-8')
        # Its own lock file; dependencies may differ from this source, so allow fetching.
        run('cargo', 'build', '--manifest-path', previous_source/'Cargo.toml', '--target-dir', root/'previous-target', '-p', 'ferry-runner', env=env)
        previous = root/('previous'+exe)
        shutil.copy2(root/'previous-target'/'debug'/('ferry-runner'+exe), previous)
        print(f'Built previous release {previous_ref} runner for cross-version upgrade', flush=True)
    (root/'broken').write_bytes(b'not an executable\n')
    shutil.copy2(baseline, root/'wrong-version')
    class Handler(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args): pass
        def do_GET(self):
            if self.path.endswith('.json.sig') and (root/'invalid-auto-signature').exists():
                payload = b'invalid fixture signature'
                self.send_response(200)
                self.send_header('Content-Length', str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                return
            if self.path == '/slow':
                (root/'slow.started').touch()
                deadline = time.monotonic() + 90
                while not (root/'slow.release').exists() and time.monotonic() < deadline:
                    time.sleep(.1)
                self.path = '/candidate'
            try: super().do_GET()
            except (BrokenPipeError, ConnectionResetError, ssl.SSLError): pass
    http = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Handler, directory=str(root)))
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root/'tls.crt', root/'tls.key')
    http.socket = tls.wrap_socket(http.socket, server_side=True)
    thread = threading.Thread(target=http.serve_forever, daemon=True)
    thread.start()
    target = next(line.split(': ', 1)[1] for line in subprocess.check_output(['rustc', '-vV'], text=True, **({'creationflags':subprocess.CREATE_NO_WINDOW} if os.name == 'nt' else {})).splitlines() if line.startswith('host: '))
    protocol = int(re.search(r'pub const VERSION: u32 = (\d+);', (repo/'crates/protocol/src/lib.rs').read_text(encoding='utf-8'))[1])
    for version, filename in [('9.9.9','candidate'), ('9.9.10','broken'), ('9.9.11','wrong-version'), ('9.9.12','stalled'), ('9.9.13','candidate')]:
        payload = (root/filename).read_bytes()
        assert 0 < len(payload) <= 256 * 1024 * 1024, f'{filename}: invalid updater payload size {len(payload)}'
        catalog = {'schema':1, 'protocol':protocol, 'version':version, 'targets':{target:{'url':f'https://localhost:{http.server_port}/{"slow" if version=="9.9.13" else filename}', 'size':len(payload), 'sha256':hashlib.sha256(payload).hexdigest()}}}
        path = root/(version+'.json')
        path.write_text(json.dumps(catalog))
        sign('sign', '--', '--private-key-path', root/'key', '--password', '', path)
    run(openssl, 'verify', '-CAfile', root/'ca.crt', root/'tls.crt')
    try:
        args = [str(Path(shutil.which('python') or shutil.which('python3'))), 'e2e/hosts/test-runner-service.py']
        if previous:
            # The previous release's supervisor and updater perform the upgrade:
            # the path every existing installation takes.
            cross = dict(RUNNER_BINARY=str(previous), RUNNER_UPGRADE_FIXTURES=str(root), RUNNER_TEST_CROSS_VERSION='1')
            if os.name != 'nt':
                run('sudo', '-n', *(['timeout', '-k', '15s', '300s'] if system=='Linux' else []), 'env', 'RUNNER_TEST_SYSTEM_SERVICE=1', *[f'{k}={v}' for k, v in cross.items()], *args)
            else:
                for user_service in ['', '1']:
                    run(*args, env=dict(os.environ, **cross, RUNNER_TEST_USER_SERVICE=user_service), timeout=600)
        if os.environ.get('RUNNER_TEST_AUTO_ONLY') == '1':
            pass  # The manual suite can be verified separately before automatic acceptance.
        elif os.name != 'nt':
            run('sudo', '-n', *(['timeout', '-k', '15s', '300s'] if system=='Linux' else []), 'env', 'RUNNER_TEST_SYSTEM_SERVICE=1', f'RUNNER_TEST_ACTIONS={os.environ.get("RUNNER_TEST_ACTIONS", "")}', f'RUNNER_BINARY={baseline}', f'RUNNER_UPGRADE_FIXTURES={root}', *args)
        else:
            run(*args, env=dict(os.environ, RUNNER_BINARY=str(baseline), RUNNER_UPGRADE_FIXTURES=str(root)))
        # The production server has no alternate trust/key/URL configuration.
        # Compile a throwaway source copy against the fixture's signed TLS catalog.
        # The Runner build already copied the Server's shared translations here.
        shutil.copytree(repo/'crates/server', source/'crates/server', dirs_exist_ok=True)
        shutil.copytree(repo/'src/shared/workflow-contracts', source/'src/shared/workflow-contracts')
        shutil.copytree(repo/'src/shared/mail', source/'src/shared/mail')
        shutil.copytree(repo/'src/shared/ai', source/'src/shared/ai')
        shutil.copytree(repo/'src/shared/i18n/locales', source/'src/shared/i18n/locales')
        fixture = Path('examples/workflow-extensions/public-repository.json')
        (source/fixture).parent.mkdir(parents=True)
        shutil.copy2(repo/fixture, source/fixture)
        shutil.copytree(repo/'dist', source/'dist')
        (source/'scripts').mkdir(exist_ok=True)
        for script in ['runner-install.sh', 'runner-install.ps1']:
            shutil.copy2(repo/'scripts'/script, source/'scripts'/script)
        config = json.loads((source/'desktop/tauri.conf.json').read_text(encoding='utf-8'))
        config['plugins']['updater']['pubkey'] = (root/'key.pub').read_text(encoding='utf-8').strip()
        (source/'desktop/tauri.conf.json').write_text(json.dumps(config), encoding='utf-8')
        catalog_source = source/'crates/server/src/hosts/runner/install.rs'
        text = catalog_source.read_text(encoding='utf-8')
        production_url = 'format!("https://github.com/{repository}/releases/download/v{version}/runner-update.json")'
        assert production_url in text, 'fixture must replace the exact release URL, never weaken signature verification'
        shutil.copy2(root/'ca.crt', catalog_source.parent/'fixture-ca.crt')
        catalog_builder = 'crate::accounts::resource_policy::http(&policy)'
        assert text.count(catalog_builder) == 1, 'fixture must trust its CA on the actual catalog client'
        text = text.replace(catalog_builder, catalog_builder + '.add_root_certificate(reqwest::Certificate::from_pem(include_bytes!("fixture-ca.crt")).expect("fixture certificate"))', 1)
        text = text.replace(production_url, f'format!("https://localhost:{http.server_port}/{{version}}.json")', 1)
        catalog_source.write_text(text, encoding='utf-8')
        server_manifest = (repo/'Cargo.toml').read_text(encoding='utf-8').replace(', "crates/desktop-updater"', '')
        for version, mode in [('9.9.9', 'success'), ('9.9.10', 'rollback')]:
            (source/'Cargo.toml').write_text(re.sub(r'^version = "[^"]+"$', f'version = "{version}"', server_manifest, count=1, flags=re.M), encoding='utf-8')
            # Runner-only resolution prunes server dependencies, including locked yanked versions.
            shutil.copy2(repo/'Cargo.lock', source/'Cargo.lock')
            run('cargo', 'build', '--offline', '--manifest-path', source/'Cargo.toml', '--target-dir', fixture_target, '-p', 'ferry-server')
            fixture_server = root/('server-'+version+exe)
            shutil.copy2(fixture_target/'debug'/('ferry-server'+exe), fixture_server)
            auto_env = dict(os.environ, RUNNER_BINARY=str(baseline), FERRY_BINARY=str(fixture_server), RUNNER_UPGRADE_FIXTURES=str(root), RUNNER_TEST_AUTO_UPDATE=mode)
            if os.name != 'nt':
                run('sudo', '-n', *(['timeout', '-k', '15s', '420s'] if system=='Linux' else []), 'env', 'RUNNER_TEST_SYSTEM_SERVICE=1', f'RUNNER_TEST_ACTIONS={os.environ.get("RUNNER_TEST_ACTIONS", "")}', f'RUNNER_BINARY={baseline}', f'FERRY_BINARY={fixture_server}', f'RUNNER_UPGRADE_FIXTURES={root}', f'RUNNER_TEST_AUTO_UPDATE={mode}', *args)
            else:
                run(*args, env=auto_env)
    finally:
        http.shutdown()
