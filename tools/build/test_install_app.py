import importlib.util
import os
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("install_app", Path(__file__).with_name("install_app.py"))
install_app = importlib.util.module_from_spec(spec)
spec.loader.exec_module(install_app)

OURS = "dev.opendesk.OpenDesktop"
REAL_RUNNING_PROCESSES = install_app.running_processes  # InstallTests replaces the module attribute


def dead_pid():
    """A pid that belonged to a process that has just ended."""
    child = subprocess.Popen(["true"])
    child.wait()
    return child.pid


def make_app(path, identifier=OURS, marker=b"new"):
    (path / "Contents").mkdir(parents=True)
    (path / "Contents" / "Info.plist").write_bytes(plistlib.dumps({"CFBundleIdentifier": identifier}))
    (path / "Contents" / "marker").write_bytes(marker)
    return path


class TempDirTestCase(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()


@unittest.skipUnless(install_app.sys.platform == "darwin", "ditto and renamex_np are macOS only")
class InstallTests(TempDirTestCase):
    def setUp(self):
        super().setUp()
        self.built = make_app(self.root / "built" / "OpenDesktop.app", marker=b"new")
        self.dest = self.root / "Applications"
        for name, kwargs in (("verify_signature", {}), ("running_processes", {"return_value": []})):
            patcher = patch.object(install_app, name, **kwargs)
            setattr(self, name, patcher.start())
            self.addCleanup(patcher.stop)

    def installed(self):
        return (self.dest / "OpenDesktop.app" / "Contents" / "marker").read_bytes()

    def names(self):
        return sorted(p.name for p in self.dest.iterdir())

    def test_our_identifier_is_the_one_of_the_project_plist(self):
        self.assertEqual(install_app.our_identifier(), OURS)

    def test_fresh_destination_is_created(self):
        install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"new")
        self.verify_signature.assert_called_once()
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_our_old_copy_is_replaced_and_temporaries_are_gone(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"new")
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_foreign_bundle_is_refused_and_untouched(self):
        make_app(self.dest / "OpenDesktop.app", identifier="com.example.Other", marker=b"foreign")
        with self.assertRaisesRegex(install_app.InstallError, "not our application"):
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"foreign")
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_non_bundle_directory_and_symlink_are_refused(self):
        (self.dest / "OpenDesktop.app").mkdir(parents=True)
        with self.assertRaisesRegex(install_app.InstallError, "not our application"):
            install_app.check_replaceable(self.dest / "OpenDesktop.app", OURS)
        link = self.root / "link" / "OpenDesktop.app"
        link.parent.mkdir()
        link.symlink_to(self.dest / "OpenDesktop.app")
        with self.assertRaisesRegex(install_app.InstallError, "plain application directory"):
            install_app.check_replaceable(link, OURS)

    def test_running_application_is_refused_and_untouched(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        self.running_processes.return_value = ["/x/OpenDesktop.app/Contents/MacOS/OpenDesktop"]
        with self.assertRaisesRegex(install_app.InstallError, "is running"):
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"old")

    def test_bad_signature_keeps_the_old_copy_and_removes_the_temporary(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        self.verify_signature.side_effect = install_app.InstallError("bad signature")
        with self.assertRaises(install_app.InstallError):
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"old")
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_target_replaced_during_the_copy_is_checked_again(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        def replace_target(app):
            shutil.rmtree(self.dest / "OpenDesktop.app")
            make_app(self.dest / "OpenDesktop.app", identifier="com.example.Other", marker=b"foreign")
        self.verify_signature.side_effect = replace_target
        with self.assertRaisesRegex(install_app.InstallError, "not our application"):
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"foreign")
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_interruption_at_any_step_leaves_an_application(self):
        # An interrupt (KeyboardInterrupt is a BaseException) before, inside or after each step: the old copy is in place, no temporary is left.
        for step in ("ditto", "verify", "swap"):
            with self.subTest(step=step):
                shutil.rmtree(self.dest, ignore_errors=True)
                make_app(self.dest / "OpenDesktop.app", marker=b"old")
                real_run = install_app.run
                def interrupt_ditto(command, **kwargs):
                    if step == "ditto":
                        raise KeyboardInterrupt
                    return real_run(command, **kwargs)
                patches = [patch.object(install_app, "run", side_effect=interrupt_ditto)]
                if step == "verify":
                    self.verify_signature.side_effect = KeyboardInterrupt
                if step == "swap":
                    patches.append(patch.object(install_app.build_app_bundle, "rename_np", side_effect=KeyboardInterrupt))
                for patcher in patches:
                    patcher.start()
                try:
                    with self.assertRaises(KeyboardInterrupt):
                        install_app.install(self.built, self.dest, OURS)
                finally:
                    for patcher in patches:
                        patcher.stop()
                    self.verify_signature.side_effect = None
                self.assertEqual(self.installed(), b"old")
                self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_interruption_after_the_swap_leaves_the_new_application_and_a_cleanable_leftover(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        with patch.object(install_app, "remove_tree", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"new")
        leftovers = [n for n in self.names() if n != "OpenDesktop.app"]
        self.assertEqual(len(leftovers), 1)
        # The next run (another process: here the owner of the leftover is gone) removes it, because it is ours and not running.
        (self.dest / leftovers[0]).rename(self.dest / f".OpenDesktop.app.new-{dead_pid()}")
        install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.names(), ["OpenDesktop.app"])

    def test_leftover_of_a_live_parallel_run_is_not_touched(self):
        make_app(self.dest / f".OpenDesktop.app.new-{os.getpid()}", marker=b"in use by a live run")
        make_app(self.dest / ".OpenDesktop.app.old-nopid", marker=b"no pid in the name")
        make_app(self.dest / ".OpenDesktop.app.new-2147483648", marker=b"a number that is no pid")
        with patch.object(install_app, "warn") as warn:
            install_app.clean_leftovers(self.dest, OURS)
        self.assertEqual(self.names(), sorted([f".OpenDesktop.app.new-{os.getpid()}", ".OpenDesktop.app.new-2147483648",
                                               ".OpenDesktop.app.old-nopid"]))
        self.assertEqual(warn.call_count, 3)
        # Permission denied means that the process exists too.
        with patch.object(install_app.os, "kill", side_effect=PermissionError):
            self.assertTrue(install_app.pid_alive(dead_pid()))

    def test_previous_copy_started_after_the_last_check_is_kept(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        self.running_processes.side_effect = lambda app: ["/x/od"] if app.name.startswith(".OpenDesktop.app.new") else []
        with patch.object(install_app, "warn") as warn:
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"new")
        kept = [n for n in self.names() if n != "OpenDesktop.app"]
        self.assertEqual(len(kept), 1)
        self.assertEqual((self.dest / kept[0] / "Contents" / "marker").read_bytes(), b"old")
        self.assertIn(kept[0], warn.call_args.args[0])

    def test_volume_without_atomic_exchange_is_refused(self):
        install_app.check_atomic_swap(self.dest)
        self.assertEqual(self.names(), [])  # the probe cleans up after itself
        with patch.object(install_app.build_app_bundle, "rename_np", side_effect=OSError(45, "Operation not supported")):
            with self.assertRaisesRegex(install_app.InstallError, "APFS"):
                install_app.check_atomic_swap(self.dest)
        self.assertEqual(self.names(), [])

    def test_leftovers_of_other_owners_are_kept_with_a_warning(self):
        dead = dead_pid()
        make_app(self.dest / f".OpenDesktop.app.new-{dead}", marker=b"ours")
        make_app(self.dest / f".OpenDesktop.app.old-{dead}", identifier="com.example.Other", marker=b"foreign")
        with patch.object(install_app, "warn") as warn:
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.names(), [f".OpenDesktop.app.old-{dead}", "OpenDesktop.app"])
        self.assertIn(f".OpenDesktop.app.old-{dead}", warn.call_args.args[0])

    def test_undeletable_previous_copy_is_reported(self):
        make_app(self.dest / "OpenDesktop.app", marker=b"old")
        with patch.object(install_app.shutil, "rmtree", side_effect=OSError("busy")), patch.object(install_app, "warn") as warn:
            install_app.install(self.built, self.dest, OURS)
        self.assertEqual(self.installed(), b"new")
        self.assertIn("delete it by hand", warn.call_args.args[0])


