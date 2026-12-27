#!/usr/bin/env python3
"""Use throwaway keys to verify the official updater accepts valid bytes only."""
import os
from pathlib import Path
import subprocess
import tempfile

repo = Path(__file__).resolve().parents[2]
signer = ['node', str(repo / 'node_modules/@tauri-apps/cli/tauri.js'), 'signer']
creation_flags = subprocess.CREATE_NO_WINDOW if os.name == 'nt' else 0

with tempfile.TemporaryDirectory(prefix='updater-signature-') as directory:
    root = Path(directory)
    payload = root / 'payload.bin'
    key = root / 'test.key'
    payload.write_bytes(b'updater verification payload\n')
    commands = [
        [*signer, 'generate', '--ci', '--password', '', '--write-keys', str(key)],
        [*signer, 'sign', '--private-key-path', str(key), '--password', '',
         '--app-version', '9.9.9', str(payload)],
    ]
    for command in commands:
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL,
                       stderr=subprocess.PIPE, creationflags=creation_flags)
    subprocess.run(
        ['cargo', 'test', '--manifest-path', 'desktop/Cargo.toml', '--locked',
         'signed_download_rejects', '--', '--ignored'],
        env=dict(os.environ, UPDATER_TEST_DIR=directory), check=True, creationflags=creation_flags,
    )
