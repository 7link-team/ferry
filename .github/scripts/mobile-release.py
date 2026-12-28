"""Validate and stage native mobile packages for the shared release collector."""
import argparse
import hashlib
import json
import os
import pathlib
import plistlib
import re
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
import zipfile

ANDROID_RELEASE_SIGNER = '7dfd8b4844cc4ea96628af69e04e8156df5b1cd7a6b5ac2241e55391b6d2652c'
ANDROID_NS = '{http://schemas.android.com/apk/res/android}'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def configuration(root, ref):
    project = json.loads((root / 'package.json').read_text(encoding='utf-8'))
    native = json.loads((root / 'desktop/tauri.conf.json').read_text(encoding='utf-8'))
    version = project['version']
    require(re.fullmatch(r'\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?', version), 'Invalid version')
    require(version == native['version'], 'Project and native versions differ')
    if ref.startswith('refs/tags/'):
        require(ref == f'refs/tags/v{version}', 'Tag and package version differ')
    require(re.fullmatch(r'[A-Za-z0-9._-]+', project['name']), 'Invalid package name')
    return {**native, 'name': project['name'], 'version': version}


def names(config):
    stem = f"{config['name']}-v{config['version']}"
    return {
        'arm64-v8a': f'{stem}-android-arm64-v8a.apk',
        'x86_64': f'{stem}-android-x86_64.apk',
        'device': f'{stem}-ios-arm64-unsigned.ipa',
        'simulator': f'{stem}-ios-arm64-simulator.app.zip',
        'signing': f'{stem}-mobile-SIGNING.txt',
    }


def flutter_configuration(root, config, sha):
    brand = json.loads((root / 'mobile/brand/brand.json').read_text(encoding='utf-8'))
    identifier = brand['applicationId']
    require(identifier != config['identifier'], 'Flutter and Tauri must use distinct Android application IDs')
    require(re.fullmatch(r'[0-9a-f]{40}', sha), 'Expected the exact release commit SHA')
    head = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip()
    require(head == sha, 'Checked-out commit differs from the release commit')
    return {**config, 'identifier': identifier, 'commit': sha}


def flutter_names(config):
    stem = f"{config['name']}-v{config['version']}-flutter-android"
    return {abi: f'{stem}-{abi}.apk' for abi in ('arm64-v8a', 'x86_64')}


def contents(package):
    require(package.testzip() is None, 'Package ZIP integrity check failed')
    require(not any(any(value in name.lower() for value in
        ('ferry-server', 'ferry-sandbox', 'actions-worker-')) for name in package.namelist()),
        'Mobile package contains a server sidecar')


def android_abi(path):
    with zipfile.ZipFile(path) as package:
        contents(package)
        for name in ('AndroidManifest.xml', 'classes.dex'):
            require(name in package.namelist() and package.getinfo(name).file_size > 0,
                    f'Missing Android client content: {name}')
        abis = {name.split('/')[1] for name in package.namelist()
                if re.fullmatch(r'lib/[^/]+/[^/]+\.so', name) and package.getinfo(name).file_size > 0}
        require(len(abis) == 1 and abis <= {'arm64-v8a', 'x86_64'}, 'Missing or unexpected native Android ABI')
        return abis.pop()


def apple_contents(config, path, platform):
    with zipfile.ZipFile(path) as package:
        contents(package)
        pattern = r'Payload/[^/]+\.app/Info.plist' if platform == 'iPhoneOS' else r'[^/]+\.app/Info.plist'
        plists = [name for name in package.namelist() if re.fullmatch(pattern, name)]
        require(len(plists) == 1, 'Expected one native Apple app')
        info = plistlib.loads(package.read(plists[0]))
        require(info.get('CFBundleIdentifier') == config['identifier'], 'Apple package identity mismatch')
        # Apple's short bundle version is numeric; the release filename retains
        # the full semver prerelease suffix from the checked-out tag/config.
        numeric = config['version'].split('-')[0].split('+')[0]
        require(info.get('CFBundleShortVersionString') == numeric, 'Apple package version mismatch')
        require(info.get('CFBundleSupportedPlatforms') == [platform], 'Apple package platform mismatch')
        binary = plists[0].rsplit('/', 1)[0] + '/' + info.get('CFBundleExecutable', '')
        require(binary in package.namelist() and package.getinfo(binary).file_size > 0,
                'Missing native Apple client executable')


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def checksum(path):
    path.with_name(path.name + '.sha256').write_text(f'{digest(path)}  {path.name}\n', encoding='utf-8')


def signer(apksigner, apk):
    """SHA-256 of the APK's only signing certificate, as lowercase hex."""
    report = subprocess.check_output([str(apksigner), 'verify', '--print-certs', str(apk)], text=True)
    digests = re.findall(r'Signer #\d+ certificate SHA-256 digest: ([0-9a-f]{64})', report)
    require(len(digests) == 1, 'Expected exactly one Android signer')
    return digests[0]


