"""Stage an offline, local-only macOS candidate. Never builds or runs the app.

From the repository root in the project's private offline Bash shell:

    slot=$(python3 -B scripts/package-macos.py prepare)
    CARGO_TARGET_DIR="$PWD/.work/$slot/target" pnpm exec tauri build --no-bundle \
        --config "$PWD/src-tauri/packaging/macos.json" -- --locked
    python3 -B scripts/package-macos.py assemble "$slot" [--dmg]
    python3 -B scripts/package-macos.py verify "$slot"
    python3 -B scripts/package-macos.py preflight "$slot"

Preflight only checks the verified bundle against the running macOS version,
free space and one fixed candidate location. It never lists installed apps,
follows an existing target, installs an update or changes any settings.

Only the explicit --dmg option runs hdiutil. No signing, installation, launch,
notarization, credentials, updater or publication. Use an isolated test account
for later manual acceptance. The manifest describes inputs, not test results.
Verification trusts the private build slot and current project, not paths
listed by the candidate. It checks local consistency, not code signing.
"""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import plistlib
import re
import secrets
import shutil
import stat
import struct
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
WORK = ROOT / '.work'
NATIVE = ROOT / 'src-tauri'
CONFIG = NATIVE / 'packaging/macos.json'
EXECUTABLE = 'agent-usage-monitor'
PRODUCT = 'Agent Usage Monitor'
# Keep the release marker distinct from the public Finder and Dock name.
CANDIDATE_MARKER = PRODUCT + ' Candidate'
IDENTIFIER = 'io.github.john1010cmd.agentusagemonitor.candidate'
SLOT = 'macos-candidate-'
APPLICATIONS = Path('/Applications')


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def offline_shell():
    require(sys.platform == 'darwin' and Path.cwd() == ROOT,
            '请在 macOS 上从仓库根目录运行。')
    check_path(WORK, directory=True)
    expected = {
        'HOME': str(WORK / 'native/tool-home'),
        'RUSTUP_HOME': str(WORK / 'native/rustup'),
        'CARGO_HOME': str(WORK / 'native/cargo'),
        'CARGO_NET_OFFLINE': 'true',
        'COREPACK_ENABLE_NETWORK': '0',
    }
    require(all(os.environ.get(k) == v for k, v in expected.items())
            and shutil.which('cargo') == str(WORK / 'native/cargo/bin/cargo')
            and shutil.which('pnpm') == str(WORK / 'bin/pnpm'),
            '请先按实施计划配置项目私有离线工具链。')


def check_path(path, directory=False):
    """Do not follow links through any project-relative path component."""
    current = ROOT
    for part in path.relative_to(ROOT).parts:
        current = current / part
        info = current.lstat()
        kind = stat.S_ISDIR if directory or current != path else stat.S_ISREG
        require(kind(info.st_mode), '拒绝链接和非常规候选输入。')
    return info


def digest(path):
    check_path(path)
    result = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            result.update(block)
    return result.hexdigest()


def save(path, content):
    with path.open('xb') as stream:
        stream.write(content)


def encode(data):
    return (json.dumps(data, sort_keys=True, indent=2) + '\n').encode()


# Fixed PNGs for the five macOS iconset sizes at 1x and 2x. Some pixel
# dimensions serve two different logical sizes and need both element tags.
ICON_SPECS = (
    (16, 'icon-16.png', (b'icp4',)),
    (32, 'icon-32.png', (b'icp5', b'ic11')),
    (64, 'icon-64.png', (b'ic12',)),
    (128, 'icon.png', (b'ic07',)),
    (256, 'icon-256.png', (b'ic08', b'ic13')),
    (512, 'icon-512.png', (b'ic09', b'ic14')),
    (1024, 'icon-1024.png', (b'ic10',)),
)


