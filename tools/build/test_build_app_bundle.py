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


def fake_image(minor):
    """A structurally valid ODFWIMG1 image of the given handoff minor, without building any firmware."""
    return bundle.build_firmware.assemble_image(bytes(bundle.build_firmware.HEADER_SIZE) + b'\x90' * 16,
                                                bundle.build_firmware.HEADER_SIZE, handoff_minor_max=minor)


class FirmwareProfileTests(unittest.TestCase):
    """`--s8-20-nvme-fixture`: the development multi-NVMe profile of the packaged firmware (handoff minor 20)."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def write(self, name, data):
        path = self.root / name
        path.write_bytes(data)
        return path, hashlib.sha256(data).hexdigest()

    def test_profile_is_checked_in_both_directions(self):
        production, production_digest = self.write('production', fake_image(bundle.build_firmware.HANDOFF_MINOR_MAX))
        fixture, fixture_digest = self.write('fixture', fake_image(bundle.build_firmware.HANDOFF_MINOR_MULTI_NVME))
        self.assertEqual(bundle.build_firmware.HANDOFF_MINOR_MULTI_NVME, 20)
        bundle.validate_firmware(production, production_digest)
        bundle.validate_firmware(fixture, fixture_digest, nvme_fixture=True)
        with self.assertRaisesRegex(bundle.BuildError, 'expected 20'):
            bundle.validate_firmware(production, production_digest, nvme_fixture=True)
        with self.assertRaisesRegex(bundle.BuildError, 'expected 19'):
            bundle.validate_firmware(fixture, fixture_digest)

    def test_prepare_firmware_passes_the_flag_only_when_selected(self):
        for selected in (False, True):
            with self.subTest(nvme_fixture=selected):
                commands = []
                minor = bundle.build_firmware.HANDOFF_MINOR_MULTI_NVME if selected else bundle.build_firmware.HANDOFF_MINOR_MAX
                def fake_build(command, cwd=None, env=None):
                    commands.append(command)
                    Path(command[command.index('--out') + 1]).write_bytes(fake_image(minor))
                    return type('Result', (), {'returncode': 0})()
                stage = self.root / f'stage-{selected}'
                stage.mkdir()
                with patch.object(bundle.subprocess, 'run', side_effect=fake_build):
                    image, digest = bundle.prepare_firmware(stage, selected)
                self.assertEqual('--s8-20-nvme-fixture' in commands[0], selected)
                self.assertEqual(digest, hashlib.sha256(image.read_bytes()).hexdigest())
        # An image of the wrong profile coming out of the build is refused.
        def wrong_build(command, cwd=None, env=None):
            Path(command[command.index('--out') + 1]).write_bytes(fake_image(bundle.build_firmware.HANDOFF_MINOR_MAX))
            return type('Result', (), {'returncode': 0})()
        stage = self.root / 'stage-wrong'
        stage.mkdir()
        with patch.object(bundle.subprocess, 'run', side_effect=wrong_build), self.assertRaises(bundle.BuildError):
            bundle.prepare_firmware(stage, True)

    def test_assemble_validates_the_packaged_resource_against_the_profile(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        image, digest = self.write('firmware.bin', fake_image(bundle.build_firmware.HANDOFF_MINOR_MULTI_NVME))
        with patch.object(bundle, 'run', return_value=''):
            result = bundle.assemble(products, self.root / 'output-fixture', 'codesign', firmware=(image, digest), nvme_fixture=True)
            self.assertEqual((result / bundle.FIRMWARE_RESOURCE).read_bytes(), image.read_bytes())
            # The same image is refused as a production resource: nothing is published.
            with self.assertRaises(bundle.BuildError):
                bundle.assemble(products, self.root / 'output-plain', 'codesign', firmware=(image, digest))
        self.assertFalse((self.root / 'output-plain' / 'OpenDesktop.app').exists())

    def runner(self, name, stdout):
        path = self.root / name
        path.write_text('#!/bin/sh\ncat <<\'EOF\'\n' + stdout + '\nEOF\n')
        path.chmod(0o755)
        return path

    def test_runner_without_the_feature_is_refused(self):
        refusal = json.dumps({'command': 'boot-firmware', 'error': {'kind': 'arguments', 'detail': '2 --disk options given, but the board has one NVMe '
                                                                                       'controller; several disks need the multi-controller board (S8-20)'}})
        with self.assertRaisesRegex(bundle.BuildError, 'without the feature s8-20-nvme-fixture'):
            bundle.verify_runner_multi_nvme(self.runner('plain', refusal))

    def test_runner_with_the_feature_is_accepted(self):
        paths = json.dumps({'command': 'boot-firmware', 'error': {'detail': '/missing/a: No such file or directory', 'kind': 'paths'}})
        bundle.verify_runner_multi_nvme(self.runner('featured', paths))

    def test_probe_distinguishes_three_outcomes(self):
        # Any later kind than `arguments` proves the two disks passed validation.
        bundle.verify_runner_multi_nvme(self.runner('image', json.dumps({'error': {'kind': 'image_file', 'detail': 'no such image'}})))
        # Another arguments error says nothing about the board: refused, with the detail shown.
        other = self.runner('other', json.dumps({'error': {'kind': 'arguments', 'detail': '--budget is required'}}))
        with self.assertRaisesRegex(bundle.BuildError, 'no answer about the board.*--budget is required'):
            bundle.verify_runner_multi_nvme(other)

    def test_runner_replaced_after_the_early_probe_is_refused_at_packaging(self):
        products = self.root / 'products'
        products.mkdir()
        (products / 'OpenDesktop').write_bytes(b'app')
        (products / 'od-vmhost').write_bytes(b'helper')
        image, digest = self.write('firmware.bin', fake_image(bundle.build_firmware.HANDOFF_MINOR_MULTI_NVME))
        featured = self.runner('featured', json.dumps({'error': {'kind': 'paths', 'detail': 'missing'}}))
        bundle.verify_runner_multi_nvme(featured)  # the early probe passes ...
        plain = self.runner('plain', json.dumps({'error': {'kind': 'arguments', 'detail': '2 --disk options given, but the board has one NVMe controller'}}))
        featured.write_bytes(plain.read_bytes())  # ... then another build replaces the file before it is packaged
        with patch.object(bundle, 'run', return_value=''):
            with self.assertRaisesRegex(bundle.BuildError, 'without the feature'):
                bundle.assemble(products, self.root / 'output', 'codesign', firmware=(image, digest), runner=featured, nvme_fixture=True)
        self.assertFalse((self.root / 'output' / 'OpenDesktop.app').exists())

    def test_relative_runner_name_is_resolved_before_it_is_checked_and_probed(self):
        self.runner('od-runner', '{}')
        previous = os.getcwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, previous)
        with patch.object(bundle, 'verify_runner_multi_nvme', side_effect=bundle.BuildError('stop')) as probe, patch.object(bundle.sys, 'stderr'):
            self.assertEqual(bundle.main(['--s8-20-nvme-fixture', '--with-firmware', '--runner', 'od-runner']), 1)
        self.assertEqual(probe.call_args.args[0], (self.root / 'od-runner').resolve())

    def test_unrecognizable_runner_is_refused(self):
        for name, output in [('text', 'not json'), ('no-error', '{"status": "ok"}')]:
            with self.subTest(name=name), self.assertRaisesRegex(bundle.BuildError, 'recognizable answer'):
                bundle.verify_runner_multi_nvme(self.runner(name, output))
        with self.assertRaisesRegex(bundle.BuildError, 'cannot probe'):
            bundle.verify_runner_multi_nvme(self.root / 'absent')

    def test_probe_sends_two_disks_and_touches_no_file(self):
        seen = self.root / 'argv'
        script = self.root / 'recording'
        script.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" > {seen}\n'
                          'echo \'{"error": {"kind": "paths", "detail": "paths"}}\'\n')
        script.chmod(0o755)
        bundle.verify_runner_multi_nvme(script)
        argv = seen.read_text().split()
        self.assertEqual(argv.count('--disk'), 2)
        self.assertEqual(argv[0], 'boot-firmware')
        missing = [Path(argv[i + 1]) for i, arg in enumerate(argv) if arg in ('--image', '--com1-out', '--disk')]
        self.assertTrue(all(not path.exists() for path in missing))

    def test_profile_requires_firmware_and_runner(self):
        runner = self.root / 'od-runner'
        runner.write_bytes(b'x')
        runner.chmod(0o755)
        for arguments in (['--s8-20-nvme-fixture'], ['--s8-20-nvme-fixture', '--with-firmware'],
                          ['--s8-20-nvme-fixture', '--runner', str(runner)]):
            with self.subTest(arguments=arguments), patch.object(bundle.sys, 'stderr'), self.assertRaises(SystemExit) as caught:
                bundle.main(arguments)
            self.assertEqual(caught.exception.code, 2)

    def test_incompatible_runner_stops_main_before_any_build(self):
        runner = self.runner('plain', json.dumps({'error': {'kind': 'arguments', 'detail': '2 --disk options given, but the board has one NVMe controller'}}))
        with patch.object(bundle, 'build_products') as build, patch.object(bundle, 'prepare_firmware') as firmware, \
                patch.object(bundle.sys, 'stderr'):
            status = bundle.main(['--s8-20-nvme-fixture', '--with-firmware', '--runner', str(runner), '--output', str(self.root / 'out')])
        self.assertEqual(status, 1)
        build.assert_not_called()
        firmware.assert_not_called()


if __name__ == '__main__':
    unittest.main()
