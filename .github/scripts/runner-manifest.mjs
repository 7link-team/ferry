import { createHash, createPublicKey, verify } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

export const targets = {
  'x86_64-unknown-linux-gnu': 'ferry-runner-x86_64-unknown-linux-gnu',
  'aarch64-unknown-linux-gnu': 'ferry-runner-aarch64-unknown-linux-gnu',
  'x86_64-apple-darwin': 'ferry-runner-x86_64-apple-darwin',
  'aarch64-apple-darwin': 'ferry-runner-aarch64-apple-darwin',
  'x86_64-pc-windows-msvc': 'ferry-runner-x86_64-pc-windows-msvc.exe',
};

export function generate(directory, version, repository, protocol, cluster) {
  if (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(version)) throw new Error('Invalid release version');
  if (!/^[\w-]+\/[\w.-]+$/.test(repository) || repository.endsWith('/..')) throw new Error('Invalid repository');
  if (!Number.isSafeInteger(protocol) || protocol < 1) throw new Error('Invalid protocol');
  const catalog = { schema: 1, protocol, version, targets: {} };
  for (const [target, file] of Object.entries(targets)) {
    const bytes = readFileSync(resolve(directory, file));
    if (!bytes.length) throw new Error(`${file}: empty artifact`);
    catalog.targets[target] = {
      url: `https://github.com/${repository}/releases/download/v${version}/${file}`,
      size: bytes.length,
      sha256: createHash('sha256').update(bytes).digest('hex'),
    };
  }
  if (cluster) catalog.cluster = cluster;
  return catalog;
}

function clusterMetadata(repository, serverDigest, nodeDigest) {
  if (!serverDigest && !nodeDigest) return undefined;
  for (const digest of [serverDigest, nodeDigest]) {
    if (!/^sha256:[a-f0-9]{64}$/.test(digest ?? '')) throw new Error('Cluster images require both published digests');
  }
  const schema = readFileSync(new URL('../../crates/server/src/schema.rs', import.meta.url), 'utf8');
  const release = readFileSync(new URL('../../crates/protocol/src/release.rs', import.meta.url), 'utf8');
  const schemaFormat = schema.match(/^const REVIEWED_MIGRATION: &str = "([^"]+)";$/m)?.[1];
  const oldestVersion = schema.match(/^const OLDEST_COMPATIBLE: &str = "([^"]+)";$/m)?.[1];
  const stateFormat = Number(release.match(/^pub const CLUSTER_STATE_FORMAT: u32 = (\d+);$/m)?.[1]);
  if (!schemaFormat || !oldestVersion || !Number.isSafeInteger(stateFormat)) throw new Error('Invalid cluster release format');
  const image = `ghcr.io/${repository.toLowerCase()}`;
  return {
    server_image: `${image}-server@${serverDigest}`,
    node_image: `${image}-node@${nodeDigest}`,
    schema_format: schemaFormat,
    state_format: stateFormat,
    oldest_compatible_version: oldestVersion,
  };
}

export function verifySignature(bytes, signature, publicKey) {
  const publicLines = Buffer.from(publicKey.trim(), 'base64').toString('utf8').trim().split(/\r?\n/);
  const keyBytes = Buffer.from(publicLines[1] ?? '', 'base64');
  const lines = Buffer.from(signature.trim(), 'base64').toString('utf8').trim().split(/\r?\n/);
  const signed = Buffer.from(lines[1] ?? '', 'base64');
  if (keyBytes.length !== 42 || signed.length !== 74 || signed.subarray(0, 2).toString() !== 'ED' || !signed.subarray(2, 10).equals(keyBytes.subarray(2, 10))) throw new Error('Invalid signing key or signature');
  const key = createPublicKey({ key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), keyBytes.subarray(10)]), format: 'der', type: 'spki' });
  if (!verify(null, createHash('blake2b512').update(bytes).digest(), key, signed.subarray(10))) throw new Error('Invalid catalog signature');
  if (!lines[2]?.startsWith('trusted comment: ') || !verify(null, Buffer.concat([signed.subarray(10), Buffer.from(lines[2].slice('trusted comment: '.length))]), key, Buffer.from(lines[3] ?? '', 'base64'))) throw new Error('Invalid trusted comment signature');
}

export function checkVersions(version, cargoVersion, tag) {
  if (version !== cargoVersion || (tag && tag !== `v${version}`)) throw new Error('Package, Cargo and release tag versions must agree');
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [, , directory, version, repository] = process.argv;
  const cargo = readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8');
  checkVersions(version, cargo.match(/^version = "([^"]+)"$/m)?.[1], process.env.GITHUB_REF_TYPE === 'tag' ? process.env.GITHUB_REF_NAME : undefined);
  const protocol = Number(readFileSync(new URL('../../crates/protocol/src/lib.rs', import.meta.url), 'utf8').match(/pub const VERSION: u32 = (\d+);/)?.[1]);
  const { CLUSTER_SERVER_IMAGE_DIGEST: serverDigest, CLUSTER_NODE_IMAGE_DIGEST: nodeDigest } = process.env;
  const cluster = clusterMetadata(repository, serverDigest, nodeDigest);
  const runnerCatalog = resolve(directory, 'runner-update.json');
  const clusterCatalog = resolve(directory, 'cluster-update.json');
  const catalogBytes = (metadata) => `${JSON.stringify(generate(directory, version, repository, protocol, metadata), null, 2)}\n`;
  if (process.argv.includes('--verify')) {
    const config = JSON.parse(readFileSync(new URL('../../desktop/tauri.conf.json', import.meta.url), 'utf8'));
    const verified = (path) => {
      const bytes = readFileSync(path);
      verifySignature(bytes, readFileSync(`${path}.sig`, 'utf8'), config.plugins.updater.pubkey);
      return bytes.toString();
    };
    if (verified(runnerCatalog) !== catalogBytes()) throw new Error('Signed runner catalog does not match release artifacts');
    if (cluster || existsSync(clusterCatalog)) {
      const bytes = verified(clusterCatalog);
      const signed = JSON.parse(bytes).cluster;
      const metadata = cluster ?? clusterMetadata(
        repository,
        signed?.server_image?.split('@')[1],
        signed?.node_image?.split('@')[1],
      );
      if (!metadata || bytes !== catalogBytes(metadata)) throw new Error('Signed cluster catalog does not match release artifacts');
    }
    console.log('PASS signed runner catalog and release artifacts');
  } else {
    if (process.env.GITHUB_REF_TYPE === 'tag' && !cluster) throw new Error('Tagged releases require cluster image digests');
    writeFileSync(runnerCatalog, catalogBytes());
    if (cluster) writeFileSync(clusterCatalog, catalogBytes(cluster));
  }
}
