"""ci.yml runs the iOS tests in parts. What one part skips, another part on the same device runs."""
import pathlib
import re
import unittest

CI = pathlib.Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml"
SOURCES = CI.parents[2] / "ios"


def parts(job):
    """[{key: value}] for a job's matrix include: list; folded values on one line."""
    text = CI.read_text(encoding="utf-8")
    body = re.search(rf"(?ms)^  {job}:\n(.*?)(?=^  [a-z0-9-]+:\n|\Z)", text)[1]
    listed = re.search(r"(?ms)^        include:\n(.*?)(?=^    \S)", body)[1]
    listed = re.sub(r"(?m)^ *#.*\n", "", listed)
    found = []
    for part in re.split(r"(?m)^          - ", listed)[1:]:
        flat = re.sub(r"\n {14,}", " ", part).replace(">- ", "")
        found.append(dict(line.strip().split(": ", 1) for line in flat.splitlines() if line.strip()))
    return found


class IosPartsTest(unittest.TestCase):
    def test_nothing_skipped_is_lost(self):
        for job in ("ios-build", "ios-iphone", "ios-duo", "duo-pc"):
            every = parts(job)
            self.assertGreater(len(every), 2, job)
            for part in every:
                same = [p for p in every if p is not part
                        and (p.get("runtime"), p.get("host")) == (part.get("runtime"), part.get("host"))]
                for name in part.get("skip", "").split():
                    with self.subTest(job=job, part=part["part"], name=name):
                        self.assertTrue(any(name in p["tests"].split() for p in same))
                        self.assertTrue(any(name.startswith(t + "/") for t in part["tests"].split()))

    def test_no_unit_test_runs_twice_on_a_device(self):
        """The part with all unit tests skips those that the other parts begin with."""
        for job in ("ios-build", "ios-iphone"):
            for runtime in {part.get("runtime") for part in parts(job)}:
                with self.subTest(job=job, runtime=runtime):
                    same = [part for part in parts(job) if part.get("runtime") == runtime]
                    unit = [name for part in same for name in part["tests"].split() if name.startswith("EternalMonitorTests")]
                    skipped = [name for part in same for name in part.get("skip", "").split()]
                    self.assertEqual(sorted(unit), sorted(["EternalMonitorTests", *skipped]))

    def test_every_name_is_a_test(self):
        """A misspelled -only-testing name runs nothing and does not fail."""
        for job in ("ios-build", "ios-iphone", "ios-duo", "duo-pc"):
            for part in parts(job):
                for name in f"{part['tests']} {part.get('skip', '')}".split():
                    with self.subTest(job=job, name=name):
                        bundle, *rest = name.split("/")
                        text = "".join(p.read_text(encoding="utf-8") for p in (SOURCES / bundle).rglob("*.swift"))
                        if rest:
                            self.assertRegex(text, rf"\bclass {rest[0]}\b")
                        if rest[1:]:
                            self.assertRegex(text, rf"\bfunc {rest[1]}\(")


if __name__ == "__main__":
    unittest.main()