@unittest.skipUnless(install_app.sys.platform == "darwin", "libproc is macOS only")
class RunningProcessTests(TempDirTestCase):
    def test_match_is_by_inode_not_by_spelling(self):
        app = make_app(self.root / "Real" / "OpenDesktop.app")
        link = self.root / "link"
        link.symlink_to(self.root / "Real")
        inside = str(app / "Contents" / "Helpers" / "od-runner")
        outside = str(self.root / "Real" / "OpenDesktop.app-other" / "x")
        with patch.object(install_app, "process_paths", return_value=iter([inside, outside, "/usr/bin/true", "/nonexistent/x"])):
            self.assertEqual(REAL_RUNNING_PROCESSES(link / "OpenDesktop.app"), [inside])

    def test_other_spelling_of_the_case_insensitive_volume_still_matches(self):
        app = make_app(self.root / "Real" / "OpenDesktop.app")
        if not (self.root / "REAL").exists():
            self.skipTest("the volume is case sensitive")
        inside = str(app / "Contents" / "MacOS" / "OpenDesktop")
        with patch.object(install_app, "process_paths", return_value=iter([inside])):
            self.assertEqual(REAL_RUNNING_PROCESSES(self.root / "REAL" / "opendesktop.app"), [inside])

    def test_real_process_is_found_by_its_kernel_path(self):
        app = make_app(self.root / "Real" / "OpenDesktop.app")
        copy = app / "Contents" / "MacOS" / "sleeper"
        copy.parent.mkdir()
        source = self.root / "sleeper.c"
        source.write_text("#include <unistd.h>\nint main(void) { sleep(30); return 0; }\n")
        if shutil.which("cc") is None or subprocess.run(["cc", str(source), "-o", str(copy)]).returncode != 0:
            self.skipTest("no C compiler for a test executable")
        child = subprocess.Popen(["decoy"], executable=str(copy))  # argv[0] differs from the real path
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        link = self.root / "link"
        link.symlink_to(self.root / "Real")
        found = REAL_RUNNING_PROCESSES(link / "OpenDesktop.app")
        self.assertEqual([Path(path).name for path in found], ["sleeper"])  # argv[0] is "decoy": `ps -o comm=` would not see it
        self.assertEqual(REAL_RUNNING_PROCESSES(self.root / "Real" / "Other.app"), [])


