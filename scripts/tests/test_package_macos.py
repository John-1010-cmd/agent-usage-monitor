"""Isolated candidate checks. No installed applications or native build needed."""
from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import struct
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zlib


script = Path(__file__).resolve().parents[1] / 'package-macos.py'
spec = importlib.util.spec_from_file_location('package_macos', script)
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)


def transparent_png(size):
    def chunk(tag, data):
        return struct.pack('>I', len(data)) + tag + data + struct.pack('>I', zlib.crc32(tag + data))

    header = struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0)
    pixels = zlib.compress(bytes((4 * size + 1) * size))
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', pixels) + chunk(b'IEND', b'')


ICONS = {size: transparent_png(size) for size in (16, 32, 64, 128, 256, 512, 1024)}


class CandidateTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(dir=script.parents[1] / '.work')
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        native = root / 'src-tauri'
        work = root / '.work'
        work.mkdir()
        (native / 'icons').mkdir(parents=True)
        for size, png in ICONS.items():
            name = 'icon.png' if size == 128 else f'icon-{size}.png'
            (native / 'icons' / name).write_bytes(png)
        self.project = dict(version='0.1.0', identifier=package.IDENTIFIER, product=package.PRODUCT,
                            inputSha256='5' * 64)
        paths = patch.multiple(package, ROOT=root, WORK=work, NATIVE=native,
                               inputs=lambda: self.project.copy())
        paths.start()
        self.addCleanup(paths.stop)
        with redirect_stdout(io.StringIO()) as log:
            package.prepare()
        self.name = log.getvalue().strip()
        self.slot = work / self.name
        self.release = self.slot / 'target/release' / package.EXECUTABLE
        self.release.parent.mkdir()
        # Only a thin header and a minimum version load command. Never launch.
        cpu = {'arm64': 0x0100000C, 'x86_64': 0x01000007}[os.uname().machine]
        self.release.write_bytes(struct.pack('<12I', 0xfeedfacf, cpu, 0, 2, 1, 16, 0, 0,
                                             0x24, 16, 0x0d0000, 0) + package.IDENTIFIER.encode()
                                 + b'\0' + package.CANDIDATE_MARKER.encode())
        self.release.chmod(0o700)
        self.output = self.slot / 'output'
        self.contents = self.output / 'payload' / (package.PRODUCT + '.app') / 'Contents'
        self.binary = self.contents / 'MacOS' / package.EXECUTABLE
        self.plist = self.contents / 'Info.plist'
        self.icon = self.contents / 'Resources/AppIcon.icns'
        self.sums = self.output / 'SHA256SUMS'

    def test_rejects_default_build_with_public_name_and_identifier_guard(self):
        self.release.write_bytes(self.release.read_bytes().replace(
            package.CANDIDATE_MARKER.encode(), package.PRODUCT.encode()))
        with self.assertRaises(SystemExit):
            self.assemble()
        self.assertFalse(self.output.exists())

    def assemble(self, dmg=False):
        def fake_create(args, **kwargs):
            if 'create' in args:
                (kwargs['cwd'] / args[-1]).write_bytes(b'mock disk image')

        with patch.object(package.subprocess, 'run', side_effect=fake_create), redirect_stdout(io.StringIO()):
            package.assemble(self.name, dmg)

    def verify(self):
        with patch.object(package.subprocess, 'run', side_effect=AssertionError('unexpected child process')):
            with redirect_stdout(io.StringIO()):
                package.verify(self.name)

    def test_public_app_name_preserves_candidate_identity(self):
        self.assemble()
        self.assertEqual(self.contents.parent.name, 'Agent Usage Monitor.app')
        info = plistlib.loads(self.plist.read_bytes())
        self.assertEqual(info['CFBundleDisplayName'], 'Agent Usage Monitor')
        self.assertEqual(info['CFBundleName'], 'Agent Usage Monitor')
        self.assertEqual(info['CFBundleIdentifier'], 'io.github.john1010cmd.agentusagemonitor.candidate')
        self.verify()

    def test_icon_has_all_standard_and_retina_representations(self):
        self.assemble()
        data = self.icon.read_bytes()
        self.assertEqual(struct.unpack_from('>4sI', data), (b'icns', len(data)))
        sizes = {b'icp4': 16, b'icp5': 32, b'ic07': 128, b'ic08': 256, b'ic09': 512,
                 b'ic11': 32, b'ic12': 64, b'ic13': 256, b'ic14': 512, b'ic10': 1024}
        cursor = 8
        while cursor < len(data):
            tag, length = struct.unpack_from('>4sI', data, cursor)
            png = ICONS[sizes.pop(tag)]
            self.assertEqual(length, len(png) + 8)
            self.assertEqual(data[cursor + 8:cursor + length], png)
            cursor += length
        self.assertFalse(sizes)
        self.assertEqual(cursor, len(data))
        self.verify()

    def test_rejects_wrong_dimensions_and_truncated_retina_icon(self):
        path = package.NATIVE / 'icons/icon-1024.png'
        for data in (ICONS[512], ICONS[1024][:-1]):
            path.write_bytes(data)
            with self.assertRaisesRegex(SystemExit, 'icon-1024.png'):
                package.app_icon()

    def test_verify_only_reads_the_prepared_candidate(self):
        self.assemble()

        def snapshot():
            return {p: (p.lstat().st_mtime_ns, p.lstat().st_ino, p.lstat().st_mode)
                    for p in self.slot.rglob('*')}

        before = snapshot()
        self.verify()
        self.assertEqual(snapshot(), before)
        self.project['inputSha256'] = '0' * 64
        with self.assertRaises(SystemExit):
            self.verify()

    def test_rejects_forged_metadata_even_if_output_checksums_are_rewritten(self):
        self.assemble()
        manifest = self.output / 'manifest.json'
        changes = {
            self.plist: plistlib.dumps({**plistlib.loads(self.plist.read_bytes()), 'CFBundleIdentifier': 'other'}),
            manifest: package.encode({**json.loads(manifest.read_bytes()), 'launchTested': True}),
            self.icon: b'other icon',
            self.binary: self.binary.read_bytes() + b'changed',
        }
        for path, data in changes.items():
            with self.subTest(file=path.name):
                original = path.read_bytes()
                path.write_bytes(data)
                self.sums.write_text(''.join(
                    f'{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(self.output)}\n'
                    for p in sorted(self.output.rglob('*')) if p.is_file() and p != self.sums))
                with self.assertRaises(SystemExit):
                    self.verify()
                path.write_bytes(original)

    def test_rejects_links_even_when_contents_match(self):
        self.assemble()
        original = self.slot / 'original'
        self.icon.rename(original)
        os.link(original, self.icon)
        with self.assertRaises(SystemExit):
            self.verify()
        self.icon.unlink()
        original.rename(self.icon)
        resources = self.icon.parent
        resources.rename(self.slot / 'copy')
        resources.symlink_to(self.slot / 'copy', target_is_directory=True)
        with self.assertRaises(SystemExit):
            self.verify()

    def test_rejects_unlisted_file_and_nonexecutable(self):
        self.assemble()
        extra = self.binary.parent / 'extra'
        extra.write_bytes(b'unlisted')
        with self.assertRaises(SystemExit):
            self.verify()
        extra.unlink()
        self.binary.chmod(0o600)
        with self.assertRaises(SystemExit):
            self.verify()

    def test_detects_changed_release_and_corrupt_checksums(self):
        self.assemble()
        sums = self.sums.read_bytes()
        self.sums.write_bytes(sums + b'extra\n')
        with self.assertRaises(SystemExit):
            self.verify()
        self.sums.write_bytes(sums)
        self.release.write_bytes(self.release.read_bytes() + b'changed')
        with self.assertRaises(SystemExit):
            self.verify()

    def test_rejects_identical_file_swapped_during_verification(self):
        self.assemble()
        digest = package.digest

        def swap(path):
            value = digest(path)
            if path == self.icon:
                replacement = self.slot / 'copy'
                replacement.write_bytes(path.read_bytes())
                replacement.replace(path)
            return value

        with patch.object(package, 'digest', side_effect=swap), self.assertRaisesRegex(SystemExit, '核对期间'):
            self.verify()

    def test_verify_disk_image_bytes_without_mounting(self):
        self.assemble(dmg=True)
        self.verify()
        next(self.output.glob('*.dmg')).write_bytes(b'changed')
        with self.assertRaises(SystemExit):
            self.verify()

    def test_preflight_reads_only_the_verified_bundle_and_fixed_unused_target(self):
        self.assemble()
        apps = self.slot / 'isolated-applications'
        apps.mkdir()
        target = apps / (package.PRODUCT + '.app')
        with patch.object(package, 'APPLICATIONS', apps), \
             patch.object(package.platform, 'mac_ver', return_value=('13.0', '', '')), \
             patch.object(package.subprocess, 'run', side_effect=AssertionError('unexpected child process')), \
             redirect_stdout(io.StringIO()):
            package.preflight(self.name)
            self.assertEqual(list(apps.iterdir()), [])
            target.symlink_to(apps / 'missing')
            with self.assertRaisesRegex(SystemExit, '同名'):
                package.preflight(self.name)
            self.assertTrue(target.is_symlink())
            target.unlink()
            target.mkdir()
            with self.assertRaisesRegex(SystemExit, '同名'):
                package.preflight(self.name)
            self.assertTrue(target.is_dir())

    def test_preflight_rejects_old_os_missing_space_and_tampered_bundle(self):
        self.assemble()
        with patch.object(package, 'APPLICATIONS', self.slot), redirect_stdout(io.StringIO()):
            with patch.object(package.platform, 'mac_ver', return_value=('12.6.4', '', '')), \
                 self.assertRaisesRegex(SystemExit, '最低要求'):
                package.preflight(self.name)
            with patch.object(package.platform, 'mac_ver', return_value=('14.1', '', '')), \
                 patch.object(package.shutil, 'disk_usage', return_value=SimpleNamespace(free=0)), \
                 self.assertRaisesRegex(SystemExit, '容量'):
                package.preflight(self.name)
            self.icon.write_bytes(b'changed')
            with patch.object(package.platform, 'mac_ver', side_effect=AssertionError('unverified input')), \
                 self.assertRaises(SystemExit):
                package.preflight(self.name)


if __name__ == '__main__':
    unittest.main()