def inputs():
    """Pin project files across the separate, explicitly invoked release build."""
    paths = [ROOT / name for name in (
        'index.html', 'package.json', 'pnpm-lock.yaml', 'rust-toolchain.toml',
        'tsconfig.json', 'vite.config.ts', 'src-tauri/Cargo.toml', 'src-tauri/Cargo.lock',
        'src-tauri/tauri.conf.json', 'src-tauri/build.rs',
        'src-tauri/packaging/macos.json', 'scripts/package-macos.py',
    )]
    paths.extend(NATIVE / 'icons' / name for _, name, _ in ICON_SPECS)
    for folder in ('src', 'src-tauri/src', 'src-tauri/migrations', 'src-tauri/capabilities',
                   'src-tauri/tests/fixtures'):
        base = ROOT / folder
        check_path(base, directory=True)
        for path in base.rglob('*'):
            require(not path.is_symlink(), '候选源码不接受链接。')
            if not path.is_dir():
                paths.append(path)
    hashes = {path.relative_to(ROOT).as_posix(): digest(path) for path in paths}
    base = json.loads((NATIVE / 'tauri.conf.json').read_bytes())
    candidate = json.loads(CONFIG.read_bytes())
    require(candidate == {'identifier': IDENTIFIER, 'productName': CANDIDATE_MARKER, 'bundle': {'active': False}}
            and base['productName'] == PRODUCT
            and base['identifier'] + '.candidate' == IDENTIFIER and not base['bundle']['active'],
            '候选标识或配置已变化，请检查打包入口。')
    version = base['version']
    require(re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version)
            and version == json.loads((ROOT / 'package.json').read_bytes())['version'],
            '前端与 Tauri 版本不一致，或版本不是三段数字。')
    # Read only the existing package stanza. The system Python may lack tomllib.
    cargo = (NATIVE / 'Cargo.toml').read_text(encoding='utf-8').split('\n[', 1)[0]
    require(cargo.startswith('[package]\n') and f'name = "{EXECUTABLE}"' in cargo.splitlines()
            and f'version = "{version}"' in cargo.splitlines(), 'Cargo 名称或版本不一致。')
    return {
        'version': version, 'identifier': IDENTIFIER, 'product': PRODUCT,
        'inputSha256': hashlib.sha256(encode(hashes)).hexdigest(),
        'pnpmLockSha256': hashes['pnpm-lock.yaml'], 'cargoLockSha256': hashes['src-tauri/Cargo.lock'],
        'configSha256': hashes['src-tauri/packaging/macos.json'],
    }


def prepare():
    metadata = inputs()
    slot = WORK / (SLOT + secrets.token_hex(12))
    slot.mkdir(mode=0o700)
    (slot / 'target').mkdir(mode=0o700)
    metadata['slot'] = slot.name
    save(slot / 'prepared.json', encode(metadata))
    print(slot.name)


def inspect_binary(path):
    """Require a native thin Mach-O executable carrying the opt-in Tauri ID."""
    with path.open('rb') as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        magic, cpu, _, kind, count, length = struct.unpack_from('<6I', data)
        arch = {0x0100000C: 'arm64', 0x01000007: 'x86_64'}.get(cpu)
        require(magic == 0xfeedfacf and kind == 2 and arch == os.uname().machine
                and 0 < count <= 4096 and 32 + length <= len(data),
                '需要与本机架构匹配的单架构 macOS 可执行文件。')
        offset = 32
        minimum = None
        for _ in range(count):
            command, size = struct.unpack_from('<II', data, offset)
            require(size >= 8 and offset + size <= 32 + length, 'Mach-O 载入命令无效。')
            if command == 0x32:  # LC_BUILD_VERSION
                platform, minimum = struct.unpack_from('<II', data, offset + 8)
                require(size >= 24 and platform == 1, '目标平台不是 macOS。')
            elif command == 0x24:  # LC_VERSION_MIN_MACOSX
                require(size >= 16, '缺少有效最低系统版本。')
                minimum, = struct.unpack_from('<I', data, offset + 8)
            offset += size
        # The ordinary app also knows the candidate ID as a guard. Only the
        # candidate's embedded Tauri configuration includes the build marker.
        require(offset == 32 + length and minimum and data.find(IDENTIFIER.encode()) >= 0
                and data.find(CANDIDATE_MARKER.encode()) >= 0 and data.find(b'AUM_SYNTHETIC_ALPHA') < 0,
                '最低 macOS 版本或候选配置缺失，或误用了调试构建。')
        return arch, f'{minimum >> 16}.{(minimum >> 8) & 255}.{minimum & 255}'


