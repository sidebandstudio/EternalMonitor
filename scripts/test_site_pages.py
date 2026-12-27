"""site_pages.py must write each language's pages as docs/i18n.js would show them."""
import datetime
import pathlib
import re
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import site_i18n  # noqa: E402
import site_pages  # noqa: E402

DOCS = pathlib.Path(__file__).resolve().parents[1] / "docs"
LANGS = ["en", "es", "ar", "zh-Hans", "hi", "ru", "ja", "pt-BR", "fr", "de", "ko"]
NAMES = {lang: f"name-{lang}" for lang in LANGS}


def page(body, head=""):
    return ('<!DOCTYPE html>\n<html lang="en" class="no-js">\n<head>\n'
            '<title data-i18n="title">Title</title>\n'
            '<link rel="canonical" href="https://eternalmonitor.dev/">\n'
            f'{head}</head>\n<body>\n{body}\n</body>\n</html>\n')


def body(html):
    return html[html.index("<body>\n") + 7:html.index("\n</body>")]


def written(source, strings, lang="es", name="index.html"):
    return site_pages.translate(source, name, lang, strings, NAMES)


class RealSiteTest(unittest.TestCase):
    def test_site_is_up_to_date(self):
        self.assertEqual(site_pages.check(), [])

    def test_languages_and_folders(self):
        self.assertEqual(site_i18n.LANGS, LANGS)
        self.assertEqual([site_pages.folder(lang) for lang in LANGS[1:]],
                         ["es", "ar", "zh-hans", "hi", "ru", "ja", "pt-br", "fr", "de", "ko"])
        for lang in LANGS[1:]:
            for name in site_i18n.TRANSLATED:
                self.assertTrue((DOCS / site_pages.folder(lang) / name).is_file(), (lang, name))

    def pages(self):
        for name in site_i18n.TRANSLATED:
            for lang in LANGS:
                path = DOCS / name if lang == "en" else DOCS / site_pages.folder(lang) / name
                yield name, lang, path.read_text(encoding="utf-8")

    def test_ipad_download_opens_the_store_and_keeps_beta_separate(self):
        store = "https://apps.apple.com/app/id6774838098"
        for name, lang, text in self.pages():
            with self.subTest(page=name, lang=lang):
                links = [node.attrs for node in site_i18n.Tree(text).root.walk() if node.tag == "a"]
                buttons = {link.get("data-i18n"): link.get("href") for link in links}
                if name == "index.html":
                    self.assertEqual(buttons["index.hero.stable"], "download.html?channel=stable")
                else:
                    self.assertEqual(buttons["common.appStore"], store)
                    primary = next(link for link in links if link.get("id") == "app-store-link")
                    self.assertEqual(primary["href"], store)
                    self.assertTrue({"btn-primary", "only-stable"} <= set(primary["class"].split()))
                    beta = next(link for link in links if link.get("id") == "testflight-link")
                    self.assertIn("only-beta", beta["class"].split())
                    self.assertTrue(beta["href"].startswith("https://testflight.apple.com/join/"))

    def test_mac_and_iphone_downloads_keep_stable_and_beta_separate(self):
        testflight = "https://testflight.apple.com/join/ppc9QfXc"
        mac = "https://github.com/sidebandstudio/EternalMonitor/releases/tag/mac-beta"
        for name, lang, text in self.pages():
            with self.subTest(page=name, lang=lang):
                nodes = list(site_i18n.Tree(text).root.walk())
                home = name == "index.html"
                # Home has them in one section; the download page has a card for each.
                sections = [n for n in nodes if ("betas" in n.attrs.get("class", "").split() if home
                                                 else n.attrs.get("id") in ("mac", "iphone"))]
                buttons = [n.attrs["href"] for section in sections for n in section.walk()
                           if n.tag == "a" and "btn" in n.attrs.get("class", "").split()]
                store = "https://apps.apple.com/app/id6774838098"
                if home:
                    self.assertEqual(buttons, ["download.html#mac", store])
                else:
                    stable, beta = "only-stable", "only-beta"
                    self.assertRegex(buttons[0], r"^https://github\.com/sidebandstudio/EternalMonitor/releases/download/v(\d+\.\d+\.\d+)/EternalMonitor-\1\.dmg$")
                    self.assertEqual(buttons[1:], [mac, store, testflight])
                    channels = [n.attrs["class"].split() for section in sections for n in section.walk()
                                if n.tag == "a" and "btn" in n.attrs.get("class", "").split()]
                    for classes, channel in zip(channels, [stable, beta, stable, beta]):
                        self.assertEqual(set(classes) & {stable, beta}, {channel})
                if not home:
                    joins = [n.attrs["href"] for n in nodes if "testflight.apple.com/join" in n.attrs.get("href", "")]
                    self.assertEqual(set(joins), {testflight})
                    self.assertEqual(sum(n.attrs.get("id") == "mac" for n in nodes), 1)

    def test_usb_and_help_answers_distinguish_old_and_new_windows_versions(self):
        for name, lang, text in self.pages():
            if name != "index.html":
                continue
            answers = {node.attrs.get("data-i18n"): node.text() for node in site_i18n.Tree(text).root.walk()
                       if node.tag == "p"}
            for key in ("index.faq.usb.a", "index.faq.broken.a"):
                with self.subTest(lang=lang, key=key):
                    self.assertIn("0.3.9", answers[key])
                    self.assertIn("0.4", answers[key])

    def test_readmes_offer_current_windows_and_store_downloads_in_every_language(self):
        root = DOCS.parent
        for lang in LANGS:
            with self.subTest(lang=lang):
                path = root / "README.md" if lang == "en" else root / "i18n" / f"README.{lang}.md"
                text = path.read_text(encoding="utf-8")
                quick_start = text.split('<a id="download"></a>', 1)[1].split("## ", 2)[1]
                self.assertIn("https://apps.apple.com/app/id6774838098", quick_start)
                self.assertNotIn("testflight.apple.com", quick_start)
                self.assertIn("releases/latest/download/EternalMonitor-Setup.exe", quick_start)
                self.assertNotIn("releases/download/v", quick_start)

    def test_every_page_links_every_language(self):
        for name, lang, text in self.pages():
            with self.subTest(page=name, lang=lang):
                links = re.findall(r'<link rel="alternate" hreflang="([^"]+)" href="([^"]+)">', text)
                english = "https://eternalmonitor.dev/" + ("" if name == "index.html" else name)
                want = [(code, english if code in ("en", "x-default") else
                         f"https://eternalmonitor.dev/{code.lower()}/" + ("" if name == "index.html" else name))
                        for code in LANGS + ["x-default"]]
                self.assertEqual(links, want)
                own = english if lang == "en" else dict(links)[lang]
                self.assertEqual(re.findall(r'<link rel="canonical" href="([^"]+)">', text), [own])
                self.assertIn(f'<link rel="canonical" href="{own}">\n  <link rel="alternate" hreflang="en"', text)
                if lang != "en":
                    self.assertIn(f'<meta property="og:url" content="{own}">', text)
                    self.assertIn('<url><loc>' + own + '</loc>', (DOCS / "sitemap.xml").read_text())

    def test_root_element(self):
        for name, lang, text in self.pages():
            if lang == "en":
                continue
            html = re.search(r"<html[^>]*>", text)[0]
            rtl = ' dir="rtl"' if lang == "ar" else ""
            self.assertEqual(html, f'<html lang="{lang}" class="no-js not-english"{rtl} data-page-lang="{lang}">')
            self.assertTrue(text.startswith(f"{site_pages.MARK} from docs/{name} and docs/i18n/{lang}.json."))

    def test_same_bootstrap_as_the_english_pages(self):
        script = re.compile(r"<script data-translated>.*?</script>", re.S)
        english = script.search((DOCS / "index.html").read_text())[0]
        self.assertIn("root.getAttribute('data-page-lang')", english)
        for name, lang, text in self.pages():
            self.assertEqual(script.search(text)[0], english, (name, lang))

    def test_no_relative_url_leaves_the_language_folder(self):
        # Links to another translated page stay relative (they stay in the
        # language); everything else must be absolute or root-absolute.
        local = re.compile(r"(\./|index\.html|download\.html)([?#].*)?")
        for name, lang, text in self.pages():
            if lang == "en":
                continue
            for el in site_pages.Page(text, name).walk():
                for attr, value in el.attrs.items():
                    urls = (re.findall(r"(?:^|,)\s*([^\s,]+)", value) if attr in site_pages.SRCSET_ATTRS
                            else [value] if attr in site_pages.URL_ATTRS else [])
                    for url in urls:
                        ok = url.startswith(("/", "#", "?")) or site_pages.SCHEME.match(url) or local.fullmatch(url)
                        self.assertTrue(ok, (name, lang, el.tag, attr, url))

    def test_the_beta_link_without_javascript_is_translated(self):
        for lang in LANGS[1:]:
            text = (DOCS / site_pages.folder(lang) / "download.html").read_text(encoding="utf-8")
            link = re.search(r"<noscript>.*?<a [^>]*>(.*?)</a>", text, re.S)[1]
            self.assertEqual(link, site_pages.escape_text(site_pages.strings_for(DOCS, lang)["index.get.windows"]))

    def test_generated_pages_are_not_translation_sources(self):
        for name in site_i18n.TRANSLATED + site_i18n.UNTRANSLATED:
            self.assertFalse((DOCS / name).read_text().startswith(site_pages.MARK), name)
        self.assertEqual(site_i18n.check(), [])


