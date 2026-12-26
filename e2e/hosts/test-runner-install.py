#!/usr/bin/env python3
"""Executable Unix bootstrap checks without root or real service changes.
Native CI additionally invokes the installers from test-runner-service.py.
"""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory(prefix='runner-bootstrap-test-') as temp:
    root = Path(temp)
    tools = root / 'tools'
    tools.mkdir()
    marker = root / 'executed'
    payload = b'#!/bin/sh\nprintf "%s\\n" "$@" > "$TEST_MARKER"\nprintf "%s" "$FERRY_TOKEN" > "$TEST_MARKER.token"\nprintf "%s" "$FERRY_INSTALL_STEP" > "$TEST_MARKER.step"\n'
    (root / 'payload').write_bytes(payload)
    (tools / 'id').write_text('#!/bin/sh\necho 0\n')
    # Mock the transport boundary, while running the complete installer and
    # downloaded executable as subprocesses. Reject credentials on curl argv.
    (tools / 'curl').write_text('''#!/usr/bin/env python3
import os, pathlib, sys
args = sys.argv[1:]
assert os.environ['FERRY_TOKEN'] not in ' '.join(args), 'token leaked to argv'
assert '--max-time' not in args and '--connect-timeout' not in args, 'hidden installer deadline'
out = pathlib.Path(args[args.index('--output') + 1])
# TEST_FAILURES: one 'curl exit code/HTTP status/bytes delivered' per failing
# artifact (or, with TEST_FAIL_METADATA, metadata) request.
calls = pathlib.Path(os.environ['TEST_MARKER'] + '.calls')
metadata = '/api/runners/install/' in args[-1]
if os.environ.get('TEST_FAILURES') and metadata == bool(os.environ.get('TEST_FAIL_METADATA')):
    failures = os.environ['TEST_FAILURES'].split(',')
    count = len(calls.read_text().splitlines()) if calls.exists() else 0
    have = out.stat().st_size if out.exists() else 0
    with calls.open('a') as log: log.write(f"{'resume' if '--continue-at' in args else 'full'} {have}\\n")
    if count < len(failures):
        code, status, size = failures[count].split('/')
        with out.open('ab') as target:
            target.write(pathlib.Path(os.environ['TEST_PAYLOAD']).read_bytes()[have:have + int(size)])
        print(status, end='')
        print(f'curl: ({code}) simulated failure {status}', file=sys.stderr)
        sys.exit(int(code))
    if '--continue-at' in args:
        with out.open('ab') as target:
            target.write(pathlib.Path(os.environ['TEST_PAYLOAD']).read_bytes()[have:])
        sys.exit(0)
if '/api/runners/install/' in args[-1]:
    header = args[args.index('--header') + 1]
    assert header.startswith('@')
    assert pathlib.Path(header[1:]).read_text().strip() == 'Authorization: Bearer ' + os.environ['FERRY_TOKEN']
    out.write_bytes(pathlib.Path(os.environ['TEST_METADATA']).read_bytes())
else:
    import shutil
    with pathlib.Path(os.environ['TEST_PAYLOAD']).open('rb') as source, out.open('wb') as target:
        shutil.copyfileobj(source, target)
''')
    for path in tools.iterdir(): path.chmod(0o755)
    env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ['PATH'],
               FERRY_TOKEN='single-use-test-secret', TEST_MARKER=str(marker),
               TEST_PAYLOAD=str(root / 'payload'), TEST_METADATA=str(root / 'metadata'))
    digest = hashlib.sha256(payload).hexdigest()
    valid = f'1.2.3\nhttps://example.invalid/runner\n{digest}\n{len(payload)}\n'
    cases = [('valid', valid, True), ('tamper', valid.replace(digest, '0' * 64), False),
             ('truncated', valid.replace(str(len(payload))+'\n', str(len(payload)+1)+'\n'), False),
             ('extra-bytes', valid.replace(str(len(payload))+'\n', str(len(payload)-1)+'\n'), False),
             ('http-artifact', valid.replace('https:', 'http:'), False),
             ('extra-line', valid + 'extra\n', False),
             ('partial-extra-line', valid + 'extra', False),
             ('missing-newline', valid.rstrip('\n'), False),
             ('zero-size', valid.replace(str(len(payload))+'\n', '0\n'), False),
             ('negative-size', valid.replace(str(len(payload))+'\n', '-1\n'), False),
             ('uppercase-hash', valid.replace(digest, digest.upper()), False),
             ('unrepresentable-size', valid.replace(str(len(payload))+'\n', '9223372036854775808\n'), False)]
    server_cases = [('remote-http', 'http://example.invalid', False),
                    ('remote-https', 'https://example.invalid', True),
                    ('loopback-ipv4', 'http://127.0.0.1:1234', True),
                    ('loopback-ipv6', 'http://[::1]:1234', True),
                    ('loopback-prefix-attack', 'http://localhost.evil.invalid', False),
                    ('loopback-port-attack', 'http://localhost:1234.evil.invalid', False)]
    cases += [(label, valid, success) for label, _, success in server_cases]
    servers = {label: url for label, url, _ in server_cases}
    for label, metadata, success in cases:
        server = servers.get(label, 'http://localhost:1234')
        marker.unlink(missing_ok=True)
        (root / 'metadata').write_text(metadata)
        result = subprocess.run(['/bin/sh', str(repo / 'scripts/runner-install.sh'), '--server',
                                 server, '--name', 'installer-test'],
                                env=env, capture_output=True, text=True)
        assert (result.returncode == 0) == success, (label, result.stdout, result.stderr)
        assert marker.exists() == success, (label, 'unverified artifact executed')
        if success:
            assert marker.read_text().splitlines() == ['service', 'install', '--server', server, '--name', 'installer-test', '--rebind']
            assert Path(str(marker)+'.token').read_text() == env['FERRY_TOKEN']
            assert Path(str(marker)+'.step').read_text() == '3', 'the service installer continues the step numbers'
        assert env['FERRY_TOKEN'] not in result.stdout + result.stderr, (label, 'token printed')
        assert '\r' not in result.stdout and '\x1b' not in result.stdout, (label, 'terminal codes in plain output')
        print('PASS', label)
    calls = Path(str(marker) + '.calls')
    def install(failures, **extra):
        marker.unlink(missing_ok=True)
        calls.unlink(missing_ok=True)
        (root / 'metadata').write_text(valid)
        return dict(env, TEST_FAILURES=','.join(failures), **extra), ['/bin/sh', str(repo / 'scripts/runner-install.sh'),
            '--server', 'http://localhost:1234', '--name', 'installer-test']
    def attempt(failures, **extra):
        environment, command = install(failures, **extra)
        result = subprocess.run(command, env=environment, capture_output=True, text=True)
        assert env['FERRY_TOKEN'] not in result.stdout + result.stderr
        return result, calls.read_text().splitlines()
    # Waits between attempts are not what is tested here.
    (tools / 'sleep').write_text('#!/bin/sh\nexit 0\n')
    (tools / 'sleep').chmod(0o755)
    result, requests = attempt(['22/503/0', '18/200/10', '33/206/0'])
    assert result.returncode == 0 and marker.exists(), (result.stdout, result.stderr)
    assert requests == ['full 0', 'full 0', 'resume 10', 'full 0'], requests
    steps = [line.rsplit(' (', 1)[0] for line in result.stdout.splitlines()]
    assert steps[:2] == ['[1/6] Check release information...', '[1/6] Check release information: Runner 1.2.3'], steps
    assert steps[2] == '[2/6] Download Runner...' and 'attempt 2/10 in 2s' in result.stdout, steps
    assert steps[-2:] == ['[3/6] Verify size and SHA256: ok', 'Installing Runner 1.2.3 as installer-test…'], steps
    print('PASS temporary download failures retry and resume, plain output has one line per change')
    result, requests = attempt(['7/000/0'] * 20)
    assert result.returncode == 7 and len(requests) == 10 and not marker.exists(), (result.returncode, requests)
    assert 'failed, attempt 10/10' in result.stdout and 'curl: (7)' in result.stderr
    result, requests = attempt(['22/404/0'])
    assert result.returncode == 22 and len(requests) == 1, 'a permanent failure must not retry'
    result, requests = attempt(['22/401/0'], TEST_FAIL_METADATA='1')
    assert result.returncode == 22 and len(requests) == 1 and '401' in result.stderr, 'a refused token must not retry'
    result, requests = attempt(['22/503/0'], TEST_FAIL_METADATA='1')
    assert result.returncode == 0 and len(requests) == 2, (result.stdout, result.stderr)
    print('PASS retries are limited and permanent failures keep curl\'s exit code')

    # A real terminal, 60 columns wide: every refresh stays on one line.
    import fcntl, pty, re, struct, termios
    def terminal(failures, term):
        environment, command = install(failures, TERM=term)
        primary, secondary = pty.openpty()
        fcntl.ioctl(secondary, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 60, 0, 0))
        process = subprocess.Popen(command, env=environment, stdin=secondary, stdout=secondary, stderr=secondary)
        os.close(secondary)
        output = b''
        while True:
            try: chunk = os.read(primary, 4096)
            except OSError: break  # Linux reports the closed terminal as EIO.
            if not chunk: break
            output += chunk
        os.close(primary)
        assert process.wait() == 0, output
        return output.decode()
    (tools / 'sleep').unlink()
    text = terminal(['18/200/10', '22/503/0'], 'xterm')
    assert env['FERRY_TOKEN'] not in text
    lines = text.replace('\r\n', '\n').split('\n')
    final = [line.rsplit('\r\x1b[K', 1)[-1] for line in lines if line]
    assert len(final) == 4, ('one line per finished step', final)
    assert [line[:5] for line in final[:3]] == ['[1/6]', '[2/6]', '[3/6]'], final
    assert 'attempt 1/10 in 2s' in text and 'attempt 1/10 in 1s' in text, ('countdown', text)
    for frame in re.split(r'[\r\n]', text):
        assert len(frame.replace('\x1b[K', '')) < 60, ('refreshed line would wrap', frame)
    print('PASS terminal output refreshes each step on one line')
    text = terminal([], 'dumb')
    assert '\x1b' not in text and '\r[' not in text, text
    print('PASS TERM=dumb prints plain lines')
    # Stream a real executable across the former cutoff, without a large in-memory fixture.
    large_size = 268435457
    large_payload = payload + b'exit 0\n'
    with (root / 'payload').open('wb') as output:
        output.write(large_payload)
        output.write(b'#')
        block = b' ' * (1024 * 1024)
        remaining = large_size - len(large_payload) - 2
        while remaining:
            count = min(remaining, len(block))
            output.write(block[:count])
            remaining -= count
        output.write(b'\n')
    with (root / 'payload').open('rb') as source:
        digest = hashlib.file_digest(source, 'sha256').hexdigest()
    (root / 'metadata').write_text(f'1.2.3\nhttps://example.invalid/runner\n{digest}\n{large_size}\n')
    marker.unlink(missing_ok=True)
    result = subprocess.run(['/bin/sh', str(repo / 'scripts/runner-install.sh'), '--server',
                             'http://localhost:1234', '--name', 'installer-test'],
                            env=env, capture_output=True, text=True)
    assert result.returncode == 0, ('large-payload', result.stdout, result.stderr)
    assert marker.exists(), 'verified large artifact was not executed'
    print('PASS large-payload', large_size)