@unittest.skipUnless(install_app.sys.platform == "darwin", "macOS only")
class BuildAndMainTests(TempDirTestCase):
    def test_build_bundle_uses_a_private_runner_target_and_parses_the_bundle_path(self):
        commands = []
        built = self.root / "OpenDesktop.app"
        built.mkdir()
        def record(command, **kwargs):
            commands.append((command, kwargs))
            return type("Result", (), {"returncode": 0, "stdout": f"noise\napp_bundle_path={built}\n"})()
        with patch.object(install_app.subprocess, "run", side_effect=record):
            self.assertEqual(install_app.build_bundle(self.root / "out"), built)
        cargo, bundle = commands
        self.assertEqual(cargo[0][:2], ["cargo", "build"])
        self.assertIn("od-runner/s8-20-nvme-fixture", cargo[0])
        self.assertEqual(cargo[1]["env"]["CARGO_TARGET_DIR"], str(install_app.RUNNER_TARGET))
        runner = install_app.RUNNER_TARGET / "release" / "od-runner"
        self.assertEqual(bundle[0][bundle[0].index("--runner") + 1], str(runner))
        for flag in ("--with-firmware", "--s8-20-nvme-fixture"):
            self.assertIn(flag, bundle[0])
        self.assertEqual(bundle[0][bundle[0].index("--output") + 1], str(self.root / "out"))
        self.assertNotIn("CARGO_TARGET_DIR", bundle[1].get("env", {}))

    def test_build_bundle_without_the_path_line_fails(self):
        result = type("Result", (), {"returncode": 0, "stdout": "no path here\n"})()
        with patch.object(install_app.subprocess, "run", return_value=result), self.assertRaisesRegex(install_app.InstallError, "app_bundle_path"):
            install_app.build_bundle(self.root / "out")

    def test_main_refuses_a_foreign_or_running_application_before_any_build(self):
        dest = self.root / "Applications"
        make_app(dest / "OpenDesktop.app", identifier="com.example.Other")
        with patch.object(install_app, "preflight"), patch.object(install_app, "build_bundle") as build, patch.object(install_app.sys, "stderr"):
            self.assertEqual(install_app.main(["--dest", str(dest)]), 1)
        build.assert_not_called()
        shutil.rmtree(dest)
        make_app(dest / "OpenDesktop.app")
        with patch.object(install_app, "preflight"), patch.object(install_app, "build_bundle") as build, patch.object(install_app.sys, "stderr"), \
                patch.object(install_app, "running_processes", return_value=["/x/OpenDesktop"]):
            self.assertEqual(install_app.main(["--dest", str(dest)]), 1)
        build.assert_not_called()
        self.assertEqual((dest / "OpenDesktop.app" / "Contents" / "marker").read_bytes(), b"new")
        with patch.object(install_app, "preflight"), patch.object(install_app, "build_bundle") as build, patch.object(install_app.sys, "stderr"), \
                patch.object(install_app.build_app_bundle, "rename_np", side_effect=OSError(45, "Operation not supported")):
            self.assertEqual(install_app.main(["--dest", str(self.root / "Fat")]), 1)
        build.assert_not_called()


if __name__ == "__main__":
    unittest.main()