class FillTest(unittest.TestCase):
    """docs/i18n.js fill() and its attribute pass, on the source text."""

    def test_icons_stay_and_text_is_replaced(self):
        source = page('<a data-i18n="k" href="#x">\n  <svg viewBox="0 0 1 1"><path d="M0 0"/></svg>\n  Download\n</a>')
        self.assertEqual(body(written(source, {"k": "Descargar"})),
                         '<a data-i18n="k" href="#x"><svg viewBox="0 0 1 1"><path d="M0 0"/></svg>Descargar</a>')
        # fill() appends the text after the icons that stay, wherever they were.
        source = page('<button data-i18n="k">Send <img src="#i" alt=""></button>')
        self.assertEqual(body(written(source, {"k": "Enviar"})), '<button data-i18n="k"><img src="#i" alt="">Enviar</button>')

    def test_tagged_children_get_new_text_in_the_string_order(self):
        source = page('<p data-i18n="k">See <a href="#a" class="x">known issues</a>, or <a href="#b">tell us</a>.</p>')
        self.assertEqual(body(written(source, {"k": "Escríbenos <1>aquí</1> o mira los <0>problemas</0>."})),
                         '<p data-i18n="k">Escríbenos <a href="#b">aquí</a> o mira los '
                         '<a href="#a" class="x">problemas</a>.</p>')

    def test_kept_children_keep_their_markup(self):
        source = page('<p data-i18n="k">Build: <span data-ipad-version>v0.3.3,  build <b>364</b></span>.</p>')
        self.assertEqual(body(written(source, {"k": "Versión: <0/>."})),
                         '<p data-i18n="k">Versión: <span data-ipad-version>v0.3.3,  build <b>364</b></span>.</p>')

    def test_keys_inside_kept_children_are_translated_too(self):
        source = page('<p data-i18n="outer"><strong data-i18n="inner">On a Mac?</strong>Mac is <a href="#c">coming</a>.'
                      '</p>')
        strings = {"outer": "<0/>Mac llega <1>pronto</1>.", "inner": "¿Con Mac?"}
        self.assertEqual(body(written(source, strings)),
                         '<p data-i18n="outer"><strong data-i18n="inner">¿Con Mac?</strong>Mac llega '
                         '<a href="#c">pronto</a>.</p>')

    def test_comments_stay_and_missing_children_or_keys_are_left_out(self):
        source = page('<p data-i18n="k"><!-- a note -->Old <a href="#a">link</a></p>\n<p data-i18n="none">Same</p>')
        self.assertEqual(body(written(source, {"k": "Nuevo <4>nada</4> fin"})),
                         '<p data-i18n="k"><!-- a note -->Nuevo  fin</p>\n<p data-i18n="none">Same</p>')

    def test_attributes(self):
        source = page('<img src="#i" alt="A" data-i18n-alt="alt">\n'
                      '<a href="#a" data-i18n-title="title2" data-i18n-aria-label="label">x</a>\n'
                      '<textarea data-i18n-placeholder="ph" placeholder="1. A&#10;2. B"></textarea>',
                      head='<meta name="description" content="D" data-i18n-content="desc">\n')
        out = written(source, {"alt": "Una", "title2": "Título", "label": "Etiqueta", "ph": "1. Uno\n2. Dos",
                               "desc": "Descripción", "title": "Título de página"})
        self.assertIn('<meta name="description" content="Descripción" data-i18n-content="desc">', out)
        self.assertIn('<title data-i18n="title">Título de página</title>', out)
        self.assertEqual(body(out),
                         '<img src="#i" alt="Una" data-i18n-alt="alt">\n'
                         '<a href="#a" data-i18n-title="title2" data-i18n-aria-label="label" aria-label="Etiqueta" '
                         'title="Título">x</a>\n'
                         '<textarea data-i18n-placeholder="ph" placeholder="1. Uno&#10;2. Dos"></textarea>')

    def test_escaping(self):
        source = page('<p data-i18n="k">x <a href="#a">y</a></p>\n<img src="#i" alt="" data-i18n-alt="alt">')
        out = written(source, {"k": 'A & B < C > "D" <0>E & F</0>', "alt": '"Q" & <R>', "title": "T & <U>"})
        self.assertIn('<title data-i18n="title">T &amp; &lt;U&gt;</title>', out)
        self.assertEqual(body(out), '<p data-i18n="k">A &amp; B &lt; C &gt; "D" <a href="#a">E &amp; F</a></p>\n'
                                    '<img src="#i" alt="&quot;Q&quot; &amp; &lt;R&gt;" data-i18n-alt="alt">')

    def test_untouched_markup_is_byte_identical(self):
        markup = ('<div class="a"  id=b data-x=\'1\'>\n  <p>Plain &amp; <em>kept</em> &times;</p>\n'
                  '  <svg viewBox="0 0 1 1"><circle r="1"/></svg><br><input value="v" disabled>\n</div>')
        source = page(markup, head='<script type="application/ld+json">{"a": "<b>"}</script>\n')
        out = written(source, {})
        self.assertEqual(body(out), markup)
        self.assertIn('<script type="application/ld+json">{"a": "<b>"}</script>\n', out)

    def test_an_element_without_an_end_tag_is_refused(self):
        with self.assertRaisesRegex(site_pages.SiteError, r"line 9: <p> has no end tag"):
            written(page('<div>\n<p>one\n</div>'), {})


