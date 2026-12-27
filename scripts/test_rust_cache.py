"""ci.yml only reads the Rust caches, and rust-cache.yml fills every one it reads."""
import pathlib
import re
import unittest

WORKFLOWS = pathlib.Path(__file__).resolve().parents[1] / ".github/workflows"
CI = (WORKFLOWS / "ci.yml").read_text(encoding="utf-8")
FILL = (WORKFLOWS / "rust-cache.yml").read_text(encoding="utf-8")


def caches(text):
    """(runner, shared-key, save-if) of each rust-cache step."""
    found = []
    for job in re.split(r"(?m)^(?=  [a-z0-9-]+:$)", text.split("\njobs:\n")[1]):
        for step in re.findall(r"uses: Swatinem/rust-cache@v2\n((?: {8,}.*\n)*)", job):
            runners = re.findall(r"\b(ubuntu|windows|macos|xcode)-", job.split("    steps:\n")[0])
            keys = dict(re.findall(r"([\w-]+): (\S+)", step))
            found += [("macos" if r == "xcode" else r, keys.get("shared-key"), keys.get("save-if")) for r in set(runners)]
    return found


class RustCacheTest(unittest.TestCase):
    def test_every_cache_that_is_read_is_filled(self):
        filled = {(runner, key) for runner, key, save in caches(FILL) if save is None}
        read = caches(CI)
        self.assertGreater(len(read), 5)
        for runner, key, save in read:
            with self.subTest(runner=runner, key=key):
                self.assertEqual(save, "false")
                self.assertIn((runner, key), filled)

    def test_the_keys_match(self):
        """rust-cache puts every CARGO variable of the workflow in its key."""
        env = [re.findall(r"(?m)^  (CARGO\w*): (.*)$", text.split("\njobs:\n")[0]) for text in (CI, FILL)]
        self.assertEqual(env[0], env[1])


if __name__ == "__main__":
    unittest.main()
