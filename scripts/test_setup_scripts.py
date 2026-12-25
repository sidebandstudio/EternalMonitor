"""setup.sh looks before it installs, changes nothing with --check or without a
yes, and can run twice. The tools it calls are stand-ins in a temporary folder;
nothing is downloaded or installed."""
import os
import pathlib
import shutil
import stat
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
BASH = shutil.which("bash")

# What the script itself needs besides the tools it looks for.
BASICS = ["bash", "sh", "sed", "grep", "dirname", "mkdir", "cat", "touch"]

UNAME = 'echo "$FAKE_OS"'
# Installed parts are files in $STATE; every changing call is written to $LOG.
RUSTUP = """
case "$1" in
    component) [ -f "$STATE/toolchain" ] || exit 1; echo clippy-x; echo rustfmt-x ;;
    toolchain) echo "rustup $*" >> "$LOG"; touch "$STATE/toolchain" ;;
esac
"""
BREW = """
case "$1" in
    --prefix) echo "$STATE/ffmpeg@7" ;;
    list) [ -d "$STATE/ffmpeg@7" ] ;;
    install)
        echo "brew $*" >> "$LOG"
        mkdir -p "$STATE/ffmpeg@7/lib/pkgconfig"
        touch "$STATE/ffmpeg@7/lib/pkgconfig/libavcodec.pc" ;;
esac
"""
# Finds FFmpeg 7.1 only through PKG_CONFIG_PATH, and an FFmpeg 8 without it.
PKG_CONFIG = """
if [ -n "$PKG_CONFIG_PATH" ] && [ -f "$PKG_CONFIG_PATH/libavcodec.pc" ]; then echo 61.19.101; else echo 62.11.100; fi
"""


@unittest.skipUnless(BASH and os.name == "posix", "needs bash")
class SetupSh(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.repo, self.bin, self.state = self.tmp / "a repo", self.tmp / "bin", self.tmp / "state"
        for folder in (self.repo / "scripts", self.bin, self.state):
            folder.mkdir(parents=True)
        shutil.copy(ROOT / "scripts/setup.sh", self.repo / "scripts/setup.sh")
        shutil.copy(ROOT / "rust-toolchain.toml", self.repo)
        for name in BASICS:
            (self.bin / name).symlink_to(shutil.which(name))
        self.log = self.tmp / "log"
        self.log.touch()
        self.config = self.repo / ".cargo/config.toml"
        self.fake("uname", UNAME)

    def fake(self, name, script="exit 0"):
        path = self.bin / name
        path.write_text(f"#!{BASH}\n{script}\n")
        path.chmod(path.stat().st_mode | stat.S_IXUSR)

    def mac(self):
        """A Mac with every tool, but neither FFmpeg 7.1 nor the right Rust."""
        for name, script in (("xcode-select", "exit 0"), ("cargo", "exit 0"), ("rustup", RUSTUP),
                             ("brew", BREW), ("pkg-config", PKG_CONFIG)):
            self.fake(name, script)

    def run_setup(self, *args, os_name="Darwin", **env):
        env = {"PATH": str(self.bin), "HOME": str(self.tmp), "FAKE_OS": os_name,
               "STATE": str(self.state), "LOG": str(self.log), **env}
        return subprocess.run([BASH, str(self.repo / "scripts/setup.sh"), *args], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)

    def test_check_names_what_is_missing_and_changes_nothing(self):
        self.mac()
        result = self.run_setup("--check")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("missing  FFmpeg 7.1", result.stdout)
        self.assertIn("missing  Rust", result.stdout)
        self.assertIn("ok       pkg-config", result.stdout)
        self.assertEqual(self.log.read_text(), "")
        self.assertFalse(self.config.exists())

    def test_without_a_yes_nothing_is_installed(self):
        self.mac()
        result = self.run_setup()
        self.assertEqual(result.returncode, 1)
        self.assertIn("Nothing was installed", result.stderr)
        self.assertEqual(self.log.read_text(), "")

    def test_yes_installs_once_and_a_second_run_changes_nothing(self):
        self.mac()
        result = self.run_setup("--yes")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("cargo test --workspace --locked", result.stdout)
        self.assertIn("brew install ffmpeg@7", self.log.read_text())
        log, config = self.log.read_text(), self.config.read_text()
        self.assertEqual(config.count("PKG_CONFIG_PATH"), 1)
        for args in (["--yes"], [], ["--check"]):
            again = self.run_setup(*args)
            self.assertEqual(again.returncode, 0, again.stdout + again.stderr)
            self.assertNotIn("missing", again.stdout)
        self.assertEqual((self.log.read_text(), self.config.read_text()), (log, config))

    def test_other_cargo_settings_stay(self):
        self.mac()
        self.config.parent.mkdir()
        self.config.write_text('[build]\njobs = 2\n')
        self.assertEqual(self.run_setup("--yes").returncode, 0)
        self.assertTrue(self.config.read_text().startswith('[build]\njobs = 2\n'))

    def test_own_cargo_environment_is_not_touched(self):
        self.mac()
        self.config.parent.mkdir()
        self.config.write_text('[env]\nA = "1"\n')
        result = self.run_setup("--yes")
        self.assertEqual(result.returncode, 1)
        self.assertIn("under [env]", result.stderr)
        self.assertEqual(self.config.read_text(), '[env]\nA = "1"\n')

    def test_a_pkg_config_path_of_your_own_is_named(self):
        self.mac()
        result = self.run_setup("--yes", PKG_CONFIG_PATH="/elsewhere")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Your shell sets PKG_CONFIG_PATH", result.stderr)
        self.assertFalse(self.config.exists())

    def test_linux_needs_no_ffmpeg(self):
        for name in ("cc", "python3"):
            self.fake(name)
        self.fake("rustup", RUSTUP)
        self.fake("cargo")
        (self.state / "toolchain").touch()
        result = self.run_setup("--check", os_name="Linux")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("cargo test -p eternal-wire --locked", result.stdout)
        self.assertNotIn("FFmpeg", result.stdout)

    def test_linux_without_a_known_package_manager_says_what_to_do(self):
        self.fake("id", "echo 1000")
        self.fake("python3")
        result = self.run_setup("--yes", os_name="Linux")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Install gcc libc6-dev yourself", result.stderr)

    def test_help_and_unknown_options(self):
        self.assertIn("--check", self.run_setup("--help").stdout)
        self.assertEqual(self.run_setup("--chek").returncode, 2)

    def test_windows_shells_are_sent_to_the_other_script(self):
        result = self.run_setup("--check", os_name="MINGW64_NT-10.0")
        self.assertEqual(result.returncode, 1)
        self.assertIn("setup.ps1", result.stderr)


class SetupPs1(unittest.TestCase):
    TEXT = (ROOT / "scripts/setup.ps1").read_text(encoding="utf-8")

    def test_it_uses_the_ffmpeg_ci_builds_with(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        name = "releases/download/7.1.1/ffmpeg-7.1.1-full_build-shared"
        self.assertIn(name + ".7z", ci)
        self.assertIn(name + ".zip", self.TEXT)

    def test_windows_powershell_can_read_it(self):
        # 5.1 reads a file without a byte order mark as ANSI.
        self.assertTrue(self.TEXT.isascii())

    @unittest.skipUnless(shutil.which("pwsh"), "needs PowerShell")
    def test_syntax(self):
        command = ("$e = $null; [void][Management.Automation.Language.Parser]::ParseFile("
                   f"'{ROOT / 'scripts/setup.ps1'}', [ref]$null, [ref]$e); $e; exit $e.Count")
        result = subprocess.run(["pwsh", "-NoProfile", "-Command", command], capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
