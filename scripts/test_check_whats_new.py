"""check_whats_new.py must stop a release that says nothing, or too much, or not in every language."""
import copy
import json
import pathlib
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import check_whats_new  # noqa: E402
import manifest_fields  # noqa: E402


def words(text):
    return {language: text for language in check_whats_new.LANGUAGES}


def card(name, **extra):
    return {"id": name, "kind": "new", "for": ["windows"], "scene": "desk", "title": words(name), "text": words("So."),
            **extra}


def fix(name):
    return {"id": name, "kind": "fixed", "for": ["windows", "ipad"], "title": words(name)}


BIG = {"size": "big", "reason": words("Two iPads work at once."), "things": [card("a"), fix("b")]}


class CheckWhatsNewTest(unittest.TestCase):
    def found(self, **changes):
        return list(check_whats_new.check_release("1.0.0.json", {**copy.deepcopy(BIG), **changes}))

    def assertFound(self, part, **changes):
        found = self.found(**changes)
        self.assertTrue(any(part in problem for problem in found), found)

    def test_the_repository_is_in_order(self):
        self.assertEqual(list(check_whats_new.problems()), [])

    def test_fixes_do_not_take_the_place_of_new_things(self):
        five = [card(f"card{n}") for n in "abcde"]
        eight = [fix(f"fix{n}") for n in "abcdefgh"]
        self.assertEqual(self.found(things=five + eight), [])
        self.assertFound("6 cards", things=five + [card("f")])
        self.assertFound("9 fixes", things=five + eight + [fix("i")])
        self.assertFound("without a card", things=[card("a"), {**fix("b"), "scene": "desk", "text": words("So.")}])

    def test_every_language_and_every_length(self):
        short = words("One")
        del short["hi"]
        self.assertFound("has no hi", things=[card("a", title=short)])
        self.assertFound("de: 71 characters", things=[card("a", title={**words("One"), "de": "x" * 71})])
        self.assertFound("names a version", reason=words("Everything new in 1.0."))
        self.assertFound("ja: must be a sentence", reason={**words("One."), "ja": "One"})
        self.assertFound("unknown language xx", reason={**words("One"), "xx": "One"})

    def test_nothing_is_said_on_purpose_only(self):
        self.assertFound("empty", things=[])
        self.assertEqual(self.found(size="nothing", things=[]), [])
        self.assertFound("names no things", size="nothing")
        self.assertFound("no cards", size="small")
        self.assertFound("a big release has a card", things=[fix("b")])

    def test_only_scenes_and_places_an_app_has(self):
        self.assertFound("can't draw pen", things=[card("a", scene="pen")])
        self.assertFound("has no moon to try", things=[card("a", **{"try": "moon"})])
        self.assertFound("the mac app has no fix", things=[card("a", **{"for": ["mac"], "try": "fix"})])

    def test_a_release_without_a_file_is_found(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            for name in ("i18n/whats-new/words.json", "host/src/whats_new.rs"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(check_whats_new.ROOT / name, root / name)
            (root / "host/Cargo.toml").write_text('[package]\nversion = "7.0.0"\n')
            self.assertIn("7.0.0.json is missing", "\n".join(check_whats_new.problems(root)))
            (root / "i18n/whats-new/7.0.0.json").write_text(json.dumps(BIG))
            self.assertIn("does not name 7.0.0.json", "\n".join(check_whats_new.problems(root)))

    def test_no_file_in_the_app_names_a_test_version(self):
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            # Mutate a past release while keeping the version that Cargo
            # currently names and its own highlights in the fixture.
            shutil.copytree(check_whats_new.ROOT / "i18n/whats-new", root / "i18n/whats-new")
            for name in ("host/src/whats_new.rs", "host/Cargo.toml"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(check_whats_new.ROOT / name, root / name)
            file = root / "i18n/whats-new/0.4.0.json"
            right = file.read_text(encoding="utf-8")
            title = json.loads(right)["things"][0]["title"]["en"]
            for said in ("Try the Beta", "TestFlight", "Essayez la bêta", "ベータ版", "测试版"):
                file.write_text(right.replace(title, said), encoding="utf-8")
                self.assertIn("0.4.0.json: names", "\n".join(check_whats_new.problems(root)), said)
            file.write_text(right.replace(title, "In alphabetical order"), encoding="utf-8")
            self.assertEqual(list(check_whats_new.problems(root)), [])

    def test_the_offer_says_it_in_every_language(self):
        news = check_whats_new.news("0.4.0")
        self.assertEqual(set(news), set(check_whats_new.LANGUAGES))
        manifest_fields.check_news("windows", news)
        self.assertLess(len(json.dumps(news)), 64 * 1024)
        kinds = [kind for kind, _ in news["en"]["things"]]
        self.assertEqual(kinds.count("fixed"), 3)
        self.assertLessEqual(len(kinds) - 3, check_whats_new.CARDS)
        self.assertIsNone(check_whats_new.news("0.0.1"))
        for bad in ([], {}, {"en": {"reason": "x"}}, {"en": {"reason": "a\nb", "things": []}},
                    {"en": {"reason": "x", "things": [["old", "y"]]}}, {"en": {"reason": None, "things": []}}):
            with self.assertRaises(ValueError):
                manifest_fields.check_news("windows", bad)

    def test_every_bundled_offer_fits_the_update_manifest(self):
        for path in (check_whats_new.ROOT / "i18n/whats-new").glob("[0-9]*.json"):
            with self.subTest(version=path.stem):
                news = check_whats_new.news(path.stem)
                if news is not None:
                    self.assertEqual(set(news), set(check_whats_new.LANGUAGES))
                    manifest_fields.check_news("windows", news)
                    self.assertLess(len(json.dumps(news)), 64 * 1024)


if __name__ == "__main__":
    unittest.main()
