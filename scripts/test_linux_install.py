"""Exercise the per-user desktop install with a tiny stand-in executable."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location("linux_install", Path(__file__).with_name("install-linux.py"))
installer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(installer)


@unittest.skipUnless(os.name == "posix", "uses a POSIX executable")
class LinuxInstall(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        data = self.root / 'Eternal Test 50% "Q" $HOME'
        self.base = data / installer.APP
        self.program = self.base / "bin/eternal-host"
        self.icon = data / "icons" / (installer.APP + ".png")
        self.menu = data / "applications" / (installer.APP + ".desktop")
        self.startup = self.root / "autostart" / self.menu.name
        self.binary = self.root / "program"
        self.make_host("first")
        assets = self.root / "host/assets"
        assets.mkdir(parents=True)
        (assets / "icon_256.png").write_bytes(b"icon")
        for patch in (mock.patch.object(installer, "ROOT", self.root),
                      mock.patch.dict(os.environ, XDG_CONFIG_HOME=str(self.root)),
                      mock.patch.object(installer.subprocess, "check_output", return_value="")):
            patch.start()
            self.addCleanup(patch.stop)

    def make_host(self, version):
        self.binary.write_text(f'#!/bin/sh\ntest "$1" = --help || exit 1\necho {version}\n')
        self.binary.chmod(0o755)

    def install(self):
        installer.install(self.binary, self.base, self.menu, self.icon)

    def uninstall(self):
        installer.uninstall(self.base, self.menu, self.icon)

    def test_update_uninstall_and_login_item_in_a_nonstandard_path(self):
        self.install()
        entry = self.menu.read_text()
        self.assertIn('50%%', entry)
        self.assertIn(installer.quoted(self.program), entry)
        self.assertTrue(installer.managed(self.menu))
        self.startup.parent.mkdir()
        self.startup.write_text(entry.replace("--gui", "--autostart"))
        self.make_host("next")
        self.install()
        self.assertTrue(os.access(self.program, os.X_OK))
        self.assertIn("next", self.program.read_text())
        extra = self.base / "keep"
        extra.touch()
        self.uninstall()
        self.assertTrue(extra.exists())
        for path in (self.program, self.icon, self.menu, self.startup):
            self.assertFalse(path.exists(), path)

    def test_broken_replacement_does_not_remove_a_working_copy(self):
        self.install()
        self.binary.write_text("#!/bin/sh\nexit 1\n")
        with self.assertRaises(subprocess.CalledProcessError):
            self.install()
        self.assertIn("first", self.program.read_text())
        self.assertTrue(installer.managed(self.menu))

    def test_only_the_linked_ffmpeg_sonames_are_installed(self):
        folder = Path("ffmpeg-7.1.6-hevc-nv-va-vpl/lib")
        source = self.root / "target" / folder
        source.mkdir(parents=True)
        installer.subprocess.check_output.return_value = f"RPATH [$ORIGIN/../{folder}]"
        with self.assertRaises(SystemExit):
            self.install()
        (source / "libavcodec.so.61.19.100").write_bytes(b"private")
        (source / "libavcodec.so.61").symlink_to("libavcodec.so.61.19.100")
        (source / "libavcodec.so").symlink_to("libavcodec.so.61")
        self.install()
        lib = self.base / folder / "libavcodec.so.61"
        self.assertEqual(list(lib.parent.iterdir()), [lib])
        self.assertFalse(lib.is_symlink())
        self.assertEqual(lib.read_bytes(), b"private")
        installer.subprocess.check_output.return_value = ""
        self.install()
        self.uninstall()
        self.assertFalse(self.base.exists())

    def test_never_replaces_another_menu_or_startup_item(self):
        self.menu.parent.mkdir(parents=True)
        self.menu.write_text("another application")
        with self.assertRaises(SystemExit):
            self.install()
        self.assertEqual(self.menu.read_text(), "another application")
        self.menu.unlink()
        self.install()
        self.startup.parent.mkdir()
        self.startup.write_text(installer.desktop(self.root / "another"))
        self.uninstall()
        self.assertTrue(self.startup.exists())

    def test_redirected_directories_and_unrecognized_manifests_are_left_in_place(self):
        self.install()
        other = self.root / "other"
        self.program.parent.rename(other)
        self.program.parent.symlink_to(other, target_is_directory=True)
        for action in (self.install, self.uninstall):
            with self.assertRaises(SystemExit):
                action()
        self.program.parent.unlink()
        other.rename(self.program.parent)
        for value in ([], {"app": installer.APP, "libraries": ["../other"]}):
            (self.base / "installed.json").write_text(json.dumps(value))
            for action in (self.install, self.uninstall):
                with self.assertRaises(SystemExit):
                    action()
        self.assertIn("first", self.program.read_text())

    def test_invalid_paths_cannot_add_lines_to_a_desktop_entry(self):
        for invalid in ("relative", "/absolute\nExec=other", "/tabs\there"):
            with self.assertRaises(ValueError):
                installer.quoted(Path(invalid))


if __name__ == "__main__":
    unittest.main()
