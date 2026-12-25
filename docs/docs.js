/* EternalMonitor docs: the search, the switch between Stable and Beta, steps
   that can be ticked, and the scenes on the docs home. No dependencies, nothing
   is sent anywhere: the search runs here, over docs/docs/search.json. */
(function () {
  'use strict';

  var root = document.documentElement;
  var calm = window.matchMedia('(prefers-reduced-motion: reduce)');
  var $ = function (s, el) { return (el || document).querySelector(s); };
  var $$ = function (s, el) { return Array.prototype.slice.call((el || document).querySelectorAll(s)); };
  var make = function (tag, cls, text) { var el = document.createElement(tag); if (cls) el.className = cls; if (text) el.textContent = text; return el; };
  var remember = function (store, key, value) { try { if (value === undefined) return store.getItem(key); store.setItem(key, value); } catch (e) {} return null; };
  var article = $('.doc');

  /* --- Words ------------------------------------------------------------------
     How the search and the messages page read text: lower case, no accents, no
     quotes, "Wi-Fi" as one word. */
  var simple = function (text) {
    return String(text).toLowerCase().normalize('NFKD').replace(/[̀-ͯ'’‘`]/g, '')
      .replace(/wi[\s‐‑-]+fi/g, 'wifi').replace(/[^a-z0-9⌘]+/g, ' ').trim();
  };
  var SMALL = ' a an and are at be by can cant do does dont for from get how i if in is isnt it its me my of on or so that the then this to turn was what when why will with you your ';
  // What people say, and what the pages call it.
  var SAME = {
    audio: 'sound', volume: 'sound', silent: 'mute', quiet: 'mute', usb: 'cable', wire: 'cable', wired: 'cable', cord: 'cable', plug: 'cable',
    lag: 'smooth', laggy: 'smooth', slow: 'smooth', stutter: 'smooth', stutters: 'smooth', choppy: 'smooth', delay: 'smooth', blurry: 'sharper', blurred: 'sharper',
    camera: 'webcam', cam: 'webcam', stylus: 'pencil', pen: 'pencil', draw: 'drawing', extend: 'second', extra: 'second', external: 'second', monitor: 'screen', display: 'screen',
    duplicate: 'mirror', clone: 'mirror', copy: 'mirror', uninstall: 'remove', delete: 'remove', stop: 'disconnect', downgrade: 'stable', upgrade: 'update',
    macbook: 'mac', macos: 'mac', imac: 'mac', laptop: 'pc', computer: 'pc', windows: 'pc', phone: 'iphone', tablet: 'ipad', buttons: 'deck', streamdeck: 'deck',
    portrait: 'upright', vertical: 'upright', rotate: 'upright', price: 'free', cost: 'free', paid: 'free', pair: 'code', pairing: 'code', qr: 'code', wireless: 'wifi',
    claude: 'agent', chatgpt: 'agent', codex: 'agent', cursor: 'agent', mcp: 'agent', ai: 'agent', compile: 'build', left: 'side', right: 'side', off: 'mute',
    two: 'more', multiple: 'more', several: 'more', black: 'frozen', frozen: 'black', freeze: 'frozen', freezes: 'frozen', touchscreen: 'touch', finger: 'touch', fingers: 'touch', encrypted: 'encryption', safe: 'privacy', bigger: 'size'
  };
  // Who asks for something that goes wrong wants the pages about that, everybody else how it is done.
  var WRONG = /\b(no|not|cant|cannot|wont|doesnt|dont|didnt|isnt|couldnt|never|error|fail\w*|broken|stop\w*|lost|missing|problem|black|frozen|freez\w*|lag\w*|stutter\w*|choppy|wrong|crash\w*|nothing|fix)\b/;
  // Endings off, so "connecting", "connects" and "connect" are one word.
  var stem = function (w) { return w.length > 4 ? w.replace(/(ings?|ed|es|s|e)$/, '') || w : w; };
  var near = function (a, b) {
    // One letter wrong, missing, extra or swapped.
    if (a.length < 4 || Math.abs(a.length - b.length) > 1 || a[0] !== b[0]) return false;
    var i = 0, j = a.length - 1, k = b.length - 1;
    while (i < a.length && a[i] === b[i]) i++;
    while (j >= i && k >= i && a[j] === b[k]) { j--; k--; }
    return Math.max(j - i, k - i) < 1 || (j - i === 1 && k - i === 1 && a[i] === b[k] && a[j] === b[i]);
  };

  /* --- The search ----------------------------------------------------------------- */
  var index = null;
  var load = function () {
    return index || (index = fetch('/docs/search.json').then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); }).then(function (data) {
      var seen = {};
      var bag = function (text) {
        var words = {};
        simple(text).split(' ').forEach(function (w) { if (w) words[stem(w)] = 1; });
        return words;
      };
      var pages = data.pages.map(function (p) { return { slug: p[0], name: p[1], title: p[2], beta: p[4], names: bag(p[1] + ' ' + p[2]), keys: bag(p[3]) }; });
      var sections = data.sections.map(function (s, i) {
        var page = pages[s[0]], title = s[1] || page.title;
        var it = { at: i, page: page, title: title, anchor: s[2], text: s[3], version: s[4], top: !s[2], say: ' ' + simple(title + ' ' + s[3]) + ' ', head: simple(title), heads: bag(title), words: bag(s[3]) };
        var all = {};
        [it.heads, it.words].concat(it.top ? [page.keys] : []).forEach(function (b) { for (var w in b) all[w] = 1; });
        for (var w in all) seen[w] = (seen[w] || 0) + 1;
        return it;
      });
      return { sections: sections, seen: seen, all: Object.keys(seen) };
    }).catch(function (e) { index = null; throw e; }));
  };

  // How well word w stands in a set of words: whole, as a beginning.
  var stands = function (w, words, last) {
    if (words[w]) return 1;
    if (last && w.length > 1) for (var x in words) if (x.indexOf(w) === 0) return 0.7;
    return 0;
  };
  var search = function (data, query) {
    var said = simple(query), raw = said.split(' ').filter(Boolean);
    var words = raw.filter(function (w) { return SMALL.indexOf(' ' + w + ' ') < 0; });
    if (!words.length) words = raw;
    if (!words.length) return [];
    var asked = words.map(function (w, i) {
      var s = stem(w), last = i === words.length - 1, ways = [[s, 1]];
      if (SAME[w]) ways.push([stem(SAME[w]), 0.75]);
      if (!data.seen[s] && !(last && data.all.some(function (x) { return x.indexOf(s) === 0; }))) {
        data.all.forEach(function (x) { if (near(s, x)) ways.push([x, 0.7]); });
      }
      var common = Math.min.apply(null, ways.map(function (way) { return data.seen[way[0]] || 1; }));
      return { ways: ways, last: last && raw[raw.length - 1] === w, rare: Math.log(1 + data.sections.length / common) };
    });
    var total = asked.reduce(function (n, a) { return n + a.rare; }, 0);
    var found = [], calls = !WRONG.test(said);
    data.sections.forEach(function (it) {
      var points = 0, hit = 0;
      asked.forEach(function (a) {
        var best = 0;
        a.ways.forEach(function (way) {
          var w = way[0];
          best = Math.max(best, way[1] * Math.max(
            8 * stands(w, it.heads, a.last),
            (it.top ? 7 : 2.5) * stands(w, it.page.names, a.last),
            (it.top ? 5 : 0) * stands(w, it.page.keys, a.last),
            2.4 * stands(w, it.words, a.last)));
        });
        points += best * a.rare;
        if (best) hit += a.rare;
      });
      var share = hit / total;
      // A pasted message: the heading is in what was pasted, or the other way round.
      if (it.head.length > 8 && said.length > 8 && (said.indexOf(it.head) >= 0 || it.head.indexOf(said) >= 0)) { points += 60; share = 1; }
      else if (raw.length > 2 && it.say.indexOf(' ' + said) >= 0) points += 14;
      if (calls && (it.page.slug === 'messages' || it.page.slug === 'fix-a-problem') && points < 60) points *= 0.35;
      if (share > 0.55) found.push({ it: it, points: points * share * share });
    });
    found.sort(function (a, b) { return b.points - a.points || a.it.at - b.it.at; });
    var each = {}, best = found.length ? found[0].points : 0;
    return found.filter(function (f) {
      var slug = f.it.page.slug;
      each[slug] = (each[slug] || 0) + 1;
      return each[slug] <= 3 && f.points > best * 0.16;
    }).slice(0, 7).map(function (f) { return { it: f.it, words: asked }; });
  };

  // The sentence that answers, with the words in it marked.
  var excerpt = function (p, hit) {
    var bits = hit.it.text.match(/[^.!?]+[.!?]*\s*/g) || [], best = 0, most = -1;
    var has = function (word) { var s = stem(simple(word)); return s && hit.words.some(function (a) { return a.ways.some(function (w) { return s === w[0] || (a.last && w[0].length > 2 && s.indexOf(w[0]) === 0); }); }); };
    bits.forEach(function (b, i) { var n = b.split(/\s+/).filter(has).length; if (n > most) { most = n; best = i; } });
    bits.slice(best, best + 3).join('').split(/(\s+)/).forEach(function (w) { p.appendChild(has(w) ? make('mark', '', w) : document.createTextNode(w)); });
  };

  $$('[data-ask]').forEach(function (form) {
    var field = $('textarea', form), hint = $('.ask-hint span', form), out = $('.ask-out', form), none = $('.ask-none', form), status = $('[role="status"]', form);
    var hints = JSON.parse(form.getAttribute('data-hints')), turn = 0, at = -1, last = '';
    var fits = !(window.CSS && CSS.supports && CSS.supports('field-sizing', 'content'));
    var links = function () { return $$('.hit', out); };
    var pick = function (n) {
      var all = links();
      at = all.length ? (n + all.length) % all.length : -1;
      all.forEach(function (a, i) { a.setAttribute('aria-selected', i === at ? 'true' : 'false'); });
      if (at >= 0) { field.setAttribute('aria-activedescendant', all[at].id); all[at].scrollIntoView({ block: 'nearest', behavior: 'auto' }); }
      else field.removeAttribute('aria-activedescendant');
    };
    var show = function (data) {
      var query = field.value.trim();
      if (query === last) return;
      last = query;
      out.textContent = '';
      var hits = query ? search(data, query) : [];
      hits.forEach(function (hit, i) {
        var a = make('a', 'hit'), it = hit.it, p = make('p');
        a.id = out.id + '-' + i;
        a.setAttribute('role', 'option');
        a.href = '/docs/' + it.page.slug + '/' + (it.version ? '?version=' + it.version : '') + (it.anchor ? '#' + it.anchor : '');
        a.tabIndex = -1;
        a.appendChild(make('b', '', it.title));
        a.appendChild(make('em', '', it.top && it.page.name === it.title ? (it.page.beta ? 'Beta' : '') : it.page.name + (it.page.beta ? ', Beta' : '')));
        excerpt(p, hit);
        a.appendChild(p);
        a.addEventListener('pointermove', function () { if (at !== i) pick(i); });
        out.appendChild(a);
      });
      none.hidden = !query || hits.length > 0;
      field.setAttribute('aria-expanded', hits.length ? 'true' : 'false');
      status.textContent = !query ? '' : hits.length ? hits.length + (hits.length === 1 ? ' result' : ' results') : 'No results';
      pick(hits.length ? 0 : -1);
    };
    var typed = function () {
      if (/\n/.test(field.value)) field.value = field.value.replace(/\s*\n\s*/g, ' ');
      form.classList.toggle('is-empty', !field.value);
      form.classList.toggle('is-asking', !!field.value.trim());
      form.classList.toggle('is-long', field.value.length > 40);
      if (fits) { field.style.height = 'auto'; field.style.height = field.scrollHeight + 'px'; }
      load().then(show).catch(function () { none.hidden = !field.value.trim(); });
    };
    field.addEventListener('input', typed);
    field.addEventListener('focus', function () { load().catch(function () {}); });
    var open = function (newTab) {
      load().then(function (data) {
        show(data);
        var a = links()[at];
        if (!a) return;
        if (newTab) window.open(a.href, '_blank', 'noopener'); else a.click();
      }).catch(function () {});
    };
    field.addEventListener('keydown', function (e) {
      if (e.isComposing) return;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { if (links().length) { e.preventDefault(); pick(at + (e.key === 'ArrowDown' ? 1 : -1)); } }
      else if (e.key === 'Enter') { e.preventDefault(); open(e.metaKey || e.ctrlKey); }
      else if (e.key === 'Escape' && field.value) { e.preventDefault(); e.stopPropagation(); field.value = ''; typed(); }
    });
    form.addEventListener('submit', function (e) { e.preventDefault(); open(); });
    // The search is a layer over the page: a result on this page closes it.
    out.addEventListener('click', function () { var over = form.closest('dialog'); if (over) over.close(); });
    // The suggestions change until somebody types.
    if (!calm.matches && hints.length > 1) setInterval(function () {
      if (field.value || document.hidden || !form.offsetParent) return;
      hint.classList.add('is-out');
      setTimeout(function () {
        hint.textContent = hints[turn = (turn + 1) % hints.length];
        hint.classList.remove('is-out');
        hint.classList.add('is-in');
        hint.getBoundingClientRect();
        hint.classList.remove('is-in');
      }, 230);
    }, 3800);
    var asked = form.closest('.docs-home') && new URLSearchParams(location.search).get('q');
    if (asked) field.value = asked;
    typed();
  });

  var over = $('.ask-over'), home = $('.docs-home .ask textarea');
  var openSearch = function () {
    if (home) { window.scrollTo(0, 0); home.focus(); home.select(); return; }
    if (!over || over.open) return;
    over.showModal();
    var field = $('textarea', over);
    field.focus();
    field.select();
  };
  if (over) $('.ask-close', over).addEventListener('click', function () { over.close(); });
  $$('[data-find]').forEach(function (a) {
    a.addEventListener('click', function (e) { if (e.metaKey || e.ctrlKey || e.shiftKey) return; e.preventDefault(); openSearch(); });
    a.addEventListener('pointerenter', function () { load().catch(function () {}); });
  });
  document.addEventListener('keydown', function (e) {
    var typing = /^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) && e.target.type !== 'radio' || e.target.isContentEditable;
    if ((e.key === 'k' || e.key === 'K') && (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey) { e.preventDefault(); openSearch(); return; }
    if (typing || e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === '/') { e.preventDefault(); openSearch(); }
    // On the docs home typing is enough; a space still scrolls.
    else if (home && e.key.length === 1 && e.key !== ' ' && document.activeElement === document.body) home.focus();
  });

  /* --- Stable or Beta ------------------------------------------------------------------ */
  var setVersion = function (version, keep) {
    if (root.getAttribute('data-version') !== version) {
      // What is being read stays where it is while the text above it changes.
      var line = window.innerHeight * 0.35, held = null;
      $$('.doc-text > *').forEach(function (el) { if (!el.classList.contains('v') && el.getBoundingClientRect().top < line) held = el; });
      var was = held && window.scrollY > 0 ? held.getBoundingClientRect().top : null;
      root.setAttribute('data-version', version);
      if (was !== null) window.scrollBy({ top: held.getBoundingClientRect().top - was, behavior: 'instant' });
    }
    $$('[data-ver] input').forEach(function (r) { r.checked = r.value === version; });
    if (!keep) return;
    root.classList.add('was-switched');
    remember(localStorage, 'em-docs-version', version);
    var url = new URL(location.href);
    if (url.searchParams.has('version') || version === 'beta') { url.searchParams.set('version', version); if (version === 'stable') url.searchParams.delete('version'); }
    history.replaceState(history.state, '', url);
  };
  $$('[data-ver] input').forEach(function (r) { r.addEventListener('change', function () { setVersion(r.value, true); }); });
  setVersion(root.getAttribute('data-version'));
  // A link to a part that only one version has shows that version.
  var toAnchor = function () {
    var el = null;
    try { el = document.getElementById(decodeURIComponent(location.hash.slice(1))); } catch (e) {}
    var block = el && el.closest('.v');
    if (block && !block.offsetParent) { setVersion(block.classList.contains('v-beta') ? 'beta' : 'stable'); el.scrollIntoView(); }
  };
  if (article) { toAnchor(); window.addEventListener('hashchange', toAnchor); }

  /* --- The list beside the text ----------------------------------------------------------- */
  var side = $('.side');
  if (side) (function () {
    var box = $('details', side), list = $('.side-in', side), now = $('a[aria-current]', side), wide = window.matchMedia('(min-width: 1000px)');
    var fit = function () { box.open = wide.matches; };
    wide.addEventListener('change', fit);
    if (now && wide.matches) {
      var a = now.getBoundingClientRect(), b = list.getBoundingClientRect();
      if (a.top < b.top + 40 || a.bottom > b.bottom - 40) list.scrollTop += a.top - b.top - b.height / 2;
    }
    window.addEventListener('pagehide', function () { remember(sessionStorage, 'em-docs-side', list.scrollTop); });
    document.addEventListener('click', function (e) { if (!wide.matches && box.open && !box.contains(e.target)) box.open = false; });
    document.addEventListener('keydown', function (e) { if (e.key === 'Escape' && !wide.matches && box.open) { box.open = false; $('summary', box).focus(); } });
  })();

  // The next page is on its way before the click ends.
  var fetched = {};
  var ahead = function (e) {
    var a = e.target.closest && e.target.closest('a[href]');
    if (!a || a.origin !== location.origin || !/^\/docs\/([\w-]+\/)?$/.test(a.pathname) || a.pathname === location.pathname || fetched[a.pathname]) return;
    fetched[a.pathname] = 1;
    var link = make('link');
    link.rel = 'prefetch';
    link.href = a.pathname;
    document.head.appendChild(link);
  };
  ['pointerover', 'pointerdown', 'focusin'].forEach(function (name) { document.addEventListener(name, ahead, { passive: true }); });

  /* --- A page --------------------------------------------------------------------------------- */
  var copy = function (text, button, done) {
    var said = function () {
      var was = button.textContent;
      if (button.classList.contains('is-copied')) return;
      button.classList.add('is-copied');
      button.textContent = 'Copied';
      setTimeout(function () { button.textContent = was; button.classList.remove('is-copied'); if (done) done(); }, 1400);
    };
    // Safari only copies what a click promises at once, so the text may still be loading.
    if (typeof text !== 'string' && window.ClipboardItem && navigator.clipboard && navigator.clipboard.write) {
      return navigator.clipboard.write([new ClipboardItem({ 'text/plain': text.then(function (t) { return new Blob([t], { type: 'text/plain' }); }) })]).then(said);
    }
    return Promise.resolve(text).then(function (t) { return navigator.clipboard.writeText(t); }).then(said);
  };

  if (article) (function () {
    var slug = article.getAttribute('data-page');

    // Steps: a click on the number ticks it, and it stays ticked until the tab closes.
    var key = 'em-docs-steps-' + slug, done = (remember(sessionStorage, key) || '').split(' ').filter(Boolean), n = 0;
    $$('.steps', article).forEach(function (ol) {
      Array.prototype.forEach.call(ol.children, function (li, i) {
        var id = String(n++), b = make('button', 'step-tick');
        b.type = 'button';
        b.setAttribute('aria-label', 'Step ' + (i + 1) + ' done');
        b.innerHTML = '<svg viewBox="0 0 32 32" aria-hidden="true"><circle class="fill" cx="16" cy="16" r="16"/><circle class="ring" cx="16" cy="16" r="15" pathLength="100"/><path class="check" d="M9.800 16.600l4.300 4.300 8.200-9.200" pathLength="100"/></svg>';
        var mark = function (on) { b.setAttribute('aria-pressed', on ? 'true' : 'false'); li.classList.toggle('is-done', on); };
        if (done.indexOf(id) >= 0) { b.classList.add('is-kept'); mark(true); } else mark(false);
        b.addEventListener('click', function () {
          var on = done.indexOf(id) < 0;
          b.classList.remove('is-kept');
          if (on) done.push(id); else done.splice(done.indexOf(id), 1);
          mark(on);
          remember(sessionStorage, key, done.join(' '));
        });
        li.insertBefore(b, li.firstChild);
      });
    });

    // The outline follows the scroll.
    var links = $$('.here a'), heads = links.map(function (a) { return document.getElementById(a.getAttribute('href').slice(1)); }), frame = 0;
    if (links.length) {
      var follow = function () {
        frame = 0;
        var now = 0, end = window.innerHeight + window.scrollY > root.scrollHeight - 4;
        heads.forEach(function (h, i) { if (h && h.offsetParent && (end || h.getBoundingClientRect().top < window.innerHeight * 0.3)) now = i; });
        links.forEach(function (a, i) { if (i === now) a.setAttribute('aria-current', 'true'); else a.removeAttribute('aria-current'); });
      };
      var moved = function () { frame = frame || requestAnimationFrame(follow); };
      window.addEventListener('scroll', moved, { passive: true });
      window.addEventListener('resize', moved);
      follow();
    }

    $$('.code', article).forEach(function (box) {
      var b = make('button', 'code-copy', 'Copy');
      b.type = 'button';
      b.addEventListener('click', function () { copy($('code', box).textContent, b).catch(function () {}); });
      box.appendChild(b);
    });

    // Pictures open larger, out of the place they stand in.
    var big = null;
    $$('.shot a', article).forEach(function (a) {
      a.addEventListener('click', function (e) {
        if (e.metaKey || e.ctrlKey || e.shiftKey || !window.HTMLDialogElement) return;
        e.preventDefault();
        var small = $('img', a), from = small.getBoundingClientRect();
        if (!big) {
          big = make('dialog', 'big');
          big.setAttribute('aria-label', 'Picture');
          big.appendChild(make('img'));
          big.addEventListener('click', function () { big.close(); });
          document.body.appendChild(big);
        }
        var img = big.firstChild;
        img.src = small.src; img.alt = small.alt;
        img.width = small.getAttribute('width') * 1.35; img.height = small.getAttribute('height') * 1.35;
        big.showModal();
        if (calm.matches || !img.animate) return;
        var to = img.getBoundingClientRect();
        big.classList.add('is-opening');
        img.animate([{ transform: 'translate(' + (from.left - to.left) + 'px,' + (from.top - to.top) + 'px) scale(' + from.width / to.width + ')' }, { transform: 'none' }], { duration: 260, easing: 'cubic-bezier(0.16, 1, 0.3, 1)' })
          .onfinish = function () { big.classList.remove('is-opening'); };
      });
    });

    var menu = $('.ask-ai');
    if (menu) {
      var shut = function () { menu.open = false; };
      document.addEventListener('click', function (e) { if (!menu.contains(e.target)) shut(); });
      menu.addEventListener('keydown', function (e) { if (e.key === 'Escape' && menu.open) { shut(); $('summary', menu).focus(); } });
      $$('a[target]', menu).forEach(function (a) { a.addEventListener('click', shut); });
      var whole = $('[data-copy-page]', menu);
      whole.addEventListener('click', function (e) {
        e.preventDefault();
        var text = fetch(whole.href).then(function (r) { if (!r.ok) throw new Error(r.status); return r.text(); });
        copy(text, whole, shut).catch(function () { location.href = whole.href; });
      });
    }

    // Messages: only what fits stays.
    var narrow = $('.narrow');
    if (narrow) (function () {
      var input = $('input', narrow), status = $('[role="status"]', narrow), body = $('.doc-text'), none = null;
      var all = $$('.msg', body).map(function (el) {
        var head = simple($('h3', el).textContent);
        return { el: el, head: ' ' + head + ' ', heads: head.split(' '), say: ' ' + simple(el.textContent) + ' ' };
      });
      var titles = $$('h2', body);
      var apply = function () {
        var said = simple(input.value), words = said.split(' ').filter(Boolean), best = 0;
        all.forEach(function (m) {
          if (!words.length) { m.fits = 1; return; }
          var inHead = words.filter(function (w) { return m.head.indexOf(' ' + w) >= 0; }).length / words.length;
          var inAll = words.filter(function (w) { return m.say.indexOf(' ' + w) >= 0; }).length / words.length;
          // More was pasted than the heading holds: how much of the heading is in it.
          var pasted = words.length > 3 ? m.heads.filter(function (w) { return words.indexOf(w) >= 0; }).length / Math.max(4, m.heads.length) : 0;
          m.fits = Math.max(inHead * 1.2, inAll * 0.9, pasted, m.head.indexOf(' ' + said) >= 0 ? 2 : 0, words.length > 2 && said.indexOf(m.head.trim()) >= 0 ? 2 : 0);
          best = Math.max(best, m.fits);
        });
        var line = words.length ? Math.max(0.62, best - (best > 1 ? 0.15 : 0.25)) : 0, shown = 0;
        all.forEach(function (m) { m.el.hidden = m.fits < line; if (!m.el.hidden) shown++; });
        titles.forEach(function (h) {
          var any = false;
          for (var el = h.nextElementSibling; el && el.tagName !== 'H2'; el = el.nextElementSibling) if (el.classList.contains('msg') && !el.hidden) any = true;
          h.hidden = !any;
        });
        body.classList.toggle('is-narrowed', words.length > 0);
        if (!shown && !none) {
          none = make('p', 'narrow-none');
          none.innerHTML = 'This message isn’t here yet. Send it to us on <a href="https://discord.gg/Xc7NykBZ6z" target="_blank" rel="noopener">Discord</a> or at <a href="mailto:hello@sideband.studio">hello@sideband.studio</a>.';
          body.appendChild(none);
        }
        if (none) none.hidden = shown > 0;
        status.textContent = !words.length ? '' : shown + (shown === 1 ? ' message' : ' messages');
      };
      narrow.hidden = false;
      narrow.addEventListener('submit', function (e) { e.preventDefault(); });
      input.addEventListener('input', apply);
      if (input.value) apply();
    })();
  })();

  /* --- The docs home: each scene does what it says ------------------------------------------------
     Once when it comes into view, and again whenever someone points at it. */
  var tasks = $$('.task');
  if (tasks.length) (function () {
    var on = function (task, yes) { task.classList.toggle('is-on', yes !== false); };
    var plays = {};

    // A window goes over, and the next time it comes back.
    plays['second-screen'] = function (task) { on(task, !task.classList.contains('is-on')); };
    // The plug comes out and goes in again.
    plays.connect = function (task) {
      if (!task.classList.contains('is-on')) { on(task); return; }
      on(task, false);
      setTimeout(function () { on(task); }, 520);
    };
    plays.deck = function (task) {
      var playing = task.classList.contains('is-on');
      task.classList.add('is-pressed');
      setTimeout(function () { on(task, !playing); }, 170);
      setTimeout(function () { task.classList.remove('is-pressed'); }, 330);
    };

    // The lens looks at the pointer, wherever it is on the page, and blinks.
    plays.webcam = function (task) { on(task); blink(); };
    var eye = $('.wc-eye'), iris = $('.wc-iris');
    var blink = function () { if (calm.matches) return; eye.classList.add('is-shut'); setTimeout(function () { eye.classList.remove('is-shut'); }, 120); };
    if (eye) {
      document.addEventListener('pointermove', function (e) {
        var r = eye.getBoundingClientRect();
        if (r.bottom < 0 || r.top > window.innerHeight) return;
        var x = e.clientX - r.left - r.width / 2, y = e.clientY - r.top - r.height / 2, far = Math.hypot(x, y) || 1, pull = Math.min(1, far / 220);
        iris.style.setProperty('--ex', (x / far * pull).toFixed(3));
        iris.style.setProperty('--ey', (y / far * pull).toFixed(3));
      }, { passive: true });
      if (!calm.matches) setInterval(function () { if (!document.hidden) blink(); }, 5200);
    }

    // Apple Pencil draws the boat from docs/assets/world/harbour.json.
    var ink = $('.ink'), sheet = null, run = 0;
    var strokes = function () {
      return sheet || (sheet = fetch('/assets/world/harbour.json').then(function (r) { return r.json(); }).then(function (data) {
        return data.strokes.slice(data.boat[0], data.boat[1]).map(function (flat) {
          var x = 0, y = 0, pts = [];
          for (var i = 0; i < flat.length; i += 3) { x += flat[i]; y += flat[i + 1]; pts.push([x / 2, y / 2, flat[i + 2] / 5]); }
          return pts;
        });
      }));
    };
    var draw = function (task, whole) {
      var id = ++run, pencil = $('.ink-pencil', task);
      strokes().then(function (art) {
        if (id !== run) return;
        var w = ink.clientWidth, h = ink.clientHeight, ratio = Math.min(2, window.devicePixelRatio || 1), ctx = ink.getContext('2d');
        ink.width = Math.round(w * ratio); ink.height = Math.round(h * ratio);
        ctx.scale(ratio, ratio);
        ctx.fillStyle = ctx.strokeStyle = '#0c0d04';
        ctx.lineCap = 'round';
        // The boat's own box on the sheet, in the middle of the field.
        var s = Math.min(w * 0.94 / 690, h * 0.86 / 565), ox = w / 2 - 438 * s, oy = h / 2 - 712 * s;
        var spot = function (p) { return [ox + p[0] * s, oy + p[1] * s, Math.max(0.6, p[2] * s)]; };
        var lay = function (pts, from, to) {
          for (var i = Math.max(1, from); i < to; i++) {
            var a = spot(pts[i - 1]), b = spot(pts[i]);
            ctx.lineWidth = a[2] + b[2];
            ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
          }
        };
        if (whole) { art.forEach(function (pts) { lay(pts, 0, pts.length); }); return; }
        var total = art.reduce(function (n, pts) { return n + pts.length + 5; }, 0), start = null, stroke = 0, point = 0;
        pencil.style.visibility = 'visible';
        var step = function (now) {
          if (id !== run) return;
          if (start === null) start = now;
          var t = Math.min(1, (now - start) / 2100), due = t * total, base = 0;
          for (var k = 0; k < stroke; k++) base += art[k].length + 5;
          while (stroke < art.length) {
            var pts = art[stroke], to = Math.min(pts.length, Math.ceil(due - base));
            if (to > point) { lay(pts, point, to); point = to; }
            var p = spot(pts[Math.max(0, point - 1)]);
            pencil.style.transform = 'translate(' + (p[0] - 12) + 'px,' + p[1] + 'px) rotate(' + (-28 + Math.sin(p[0] / 40) * 5) + 'deg)';
            if (due - base < pts.length + 5) break;
            base += pts.length + 5; stroke++; point = 0;
          }
          if (t < 1) requestAnimationFrame(step); else pencil.style.visibility = 'hidden';
        };
        requestAnimationFrame(step);
      }).catch(function () {});
    };
    plays.drawing = function (task) { draw(task); };

    var kind = function (task) { return task.className.match(/task-([\w-]+)/)[1]; };
    if (calm.matches || !('IntersectionObserver' in window)) {
      // The finished picture, and nothing moves.
      tasks.forEach(function (task) { if (kind(task) === 'drawing') draw(task, true); else on(task); });
    } else {
      var seen = new IntersectionObserver(function (entries) {
        entries.forEach(function (entry) {
          var task = entry.target;
          task.classList.toggle('is-away', !entry.isIntersecting);
          if (entry.intersectionRatio < 0.55 || task.played) return;
          task.played = true;
          setTimeout(function () { plays[kind(task)](task); }, 350 + 260 * tasks.indexOf(task) % 900);
        });
      }, { threshold: [0, 0.55] });
      tasks.forEach(function (task) {
        seen.observe(task);
        var last = 0;
        var again = function () { if (!task.played || Date.now() - last < 700) return; last = Date.now(); plays[kind(task)](task); };
        task.addEventListener('pointerenter', function (e) { if (e.pointerType === 'mouse') again(); });
        task.addEventListener('focus', function () { if (task.matches(':focus-visible')) again(); });
      });
    }
    window.addEventListener('resize', function () { if (ink && ink.width) draw(ink.closest('.task'), true); });
  })();
})();
