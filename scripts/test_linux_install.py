"""Exercise the per-user desktop install with a tiny stand-in executable."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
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
        # Every home and settings folder is this test's own.
        for patch in (mock.patch.object(installer, "ROOT", self.root),
                      mock.patch.dict(os.environ, XDG_CONFIG_HOME=str(self.root),
                                      HOME=str(self.root), LD_LIBRARY_PATH="/elsewhere",
                                      LD_PRELOAD="/elsewhere/lib.so", NODE_OPTIONS="--require x",
                                      CODEX_HOME="/codex", PATH="relative:/usr/bin:/bin"),
                      mock.patch.object(installer.subprocess, "check_output", return_value="")):
            patch.start()
            self.addCleanup(patch.stop)
        os.environ.pop("APPDATA", None)
        self.record = self.root / "EternalMonitor/agents.json"
        self.ran = self.root / "ran"

    def make_host(self, version):
        self.binary.write_text(f'#!/bin/sh\ntest "$1" = --help || exit 1\necho {version}\n')
        self.binary.chmod(0o755)

    def install(self):
        installer.install(self.binary, self.base, self.menu, self.icon)

    def uninstall(self, dry_run=False):
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            installer.uninstall(self.base, self.menu, self.icon, dry_run)
        return said.getvalue()

    def connect(self, *agents, **noted):
        self.record.parent.mkdir(exist_ok=True)
        connection = {"key": "ab", "may_change": True, "seen": False}
        self.record.write_text(json.dumps({"version": "1", "on": True, "agents": {
            a: {**connection, **noted.get(a.replace("-", "_"), {})} for a in agents}}))

    def clean_up_host(self, kept=(), code=0, then=""):
        """Installs a stand-in that knows --clean-up too: it notes how it ran
        and keeps `kept`."""
        record = json.dumps({"agents": {agent: {} for agent in kept}})
        self.binary.write_text(
            f'#!/bin/sh\ntest "$1" = --help && exit 0\n'
            f'test "$1" = {installer.CLEAN_UP} || exit 1\n'
            f'echo "$# $PWD ${{LD_LIBRARY_PATH-none}} ${{LD_PRELOAD-none}} '
            f'${{NODE_OPTIONS-none}} ${{CODEX_HOME-none}} $PATH" > "{self.ran}"\n'
            f"printf '%s' '{record}' > \"{self.record}\"\n{then}exit {code}\n")
        self.binary.chmod(0o755)
        self.install()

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

    def test_uninstall_disconnects_agents_first_and_keeps_settings(self):
        self.clean_up_host()
        self.connect("codex", "claude-code")
        settings = self.record.with_name("settings.json")
        settings.write_text("{}")
        said = self.uninstall()
        # Once, as this user in their home, without what loads code, with
        # where the agents are, and only whole paths to find commands.
        self.assertEqual(self.ran.read_text(),
                         f"1 {self.root.resolve()} none none none /codex /usr/bin:/bin\n")
        self.assertIn("Disconnected these AI agents: Claude Code; ChatGPT, Codex", said)
        self.assertNotIn("Remove the eternalmonitor entry", said)
        for path in (self.program, self.icon, self.menu):
            self.assertFalse(path.exists(), path)
        self.assertTrue(settings.is_file())

    def test_the_marker_names_the_program_that_was_published(self):
        self.clean_up_host()
        manifest = json.loads((self.base / "installed.json").read_text())
        published = hashlib.sha256(self.program.read_bytes()).hexdigest()
        self.assertEqual(manifest["clean_up"], {"arg": installer.CLEAN_UP, "sha256": published})
        # An update that stops before the new program is in place leaves no
        # marker for it, so the program there is never started.
        publish = installer.publish

        def stops(source, destination):
            if destination == self.program:
                raise OSError("disk full")
            publish(source, destination)

        self.make_host("second")
        with mock.patch.object(installer, "publish", stops), self.assertRaises(OSError):
            self.install()
        self.assertNotIn("clean_up", json.loads((self.base / "installed.json").read_text()))
        self.connect("cursor")
        said = self.uninstall()
        self.assertFalse(self.ran.exists())
        self.assertIn("installed by a version without that step", said)

    def test_dry_run_changes_nothing_and_starts_nothing(self):
        self.clean_up_host()
        self.connect("cursor", "other")
        before = {path: path.read_bytes() for path in self.root.rglob("*") if path.is_file()}
        said = self.uninstall(dry_run=True)
        self.assertFalse(self.ran.exists())
        after = {path: path.read_bytes() for path in self.root.rglob("*") if path.is_file()}
        self.assertEqual(before, after)
        self.assertIn("Would disconnect these AI agents: Cursor\n", said)
        self.assertIn("Would leave these for you:\n  Another agent: wherever you added it", said)
        for path in (self.program, self.icon, self.menu, self.base / "installed.json"):
            self.assertIn(f"Would remove {path}", said)
        self.assertIn("Nothing was changed.", said)

    def test_an_agent_that_kept_its_entry_is_named_and_the_uninstall_goes_on(self):
        self.clean_up_host(kept=["gemini-cli"], code=installer.AGENT_KEPT)
        self.connect("codex", "gemini-cli")
        said = self.uninstall()
        self.assertTrue(self.ran.exists())
        self.assertIn("Disconnected these AI agents: ChatGPT, Codex\n", said)
        self.assertIn("Gemini CLI: ~/.gemini/settings.json", said)
        self.assertNotIn("Codex:", said)
        self.assertNotIn("couldn't", said)
        self.assertFalse(self.program.exists())

    def test_what_is_left_is_named_where_the_app_wrote_it(self):
        self.clean_up_host(kept=["codex", "claude-code", "other", "newer"],
                           code=installer.AGENT_KEPT)
        codex = {"written": {"files": ["/data/codex/config.toml"]}}
        claude_code = {"written": {"files": ["/data/claude/.claude.json"],
                                   "claude_code": "/data/my claude"}}
        self.connect("codex", "claude-code", "other", "newer", "cursor",
                     codex=codex, claude_code=claude_code)
        said = self.uninstall()
        self.assertIn("Disconnected these AI agents: Cursor\n", said)
        self.assertIn("ChatGPT, Codex: /data/codex/config.toml", said)
        self.assertIn("Claude Code: CLAUDE_CONFIG_DIR='/data/my claude' claude mcp remove", said)
        self.assertIn("Another agent: wherever you added it", said)
        self.assertIn("newer: its own settings", said)

    def test_a_program_that_hangs_or_fails_is_reported(self):
        self.clean_up_host(kept=["vs-code"], then="exec sleep 5\n")
        self.connect("vs-code")
        with mock.patch.object(installer, "CLEAN_UP_TAKES", 0.5):
            said = self.uninstall()
        self.assertTrue(self.ran.exists())
        self.assertIn("couldn't disconnect", said)
        self.assertIn("VS Code: ~/.copilot/mcp-config.json", said)
        self.assertFalse(self.program.exists())

    def test_older_unsafe_or_missing_programs_are_never_started(self):
        library = self.base / "ffmpeg-7.1/lib/libavcodec.so.61"

        def unsafe_folder():
            self.program.parent.chmod(0o777)

        def a_link():
            target = self.root / "target"
            self.program.rename(target)
            self.program.symlink_to(target)

        def gone():
            self.program.unlink()

        def replaced():
            self.program.write_text(self.program.read_text() + "# another\n")

        def setuid():
            self.program.chmod(0o4755)

        def a_library():
            library.parent.mkdir(parents=True)
            library.write_bytes(b"ELF")
            library.chmod(0o666)

        def a_linked_library():
            library.parent.mkdir(parents=True)
            library.symlink_to(self.root / "elsewhere.so")

        def a_folder_above():
            self.base.parent.chmod(0o777)
            self.addCleanup(self.base.parent.chmod, 0o755)

        def a_group():
            self.program.parent.chmod(0o775)
            patch = mock.patch.object(installer, "own_group", return_value=False)
            patch.start()
            self.addCleanup(patch.stop)

        def another_owner():
            uid = os.geteuid() + 1
            patch = mock.patch.object(installer.os, "geteuid", return_value=uid)
            patch.start()
            self.addCleanup(patch.stop)

        def older():
            manifest = self.base / "installed.json"
            data = json.loads(manifest.read_text())
            del data["clean_up"]
            manifest.write_text(json.dumps(data))

        for name, change, why in (
                ("older", older, "without that step"),
                ("unsafe", unsafe_folder, "everyone may change"),
                ("writable", lambda: self.program.chmod(0o777), "everyone may change"),
                ("link", a_link, "symbolic link"),
                ("gone", gone, "isn't there"),
                ("replaced", replaced, "isn't the program this installation put there"),
                ("setuid", setuid, "runs with other rights"),
                ("library", a_library, "everyone may change"),
                ("linked library", a_linked_library, "symbolic link"),
                ("above", a_folder_above, "everyone may change"),
                ("group", a_group, "a group may change"),
                ("owner", another_owner, "belongs to someone else")):
            with self.subTest(name):
                self.clean_up_host()
                self.connect("antigravity", "unknown-later")
                change()
                said = self.uninstall()
                self.assertFalse(self.ran.exists())
                self.assertIn("No installed program here can disconnect", said)
                self.assertIn(why, said)
                self.assertIn("Antigravity: ~/.gemini/config/mcp_config.json", said)
                self.assertIn("unknown-later: its own settings", said)
                self.assertFalse(self.program.exists() or self.program.is_symlink())
                if name == "link":
                    self.assertIn(installer.CLEAN_UP, (self.root / "target").read_text())
                    (self.root / "target").unlink()
                shutil.rmtree(self.base, ignore_errors=True)
                self.base.parent.chmod(0o755)

    def test_a_folder_that_only_this_users_group_may_write_is_fine(self):
        self.clean_up_host()
        self.connect("cursor")
        self.program.parent.chmod(0o775)
        with mock.patch.object(installer, "own_group", return_value=True):
            said = self.uninstall()
        self.assertTrue(self.ran.exists())
        self.assertIn("Disconnected these AI agents: Cursor", said)

    def test_without_an_installation_only_the_steps_are_shown(self):
        self.connect("claude-code")
        for dry_run in (False, True):
            said = io.StringIO()
            with contextlib.redirect_stdout(said), self.assertRaises(SystemExit):
                installer.uninstall(self.base, self.menu, self.icon, dry_run)
            self.assertIn("claude mcp remove eternalmonitor --scope user", said.getvalue())
        self.assertFalse(self.base.exists())

    def test_nothing_starts_without_a_connected_agent(self):
        for record in (None, '{"agents": {}}', "{}"):
            with self.subTest(record):
                self.clean_up_host()
                if record is not None:
                    self.record.parent.mkdir(exist_ok=True)
                    self.record.write_text(record)
                self.assertEqual(self.uninstall(), "Removed EternalMonitor. "
                                 "Settings and paired devices are unchanged.\n")
                self.assertFalse(self.ran.exists())

    def test_a_record_that_cant_be_read_is_said(self):
        for record in ("not json", "[]", '{"agents": []}'):
            with self.subTest(record):
                self.clean_up_host()
                self.record.parent.mkdir(exist_ok=True)
                self.record.write_text(record)
                said = self.uninstall()
                self.assertFalse(self.ran.exists())
                self.assertIn("so no AI agent was disconnected", said)
                self.assertIn("Removed EternalMonitor.", said)

    def test_dry_run_only_goes_with_uninstall(self):
        with mock.patch.object(installer.sys, "platform", "linux"), \
                mock.patch.object(installer.os, "geteuid", return_value=1000), \
                mock.patch.object(installer.sys, "argv", ["install-linux.py", "--dry-run"]), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            installer.main()
        self.assertFalse(self.base.exists())

    def test_invalid_paths_cannot_add_lines_to_a_desktop_entry(self):
        for invalid in ("relative", "/absolute\nExec=other", "/tabs\there"):
            with self.assertRaises(ValueError):
                installer.quoted(Path(invalid))


if __name__ == "__main__":
    unittest.main()
