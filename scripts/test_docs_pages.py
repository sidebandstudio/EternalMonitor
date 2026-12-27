"""docs_pages.py must turn docs/docs/*.md into the pages of eternalmonitor.dev/docs/, or say what is wrong."""
import html
import json
import pathlib
import re
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import docs_pages  # noqa: E402

DOCS = pathlib.Path(__file__).resolve().parents[1] / "docs"
FRONT = "---\ntitle: {0}\ndescription: About {0}.\nkeywords: one, two\n---\n\n"
VERSIONS = ("<!-- stable -->\n\n**In Stable**\n\nOld way.\n\n<!-- beta -->\n\n**In the Beta**\n\nNew way.\n\n<!-- end -->\n")
# A WebP picture as far as its size goes: 1280 by 720.
WEBP = b"RIFF\x00\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x00\x00\x00\x00" + (1279).to_bytes(3, "little") + (719).to_bytes(3, "little")


def problems(body, front=FRONT.format("Page")):
    return [line.split(": ", 1)[1] for line in docs_pages.Markdown(front + body, "page").problems]


def rendered(body, entry=None, front=FRONT.format("Page")):
    page = docs_pages.Page("page", front + body, entry or {})
    text = page.render({"page": page}, DOCS / "docs")
    return page, text


class RealDocsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = docs_pages.outputs()
        cls.pages = {path.parent.name: text for path, text in cls.files.items()
                     if path.name == "index.html" and path.parent.name != "docs"}
        cls.home = cls.files[DOCS / "docs" / "index.html"]

    def test_docs_are_up_to_date(self):
        self.assertEqual(docs_pages.check(), [])

    def test_the_same_every_time(self):
        self.assertEqual(self.files, docs_pages.outputs())

    def test_every_page_has_its_own_head(self):
        titles, descriptions = set(), set()
        for slug, text in self.pages.items():
            with self.subTest(slug):
                url = f"https://eternalmonitor.dev/docs/{slug}/"
                self.assertIn(f'<link rel="canonical" href="{url}">', text)
                self.assertIn(f'<link rel="alternate" type="text/markdown" href="{url[:-1]}.md">', text)
                self.assertIn(f"https://eternalmonitor.dev/docs/og/{slug}.jpg", text)
                self.assertEqual(text.count("<h1"), 1)
                titles.add(re.search("<title>(.*?)</title>", text)[1])
                descriptions.add(re.search('<meta name="description" content="(.*?)"', text)[1])
        self.assertEqual((len(titles), len(descriptions)), (len(self.pages), len(self.pages)))

    def test_ids_are_unique_and_links_inside_the_docs_arrive(self):
        ids = {}
        for slug, text in [*self.pages.items(), ("", self.home)]:
            found = re.findall(r'\sid="([^"]+)"', text)
            self.assertEqual(sorted(found), sorted(set(found)), slug)
            ids[slug] = set(found)
        for slug, text in self.pages.items():
            for other, anchor in re.findall(r'href="(?:\.\./([\w-]+)/)?(?:#([\w-]+))?"', text):
                self.assertIn(other or slug, self.pages, slug)
                if anchor:
                    self.assertIn(anchor, ids[other or slug], f"{slug}: {other}#{anchor}")

    def test_structured_data_reads_and_the_questions_are_the_page(self):
        for slug, text in self.pages.items():
            data = [json.loads(part) for part in re.findall(r'<script type="application/ld\+json">(.*?)</script>', text, re.S)]
            kinds = {item["@type"]: item for item in data[0]["@graph"]}
            self.assertIn("TechArticle", kinds, slug)
            self.assertIn("BreadcrumbList", kinds, slug)
            self.assertEqual("FAQPage" in kinds, slug == "faq", slug)
        shown = re.sub(r"\s+", " ", html.unescape(re.sub("<[^>]+>", "", text_of(self.pages["faq"]))))
        faq = json.loads(re.search(r'<script type="application/ld\+json">(.*?)</script>', self.pages["faq"], re.S)[1])
        questions = next(item for item in faq["@graph"] if item["@type"] == "FAQPage")["mainEntity"]
        self.assertEqual(len(questions), self.pages["faq"].count("<h3"))
        for question in questions:
            self.assertIn(question["name"], shown)
            self.assertIn(question["acceptedAnswer"]["text"][:60], shown)

    def test_sitemap_has_each_page_once(self):
        text = self.files[DOCS / "sitemap.xml"]
        found = re.findall(r"<loc>https://eternalmonitor\.dev/docs/([^<]*)</loc>", text)
        self.assertEqual(found, [""] + [slug + "/" for slug in self.pages])

    def test_everything_for_assistants_is_in_one_file(self):
        text = self.files[DOCS / "llms-full.txt"]
        for slug in self.pages:
            self.assertIn(f"Address: https://eternalmonitor.dev/docs/{slug}/\n", text)
        self.assertNotIn("<!--", text)
        self.assertNotRegex(text, r"\]\([\w-]+\.md")

    def test_search_knows_every_page_and_heading(self):
        data = json.loads(self.files[DOCS / "docs" / "search.json"])
        self.assertEqual([page[0] for page in data["pages"]], list(self.pages))
        for page, title, anchor, _, version in data["sections"]:
            slug = data["pages"][page][0]
            if anchor:
                self.assertIn(f'id="{anchor}"', self.pages[slug], title)
            self.assertIn(version, ("", "stable", "beta"))

    def test_setup_and_update_links_match_the_selected_channel(self):
        for slug in ("install", "iphone", "mac", "update"):
            with self.subTest(slug=slug):
                body = text_of(self.pages[slug])
                stable = "".join(re.findall(r'<div class="v v-stable">(.*?)</div>', body, re.S))
                beta = "".join(re.findall(r'<div class="v v-beta">(.*?)</div>', body, re.S))
                self.assertIn('href="https://apps.apple.com/app/id6774838098"', stable)
                self.assertNotIn("TestFlight", stable)
                self.assertNotIn("channel=beta", stable)
                self.assertNotIn("https://apps.apple.com/", beta)
                self.assertIn("TestFlight", beta)
                if slug != "update":
                    self.assertIn('href="https://testflight.apple.com/join/', beta)
                if slug != "install":
                    self.assertIn('href="/download.html#mac"', stable)
                    self.assertIn('href="/download.html?channel=beta#mac"', beta)

    def test_pages_work_without_script(self):
        for slug, text in self.pages.items():
            self.assertNotIn("<button", text_of(text), slug)
            if 'class="v v-' in text:
                self.assertIn("<strong>In Stable</strong>", text)
                self.assertIn("<strong>In the Beta</strong>", text)


