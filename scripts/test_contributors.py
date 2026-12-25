"""contributors.py thanks every person, keeps their place and touches nothing when GitHub fails."""
import pathlib
import re
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import contributors as co  # noqa: E402


def account(login, number, kind="User"):
    return {"login": login, "type": kind, "avatar_url": f"https://avatars.githubusercontent.com/u/{number}?v=4"}


# The shape of real responses from 2026-12-25, with people made up.
PEOPLE = [account("Zoe-1", 1), account("anna", 2), account("dependabot[bot]", 3, "Bot"), account("cursoragent", 4)]


def github(accounts):
    return lambda path: {"name": {"Zoe-1": "Zoe <Z>"}.get(path[6:])} if path.startswith("users/") else accounts


class ContributorsTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name)
        self.photos = self.root / ".github" / "contributors"
        self.photos.mkdir(parents=True)
        self.readme = self.root / "README.md"
        self.readme.write_text(f"# Hello\n{co.START}\n{co.END}\nBye\n", encoding="utf-8")

    def update(self, accounts=PEOPLE, fetch=str.encode, cut=bytes.upper):
        co.update(self.root, github(accounts), fetch, cut)
        return re.findall(r"contributors/([\w-]+)\.webp", self.readme.read_text(encoding="utf-8"))

    def test_people_only(self):
        self.assertEqual(self.update(), ["anna", "zoe-1"])
        text = self.readme.read_text(encoding="utf-8")
        self.assertIn('alt="Zoe &lt;Z&gt;"', text)
        self.assertTrue(text.startswith("# Hello\n") and text.endswith("-->\nBye\n"))
        self.assertEqual((self.photos / "anna.webp").read_bytes(), b"HTTPS://AVATARS.GITHUBUSERCONTENT.COM/U/2?V=4&S=192")

    def test_new_people_join_at_the_end(self):
        self.update()
        self.assertEqual(self.update([account("aaron", 9), *reversed(PEOPLE)]), ["anna", "zoe-1", "aaron"])
        self.assertEqual(self.update([account("aaron", 9), PEOPLE[1]]), ["anna", "aaron"])
        self.assertEqual(sorted(p.name for p in self.photos.iterdir()), ["aaron.webp", "anna.webp"])

    def test_translations_get_the_same_people(self):
        (self.root / "i18n").mkdir()
        german = self.root / "i18n" / "README.de.md"
        german.write_text(f"Hallo\n{co.START}\n{co.END}\nBis bald\n", encoding="utf-8")
        people = self.update()
        text = german.read_text(encoding="utf-8")
        self.assertEqual(re.findall(r'src="\.\./\.github/contributors/([\w-]+)\.webp', text), people)
        self.assertIn('href="../CONTRIBUTING.md"', text)
        self.assertTrue(text.startswith("Hallo\n") and text.endswith("-->\nBis bald\n"))

    def test_a_failure_leaves_everything_as_it_was(self):
        self.update()
        files = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}

        def broken(_):
            raise OSError("no network")
        with self.assertRaises(OSError):
            self.update([account("eve", 7)], fetch=broken)
        self.assertEqual({p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}, files)


class RepositoryTest(unittest.TestCase):
    def test_readme_and_photos_match(self):
        shown = set(re.findall(r'"\.github/contributors/([^"]+)"', (co.ROOT / "README.md").read_text(encoding="utf-8")))
        self.assertEqual(shown, {p.name for p in (co.ROOT / ".github" / "contributors").iterdir()})


if __name__ == "__main__":
    unittest.main()