class PageTest(unittest.TestCase):
    def test_root_and_canonical(self):
        source = page("", head='<meta property="og:url" content="https://eternalmonitor.dev/download.html">\n')
        out = written(source, {}, lang="ar", name="download.html")
        self.assertTrue(out.startswith(f"{site_pages.MARK} from docs/download.html and docs/i18n/ar.json. "
                                       "Edit those, then run: python3 scripts/site_pages.py build -->\n<!DOCTYPE html>\n"))
        self.assertIn('<html lang="ar" class="no-js not-english" dir="rtl" data-page-lang="ar">', out)
        self.assertIn('<link rel="canonical" href="https://eternalmonitor.dev/ar/download.html">', out)
        self.assertIn('<meta property="og:url" content="https://eternalmonitor.dev/ar/download.html">', out)
        self.assertIn('<html lang="zh-Hans" class="no-js not-english" data-page-lang="zh-Hans">',
                      written(source, {}, lang="zh-Hans"))

    def test_switcher(self):
        source = page('<div data-lang><button><span data-lang-name>English</span></button><ul hidden></ul></div>\n'
                      '<a href="?lang=en" lang="en" data-lang-english hidden>English</a>')
        self.assertEqual(body(written(source, {}, lang="ja")),
                         '<div data-lang><button><span data-lang-name lang="ja">name-ja</span></button><ul hidden></ul></div>\n'
                         '<a href="/" lang="en" data-lang-english>English</a>')
        self.assertIn('<a href="/download.html" lang="en" data-lang-english>English</a>',
                      written(source, {}, name="download.html"))

    def test_hreflang_block(self):
        source = page("").replace('<link rel="canonical" href="https://eternalmonitor.dev/">',
                                  '  <link rel="canonical" href="https://eternalmonitor.dev/">\n'
                                  '  <link rel="alternate" hreflang="xx" href="https://example.com/">')
        out = site_pages.with_alternates(source, "index.html")
        self.assertNotIn("example.com", out)
        self.assertEqual(site_pages.with_alternates(out, "index.html"), out)
        block = out[out.index("  <link rel=\"canonical\""):out.index("</head>")]
        self.assertEqual(block.splitlines(), ['  <link rel="canonical" href="https://eternalmonitor.dev/">'] +
                         [f'  {link}' for link in site_pages.alternates("index.html")])
        self.assertIn('<link rel="alternate" hreflang="pt-BR" href="https://eternalmonitor.dev/pt-br/download.html">',
                      site_pages.alternates("download.html"))
        self.assertEqual(site_pages.alternates("download.html")[-1],
                         '<link rel="alternate" hreflang="x-default" href="https://eternalmonitor.dev/download.html">')