def text_of(page):
    return page[page.index('<div class="doc-text'):page.index('<nav class="turn"')]


class FormatTest(unittest.TestCase):
    def test_a_good_page_has_no_problems(self):
        self.assertEqual(problems("Hello **Stream**.\n\n## One\n\n1. First.\n2. Second.\n\n" + VERSIONS), [])

    def test_front_matter(self):
        self.assertEqual(problems("x", "---\ntitle: A\n---\n"), ["the front matter has no description", "the front matter has no keywords"])
        self.assertIn("150 is the most", problems("x", f"---\ntitle: A\ndescription: {'a' * 151}\nkeywords: b\n---\n")[0])
        self.assertIn('double quotes', problems("x", "---\ntitle: A: b\ndescription: c\nkeywords: d\n---\n")[0])
        self.assertIn("not a line", problems("x", "---\ntitle: A\ndescription: c\nkeywords: d\nauthor: e\n---\n")[0])
        self.assertIn("has to start", problems("x", "")[0])
        page, _ = rendered("x", front='---\ntitle: "A: b"\ndescription: c\nkeywords: d\nbeta: true\n---\n')
        self.assertEqual((page.title, page.beta), ("A: b", True))

    def test_what_isnt_part_of_the_format(self):
        for body, says in {
            "# One": "headings are ## or ###",
            "#### Four": "headings are ## or ###",
            "```\nx\n```": "names its language",
            "```bash\nx": "has no end",
            "<!-- stabel -->": "a comment the docs don't know",
            "<!-- end -->": "without the start",
            "<!-- stable -->\n\n**In Stable**\n\nx": "has no <!-- end -->",
            "<!-- beta -->\n\nx\n\n<!-- end -->": "starts with **In the Beta**",
            "![a](http://b.png)": "a picture is",
            "> hm": "a quote starts with",
            "Text\n- one": "an empty line before",
            "1. One\n3. Three": "the number 2",
            "2. Two": "no steps come before",
            "- one\n  - two": "three spaces",
            "| a |\n| b |": "a table is",
            "> **Tip:** a\n\n> **Tip:** b\n\n> **Tip:** c": "are the most",
        }.items():
            with self.subTest(body):
                self.assertTrue(any(says in problem for problem in problems(body)), problems(body))

    def test_inline_that_isnt_part_of_the_format(self):
        for text in ("<b>x</b>", "a *b* c", "see https://example.com", "`open", "_so_", "a ~~b~~"):
            with self.subTest(text):
                page, _ = rendered(text)
                self.assertEqual(len(page.problems), 1, page.problems)

    def test_nothing_in_the_text_becomes_markup(self):
        _, text = rendered('Press `<script>` & "go".')
        self.assertEqual(text, "<p>Press <code>&lt;script&gt;</code> &amp; “go”.</p>")


