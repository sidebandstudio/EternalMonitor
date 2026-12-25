"""What search engines and AI assistants read must match what visitors see."""
import html
import json
import pathlib
import re
import unittest

DOCS = pathlib.Path(__file__).resolve().parents[1] / "docs"
SITE = "https://eternalmonitor.dev/"
# google….html only proves to Google Search Console that the site is ours.
PAGES = {path.name: path.read_text(encoding="utf-8") for path in sorted(DOCS.glob("[!g]*.html"))}
# Shown at every address that has no page, so it is none itself.
MISSING = PAGES.pop("404.html")
LLMS = (DOCS / "llms.txt").read_text(encoding="utf-8")


def one(pattern, text):
    found = re.findall(pattern, text, re.S)
    assert len(found) == 1, (pattern, len(found))
    return html.unescape(found[0])


def plain(text):
    text = html.unescape(re.sub(r"<[^>]+>", "", text)).replace("\u2011", "-")
    return re.sub(r"\s+", " ", text).strip()


def data(text):
    """Every structured-data object on a page, those in a @graph one by one."""
    for block in re.findall(r'<script type="application/ld\+json"[^>]*>(.*?)</script>', text, re.S):
        block = json.loads(block)
        yield from block.get("@graph", [block])


class SiteSeo(unittest.TestCase):
    def test_every_page_has_its_own_title_and_description(self):
        titles, descriptions = {}, {}
        for name, text in PAGES.items():
            with self.subTest(page=name):
                title = one(r"<title[^>]*>(.*?)</title>", text)
                description = one(r'<meta name="description" content="([^"]*)"', text)
                self.assertLessEqual(len(title), 72)
                self.assertTrue(50 <= len(description) <= 180, len(description))
                self.assertNotIn(title, titles, titles.get(title))
                self.assertNotIn(description, descriptions, descriptions.get(description))
                titles[title] = descriptions[description] = name
                self.assertEqual(one(r'<link rel="canonical" href="([^"]*)"', text),
                                 SITE + ("" if name == "index.html" else name))
                self.assertEqual(len(re.findall(r"<h1[ >]", text)), 1)

    def test_social_pictures_exist(self):
        for name, text in PAGES.items():
            picture = one(r'<meta property="og:image" content="([^"]*)"', text)
            self.assertTrue((DOCS / picture.removeprefix(SITE)).is_file(), (name, picture))

    def test_questions_match_the_page(self):
        for name, text in PAGES.items():
            shown = {plain(q): plain(a) for q, a in
                     re.findall(r"<summary[^>]*>(.*?)</summary>\s*<div>(.*?)</div>", text, re.S)}
            for item in data(text):
                for question in item.get("mainEntity", []) if item["@type"] == "FAQPage" else []:
                    with self.subTest(page=name, question=question["name"]):
                        self.assertEqual(shown.get(question["name"]), question["acceptedAnswer"]["text"])

    def test_sitemap_has_every_page(self):
        listed = set(re.findall(r"<loc>([^<]*)</loc>", (DOCS / "sitemap.xml").read_text(encoding="utf-8")))
        for name in PAGES:
            self.assertIn(SITE + ("" if name == "index.html" else name), listed)

    def test_missing_page_works_at_any_address_and_stays_out_of_search(self):
        self.assertIn('<meta name="robots" content="noindex">', MISSING)
        self.assertNotIn("404.html", (DOCS / "sitemap.xml").read_text(encoding="utf-8"))
        urls = re.findall(r"""(?:href|src)="([^"]*)"|url\(['"]?([^'")]*)""", MISSING)
        for url in ("".join(pair) for pair in urls):
            self.assertRegex(url, r"^(/|https://|#)")

    def test_llms_txt_is_current(self):
        stable = json.loads((DOCS / "latest.json").read_text(encoding="utf-8"))["windows"]["version"]
        self.assertIn(f"Stable version: {stable} for Windows.", LLMS)
        for url in re.findall(re.escape(SITE) + r"([\w./-]*)", LLMS):
            name = url + "index.html" if not url or url.endswith("/") else url
            self.assertTrue((DOCS / name.lstrip("/")).is_file(), url)


if __name__ == "__main__":
    unittest.main()