def app_icon():
    elements = bytearray()
    for size, name, tags in ICON_SPECS:
        path = NATIVE / 'icons' / name
        require(check_path(path).st_size <= 8 * 1024 * 1024, f'候选图标 {name} 过大。')
        png = path.read_bytes()
        header = b'\x89PNG\r\n\x1a\n' + struct.pack('>I4sIIBB', 13, b'IHDR', size, size, 8, 6)
        require(png.startswith(header) and png.endswith(b'\0\0\0\0IEND\xaeB\x60\x82'),
                f'候选图标 {name} 需要 {size} × {size} 的 8 位 RGBA PNG。')
        for tag in tags:
            elements.extend(struct.pack('>4sI', tag, 8 + len(png)))
            elements.extend(png)
    return struct.pack('>4sI', b'icns', 8 + len(elements)) + elements


def app_info(metadata):
    return plistlib.dumps({
        'CFBundleExecutable': EXECUTABLE, 'CFBundleName': PRODUCT, 'CFBundleDisplayName': PRODUCT,
        'CFBundlePackageType': 'APPL', 'CFBundleIdentifier': IDENTIFIER, 'CFBundleInfoDictionaryVersion': '6.0',
        'CFBundleVersion': metadata['version'], 'CFBundleShortVersionString': metadata['version'],
        'CFBundleIconFile': 'AppIcon.icns', 'LSMinimumSystemVersion': metadata['minimumMacOS'],
        'NSHighResolutionCapable': True,
    })


def app_bundle(folder, binary, metadata):
    app = folder / 'payload' / (PRODUCT + '.app') / 'Contents'
    (app / 'MacOS').mkdir(parents=True)
    (app / 'Resources').mkdir()
    dest = app / 'MacOS' / EXECUTABLE
    original = digest(binary)
    with binary.open('rb') as source, dest.open('xb') as target:
        shutil.copyfileobj(source, target)
    require(digest(dest) == original == digest(binary), '打包期间可执行文件发生变化。')
    dest.chmod(0o700)
    arch, minimum = inspect_binary(dest)
    metadata.update(architecture=arch, minimumMacOS=minimum, executableSha256=original)
    save(app / 'Resources/AppIcon.icns', app_icon())
    save(app / 'Info.plist', app_info(metadata))


def image_path(folder, metadata):
    return folder / f"{EXECUTABLE}-{metadata['version']}-{metadata['architecture']}-candidate.dmg"


def disk_image(slot, folder, metadata):
    for name in ('home', 'tmp'):
        (slot / name).mkdir()
    env = {'HOME': str(slot / 'home'), 'CFFIXED_USER_HOME': str(slot / 'home'),
           'TMPDIR': str(slot / 'tmp') + '/', 'PATH': '/usr/bin:/bin', 'LANG': 'en_US.UTF-8'}
    profile = '(version 1) (allow default) (deny network-outbound (remote ip "*:*"))'
    image = image_path(folder, metadata)
    for args in (['create', '-srcfolder', 'payload', '-volname', CANDIDATE_MARKER, '-fs', 'HFS+', '-format', 'UDZO'],
                 ['verify']):
        subprocess.run(['/usr/bin/sandbox-exec', '-p', profile, '/usr/bin/hdiutil', *args, image.name],
                       cwd=folder, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, timeout=180, check=True)
    metadata['dmgSha256'] = digest(image)


