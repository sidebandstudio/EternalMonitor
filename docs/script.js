/* EternalMonitor site. No dependencies, no analytics. */
(function () {
  'use strict';

  var reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  var CACHE_TTL = 6 * 3600000;
  // A cache entry counts only with a finite timestamp from the last six hours;
  // anything else (missing, malformed, in the future) is a miss.
  var isFresh = function (at) {
    if (typeof at !== 'number' || !isFinite(at)) return false;
    var age = Date.now() - at;
    return age >= 0 && age <= CACHE_TTL;
  };
  // True when version a (e.g. v0.3.10 against v0.3.2) is strictly newer than b, compared
  // number by number; unparseable versions are never newer.
  var isNewer = function (a, b) {
    var pa = String(a).replace(/^v/, '').split('.'), pb = String(b).replace(/^v/, '').split('.');
    if (!pa.every(function (x) { return /^\d+$/.test(x); }) || !pb.every(function (x) { return /^\d+$/.test(x); })) return false;
    for (var i = 0; i < Math.max(pa.length, pb.length); i++) {
      var x = parseInt(pa[i] || '0', 10), y = parseInt(pb[i] || '0', 10);
      if (x !== y) return x > y;
    }
    return false;
  };
  var REPO = 'sidebandstudio/EternalMonitor';
  var FEEDBACK_TO = 'hello@sideband.studio';
  // Text this script writes, in the page's language (docs/i18n.js), else the
  // English given here. Each is redrawn when the visitor changes language.
  var t = function (key, english) { return window.emI18n ? window.emI18n.t(key, english) : english; };
  var onLanguage = function (redraw) { document.addEventListener('em:language', redraw); };

  /* --- Mac visitors: one line under the header, dismissable ------------ */
  // Each page's head script adds html.mac before the first paint, so the line
  // never moves the page. iPadOS reports 'MacIntel' too, so it requires a
  // non-touch device.
  var macClose = document.querySelector('.mac-notice-close');
  if (macClose) {
    macClose.addEventListener('click', function () {
      sessionStorage.setItem('mac-notice', 'off');
      document.documentElement.classList.remove('mac');
    });
  }

  /* --- Scroll reveal ----------------------------------------------------- */
  var reveals = document.querySelectorAll('.reveal');
  if (reveals.length && 'IntersectionObserver' in window && !reducedMotion) {
    var revealer = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add('visible');
          revealer.unobserve(entry.target);
        }
      });
    }, { threshold: 0.12, rootMargin: '0px 0px -32px 0px' });
    reveals.forEach(function (el) { revealer.observe(el); });
  } else {
    reveals.forEach(function (el) { el.classList.add('visible'); });
  }

  /* --- Footer: the name through a small iPad ---------------------------------
     Its picture and lime letters are the page's own, held still while the iPad
     moves over them. */
  var lens = document.querySelector('.footer-pad');
  if (lens) {
    var band = lens.parentNode, word = band.querySelector('span');
    var inner = lens.querySelector('b'), scene = lens.querySelector('img');
    var lensX = 0, lensY = 0, lensDrag = null;
    var showLens = function () {
      var b = band.getBoundingClientRect(), w = word.getBoundingClientRect(), edge = lens.clientLeft;
      lens.style.transform = 'translate(' + lensX + 'px,' + lensY + 'px)';
      inner.style.transform = 'translate(' + (w.left - b.left - lensX - edge) + 'px,' + (w.top - b.top - lensY - edge) + 'px)';
      scene.style.transform = 'translate(' + (-lensX - edge) + 'px,' + (-lensY - edge - b.width * 0.2) + 'px)';
    };
    var restLens = function () {
      var b = band.getBoundingClientRect();
      lensX = b.width * (b.width < 860 ? 0.55 : 0.66); lensY = (b.height - lens.offsetHeight) / 2 - b.width * 0.012;
      showLens();
    };
    restLens();
    if (document.fonts && document.fonts.ready) document.fonts.ready.then(restLens);
    window.addEventListener('resize', restLens);
    lens.addEventListener('pointerdown', function (e) {
      if (e.button) return;
      lensDrag = { id: e.pointerId, x: e.clientX - lensX, y: e.clientY - lensY };
      try { lens.setPointerCapture(e.pointerId); } catch (err) {}
    });
    lens.addEventListener('pointermove', function (e) {
      if (!lensDrag || e.pointerId !== lensDrag.id) return;
      lensX = Math.max(-lens.offsetWidth / 3, Math.min(band.clientWidth - lens.offsetWidth * 0.66, e.clientX - lensDrag.x));
      lensY = Math.max(-lens.offsetHeight / 2, Math.min(band.clientHeight - lens.offsetHeight / 2, e.clientY - lensDrag.y));
      showLens();
    });
    ['pointerup', 'pointercancel'].forEach(function (n) { lens.addEventListener(n, function () { lensDrag = null; }); });
  }

  /* --- GitHub stars -------------------------------------------------------------
     Shields' cached JSON first: it is shared by everyone, so a campus full of
     visitors behind one address can't exhaust GitHub's 60-an-hour limit. The
     GitHub API is only the fallback. The count is kept for six hours, and if
     both fail the link simply reads "GitHub". */
  var starEls = document.querySelectorAll('[data-stars]');
  if (starEls.length) {
    var STARS_KEY = 'gh-stars-v2';
    var isCount = function (text) { return typeof text === 'string' && /^\d+(\.\d+)?[kKmM]?$/.test(text); };
    var SVG = 'http://www.w3.org/2000/svg';
    var goldStar = function () {
      // Decorative: the count's own text already says "stars".
      var svg = document.createElementNS(SVG, 'svg');
      svg.setAttribute('class', 'count-star');
      svg.setAttribute('viewBox', '0 0 16 16');
      svg.setAttribute('aria-hidden', 'true');
      svg.setAttribute('focusable', 'false');
      var path = document.createElementNS(SVG, 'path');
      path.setAttribute('d', 'M8 1.1l2.15 4.36 4.81.7-3.48 3.39.82 4.79L8 12.08l-4.3 2.26.82-4.79L1.04 6.16l4.81-.7z');
      svg.appendChild(path);
      return svg;
    };
    var shownStars = null;
    var showStars = function (text) {
      shownStars = text;
      // Screen readers hear "GitHub, 180 stars", not a bare number.
      starEls.forEach(function (el) {
        el.textContent = '';
        el.appendChild(goldStar());
        el.appendChild(document.createTextNode(text));
        var unit = document.createElement('span');
        unit.className = 'visually-hidden';
        unit.textContent = ' ' + (text === '1' ? t('stars.one', 'star') : t('stars.other', 'stars'));
        el.appendChild(unit);
      });
    };
    onLanguage(function () { if (shownStars) showStars(shownStars); });
    var keepStars = function (text) {
      showStars(text);
      try { localStorage.setItem(STARS_KEY, JSON.stringify({ text: text, at: Date.now() })); } catch (e) {}
    };
    var cached = null;
    try { cached = JSON.parse(localStorage.getItem(STARS_KEY) || 'null'); } catch (e) {}
    if (cached && isCount(cached.text) && isFresh(cached.at)) {
      showStars(cached.text);
    } else {
      var fromShields = function () {
        return fetch('https://img.shields.io/github/stars/' + REPO + '.json')
          .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
          .then(function (badge) { if (!badge || !isCount(badge.value)) throw new Error('no count'); return badge.value; });
      };
      var fromGitHub = function () {
        return fetch('https://api.github.com/repos/' + REPO, { headers: { Accept: 'application/vnd.github+json' } })
          .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
          .then(function (repo) {
            var n = repo && repo.stargazers_count;
            if (typeof n !== 'number') throw new Error('no count');
            return n >= 1000 ? (n / 1000).toFixed(n >= 10000 ? 0 : 1).replace(/\.0$/, '') + 'k' : String(n);
          });
      };
      fromShields().catch(fromGitHub).then(keepStars).catch(function () {});
    }
  }

  /* --- Send the download page to a PC, from an iPad or a phone ------------------ */
  if (navigator.share && document.documentElement.classList.contains('handheld')) {
    document.querySelectorAll('[data-share]').forEach(function (btn) {
      btn.hidden = false;
      btn.addEventListener('click', function () {
        // This page in its language, with the Beta if that is what it shows.
        var page = document.querySelector('link[rel="canonical"]').href;
        if (document.documentElement.classList.contains('channel-beta')) page += '?channel=beta';
        navigator.share({ title: 'EternalMonitor', url: page }).catch(function () {});
      });
    });
  }

  /* --- Help: highlight the section in view ------------------------------------ */
  var tocLinks = Array.prototype.slice.call(document.querySelectorAll('.toc a[href^="#"]'));
  if (tocLinks.length) {
    var heads = tocLinks.map(function (a) { return document.getElementById(a.getAttribute('href').slice(1)); });
    var tocFrame = 0;
    // The last heading above the line 30% down the window.
    var markSection = function () {
      var now = 0;
      tocFrame = 0;
      heads.forEach(function (h, i) { if (h.getBoundingClientRect().top < window.innerHeight * 0.3) now = i; });
      tocLinks.forEach(function (a, i) { a.classList.toggle('active', i === now); });
    };
    var sectionsMoved = function () { tocFrame = tocFrame || requestAnimationFrame(markSection); };
    window.addEventListener('scroll', sectionsMoved, { passive: true });
    window.addEventListener('resize', sectionsMoved);
    markSection();
  }

  /* --- Copy buttons ------------------------------------------------------------ */
  var copyText = function (text, done) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done, function () {});
      return;
    }
    var ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    try { if (document.execCommand('copy')) done(); } catch (e) {}
    document.body.removeChild(ta);
  };
  document.querySelectorAll('[data-copy]').forEach(function (btn) {
    var reset = null;
    var shown = null;
    // While "Copied" shows, the button's own label nodes wait in __i18nHold,
    // where docs/i18n.js takes them as the English if it translates the button.
    var release = function () {
      clearTimeout(reset);
      reset = null;
      var held = btn.__i18nHold || [];
      btn.__i18nHold = null;
      // "Copied" still showing means nothing relabelled the button (the timer,
      // English chosen again, or a language that fell back): its label goes back.
      if (shown && shown.parentNode === btn) {
        btn.textContent = '';
        held.forEach(function (n) { btn.appendChild(n); });
      }
      shown = null;
    };
    onLanguage(release);
    btn.addEventListener('click', function () {
      var target = document.getElementById(btn.getAttribute('data-copy'));
      if (!target) return;
      copyText(target.textContent.trim(), function () {
        if (!reset) btn.__i18nHold = Array.prototype.slice.call(btn.childNodes);
        clearTimeout(reset);
        shown = document.createTextNode(t('common.copied', 'Copied'));
        btn.textContent = '';
        btn.appendChild(shown);
        reset = setTimeout(release, 1800);
      });
    });
  });

  /* --- Feedback form: opens the visitor's mail app with the message filled in --- */
  var form = document.getElementById('feedback-form');
  if (form) {
    var stepsField = document.getElementById('fb-steps-field');
    var fallback = document.getElementById('feedback-fallback');
    var preview = document.getElementById('feedback-preview');
    var value = function (id) {
      var el = document.getElementById(id);
      return el ? el.value.trim() : '';
    };
    var kind = function () {
      var checked = form.querySelector('input[name="kind"]:checked');
      return checked ? checked.value : 'Bug';
    };
    var syncKind = function () {
      if (stepsField) stepsField.hidden = kind() !== 'Bug';
      var msg = document.getElementById('fb-message');
      if (msg) {
        msg.placeholder = kind() === 'Bug'
          ? t('download.form.placeholder.bug', 'What did you expect? What happened? Include the exact wording of any error message.')
          : kind() === 'Idea'
            ? t('download.form.placeholder.idea', 'What would make EternalMonitor more useful for you?')
            : t('download.form.placeholder.hello', 'Anything at all. How you use it, what you study, what you draw.');
      }
    };
    Array.prototype.forEach.call(form.querySelectorAll('input[name="kind"]'), function (r) {
      r.addEventListener('change', syncKind);
    });
    syncKind();
    onLanguage(syncKind);

    var compose = function () {
      var lines = [value('fb-message'), ''];
      if (kind() === 'Bug' && value('fb-steps')) lines.push('Steps to reproduce:', value('fb-steps'), '');
      lines.push(
        'iPad: ' + (value('fb-ipad') || 'not given'),
        'PC: ' + (value('fb-pc') || 'not given'),
        'Connection: ' + (value('fb-connection') || 'not sure'),
        'Website downloads (Windows and iPad beta): ' + (form.getAttribute('data-release') || 'not given'),
        'Sent from eternalmonitor.dev/download.html'
      );
      return lines.join('\n');
    };

    form.addEventListener('submit', function (e) {
      e.preventDefault();
      if (!form.reportValidity()) return;
      var tag = { Bug: 'bug', Idea: 'idea', Hello: 'hello' }[kind()] || 'feedback';
      var subject = '[EternalMonitor ' + tag + '] ' + value('fb-message').split('\n')[0].slice(0, 70);
      var body = compose();
      if (preview) preview.textContent = 'To: ' + FEEDBACK_TO + '\nSubject: ' + subject + '\n\n' + body;
      if (fallback) { fallback.hidden = false; fallback.scrollIntoView({ block: 'nearest', behavior: reducedMotion ? 'auto' : 'smooth' }); }
      window.location.href = 'mailto:' + FEEDBACK_TO +
        '?subject=' + encodeURIComponent(subject) + '&body=' + encodeURIComponent(body);
    });
  }

  /* --- Download page: the published release comes from latest.json ------------
     Both apps read the same file for their update checks. The HTML carries
     the same values, so nothing breaks if the fetch fails. */
  var downloadBtn = document.getElementById('download-btn');
  if (downloadBtn) {
    var versionEls = document.querySelectorAll('[data-win-version]');
    var ipadEls = document.querySelectorAll('[data-ipad-version]');
    var metaEl = document.getElementById('release-meta');
    var shaEl = document.getElementById('sha256-value');
    var tfLink = document.getElementById('testflight-link');
    var notesLink = document.getElementById('release-notes-link');
    var betaStableBtn = document.getElementById('beta-stable-btn');
    var htmlTag = versionEls.length ? versionEls[0].textContent.trim() : '';
    // The iPad build line, from the page's own text until latest.json answers,
    // in the visitor's language.
    var ipadShown = ipadEls.length && ipadEls[0].textContent.trim().match(/^v(\d+\.\d+\.\d+), build (\d+)$/);
    ipadShown = ipadShown ? { version: ipadShown[1], build: ipadShown[2] } : null;
    var drawIpad = function () {
      if (!ipadShown) return;
      var text = t('download.ipad.version', 'v{version}, build {build}')
        .replace('{version}', ipadShown.version).replace('{build}', ipadShown.build);
      ipadEls.forEach(function (el) { el.textContent = text; });
    };
    drawIpad();
    onLanguage(drawIpad);

    var formatBytes = function (n) {
      if (n < 1048576) return (n / 1024).toFixed(0) + ' KB';
      return (n / 1048576).toFixed(1) + ' MB';
    };

    fetch('/latest.json', { cache: 'no-cache' })
      .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
      .then(function (latest) {
        var win = latest && latest.windows;
        if (!win || !/^\d+\.\d+\.\d+$/.test(win.version)) throw new Error('no windows release');
        var tag = 'v' + win.version;
        var installer = 'https://github.com/' + REPO + '/releases/download/' + tag + '/EternalMonitor-Setup.exe';
        if (win.installer !== installer) throw new Error('unexpected installer');
        downloadBtn.href = installer;
        if (betaStableBtn) betaStableBtn.href = installer;
        versionEls.forEach(function (el) { el.textContent = tag; });
        if (shaEl && /^[0-9a-f]{64}$/.test(win.sha256)) shaEl.textContent = win.sha256;
        if (notesLink) notesLink.href = 'https://github.com/' + REPO + '/releases/tag/' + tag;
        var ipad = latest.ipad || {};
        if (ipad.version && ipad.build) {
          ipadShown = { version: String(ipad.version), build: String(ipad.build) };
          drawIpad();
        }
        if (tfLink && /^https:\/\/testflight\.apple\.com\/join\/[A-Za-z0-9]+$/.test(ipad.testflight || '')) {
          tfLink.href = ipad.testflight;
        }
        if (form) {
          form.setAttribute('data-release', 'Windows ' + tag +
            (ipad.version ? ' · iPad v' + ipad.version + (ipad.build ? ', TestFlight build ' + ipad.build : '') : ''));
        }
        // The HTML already shows the installer size for its own version, so
        // GitHub is only asked when latest.json names a strictly newer one,
        // and the answer is kept for six hours.
        if (!metaEl || !isNewer(tag, htmlTag)) return;
        var sizeKey = 'gh-setup-size-' + tag, hit = null;
        try { hit = JSON.parse(localStorage.getItem(sizeKey) || 'null'); } catch (e) {}
        if (hit && typeof hit.size === 'number' && isFinite(hit.size) && isFresh(hit.at)) {
          metaEl.textContent = 'EternalMonitor-Setup.exe · ' + formatBytes(hit.size);
          return;
        }
        return fetch('https://api.github.com/repos/' + REPO + '/releases/tags/' + tag, {
          headers: { Accept: 'application/vnd.github+json' }
        })
          .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
          .then(function (release) {
            var asset = (release.assets || []).filter(function (a) { return a.name === 'EternalMonitor-Setup.exe'; })[0];
            if (!asset) return;
            metaEl.textContent = asset.name + ' · ' + formatBytes(asset.size);
            try { localStorage.setItem(sizeKey, JSON.stringify({ size: asset.size, at: Date.now() })); } catch (e) {}
          });
      })
      .catch(function () { /* The HTML already carries the current release. */ });
  }

  /* --- Download page: Stable or Beta channel ------------------------------------
     ?channel=beta (or the older ?channel=nightly) shows the Beta build, which
     .github/workflows/nightly.yml publishes each night under the moving "beta"
     release. Its link never changes; GitHub is asked only for the version,
     date, commit and SHA-256, kept for half an hour. */
  var channelLinks = document.querySelectorAll('[data-channel]');
  var betaCard = document.getElementById('windows-beta');
  if (channelLinks.length && betaCard) {
    var BETA_KEY = 'gh-beta-v1', BETA_TTL = 1800000;
    var betaLoaded = false;
    var betaBuild = document.getElementById('beta-build');
    // What the build line shows: null (the page's text), 'missing' (no Beta
    // release yet) or the release. Redrawn when the language changes.
    // GitHub's 404 is the only proof there is no Beta yet: the card then offers
    // Stable instead of links that would 404 too. Any other failure (403 when
    // rate-limited, offline) leaves the card as it is.
    var betaShown = null;
    var drawBuild = function () {
      if (!betaBuild) return;
      if (betaShown === 'missing') {
        betaBuild.textContent = t('download.beta.missing', 'The first Beta build is on its way. Use Stable until then.');
      } else if (betaShown) {
        betaShown();
      } else {
        betaBuild.textContent = t('download.beta.build', 'Each night’s update includes that day’s fixes.');
      }
    };
    drawBuild();
    onLanguage(drawBuild);

    var showBeta = function (release) {
      var body = release.body || '';
      var asset = (release.assets || []).filter(function (a) { return a.name === 'EternalMonitor-Setup-beta.exe'; })[0];
      var version = (body.match(/\b(\d+\.\d+\.\d+-beta\.(\d{4})(\d{2})(\d{2})\.\d+)\b/) || []);
      var commit = (body.match(/\/commit\/([0-9a-f]{40})\b/) || [])[1];
      var when = asset && asset.updated_at ? new Date(asset.updated_at)
        : version[1] ? new Date(Date.UTC(+version[2], +version[3] - 1, +version[4])) : null;
      if (betaBuild && version[1]) {
        var link = null;
        if (commit) {
          link = document.createElement('a');
          link.href = 'https://github.com/' + REPO + '/commit/' + commit;
          link.target = '_blank';
          link.rel = 'noopener';
          link.textContent = commit.slice(0, 7);
        }
        betaShown = function () {
          var dated = when && isFinite(when);
          var line = dated && link ? t('download.beta.versionBuiltFrom', 'Version {version}, built {date} from {commit}')
            : dated ? t('download.beta.versionBuilt', 'Version {version}, built {date}')
            : link ? t('download.beta.versionFrom', 'Version {version} from {commit}')
            : t('download.beta.version', 'Version {version}');
          line = line.replace('{version}', version[1]);
          if (dated) {
            line = line.replace('{date}', when.toLocaleDateString(document.documentElement.lang || 'en-US',
              { month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC' }));
          }
          var around = line.split('{commit}');
          betaBuild.textContent = around[0];
          if (link) betaBuild.append(link, around[1] || '');
        };
        drawBuild();
      }
      var meta = document.getElementById('beta-meta');
      if (meta && asset && typeof asset.size === 'number') {
        meta.textContent = asset.name + ' · ' + (asset.size / 1048576).toFixed(1) + ' MB';
      }
      var sha = ((asset && asset.digest || '').match(/^sha256:([0-9a-f]{64})$/) ||
                 body.match(/SHA-256[\s\S]*?\b([0-9a-f]{64})\b/) || [])[1];
      var shaBox = document.getElementById('beta-sha'), shaEl = document.getElementById('beta-sha256-value');
      if (sha && shaBox && shaEl) { shaEl.textContent = sha; shaBox.hidden = false; }
    };

    var showMissing = function () {
      root.classList.add('beta-missing');
      ['beta-download-btn', 'beta-files', 'beta-steps', 'beta-term', 'beta-back'].forEach(function (id) {
        var el = document.getElementById(id);
        if (el) el.hidden = true;
      });
      var stable = document.getElementById('beta-stable-btn');
      if (stable) stable.hidden = false;
    };

    var loadBeta = function () {
      if (betaLoaded) return;
      betaLoaded = true;
      var hit = null;
      try { hit = JSON.parse(localStorage.getItem(BETA_KEY) || 'null'); } catch (e) {}
      var age = hit && typeof hit.at === 'number' ? Date.now() - hit.at : -1;
      if (hit && hit.release && age >= 0 && age <= BETA_TTL) { showBeta(hit.release); return; }
      fetch('https://api.github.com/repos/' + REPO + '/releases/tags/beta', {
        headers: { Accept: 'application/vnd.github+json' }
      })
        .then(function (r) {
          if (r.status === 404) { betaShown = 'missing'; showMissing(); drawBuild(); }
          if (!r.ok) throw new Error(r.status);
          return r.json();
        })
        .then(function (release) {
          var kept = { body: release.body, assets: (release.assets || []).map(function (a) {
            return { name: a.name, size: a.size, updated_at: a.updated_at, digest: a.digest };
          }) };
          showBeta(kept);
          try { localStorage.setItem(BETA_KEY, JSON.stringify({ release: kept, at: Date.now() })); } catch (e) {}
        })
        .catch(function () { /* The card still links the newest Beta build. */ });
    };

    // The handwritten note on Stable: an Apple Pencil writes each line, then
    // draws the arrow to Beta, once, when the note first comes into view.
    var note = document.querySelector('.beta-hint'), words = note.querySelector('p'), pen = note.querySelector('.beta-pen');
    var write = function () {
      note.classList.remove('is-unwritten');
      var box = note.getBoundingClientRect(), text = words.getBoundingClientRect(), range = document.createRange(), lines = [];
      range.selectNodeContents(words);
      [].forEach.call(range.getClientRects(), function (l) {
        var top = lines[lines.length - 1];
        if (top && l.top < top.y + 4) { top.a = Math.min(top.a, l.left); top.b = Math.max(top.b, l.right); } else lines.push({ y: l.top, h: l.height, a: l.left, b: l.right });
      });
      var arrow = [].filter.call(note.querySelectorAll('.beta-arrow'), function (a) { return a.getBoundingClientRect().width; })[0];
      if (!lines.length || !arrow) return;
      var rtl = getComputedStyle(words).direction === 'rtl', steps = [];
      // Each step: how long it takes, and where the tip is once it is t through.
      lines.forEach(function (l, i) {
        steps.push({ ms: Math.max(260, (l.b - l.a) * 1.9), at: function (t) {
          var x = rtl ? l.b - (l.b - l.a) * t : l.a + (l.b - l.a) * t;
          words.style.maskImage = words.style.webkitMaskImage = lines.map(function (o, j) {
            var to = j < i ? '100%' : j > i ? '-20px' : (rtl ? text.right - x : x - text.left) + 'px';
            return 'linear-gradient(' + (rtl ? 270 : 90) + 'deg, #000 ' + to + ', transparent calc(' + to + ' + 9px))';
          }).join(', ');
          return [x, l.y + l.h * (0.62 + 0.2 * Math.sin(x / 3.1) * Math.sin(x / 13))];
        } }, { ms: 110 });
      });
      words.style.maskSize = words.style.webkitMaskSize = '100% ' + 100 / lines.length + '%';
      words.style.maskRepeat = words.style.webkitMaskRepeat = 'no-repeat';
      words.style.maskPosition = words.style.webkitMaskPosition = lines.map(function (o, j) { return '0 ' + (lines.length > 1 ? j * 100 / (lines.length - 1) : 0) + '%'; }).join(', ');
      words.style.maskImage = words.style.webkitMaskImage = 'linear-gradient(transparent, transparent)';
      [].forEach.call(arrow.querySelectorAll('path'), function (path, i) {
        path.style.strokeDasharray = '1 2'; path.style.strokeDashoffset = '1.02';
        var long = path.getTotalLength();
        steps.push({ ms: i ? 240 : 420, at: function (t) {
          path.style.strokeDashoffset = 1.02 * (1 - t);
          var q = path.getPointAtLength(long * t), m = path.getScreenCTM();
          return [q.x * m.a + q.y * m.c + m.e, q.x * m.b + q.y * m.d + m.f];
        } }, { ms: 90 });
      });
      note.classList.add('is-writing');
      box = note.getBoundingClientRect();
      var i = 0, start = 0, tip = steps[0].at(0), rest = null;
      var done = function () {
        words.removeAttribute('style'); note.querySelectorAll('path').forEach(function (p) { p.removeAttribute('style'); });
        note.classList.remove('is-writing'); note.classList.add('has-written');
      };
      var move = function (now) {
        if (root.classList.contains('channel-beta')) return done();
        start = start || now;
        while (i < steps.length && now - start >= steps[i].ms) { if (steps[i].at) steps[i].at(1); start += steps[i].ms; i++; rest = null; }
        if (i >= steps.length) return done();
        var t = (now - start) / steps[i].ms;
        if (steps[i].at) tip = steps[i].at(steps[i].ms > 400 ? t : t * (2 - t));
        else {
          // Lifted, on the way to where the next stroke starts.
          rest = rest || [tip, i + 1 < steps.length ? steps[i + 1].at(0) : [tip[0] + 26, tip[1] - 18]];
          var e = t * t * (3 - 2 * t); tip = [rest[0][0] + (rest[1][0] - rest[0][0]) * e, rest[0][1] + (rest[1][1] - rest[0][1]) * e - 7 * Math.sin(Math.PI * t)];
        }
        pen.style.transform = 'translate(' + (tip[0] - box.left - pen.clientWidth / 2) + 'px,' + (tip[1] - box.top) + 'px) rotate(' + (-34 + 5 * Math.sin(tip[0] / 46)) + 'deg)';
        requestAnimationFrame(move);
      };
      requestAnimationFrame(move);
    };
    if ('IntersectionObserver' in window && !reducedMotion) {
      note.classList.add('is-unwritten');
      var wait = new IntersectionObserver(function (seen) {
        if (!seen[seen.length - 1].isIntersecting) return;
        wait.disconnect();
        // Its own font first, so the lines don't change under the pencil.
        var go = function () { setTimeout(write, 500); };
        if (document.fonts && document.fonts.load) document.fonts.load('700 21px "Shantell Sans"').then(go, go); else go();
      }, { threshold: 0.6 });
      wait.observe(note);
    }

    // html.channel-beta shows the Beta card and the night sky (style.css, night.js). The
    // inline script in <head> sets it before first paint for ?channel=beta.
    var root = document.documentElement, switchTimer = 0;

    // The sky itself (night.js), fetched as someone reaches for the switch.
    var sky = document.querySelector('.night-sky'), here = document.querySelector('script[src$="script.js"]').src;
    var night = function () {
      if (!sky) return;
      var s = document.createElement('script');
      s.src = here.replace(/script\.js$/, 'night.js');
      s.onerror = function () { document.querySelector('.night-sky').classList.add('no-gl'); };
      document.head.appendChild(s);
      sky = null;
    };
    ['pointerover', 'touchstart', 'focusin'].forEach(function (type) {
      document.addEventListener(type, function (e) { if (sky && e.target.closest && e.target.closest('.channel-switch, .dl-names')) night(); }, { passive: true });
    });

    var showChannel = function (channel) {
      var beta = channel === 'beta';
      if (beta && !root.classList.contains('night-ready')) {
        // Render the night layers at their day state first, so they fade in.
        root.classList.add('night-ready');
        void root.offsetWidth;
      }
      root.classList.toggle('channel-beta', beta);
      channelLinks.forEach(function (a) {
        if (a.getAttribute('data-channel') === channel) a.setAttribute('aria-current', 'page');
        else a.removeAttribute('aria-current');
      });
      if (beta) { loadBeta(); night(); }
      else { choose('pc', 'windows'); choose('screen', 'ipad'); }
    };
    var switchTo = function (channel) {
      history.replaceState(null, '', document.querySelector('[data-channel="' + channel + '"]').getAttribute('href'));
      // Lets the newly shown card ease in; the sky has its own transition.
      root.classList.add('channel-switching');
      clearTimeout(switchTimer);
      switchTimer = setTimeout(function () { root.classList.remove('channel-switching'); }, 600);
      showChannel(channel);
    };
    var asked = new URLSearchParams(window.location.search).get('channel');
    // Which two devices: the picker. Mac and iPhone are only in the Beta, so
    // choosing one of them shows it, and going back to Stable lets go of them.
    var pick = document.getElementById('pick');
    var choose = function (name, value) {
      pick.querySelector('input[name="' + name + '"][value="' + value + '"]').checked = true;
      pick.setAttribute('data-' + name, value);
      var needs = pick.getAttribute('data-pc') === 'mac' || pick.getAttribute('data-screen') === 'iphone';
      root.classList.toggle('needs-beta', needs);
      return needs;
    };
    pick.addEventListener('change', function (e) {
      if (choose(e.target.name, e.target.value) && !root.classList.contains('channel-beta')) switchTo('beta');
    });
    // What to do next, once the download starts.
    pick.addEventListener('click', function (e) {
      if (e.target.closest('.dl-opt a.btn')) pick.querySelector('.dl-how').open = true;
    });
    // download.html#mac and #iphone choose for you, and so does holding an iPhone.
    // Release notes use #ipad for the iPad app in TestFlight, so it shows the Beta.
    var fromLink = function () {
      var to = window.location.hash.slice(1);
      if (to === 'mac' || to === 'windows') choose('pc', to);
      if (to === 'ipad' || to === 'iphone') choose('screen', to);
      return to === 'ipad' || root.classList.contains('needs-beta');
    };
    var asks = asked === 'beta' || asked === 'nightly';
    if (/iPhone/.test(navigator.userAgent) && !(asked === 'stable')) choose('screen', 'iphone');
    showChannel(fromLink() || asks ? 'beta' : 'stable');
    window.addEventListener('hashchange', function () { if (fromLink()) showChannel('beta'); });
    channelLinks.forEach(function (a) {
      a.addEventListener('click', function (e) {
        e.preventDefault();
        var channel = a.getAttribute('data-channel');
        if ((channel === 'beta') !== root.classList.contains('channel-beta')) switchTo(channel);
      });
    });
  }
})();