def stage_android(config, apks, output, aapt, apksigner=None, expected_signer=None):
    require(len(apks) == 2, 'Exactly two split release APKs are required')
    found = set()
    for apk in apks:
        abi = android_abi(apk)
        require(abi not in found, 'Duplicate Android ABI')
        found.add(abi)
        metadata = subprocess.check_output([str(aapt), 'dump', 'badging', str(apk)], text=True)
        require(f"name='{config['identifier']}'" in metadata, 'Android package identity mismatch')
        require(f"versionName='{config['version']}'" in metadata, 'Android package version mismatch')
        require('application-debuggable' not in metadata, 'Android package must be a release build')
        if expected_signer:
            require(signer(apksigner, apk) == expected_signer, 'Android package is not signed with the persistent release key')
        target = output / names(config)[abi]
        shutil.copyfile(apk, target)
        checksum(target)


def check_flutter_apk(config, apk, abi, apkanalyzer, apksigner):
    require(android_abi(apk) == abi, 'Flutter Android ABI mismatch')
    with zipfile.ZipFile(apk) as package:
        for name in (f'lib/{abi}/libapp.so', f'lib/{abi}/libflutter.so'):
            require(name in package.namelist() and package.getinfo(name).file_size > 0,
                    f'Missing Flutter Android content: {name}')
        require(any(entry.filename.startswith('assets/flutter_assets/') and entry.file_size > 0
                    for entry in package.infolist()), 'Missing Flutter application assets')
    manifest = ET.fromstring(subprocess.check_output([str(apkanalyzer), 'manifest', 'print', str(apk)], text=True))
    require(manifest.get('package') == config['identifier'], 'Flutter Android package identity mismatch')
    numeric = re.split(r'[-+]', config['version'], maxsplit=1)[0]
    require(manifest.get(ANDROID_NS + 'versionName') == numeric, 'Flutter Android versionName mismatch')
    require(re.fullmatch(r'[1-9][0-9]*', manifest.get(ANDROID_NS + 'versionCode', '')),
            'Invalid Flutter Android versionCode')
    application = manifest.find('application')
    require(application is not None, 'Missing Flutter Android application manifest')
    require(application.get(ANDROID_NS + 'debuggable', 'false') == 'false', 'Flutter APK must be a release build')
    for key, expected in [('client.release_version', config['version']), ('client.release_commit', 'git:' + config['commit'])]:
        values = [entry.get(ANDROID_NS + 'value') for entry in application.findall('meta-data')
                  if entry.get(ANDROID_NS + 'name') == key]
        require(values == [expected], f'Flutter Android manifest mismatch: {key}')
    require(signer(apksigner, apk) == ANDROID_RELEASE_SIGNER,
            'Flutter APK is not signed with the persistent release key')


def stage_flutter_android(config, source, output, apkanalyzer, apksigner):
    for abi, name in flutter_names(config).items():
        apk = source / f'app-{abi}-release.apk'
        require(apk.is_file(), f'Missing Flutter split APK: {apk.name}')
        check_flutter_apk(config, apk, abi, apkanalyzer, apksigner)
        target = output / name
        shutil.copyfile(apk, target)
        checksum(target)


def verify_flutter_android(config, output, apkanalyzer, apksigner):
    names_by_abi = flutter_names(config)
    for abi, name in names_by_abi.items():
        check_flutter_apk(config, verify_checksum(output, name), abi, apkanalyzer, apksigner)
    expected = {asset for name in names_by_abi.values() for asset in (name, name + '.sha256')}
    require({path.name for path in output.glob('*-flutter-android-*')} == expected,
            'Unexpected Flutter Android release asset')


def verify_flutter_tag(config, tag, *, published=False):
    require(tag == f"v{config['version']}", 'Release tag differs from the Flutter package version')
    repo = os.environ['GITHUB_REPOSITORY']
    refs = json.loads(subprocess.check_output(
        ['gh', 'api', f'repos/{repo}/git/matching-refs/tags/{tag}'], text=True))
    target = next((ref['object'] for ref in refs if ref['ref'] == f'refs/tags/{tag}'), None)
    if target is None:
        require(not published, 'Published Flutter release is missing its Git tag')
        return
    while target['type'] == 'tag':
        detail = subprocess.check_output(['gh', 'api', f"repos/{repo}/git/tags/{target['sha']}"], text=True)
        target = json.loads(detail)['object']
    require(target['type'] == 'commit' and target['sha'] == config['commit'],
            'Release tag points to a different commit than the Flutter APKs')