def prepared_build(name):
    require(re.fullmatch(SLOT + r'[a-f0-9]{24}', name), '无效槽位，请使用 prepare 的输出。')
    slot = WORK / name
    owner = check_path(slot, directory=True)
    require(owner.st_uid == os.getuid() and not owner.st_mode & 0o077, '候选目录必须为当前用户私有。')
    marker = slot / 'prepared.json'
    started = check_path(marker)
    metadata = inputs()
    metadata['slot'] = name
    require(started.st_nlink == 1 and started.st_size == len(encode(metadata))
            and marker.read_bytes() == encode(metadata),
            '项目输入有变化，请重新 prepare 并离线构建。')
    binary = slot / 'target/release' / EXECUTABLE
    try:
        built = check_path(binary)
    except FileNotFoundError:
        sys.exit('本槽位缺少 release 可执行文件，请先完成指定的 Tauri --no-bundle 构建。')
    require(built.st_uid == os.getuid() and built.st_mtime_ns >= started.st_mtime_ns
            and not built.st_mode & 0o022 and os.access(binary, os.X_OK),
            '拒绝旧产物或权限不安全的可执行文件。')
    metadata.update(profile='release', scope='local-candidate', developerIdSigning=False,
                    notarization=False, launchTested=False, distribution=False)
    return slot, binary, metadata


def assemble(name, dmg):
    slot, binary, metadata = prepared_build(name)
    require(not (slot / 'output').exists(), '此槽位已有候选，请重新 prepare。')
    save(slot / 'assembling', b'local-only\n')
    folder = slot / 'staging'
    folder.mkdir()
    app_bundle(folder, binary, metadata)
    if dmg:
        disk_image(slot, folder, metadata)
    require(inputs()['inputSha256'] == metadata['inputSha256'], '打包期间项目内容有变化。')
    save(folder / 'manifest.json', encode(metadata))
    sums = ''.join(f'{digest(path)}  {path.relative_to(folder)}\n'
                   for path in sorted(folder.rglob('*')) if not path.is_dir())
    save(folder / 'SHA256SUMS', sums.encode())
    # Keep a reference outside output so rewriting a delivered image together
    # with its manifest and SHA256SUMS cannot silently replace the candidate.
    save(slot / 'assembled.sha256', hashlib.sha256(sums.encode()).hexdigest().encode())
    folder.rename(slot / 'output')
    print(f'本地候选 .work/{name}/output，未做分发签名、公证或启动验收。')


def output_snapshot(folder, files):
    """Only inspect the fixed bundle tree, never paths from SHA256SUMS."""
    directories = {folder}
    for path in files:
        directories.update(parent for parent in path.parents if folder in parent.parents)
    entries = directories | files
    snapshot = {}
    for path in sorted(entries):
        info = check_path(path, directory=path in directories)
        require(info.st_uid == os.getuid() and not info.st_mode & 0o7022,
                '候选文件所有者或权限异常。')
        if path in directories:
            require(set(path.iterdir()) == {p for p in entries if p.parent == path},
                    '候选目录有遗漏或额外项目。')
        else:
            require(info.st_nlink == 1, '候选文件不能带有硬链接。')
        snapshot[path] = info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns
    return snapshot


