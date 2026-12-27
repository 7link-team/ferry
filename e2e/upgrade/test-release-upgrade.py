#!/usr/bin/env python3
"""Upgrade a recent release, with data, to the current build. Pass OLD_SERVER NEW_SERVER.

This guards the 1.0 promise that every released version upgrades to the next
(ADR "1.0 readiness decisions"). The old binary is a recent release, so the
script seeds through today's API and skips what that release does not have yet
(404). FERRY_TEST_DATABASE_URL optionally names an empty disposable MySQL or
PostgreSQL database.
"""
import http.cookiejar
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

if os.environ.get('GITHUB_ACTIONS'):
    def report_failure(kind, error, trace):
        message = f'{kind.__name__}: {error}'.replace('%', '%25').replace('\r', '%0D').replace('\n', '%0A')
        print(f'::error::{message}', flush=True)
        sys.__excepthook__(kind, error, trace)
    sys.excepthook = report_failure

old, new = (str(Path(binary).resolve()) for binary in sys.argv[1:])
EMAIL, PASSWORD = 'release-upgrade@example.invalid', 'temporary-release-upgrade-password'

with tempfile.TemporaryDirectory(prefix='release-upgrade-') as directory:
    data = Path(directory)
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    origin = f'http://127.0.0.1:{port}/api'
    env = dict(os.environ, FERRY_DATA_DIR=directory, FERRY_BIND=f'127.0.0.1:{port}')
    env.pop('FERRY_DATABASE_URL', None)
    if os.environ.get('FERRY_TEST_DATABASE_URL'):
        env['FERRY_DATABASE_URL'] = os.environ['FERRY_TEST_DATABASE_URL']
    jar = http.cookiejar.CookieJar()
    client = urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(jar))
    bare = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(path, body=None, method=None, token=None):
        headers = {'Content-Type': 'application/json', 'X-Ferry-Request': '1', 'Accept-Language': 'en'}
        if token:
            headers['Authorization'] = 'Bearer ' + token
        req = urllib.request.Request(origin + path, method=method, headers=headers,
                                     data=json.dumps(body).encode() if body is not None else None)
        try:
            response = (bare if token else client).open(req, timeout=30)
        except urllib.error.HTTPError as error:
            response = error
        raw = response.read()
        try:
            return response.code, (json.loads(raw) if raw else None)
        except ValueError:
            # Older releases answer unknown API paths with the web app.
            return response.code, None

    def request(path, body=None, method=None, expected=200, token=None):
        code, result = call(path, body, method, token)
        assert code == expected, (path, code, result)
        return result

    with open(data / 'server.log', 'wb') as log:
        def launch(binary):
            process = subprocess.Popen([binary], env=env, stdout=log, stderr=log,
                creationflags=subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0)
            for _ in range(1800):
                if process.poll() is not None:
                    log.flush()
                    raise AssertionError((data / 'server.log').read_text(encoding='utf8', errors='replace')[-6000:])
                try:
                    status = request('/status')
                    if status['ok']:
                        return process, status
                except OSError:
                    pass
                time.sleep(.1)
            process.terminate()
            process.wait(timeout=20)
            raise AssertionError('server startup timed out')

        def stop(process):
            process.terminate()
            try:
                process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                process.kill()
                raise AssertionError('server did not stop within 20 s')

        process, before = launch(old)
        seeded = []
        try:
            request('/setup', {'email': EMAIL, 'name': 'Release upgrade', 'password': PASSWORD,
                               'token': (data / 'setup-token').read_text().strip()})
            workspace = request('/workspaces', {'name': 'Release upgrade', 'slug': 'release-upgrade'})['id']
            root = '/workspaces/' + workspace
            plain = request(root + '/variables', {'name': 'UPGRADE_PLAIN', 'scope': 'global', 'kind': 'plain',
                                                  'value': 'kept-across-upgrade'}, expected=201)['id']
            secret = request(root + '/variables', {'name': 'UPGRADE_SECRET', 'scope': 'global', 'kind': 'secret',
                                                   'value': 'never-shown-after-upgrade'}, expected=201)['id']
            seeded.append('variables')
            token = None
            code, created = call('/profile/tokens', {'name': 'upgrade', 'workspace_id': workspace})
            if code == 200 and isinstance(created, dict):
                token = created['token']
                request(root + '/variables', token=token)
                seeded.append('api-token')
            else:
                assert code in (404, 405) or created is None, (code, created)
            item = None
            code, created = call(root + '/work-items', {'kind': 'task', 'title': 'Survives the upgrade'})
            if code in (200, 201) and isinstance(created, dict):
                item = created['id']
                seeded.append('work-item')
            else:
                assert code in (404, 405) or created is None, (code, created)
        finally:
            stop(process)

        # Start twice: the second start must find nothing left to migrate.
        for attempt in range(2):
            process, after = launch(new)
            try:
                assert after['version'] != before['version'] or old == new, (before, after)
                jar.clear()
                request('/sessions', {'email': EMAIL, 'password': PASSWORD})
                assert workspace in json.dumps(request('/me')), 'the member still sees the workspace'
                variables = {row['id']: row for row in request(root + '/variables')['items']}
                assert variables[plain]['value'] == 'kept-across-upgrade', variables[plain]
                assert variables[secret].get('value') in (None, ''), 'a secret is never returned'
                if token:
                    listed = request(root + '/variables', token=token)['items']
                    assert {row['id'] for row in listed} >= {plain, secret}, 'an API token issued before the upgrade still works'
                if item:
                    kept = request(root + '/work-items/' + item)
                    assert kept['title'] == 'Survives the upgrade', kept
                created = request(root + '/work-items', {'kind': 'task', 'title': 'Created after the upgrade'}, expected=201)
                assert request(root + '/work-items/' + created['id'])['title'] == 'Created after the upgrade'
            finally:
                stop(process)
        print(f"PASS: {before['version']} -> {after['version']} keeps the account, workspace, "
              f"{', '.join(seeded)}; restarts cleanly; new work items can be created")