def verify_published_flutter_android(config, output, tag, apkanalyzer, apksigner):
    verify_flutter_tag(config, tag, published=True)
    with tempfile.TemporaryDirectory(prefix='published-flutter-android-') as directory:
        subprocess.run(['gh', 'release', 'download', tag, '--repo', os.environ['GITHUB_REPOSITORY'],
                        '--pattern', '*-flutter-android-*', '--dir', directory], check=True)
        published = pathlib.Path(directory)
        verify_flutter_android(config, published, apkanalyzer, apksigner)
        for name in flutter_names(config).values():
            checksum_name = name + '.sha256'
            require((output / checksum_name).read_bytes() == (published / checksum_name).read_bytes(),
                    f'Published Flutter APK differs from the collected artifact: {name}')


def stage_ios(config, ipa, simulator, output):
    for key, source, platform in [('device', ipa, 'iPhoneOS'), ('simulator', simulator, 'iPhoneSimulator')]:
        apple_contents(config, source, platform)
        target = output / names(config)[key]
        shutil.copyfile(source, target)
        checksum(target)
    disclosure = output / names(config)['signing']
    disclosure.write_text(
        'Android APKs are release builds signed with the persistent release key; tagged releases '
        'refuse any other signer. Installations from earlier debug-signed releases need one reinstall.\n'
        'The simulator archive runs only in an ARM64 iOS simulator.\n'
        'The device IPA is unsigned and cannot be installed on a physical iPhone until signed '
        'with a valid Apple team and provisioning profile. No App Store publication was performed.\n',
        encoding='utf-8')
    checksum(disclosure)


def verify_checksum(output, name):
    path = output / name
    require(path.is_file() and path.stat().st_size > 0, f'Missing mobile release asset: {name}')
    sums = path.with_name(path.name + '.sha256')
    require(sums.is_file(), f'Missing mobile checksum: {name}')
    require(sums.read_text(encoding='utf-8') == f'{digest(path)}  {name}\n', f'Mobile checksum mismatch: {name}')
    return path


def verify(config, output):
    for key, name in names(config).items():
        path = verify_checksum(output, name)
        if key in ('arm64-v8a', 'x86_64'):
            require(android_abi(path) == key, 'Android ABI mismatch')
        elif key in ('device', 'simulator'):
            apple_contents(config, path, 'iPhoneOS' if key == 'device' else 'iPhoneSimulator')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['android', 'flutter-android', 'ios', 'verify', 'verify-flutter-android', 'version'])
    parser.add_argument('--output', type=pathlib.Path, default=pathlib.Path('release-assets'))
    parser.add_argument('--commit', default=os.environ.get('GITHUB_SHA', ''))
    parser.add_argument('--release-tag')
    parser.add_argument('--published-tag')
    args = parser.parse_args()
    root = pathlib.Path.cwd()
    config = configuration(root, os.environ.get('GITHUB_REF', ''))
    if args.mode == 'version':
        print(config['version'])
        return
    args.output.mkdir(parents=True, exist_ok=True)
    if args.mode == 'android':
        apks = list((root / 'desktop/gen/android/app/build/outputs/apk').rglob('*.apk'))
        tools = pathlib.Path(os.environ['ANDROID_HOME']) / 'build-tools/36.0.0'
        expected = os.environ.get('MOBILE_ANDROID_CERT_SHA256', '').replace(':', '').lower() or None
        # A tag must ship the persistent key; other builds may fall back to the debug key.
        require(expected or not os.environ.get('GITHUB_REF', '').startswith('refs/tags/'),
                'Tagged releases require the persistent Android signing certificate')
        stage_android(config, apks, args.output, tools / 'aapt', tools / 'apksigner', expected)
    elif args.mode in ('flutter-android', 'verify-flutter-android'):
        sdk = pathlib.Path(os.environ['ANDROID_HOME'])
        analyzer = sdk / 'cmdline-tools/latest/bin/apkanalyzer'
        apksigner = sdk / 'build-tools/36.0.0/apksigner'
        flutter = flutter_configuration(root, config, args.commit)
        if args.mode == 'flutter-android':
            stage_flutter_android(flutter, root / 'mobile/build/app/outputs/flutter-apk', args.output, analyzer, apksigner)
        else:
            verify_flutter_android(flutter, args.output, analyzer, apksigner)
            if args.release_tag:
                verify_flutter_tag(flutter, args.release_tag)
            if args.published_tag:
                verify_published_flutter_android(flutter, args.output, args.published_tag, analyzer, apksigner)
    elif args.mode == 'ios':
        ipas = list((root / 'desktop/gen/apple/build/arm64').glob('*.ipa'))
        require(len(ipas) == 1, 'One unsigned device IPA is required')
        stage_ios(config, ipas[0], root / 'build-artifacts/mobile-ios/simulator-client.app.zip', args.output)
    else:
        verify(config, args.output)


if __name__ == '__main__':
    main()