def verify(name):
    slot, binary, metadata = prepared_build(name)
    arch, minimum = inspect_binary(binary)
    metadata.update(architecture=arch, minimumMacOS=minimum, executableSha256=digest(binary))
    folder = slot / 'output'
    check_path(folder, directory=True)
    app = folder / 'payload' / (PRODUCT + '.app') / 'Contents'
    executable = app / 'MacOS' / EXECUTABLE
    plist = app / 'Info.plist'
    icon = app / 'Resources/AppIcon.icns'
    manifest = folder / 'manifest.json'
    image = image_path(folder, metadata)
    sums = folder / 'SHA256SUMS'
    files = {executable, plist, icon, manifest, sums}
    if image in folder.iterdir():
        files.add(image)
    before = output_snapshot(folder, files)
    require(stat.S_IMODE(executable.lstat().st_mode) == 0o700, '应用的可执行权限已变更。')
    hashes = {path: digest(path) for path in sorted(files - {sums})}
    require(hashes[executable] == metadata['executableSha256'], '候选与原始 release 可执行文件不一致。')
    if image in files:
        metadata['dmgSha256'] = hashes[image]
    for path, expected in ((plist, app_info(metadata)), (icon, app_icon()), (manifest, encode(metadata))):
        require(hashes[path] == hashlib.sha256(expected).hexdigest(), '候选属性、图标或清单不一致。')
    expected_sums = ''.join(f'{value}  {path.relative_to(folder)}\n' for path, value in hashes.items())
    expected_hash = hashlib.sha256(expected_sums.encode()).hexdigest()
    receipt = slot / 'assembled.sha256'
    info = check_path(receipt)
    require(info.st_nlink == 1 and info.st_size == 64 and info.st_uid == os.getuid()
            and receipt.read_bytes() == expected_hash.encode() and digest(sums) == expected_hash,
            '候选摘要与组装记录不一致。')
    require(before == output_snapshot(folder, files), '核对期间候选被替换或改写。')
    print(f'候选静态核对通过，{metadata["version"]}，{arch}，最低 macOS {minimum}。未启动、安装或挂载。')
    return metadata, sum(before[file][2] for file in (executable, plist, icon))


def os_version(text):
    require(re.fullmatch(r'[0-9]{1,3}(?:\.[0-9]{1,3}){1,2}', text), '未能确认系统版本。')
    parts = tuple(map(int, text.split('.')))
    return parts + (0,) * (3 - len(parts))


def preflight(name):
    metadata, payload_bytes = verify(name)
    require(os_version(platform.mac_ver()[0]) >= os_version(metadata['minimumMacOS']),
            '本机系统版本低于候选最低要求。')
    require(stat.S_ISDIR(APPLICATIONS.lstat().st_mode), '应用程序目录缺失或为链接。')
    target = APPLICATIONS / (PRODUCT + '.app')
    try:
        target.lstat()
    except FileNotFoundError:
        pass
    else:
        sys.exit('同名应用或链接已存在。保留原件，未读取其内容或覆盖。')
    require(shutil.disk_usage(APPLICATIONS).free >= payload_bytes, '可用容量小于应用文件总大小。')
    print(f'仅预检候选位置 {target}，文件合计 {payload_bytes} 字节，没有同名目标。')
    print('未测试写权限、签名准入或回退。安装须另行确认，登录项保持不变。')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description='准备、组装或只读核对离线 macOS 本地候选，不执行构建。')
    commands = parser.add_subparsers(dest='action', required=True)
    commands.add_parser('prepare')
    create = commands.add_parser('assemble')
    create.add_argument('slot')
    create.add_argument('--dmg', action='store_true')
    check = commands.add_parser('verify')
    check.add_argument('slot')
    review = commands.add_parser('preflight')
    review.add_argument('slot')
    args = parser.parse_args()
    os.umask(0o077)
    try:
        offline_shell()
        if args.action == 'prepare':
            prepare()
        elif args.action == 'verify':
            verify(args.slot)
        elif args.action == 'preflight':
            preflight(args.slot)
        else:
            assemble(args.slot, args.dmg)
    except (OSError, KeyError, TypeError, ValueError, struct.error, subprocess.SubprocessError):
        if args.action == 'preflight':
            sys.exit('无法核对候选、系统版本或固定安装位置。未安装应用。')
        if args.action == 'verify':
            sys.exit('缺少有效的项目输入、构建记录或完整候选，静态核对未通过。')
        sys.exit('候选目录、项目文件或本地打包工具异常。未发布产物，请核对环境后使用新槽位。')
