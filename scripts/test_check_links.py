"""check_links.py must reject a relative Markdown link whose target is missing."""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_links  # noqa: E402


class CheckLinksTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name).resolve()
        self.git("init", "-q")
        for name in ("SETUP.md", "a b.md", "notes (old).md", "icon.png", "docs/design.md", "docs/deep/more.md"):
            self.write(name, "")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def symlink(self, name, target):
        try:
            os.symlink(target, self.root / name)
        except (NotImplementedError, OSError) as error:
            self.skipTest(f"can't create symlinks here: {error}")

    def outside(self):
        """A folder outside the repository, with one Markdown file in it."""
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = pathlib.Path(folder.name).resolve()
        (path / "private.md").write_text("[a](private-target.md)", encoding="utf-8")
        return path

    def check(self, text, name="README.md"):
        self.write(name, text)
        self.git("add", "-A")
        return check_links.check(self.root)

    def assert_good(self, *texts, name="README.md"):
        for text in texts:
            with self.subTest(text):
                self.assertEqual(self.check(text, name), [])

    def assert_broken(self, text, *problems, name="README.md"):
        with self.subTest(text):
            self.assertEqual(self.check(text, name), list(problems))

    def test_good_relative_links(self):
        self.assert_good("[a](SETUP.md)", "[a](./SETUP.md)", "[a](docs/design.md)", "[a](docs)", "[a](docs/)",
                         "![icon](icon.png)", "[![icon](icon.png)](SETUP.md)")
        self.assert_good("[a](../SETUP.md)", "[a](design.md)", "[a](deep/more.md)", "[a](..)", "[a](/SETUP.md)",
                         name="docs/index.md")

    def test_anchors_and_queries_are_not_part_of_the_path(self):
        self.assert_good("[a](SETUP.md#no-such-heading)", "[a](icon.png?raw=true)", "[a](docs/design.md?a=b#c)")
        self.assert_broken("[a](gone.md#windows)", "README.md:1: broken link: gone.md#windows")

    def test_titles_brackets_and_escapes(self):
        self.assert_good('[a](SETUP.md "Set up")', "[a](SETUP.md 'Set up')", "[a](SETUP.md (Set up))",
                         "[a](<a b.md>)", '[a](<a b.md> "Title")', "[a](a%20b.md)", "[a](<notes (old).md>)",
                         "[a](notes%20(old).md)", r"[a](notes%20\(old\).md)", "[a](&#83;ETUP.md)")
        self.assert_broken('[a](gone.md "Set up")', "README.md:1: broken link: gone.md")
        self.assert_broken("[a](<gone too.md>)", "README.md:1: broken link: gone too.md")
        self.assert_broken("[a](gone_(old).md)", "README.md:1: broken link: gone_(old).md")

    def test_a_broken_link_names_the_file_line_and_target(self):
        self.assert_broken("# Title\n\nSee [this](gone.md).\n", "docs/deep/index.md:3: broken link: gone.md",
                           name="docs/deep/index.md")

    def test_a_path_is_relative_to_its_own_file(self):
        self.assert_broken("[a](SETUP.md)", "docs/index.md:1: broken link: SETUP.md", name="docs/index.md")

    def test_every_link_on_a_line_is_checked(self):
        self.assert_broken("[a](gone.md) [b](SETUP.md) ![c](gone.png) [![d](no.png)](no.md)",
                           "README.md:1: broken link: gone.md", "README.md:1: broken link: gone.png",
                           "README.md:1: broken link: no.png", "README.md:1: broken link: no.md")

    def test_a_link_wrapped_over_two_lines(self):
        self.assert_broken("See [the long\nguide](gone.md).", "README.md:2: broken link: gone.md")
        self.assert_broken("> See [the long\n> guide](gone.md).", "README.md:2: broken link: gone.md")

    def test_reference_definitions(self):
        self.assert_good('[a][id]\n\n[id]: SETUP.md "Set up"', "[id]: https://example.com", "[^1]: gone.md")
        self.assert_broken("[a][id]\n\n[id]: gone.md", "README.md:3: broken link: gone.md")

    def test_external_and_anchor_only_links_are_skipped(self):
        self.assert_good("[a](https://example.com/gone.md)", "[a](http://example.com)", "[a](HTTPS://example.com)",
                         "[a](mailto:someone@example.com)", "[a](tel:123)", "[a](data:text/plain,a)",
                         "[a](//example.com/gone.md)", "[a](#heading)", "[a]()")

    def test_a_link_out_of_the_repository_fails(self):
        self.assert_broken("[a](../)", "README.md:1: link leaves the repository: ../")

    def test_a_symlink_to_a_target_outside_the_repository_fails(self):
        outside = self.outside()
        self.symlink("file.txt", outside / "private.md")
        self.symlink("folder", outside)
        self.assert_broken("[a](file.txt)", "README.md:1: link leaves the repository: file.txt")
        self.assert_broken("[a](folder/private.md)", "README.md:1: link leaves the repository: folder/private.md")
        self.assert_broken("[a](folder/gone.md)", "README.md:1: broken link: folder/gone.md")

    def test_a_symlink_inside_the_repository_is_followed(self):
        self.symlink("guide", "docs")
        self.symlink("nowhere", "gone.md")
        self.assert_good("[a](guide)", "[a](guide/design.md)")
        self.assert_broken("[a](nowhere)", "README.md:1: broken link: nowhere")

    def test_a_markdown_symlink_out_of_the_repository_is_not_read(self):
        outside = self.outside()
        self.symlink("linked.md", outside / "private.md")
        self.symlink("missing.md", outside / "gone.md")
        self.assert_broken("[a](SETUP.md)", "linked.md: symlink leaves the repository",
                           "missing.md: symlink leaves the repository")

    def test_code_is_ignored(self):
        self.assert_good("```md\n[a](gone.md)\n```", "~~~\n[a](gone.md)\n```\n[a](gone.md)\n~~~",
                         "````\n```\n[a](gone.md)\n```\n[a](gone.md)\n````", "- item\n\n  ```\n  [a](gone.md)\n  ```",
                         "> ```\n> [a](gone.md)\n> ```", "Write `[a](gone.md)`.", "Write ``a ` [a](gone.md)``.",
                         "Write `[a\nb](gone.md)`.", "<!-- [a](gone.md) -->", r"\[a](gone.md)")

    def test_links_beside_code_are_checked(self):
        problem = "broken link: gone.md"
        self.assert_broken("```\ncode\n```\n[a](gone.md)", f"README.md:4: {problem}")
        self.assert_broken("`code` [`a`](gone.md) `code`", f"README.md:1: {problem}")
        self.assert_broken("```code``` is inline\n[a](gone.md)", f"README.md:2: {problem}")
        self.assert_broken("> ```\n> code\n\n[a](gone.md)", f"README.md:4: {problem}")

    def test_a_stray_backtick_hides_nothing_in_the_next_block(self):
        problem = "README.md:{}: broken link: gone.md"
        self.assert_broken("A stray `\n\n[a](gone.md) `", problem.format(3))
        self.assert_broken("- A stray `\n- [a](gone.md) `", problem.format(2))
        self.assert_broken(r"An escaped \` [a](gone.md) `", problem.format(1))

    def test_only_tracked_files_are_read(self):
        self.assertEqual(self.check("[a](SETUP.md)"), [])
        self.write("draft.md", "[a](gone.md)")
        self.assertEqual(check_links.check(self.root), [])

    def test_a_tracked_file_with_a_non_ascii_name(self):
        self.assert_broken("[a](gone.md)", "docs/é.md:1: broken link: gone.md", name="docs/é.md")

    def test_no_markdown_files_is_a_problem(self):
        self.assertEqual(check_links.check(self.root), ["no tracked Markdown files found"])

    def test_exit_code_and_output(self):
        (self.root / "scripts").mkdir()
        script = shutil.copy(check_links.__file__, self.root / "scripts")

        def run():
            return subprocess.run([sys.executable, script], capture_output=True, text=True)

        self.check("[a](SETUP.md)")
        clean = run()
        self.assertEqual((clean.returncode, clean.stderr), (0, ""))
        self.check("[a](gone.md)")
        broken = run()
        self.assertEqual((broken.returncode, broken.stdout, broken.stderr),
                         (1, "FAIL: README.md:1: broken link: gone.md\n", ""))


if __name__ == "__main__":
    unittest.main()