class PageTest(unittest.TestCase):
    def test_versions_stand_in_two_blocks(self):
        _, text = rendered(VERSIONS)
        self.assertRegex(text, r'<div class="v v-stable">\n<p class="v-mark"><strong>In Stable</strong></p>\n<p>Old way\.</p>')
        self.assertIn('<div class="v v-beta">', text)

    def test_steps_go_on_after_a_version_block(self):
        page, text = rendered("1. One.\n2. Two.\n\n" + VERSIONS + "\n3. Three.\n")
        self.assertEqual((page.problems, text.count("<ol"), text.count("<li>")), ([], 1, 3))
        self.assertLess(text.index("New way."), text.index("Three."))
        self.assertRegex(text, r"(?s)<li>Two\.\n<div class=\"v v-stable\">.*</div></li>\n<li>Three\.")

    def test_anchors_are_those_of_github(self):
        page, text = rendered("## My iPad doesn't find my PC\n\n## Wi-Fi & USB\n\n## One\n\n## One\n")
        self.assertEqual(list(page.anchors), ["my-ipad-doesnt-find-my-pc", "wi-fi--usb", "one", "one-1"])
        self.assertIn('<h2 id="one-1"><a href="#one-1">One</a></h2>', text)

    def test_labels_look_pressable_and_terms_do_not(self):
        _, text = rendered("Click **Settings > Sound**, or **Settings > Privacy & Security > Local Network**.\n\n- **Mirror:** the same picture\n- **Quit** closes it\n\n**This is a whole sentence that is far too long to press**")
        self.assertIn('<strong class="key">Settings</strong><span class="then" role="img" aria-label="then"></span><strong class="key">Sound</strong>', text)
        self.assertIn('<strong class="key">Local Network</strong>', text)
        self.assertIn("<strong>Mirror:</strong>", text)
        self.assertIn('<strong class="key">Quit</strong>', text)
        self.assertIn("<strong>This is a whole", text)
        self.assertEqual(rendered("**Over your screen**")[1], "<p><strong>Over your screen</strong></p>")

    def test_links(self):
        page, text = rendered("## One\n\n[a](#one) [b](page.md#one) [c](https://example.com) [d](https://eternalmonitor.dev/download.html)")
        page.check_links(DOCS)
        self.assertEqual(page.problems, [])
        for part in ('href="#one"', 'href="../page/#one"', 'href="/download.html"', 'href="https://example.com" target="_blank" rel="noopener"'):
            self.assertIn(part, text)
        page, _ = rendered("[a](#two) [b](gone.md) [c](https://eternalmonitor.dev/gone.html) [d](/x)")
        page.check_links(DOCS)
        self.assertEqual(len(page.problems), 4, page.problems)

    def test_messages_are_sections_of_their_own(self):
        _, text = rendered("## On the PC\n\n### Oh no.\n\nDo this.\n\n### Again.\n\nDo that.\n", {"filter": True})
        self.assertEqual(text.count('<section class="msg">'), 2)
        self.assertIn('<section class="msg">\n<h3 id="oh-no">', text)

    def test_picture_sizes(self):
        self.assertEqual(docs_pages.webp_size(WEBP), (1280, 720))
        with self.assertRaises(ValueError):
            docs_pages.webp_size(b"\x89PNG" + bytes(30))