class UrlTest(unittest.TestCase):
    def test_localize(self):
        cases = {
            "known-issues.html": "/known-issues.html", "assets/a b.webp": "/assets/a b.webp", "style.css": "/style.css",
            "../style.css": "/style.css", "./assets/x.png?v=2#y": "/assets/x.png?v=2#y",
            # Translated pages stay in the language folder.
            "./": "./", "./#how": "./#how", "download.html": "download.html", "index.html#coming": "index.html#coming",
            "download.html?channel=beta": "download.html?channel=beta", "x/../download.html#ipad": "download.html#ipad",
            # The same page, other sites and root-absolute URLs are already right.
            "#main": "#main", "?channel=beta": "?channel=beta", "/updates.html": "/updates.html",
            "//cdn.example/x.js": "//cdn.example/x.js", "https://example.com/a.html": "https://example.com/a.html",
            "mailto:hello@sideband.studio": "mailto:hello@sideband.studio", "": "",
        }
        for url, want in cases.items():
            self.assertEqual(site_pages.localize(url, "index.html"), want, url)
        self.assertEqual(site_pages.localize("./", "download.html"), "./")
        self.assertEqual(site_pages.localize_srcset("a.webp 539w, assets/b@2x.webp 1078w", "index.html"),
                         "/a.webp 539w, /assets/b@2x.webp 1078w")
        self.assertEqual(site_pages.localize_srcset("a.webp 1x,b.webp 2x", "index.html"), "/a.webp 1x,/b.webp 2x")

    def test_every_url_attribute_the_pages_use(self):
        source = page('<a href="updates.html#v1">u</a><a href="download.html#ipad">d</a>\n'
                      '<img src="assets/a.webp" srcset="assets/a.webp 1x, assets/a@2x.webp 2x" alt="">\n'
                      '<img data-src="assets/b.webp" data-srcset="assets/b.webp 539w" alt="">\n'
                      "<video poster=assets/p.jpg><source src='assets/v.mp4' type='video/mp4; codecs=\"x\"'></video>\n"
                      '<form action="mailto:a@b.c"></form>\n<script src="script.js" defer></script>',
                      head='<link rel="stylesheet" href="style.css">\n<script src="i18n.js" async></script>\n')
        out = written(source, {})
        self.assertIn('<link rel="stylesheet" href="/style.css">\n<script src="/i18n.js" async></script>\n', out)
        self.assertEqual(body(out),
                         '<a href="/updates.html#v1">u</a><a href="download.html#ipad">d</a>\n'
                         '<img src="/assets/a.webp" srcset="/assets/a.webp 1x, /assets/a@2x.webp 2x" alt="">\n'
                         '<img data-src="/assets/b.webp" data-srcset="/assets/b.webp 539w" alt="">\n'
                         "<video poster=\"/assets/p.jpg\"><source src=\"/assets/v.mp4\" type='video/mp4; codecs=\"x\"'></video>\n"
                         '<form action="mailto:a@b.c"></form>\n<script src="/script.js" defer></script>')


