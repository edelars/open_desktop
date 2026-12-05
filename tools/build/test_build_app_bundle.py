import hashlib
import importlib.util
import json
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("bundle", Path(__file__).with_name("build_app_bundle.py"))
bundle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bundle)


def macho(pin):
    section = struct.pack('<16s16sQQIIIIIIII', b'__od_catalog', b'__TEXT', 0, len(pin), 184, 0, 0, 0, 0, 0, 0, 0)
    segment = struct.pack('<II16sQQQQIIII', 0x19, 152, b'__TEXT', 0, 4096, 0, 184 + len(pin), 7, 5, 1, 0)
    return struct.pack('<IIIIIIII', 0xfeedfacf, 0x100000c, 0, 2, 1, len(segment + section), 0, 0) + segment + section + pin


class PackagingTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.manifest = self.root / 'manifest.json'
        self.raw = self.root / 'input.raw'
        self.raw.write_bytes(b'raw fixture')
        self.digest = hashlib.sha256(self.raw.read_bytes()).hexdigest()
        self.rows = [{'path': path, 'source': '/private/source', 'sha256': 'ab' * 32} for path in bundle.TOOLS_PATHS]
        self.write_manifest('r1')

    def write_manifest(self, release):
        self.manifest.write_text(json.dumps({'version': 1, 'release': release, 'target': 'windows-x64', 'files': self.rows}))

    def prepare(self):
        stage = self.root / 'stage'
        stage.mkdir()
        with patch.object(bundle, 'run') as run:
            result = bundle.prepare_tools(self.manifest, self.raw, self.digest, Path('/image-tool'), stage)
            self.assertEqual(run.call_args.args[0][1], 'verify-tools-disk')
            self.assertEqual(run.call_args.args[0][3], str(stage / 'tools.raw'))
        return result

    def test_catalog_is_deterministic_and_omits_sources(self):
        raw, catalog, release, digest = self.prepare()
        self.assertEqual(release, 'r1')
        self.assertEqual(digest, self.digest)
        self.assertEqual(raw.read_bytes(), self.raw.read_bytes())
        self.assertNotIn(b'/private/source', catalog)
        obj = json.loads(catalog)
        self.assertEqual(obj['image']['size'], len(self.raw.read_bytes()))
        self.assertEqual([x['path'] for x in obj['files']], list(bundle.TOOLS_PATHS))

    def test_release_path_traversal_rejected(self):
        for name in ('.', '..', '../x', ''):
            with self.subTest(name=name):
                self.write_manifest(name)
                with tempfile.TemporaryDirectory() as stage, self.assertRaises(bundle.BuildError):
                    bundle.prepare_tools(self.manifest, self.raw, self.digest, Path('/image-tool'), Path(stage))

    def test_wrong_digest_and_nonregular_rejected(self):
        with tempfile.TemporaryDirectory() as stage, self.assertRaises(bundle.BuildError):
            bundle.prepare_tools(self.manifest, self.raw, '00' * 32, Path('/image-tool'), Path(stage))
        with tempfile.TemporaryDirectory() as stage, self.assertRaises(bundle.BuildError):
            bundle.capture(self.root, Path(stage) / 'copy', 100)

    def test_pin_requires_exact_structural_match(self):
        pin = bytes(range(32))
        helper = self.root / 'helper'
        helper.write_bytes(macho(pin))
        bundle.verify_pin(helper, pin)
        with self.assertRaises(bundle.BuildError):
            bundle.verify_pin(helper, bytes(32))
        data = bytearray(macho(pin))
        data[32 + 72:32 + 72 + 12] = b'__not_a_pin_'
        helper.write_bytes(data)
        with self.assertRaises(bundle.BuildError):
            bundle.verify_pin(helper, pin)
        helper.write_bytes(macho(pin)[:-1])
        with self.assertRaises(bundle.BuildError):
            bundle.verify_pin(helper, pin)

    def test_failed_signing_preserves_existing_bundle_and_removes_staging(self):
        output = self.root / 'output'
        old = output / 'OpenDesktop.app'
        old.mkdir(parents=True)
        (old / 'sentinel').write_bytes(b'previous')
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        def fail_sign(command, cwd=None):
            if command[0] == 'codesign':
                raise bundle.BuildError('signing failed')
            return ''
        with patch.object(bundle, 'run', side_effect=fail_sign):
            with self.assertRaises(bundle.BuildError):
                bundle.assemble(products, output, 'codesign')
        self.assertEqual((old / 'sentinel').read_bytes(), b'previous')
        self.assertEqual([p.name for p in output.iterdir()], ['OpenDesktop.app'])

    @unittest.skipUnless(bundle.sys.platform == 'darwin', 'renamex_np is macOS only')
    def test_publication_refuses_existing_bundle(self):
        staged = self.root / 'staged.app'
        staged.mkdir()
        destination = self.root / 'OpenDesktop.app'
        destination.mkdir()
        (destination / 'sentinel').write_bytes(b'previous')
        with self.assertRaises(OSError):
            bundle.publish_app(staged, destination)
        self.assertTrue(staged.is_dir())
        self.assertEqual((destination / 'sentinel').read_bytes(), b'previous')

    def test_utf8proc_license_is_copied_before_signing(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        signed = []
        def check_license(command, cwd=None):
            if command[0] == 'codesign' and '--sign' in command:
                target = Path(command[-1])
                app = target if target.name == 'OpenDesktop.app' else target.parents[2]
                license_path = app / 'Contents/Resources/ThirdParty/utf8proc/LICENSE.md'
                self.assertEqual(license_path.read_bytes(), bundle.UTF8PROC_LICENSE.read_bytes())
                signed.append(target)
            return ''
        with patch.object(bundle, 'run', side_effect=check_license):
            result = bundle.assemble(products, self.root / 'output', 'codesign')
        self.assertEqual(len(signed), 2)
        self.assertEqual((result / 'Contents/Resources/ThirdParty/utf8proc/LICENSE.md').read_bytes(), bundle.UTF8PROC_LICENSE.read_bytes())

    def test_runner_slot_is_filled_and_signed_with_allow_jit_before_the_app(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        runner = self.root / 'od-runner'
        runner.write_bytes(b'runner')
        signed = []
        def record(command, cwd=None):
            if command[0] == 'codesign' and '--sign' in command:
                signed.append((Path(command[-1]).name, command[command.index('--entitlements') + 1]))
            return ''
        with patch.object(bundle, 'run', side_effect=record):
            result = bundle.assemble(products, self.root / 'output', 'codesign', runner=runner)
        self.assertEqual((result / 'Contents/Helpers/od-runner').read_bytes(), b'runner')
        self.assertEqual([name for name, _ in signed], ['od-vmhost', 'od-runner', 'OpenDesktop.app'])
        self.assertEqual(dict(signed)['od-runner'], str(bundle.VMHOST_ENTITLEMENTS))
        # Without the runner the slot stays empty.
        with patch.object(bundle, 'run', return_value=''):
            plain = bundle.assemble(products, self.root / 'output2', 'codesign')
        self.assertFalse((plain / 'Contents/Helpers/od-runner').exists())

    def test_windows_profile_finds_the_runner_and_the_firmware_where_vmhost_looks(self):
        # VMHost (`WindowsMachineRunner.siblingHelperPath` / `bundledFirmwarePath`) looks for the runner next to its own executable and for
        # the firmware at `../Resources/Firmware/firmware.bin` of it: the layout the builder gives with `--runner` and `--with-firmware`.
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        runner = self.root / 'od-runner'
        runner.write_bytes(b'runner')
        runner.chmod(0o755)
        image = self.root / 'firmware.bin'
        image.write_bytes(b'firmware image')
        digest = hashlib.sha256(image.read_bytes()).hexdigest()
        with patch.object(bundle, 'run', return_value=''), patch.object(bundle, 'validate_firmware'):
            result = bundle.assemble(products, self.root / 'output-windows', 'codesign', firmware=(image, digest), runner=runner)
        vmhost = result / 'Contents/Helpers/od-vmhost'
        sibling = vmhost.parent / 'od-runner'
        firmware = vmhost.parent.parent / 'Resources/Firmware/firmware.bin'
        self.assertEqual(sibling.read_bytes(), b'runner')
        self.assertTrue(os.access(sibling, os.X_OK))
        self.assertEqual(firmware.read_bytes(), b'firmware image')
        self.assertEqual(firmware, result / bundle.FIRMWARE_RESOURCE)

    def test_localization_catalogs_are_copied_before_signing(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        source_resources = self.root / 'source-resources'
        expected = {}
        for language in ('en', 'es', 'ru'):
            catalog = f'{language}.lproj/Localizable.strings'
            contents = f'"probe" = "{language}";\n'.encode()
            path = source_resources / catalog
            path.parent.mkdir(parents=True)
            path.write_bytes(contents)
            expected[catalog] = contents

        signed = []
        def check_localizations(command, cwd=None):
            if command[0] == 'codesign' and '--sign' in command:
                target = Path(command[-1])
                app = target if target.name == 'OpenDesktop.app' else target.parents[2]
                for relative_path, contents in expected.items():
                    self.assertEqual((app / 'Contents/Resources' / relative_path).read_bytes(), contents)
                signed.append(target)
            return ''

        with patch.object(bundle, 'LOCALIZATION_RESOURCES', source_resources), patch.object(bundle, 'run', side_effect=check_localizations):
            result = bundle.assemble(products, self.root / 'output', 'codesign')
        self.assertEqual(len(signed), 2)
        for relative_path, contents in expected.items():
            self.assertEqual((result / 'Contents/Resources' / relative_path).read_bytes(), contents)

    def test_missing_localization_catalog_prevents_signing(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        source_resources = self.root / 'source-resources'
        (source_resources / 'en.lproj').mkdir(parents=True)
        signed = []
        def record_signing(command, cwd=None):
            if command[0] == 'codesign' and '--sign' in command:
                signed.append(command)
            return ''

        with patch.object(bundle, 'LOCALIZATION_RESOURCES', source_resources), patch.object(bundle, 'run', side_effect=record_signing):
            with self.assertRaises(bundle.BuildError):
                bundle.assemble(products, self.root / 'output', 'codesign')
        self.assertEqual(signed, [])

    def test_build_commands_limit_debug_and_release(self):
        for configuration, cargo_profile in [('debug', 'dev'), ('release', 'release')]:
            with self.subTest(configuration=configuration):
                commands = []
                def record(command, cwd=None):
                    commands.append(command)
                    return str(self.root)
                with patch.object(bundle, 'run', side_effect=record), patch.object(Path, 'is_file', return_value=True):
                    bundle.build_products(configuration)
                self.assertIn('-j1', commands[0])
                self.assertIn(f'profile.{cargo_profile}.codegen-units=1', commands[0])
                for command in commands[1:]:
                    self.assertEqual(command[command.index('--jobs') + 1], '1')
                    index = command.index('-num-threads')
                    self.assertEqual(command[index - 1:index + 3], ['-Xswiftc', '-num-threads', '-Xswiftc', '1'])

    def test_final_resource_mutation_rejected(self):
        raw, catalog, _, digest = self.prepare()
        resource = self.root / 'resource'
        resource.mkdir()
        (resource / 'tools.raw').write_bytes(raw.read_bytes())
        (resource / 'catalog.json').write_bytes(catalog)
        helper = self.root / 'helper'
        helper.write_bytes(macho(hashlib.sha256(catalog).digest()))
        bundle.verify_bundle_tools(helper, resource, catalog, digest)
        (resource / 'tools.raw').write_bytes(b'changed')
        with self.assertRaises(bundle.BuildError):
            bundle.verify_bundle_tools(helper, resource, catalog, digest)


class FirmwarePackagingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.temp.cleanup)
        cls.root = Path(cls.temp.name)
        cls.image, cls.digest = bundle.prepare_firmware(cls.root)

    def test_real_image_and_rejected_mutations(self):
        original = self.image.read_bytes()
        self.assertEqual(len(original), bundle.build_firmware.IMAGE_SIZE)
        bundle.validate_firmware(self.image, self.digest)
        for name, data in [('short', original[:-1]), ('long', original + b'\0'),
                           ('magic', b'BADMAGIC' + original[8:]),
                           ('version', original[:8] + struct.pack('<I', 2) + original[12:]),
                           ('corrupt', original[:100] + bytes([original[100] ^ 1]) + original[101:])]:
            with self.subTest(name=name):
                candidate = self.root / name
                candidate.write_bytes(data)
                # A matching digest ensures structural and CRC validation are exercised.
                with self.assertRaises(bundle.BuildError):
                    bundle.validate_firmware(candidate, hashlib.sha256(data).hexdigest())

    def test_staged_resource_matches_and_mutation_prevents_publication(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        output = self.root / 'bundle-output'
        def mutate_on_verify(command, cwd=None):
            if command[0] == 'codesign' and '--verify' in command and '--deep' in command:
                path = Path(command[-1]) / bundle.FIRMWARE_RESOURCE
                self.assertEqual(path.read_bytes(), self.image.read_bytes())
                path.write_bytes(b'changed')
            return ''
        with patch.object(bundle, 'run', side_effect=mutate_on_verify):
            with self.assertRaises(bundle.BuildError):
                bundle.assemble(products, output, 'codesign', firmware=(self.image, self.digest))
        self.assertFalse((output / 'OpenDesktop.app').exists())


if __name__ == '__main__':
    unittest.main()
