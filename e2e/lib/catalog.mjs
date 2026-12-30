/** Every runnable script, and what the few with special needs require. */
import { readdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const root = fileURLToPath(new URL('..', import.meta.url));
const RUNNABLE = /\.(mjs|py|sh|ps1)$/;

/** Not started on their own: another script calls them. */
export const PARTS = new Set(['pipelines/test-actions-execution.py', 'pipelines/test-pipelines.py', 'deployments/test-deployments.py', 'deployments/test-deployments-ui.mjs', 'platform/test-setup.py', 'upgrade/test-desktop-update-ipc.ps1']);

/** Systems a script can run on, when the thing under test exists only there. */
export const SYSTEMS = {
  'agents/test-conversation-worktree-release.mjs': ['linux'],
  'agents/test-result-review-diff.mjs': ['linux'],
  'terminal-conversation/measure-send.mjs': ['win32'],
  'terminal-conversation/test-terminal-claude-smoke.mjs': ['win32'],
  'pipelines/test-actions-windows.py': ['win32'],
  'repositories/test-contribution-actions-windows.py': ['win32'],
  'hosts/test-runner-download.ps1': ['win32'],
  'upgrade/test-desktop-update-policy.py': ['win32'],
  'clients/test-desktop-windows.mjs': ['win32'],
  'clients/test-desktop-service-switch.mjs': ['win32'],
  'clients/test-desktop-conversation-decisions-ui.mjs': ['win32'],
  'clients/test-windows-installer.ps1': ['win32'],
  'clients/test-ios-client.mjs': ['darwin'],
  'cluster/test-cluster-join.mjs': ['linux'],
  'cluster/test-cluster-start.mjs': ['linux'],
  'cluster/test-import-compose.mjs': ['linux'],
  'cluster/test-node-plan.mjs': ['linux'],
  'cluster/test-cluster-upgrade.mjs': ['linux'],
  'cluster/test-switch.mjs': ['linux'],
  'hosts/test-runner-install.py': ['darwin', 'linux'],
  'hosts/test-runner.sh': ['darwin', 'linux'],
  'pipelines/test-pipeline-classification.py': ['darwin', 'linux'],
};

/** Tools beyond Node, Python and the built programs. */
export const NEEDS = {
  docker: ['cluster/test-backends.sh', 'cluster/test-cluster-dependencies.py', 'cluster/test-cluster-join.mjs', 'cluster/test-cluster-start.mjs', 'cluster/test-import-compose.mjs', 'cluster/test-node-plan.mjs', 'cluster/test-switch.mjs', 'cluster/test-cluster-upgrade.mjs', 'deployments/test-compose-storage.py', 'deployments/test-deployments.sh', 'deployments/test-ha-topologies.py', 'deployments/test-pxc-swarm.py', 'hosts/test-ssh.sh', 'pipelines/test-pipelines.sh', 'workflows/test-sandbox-container.py', 'clients/smoke-server-image.mjs'],
};

/**
 * Left out when a whole category runs; still start by name.
 * `outdated` scripts were written for earlier screens or rules and fail today: repair, then remove the entry.
 */
const outdated = 'outdated, needs updating';
const account = 'uses the signed-in Claude Code on this computer';
const edits = 'temporarily edits source files; run alone';
const given = 'needs arguments or prepared files, see its header';
export const BY_NAME = {
  'agents/test-conversation-worktree-release.mjs': 'requires exact previous and candidate Linux release binaries',
  'terminal-conversation/measure-send.mjs': 'requires a Windows terminal test build and a signed-in Claude',
  'terminal-conversation/test-terminal-claude-smoke.mjs': 'requires Windows x64 terminal test builds and a signed-in native Claude; optional Tauri Android smoke needs a debug split APK and ADB device',
  'terminal-conversation/test-terminal-conversation-ui.mjs': 'browser acceptance with stubbed terminal traffic at 1440, 900, 390 and 320 pixels',
  'agents/test-conversation-backpressure.mjs': 'requires an isolated machine for RSS and latency measurement',
  'agents/test-conversation-compat.mjs': given,
  'agents/test-conversation-load.mjs': 'requires an isolated machine for SQLite load measurement',
  'agents/test-conversation-drafts-ui.mjs': 'two-browser P4 draft acceptance against a real server',
  'agents/test-live-output-ui.mjs': 'real server and Runner, 60 seconds of high-throughput command output',
  'agents/test-conversation-list-status-live.mjs': 'real Runner, SQLite and Chromium list status transitions',
  'agents/test-conversation-queue-ui.mjs': 'browser acceptance with independent Q7, Q14, Q16, Q18 and Q20 parts',
  'agents/test-conversation-continuity-ui.mjs': 'A17 browser acceptance for reading position, stream following and responsive layouts',
  'agents/test-execution-view-ui.mjs': 'browser acceptance with independent V2, V3, V5 and V7 parts',
  'agents/test-result-review-diff-ui.mjs': 'responsive review acceptance against the built web interface',
  'account/test-account-otp.mjs': 'requires Python Pillow and zxing-cpp for independent QR decoding',
  'agents/test-agent-platform-tools.mjs': outdated,
  'agents/test-agent-runtime.mjs': outdated,
  'agents/test-ai-agents.mjs': outdated,
  'agents/test-conversations.mjs': outdated,
  'agents/test-conversation-work-ui.mjs': outdated,
  'agents/test-models.mjs': outdated,
  'deployments/test-marketplace-form-preview.mjs': outdated,
  'hosts/test-host-upload.mjs': outdated,
  'monitoring/test-notification-sms.mjs': outdated,
  'platform/test-mail-template-workspace-ui.mjs': outdated,
  'platform/test-platform-file-catalog-ui.mjs': outdated,
  'repositories/test-repository-batch-clone.mjs': outdated,
  'repositories/test-repository-connection-reuse.mjs': outdated,
  'workflows/test-workflow-host-boundaries.mjs': outdated,
  'workflows/test-workflow-integrations.mjs': outdated,
  'workflows/test-workflow-media-ai.mjs': outdated,
  'agents/probe-chat-performance.mjs': account,
  'agents/probe-claude-substream.mjs': 'requires a signed-in Claude CLI and trusted fixture parent',
  'agents/probe-conversation-latency.mjs': 'measures for several minutes; run alone, on a quiet computer',
  'agents/test-chat.mjs': account,
  'agents/test-claude-live.mjs': account,
  'agents/test-cli-effort-live.mjs': account,
  'agents/test-codex-native-goal.mjs': 'uses the signed-in native Codex CLI on this computer',
  'agents/test-native-session-continuation.mjs': 'requires the native Codex executable (CODEX_BINARY)',
  'agents/test-codex-subagents.mjs': account,
  'agents/test-native-session-import.mjs': account,
  'cluster/test-cluster-join.mjs': 'needs root and starts privileged containers',
  'cluster/test-cluster-start.mjs': 'needs root and a computer that is not a cluster host',
  'cluster/test-import-compose.mjs': 'needs root, systemd, a prepared runtime image, and an empty Docker host',
  'cluster/test-node-plan.mjs': 'needs root and a computer that is not a cluster host',
  'cluster/test-cluster-upgrade.mjs': 'needs root, the Rust toolchain, and an empty Docker host',
  'cluster/test-switch.mjs': 'needs root and starts privileged containers',
  'pipelines/test-build-ui-mutation.py': edits,
  'pipelines/test-pipeline-mutations.py': edits,
  'platform/test-resource-policy.mjs': 'moves several gigabytes and takes long',
  'deployments/test-cloudflared.py': 'opens a public Cloudflare tunnel',
  'clients/test-desktop-windows.mjs': given,
  'clients/test-desktop-service-switch.mjs': given,
  'clients/test-desktop-conversation-decisions-ui.mjs': given,
  'clients/test-windows-installer.ps1': given,
  'pipelines/test-definition-revisions.py': given,
  'repositories/test-contribution-actions-windows.py': given,
  'upgrade/test-client-updates-rollback.mjs': given,
  'upgrade/test-workflow-storage-upgrade.py': given,
  'workflows/test-workflow-assets-s3.py': given,
  'workflows/test-workflow-drafts.py': given,
  'workflows/test-workflow-host-real.mjs': given,
  'workflows/test-workflow-sandbox-linux-vm.py': given,
  'workflows/test-workflow-ssh-linux-vm.py': given,
};

export function scripts() {
  return readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && entry.name !== 'lib')
    .flatMap(entry => readdirSync(join(root, entry.name)).filter(name => RUNNABLE.test(name)).map(name => `${entry.name}/${name}`))
    .filter(path => !PARTS.has(path))
    .sort()
    .map(path => ({
      path,
      category: path.split('/')[0],
      name: basename(path).replace(RUNNABLE, '').replace(/^(test|probe)-/, ''),
      systems: path === 'cluster/test-cluster.mjs' && process.env.FERRY_TEST_CLUSTER_TRANSPORT === 'direct'
        ? ['linux'] : SYSTEMS[path] ?? ['darwin', 'linux', 'win32'],
      byName: BY_NAME[path],
      needs: Object.keys(NEEDS).filter(tool => NEEDS[tool].includes(path)),
    }));
}

/** A path, a bare name (`platform-ui`), or a whole category (`account`; `cluster/` when a script has the same name). */
export function find(query, all = scripts()) {
  const wanted = query.replaceAll('\\', '/').replace(/^(\.\/)?e2e\//, '');
  const exact = all.filter(script => script.path === wanted || script.name === wanted || basename(script.path) === wanted);
  if (!exact.length && wanted === 'ui') return all.filter(script => script.name.endsWith('-ui'));
  return exact.length ? exact : all.filter(script => script.category === wanted.replace(/\/$/, ''));
}