class CheckTest(unittest.TestCase):
    """build and check on a copy of the site."""

    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.docs = self.tmp / "docs"
        self.docs.mkdir()
        shutil.copytree(DOCS / "i18n", self.docs / "i18n")
        for name in site_i18n.TRANSLATED + ["i18n.js", "sitemap.xml"]:
            shutil.copy(DOCS / name, self.docs / name)
        for lang in LANGS[1:]:
            shutil.copytree(DOCS / site_pages.folder(lang), self.docs / site_pages.folder(lang))

    def edit(self, name, old, new):
        path = self.docs / name
        text = path.read_text()
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1))

    def sitemap_line(self, url):
        """The sitemap's whole line for url, whatever else the entry carries."""
        return re.search(r"  <url><loc>" + re.escape(url) + r"</loc>.*?</url>\n", (self.docs / "sitemap.xml").read_text())[0]

    def assertReports(self, *fragments):
        problems = site_pages.check(self.docs)
        for fragment in fragments:
            self.assertTrue(any(fragment in p for p in problems), (fragment, problems))
        site_pages.build(self.docs)
        self.assertEqual(site_pages.check(self.docs), [])

    def test_copy_is_up_to_date(self):
        self.assertEqual(site_pages.check(self.docs), [])
        self.assertEqual(site_pages.build(self.docs), [])

    def test_a_changed_translation(self):
        self.edit("i18n/ja.json", '"nav.help": "', '"nav.help": "X')
        self.assertEqual(site_pages.check(self.docs), [
            "docs/ja/index.html is out of date (run python3 scripts/site_pages.py build)",
            "docs/ja/download.html is out of date (run python3 scripts/site_pages.py build)"])
        # The pages' new date is only a change if they had another one before.
        sitemap = self.docs / "sitemap.xml"
        sitemap.write_text(re.sub(r"<lastmod>[^<]*", "<lastmod>2026-01-02", sitemap.read_text()))
        self.assertEqual(site_pages.build(self.docs),
                         [self.docs / "ja/index.html", self.docs / "ja/download.html", sitemap])
        self.assertIn('data-i18n="nav.help">X', (self.docs / "ja/index.html").read_text())

    def test_a_changed_english_page(self):
        self.edit("download.html", "<h1 data-i18n=\"download.heading\">", "<h1 class=\"new\" data-i18n=\"download.heading\">")
        problems = site_pages.check(self.docs)
        self.assertEqual(len(problems), 10, problems)
        self.assertIn("docs/ko/download.html is out of date", problems[-1])
        site_pages.build(self.docs)
        self.assertIn('<h1 class="new" data-i18n="download.heading">', (self.docs / "de/download.html").read_text())

    def test_missing_and_stale_pages(self):
        (self.docs / "ko/download.html").unlink()
        stale = self.docs / "xx"
        stale.mkdir()
        shutil.copy(self.docs / "ko/index.html", stale / "index.html")
        (self.docs / "assets").mkdir()
        (self.docs / "assets/note.html").write_text("<!DOCTYPE html>\n<p>hand-written</p>\n")
        self.assertReports("docs/ko/download.html is missing", "docs/xx/index.html is no longer written")
        self.assertFalse(stale.exists())
        self.assertTrue((self.docs / "assets/note.html").exists())

    def test_hreflang_block_and_sitemap(self):
        self.edit("index.html", '  <link rel="alternate" hreflang="ja" href="https://eternalmonitor.dev/ja/">\n', "")
        self.edit("sitemap.xml", self.sitemap_line("https://eternalmonitor.dev/ja/"), "")
        before = (self.docs / "sitemap.xml").read_text()
        self.assertReports("docs/index.html is out of date", "docs/sitemap.xml has no https://eternalmonitor.dev/ja/ ")
        after = (self.docs / "sitemap.xml").read_text()
        self.assertEqual(after, before.replace("</urlset>", "  <url><loc>https://eternalmonitor.dev/ja/</loc></url>\n</urlset>"))

    def test_sitemap_entries_with_more_fields_count(self):
        self.edit("sitemap.xml", self.sitemap_line("https://eternalmonitor.dev/es/"),
                  "  <url>\n    <loc>https://eternalmonitor.dev/es/</loc>\n    <lastmod>2026-12-14</lastmod>\n  </url>\n")
        self.assertEqual(site_pages.check(self.docs), [])

    def test_a_changed_page_gets_the_days_date(self):
        def dates():
            return dict(re.findall(r"<loc>([^<]*)</loc>\s*<lastmod>([^<]*)</lastmod>",
                                   (self.docs / "sitemap.xml").read_text()))
        sitemap = self.docs / "sitemap.xml"
        sitemap.write_text(re.sub(r"<lastmod>[^<]*", "<lastmod>2026-01-02", sitemap.read_text()))
        before = dates()
        # The navigation and the footer are on every page and date none.
        self.edit("i18n/ja.json", '"lang.label": "', '"lang.label": "X')
        self.edit("index.html", '<footer class="', '<footer class="new ')
        self.edit("download.html", "<head>", "<head>\n  <!-- new -->")
        self.assertEqual(len(site_pages.build(self.docs)), 20)
        self.assertEqual(dates(), before)
        # The page itself does, and only where it changed.
        self.edit("i18n/ja.json", '"download.heading": "', '"download.heading": "X')
        self.assertIn(sitemap, site_pages.build(self.docs))
        today = datetime.date.today().isoformat()
        self.assertEqual(dates(), {**before, "https://eternalmonitor.dev/ja/download.html": today})
        self.assertEqual(site_pages.build(self.docs), [])

    def test_a_page_the_generator_cannot_read(self):
        self.edit("index.html", '<h1 id="hero-title"', '<p>unclosed\n<h1 id="hero-title"')
        problems = site_pages.check(self.docs)
        self.assertEqual(len(problems), 1)
        self.assertRegex(problems[0], r"^docs/index\.html line \d+: <p> has no end tag")

    def test_main_exit_codes(self):
        import contextlib
        import io
        from unittest import mock
        with mock.patch.object(site_pages, "DOCS", self.docs), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(site_pages.main(["site_pages.py", "check"]), 0)
            self.edit("i18n/fr.json", '"nav.help": "', '"nav.help": "X')
            self.assertEqual(site_pages.main(["site_pages.py", "check"]), 1)
            self.assertEqual(site_pages.main(["site_pages.py", "build"]), 0)
            self.assertEqual(site_pages.main(["site_pages.py", "check"]), 0)
        self.assertIn("FAIL: docs/fr/index.html is out of date", out.getvalue())
        self.assertIn("wrote docs/fr/download.html", out.getvalue())


if __name__ == "__main__":
    unittest.main()