class BuildTest(unittest.TestCase):
    """A small docs folder of its own, so building and breaking it touches nothing."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.docs = pathlib.Path(temp.name) / "docs"
        self.folder = self.docs / "docs"
        (self.folder / "og").mkdir(parents=True)
        (self.folder / "pictures").mkdir()
        shutil.copy(DOCS / "known-issues.html", self.docs)
        (self.docs / "sitemap.xml").write_text("<urlset>\n  <url><loc>https://eternalmonitor.dev/</loc></url>\n</urlset>\n")
        for name in ("index", "one", "two"):
            (self.folder / "og" / f"{name}.jpg").write_bytes(b"x")
        self.plan("one", "two")
        self.write("one", "See [two](two.md#more).")
        self.write("two", "## More\n\nText.")

    def plan(self, *slugs):
        (self.folder / "pages.json").write_text(json.dumps({
            "home": {"title": "Docs", "description": "All.", "hints": ["do it"], "scenes": []},
            "groups": [{"name": "Start", "pages": [{"slug": slug, "name": slug.title()} for slug in slugs]}]}))

    def write(self, slug, body):
        (self.folder / f"{slug}.md").write_text(FRONT.format(slug.title()) + body + "\n", encoding="utf-8")

    def test_build_then_check(self):
        self.assertEqual(len(docs_pages.check(self.docs)), 6)
        docs_pages.build(self.docs)
        self.assertEqual(docs_pages.check(self.docs), [])
        self.assertEqual(docs_pages.build(self.docs), [])
        self.assertIn("https://eternalmonitor.dev/docs/two/", (self.docs / "sitemap.xml").read_text())

    def test_a_changed_text_is_noticed(self):
        docs_pages.build(self.docs)
        self.write("two", "## More\n\nOther text.")
        self.assertTrue(any("docs/docs/two/index.html is out of date" in line for line in docs_pages.check(self.docs)))

    def test_a_dead_link_is_noticed(self):
        self.write("two", "## Less\n\nText.")
        self.assertEqual(docs_pages.check(self.docs), ["docs/docs/one.md line 7: two.md has no heading #more"])
        with self.assertRaises(docs_pages.DocsError):
            docs_pages.build(self.docs)

    def test_pictures(self):
        self.write("two", "## More\n\n![The \"window\"](pictures/a.webp)")
        self.assertIn("docs/docs/pictures/a.webp is missing", docs_pages.check(self.docs)[0])
        (self.folder / "pictures" / "a.webp").write_bytes(WEBP)
        docs_pages.build(self.docs)
        self.assertIn('<img src="../pictures/a.webp" width="1280" height="720" alt="The “window”"', (self.folder / "two" / "index.html").read_text("utf-8"))

    def test_a_page_that_goes_takes_its_folder_along(self):
        docs_pages.build(self.docs)
        self.write("one", "Alone.")
        (self.folder / "two.md").unlink()
        self.assertEqual(docs_pages.check(self.docs), ["docs/docs/two.md is missing"])
        self.plan("one")
        docs_pages.build(self.docs)
        self.assertFalse((self.folder / "two").exists())
        self.assertNotIn("docs/two/", (self.docs / "sitemap.xml").read_text())

    def test_a_page_nobody_listed_is_noticed(self):
        self.write("three", "Text.")
        self.assertEqual(docs_pages.check(self.docs), ["docs/docs/three.md isn't in pages.json"])

    def test_the_bar_marks_the_docs(self):
        shell = self.docs / "known-issues.html"
        shell.write_text(shell.read_text("utf-8").replace('<header class="nav">', '<header class="nav"><a href="docs/">Docs</a>', 1), "utf-8")
        docs_pages.build(self.docs)
        self.assertIn('<a href="/docs/" aria-current="page">Docs</a>', (self.folder / "one" / "index.html").read_text("utf-8"))


if __name__ == "__main__":
    unittest.main()
