/* EternalMonitor home page: the desk, the lime canvas, the deck, the webcam,
   the iPad's controls, Fix it, 120, the folding phone and things to try. No
   dependencies.
   docs/script.js carries what every page shares. Everything here adds to a
   page that already reads and works without it. */
(function () {
  'use strict';

  var here = document.currentScript ? document.currentScript.src : location.href;
  var still = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  var $ = function (sel, el) { return (el || document).querySelector(sel); };
  var $$ = function (sel, el) { return Array.prototype.slice.call((el || document).querySelectorAll(sel)); };
  var clamp = function (v, lo, hi) { return Math.max(lo, Math.min(hi, v)); };
  var mix = function (a, b, t) { return a + (b - a) * t; };
  var wait = function (ms) { return new Promise(function (done) { setTimeout(done, ms); }); };
  var ease = function (t) { return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2; };
  /* Runs fn(0..1) over ms; stop() may end it early. Resolves true if it finished. */
  var tween = function (ms, fn, stop) {
    if (still) { fn(1); return Promise.resolve(true); }
    return new Promise(function (done) {
      var from = performance.now();
      var step = function (now) {
        if (stop && stop()) { done(false); return; }
        var t = clamp((now - from) / ms, 0, 1);
        fn(t);
        if (t < 1) requestAnimationFrame(step); else done(true);
      };
      requestAnimationFrame(step);
    });
  };
  /* Calls back with true when el comes into view and false when it leaves. */
  var watch = function (el, cb, share) {
    if (!('IntersectionObserver' in window)) { cb(true); return; }
    new IntersectionObserver(function (entries) {
      cb(entries[entries.length - 1].isIntersecting);
    }, { threshold: share || 0 }).observe(el);
  };

  /* A volume button: pull its edge, click where it should be, or use the arrow
     keys. set(0..1) hears every change. */
  var level = function (el, set) {
    var v = 0.6, from = null;
    var to = function (n) { v = clamp(n, 0, 1); el.style.setProperty('--v', v.toFixed(3)); el.setAttribute('aria-valuenow', String(Math.round(v * 100))); set(v); };
    el.addEventListener('pointerdown', function (e) { if (!e.button) { from = { id: e.pointerId, x: e.clientX, v: v, moved: false }; try { el.setPointerCapture(e.pointerId); } catch (err) {} } });
    el.addEventListener('pointermove', function (e) {
      if (!from || e.pointerId !== from.id || el.classList.contains('is-lifted')) return;
      if (Math.abs(e.clientX - from.x) > 4) from.moved = true;
      if (from.moved) to(from.v + (e.clientX - from.x) / el.clientWidth);
    });
    el.addEventListener('pointerup', function (e) {
      if (from && !from.moved && !el.classList.contains('is-lifted')) { var r = el.getBoundingClientRect(); to((e.clientX - r.left) / r.width); }
      from = null;
    });
    el.addEventListener('pointercancel', function () { from = null; });
    el.addEventListener('keydown', function (e) {
      var d = { ArrowRight: 0.1, ArrowUp: 0.1, ArrowLeft: -0.1, ArrowDown: -0.1, Home: -1, End: 1 }[e.key];
      if (d) { e.preventDefault(); to(v + d); }
    });
    return { to: to, get: function () { return v; } };
  };
  /* A recording's clock: 0:00, 0:01... Returns what stops it. */
  var clockOn = function (show) {
    var n = 0, t = setInterval(function () { n++; show(Math.floor(n / 60) + ':' + ('0' + n % 60).slice(-2)); }, 1000);
    show('0:00');
    return function () { clearInterval(t); };
  };

  /* A pen: a line whose width follows pressure, laid down as overlapping dots
     along a smoothed path, so it never shows joints. A drawing that knows its
     own widths passes them as r. */
  var pen = function (ctx, color, thin, thick) {
    var last = null, mid = null;
    var dot = function (x, y, r) { ctx.beginPath(); ctx.arc(x, y, r, 0, 6.2832); ctx.fill(); };
    var radius = function (p) { return mix(thin, thick, Math.pow(clamp(p, 0, 1), 1.35)) / 2; };
    return {
      down: function (x, y, p, r) { ctx.fillStyle = color; last = mid = { x: x, y: y, r: r === undefined ? radius(p) : r }; dot(x, y, last.r); },
      move: function (x, y, p, r) {
        if (!last) { this.down(x, y, p, r); return; }
        ctx.fillStyle = color;
        var next = { x: x, y: y, r: r === undefined ? mix(last.r, radius(p), 0.5) : r };
        var to = { x: (last.x + x) / 2, y: (last.y + y) / 2, r: (last.r + next.r) / 2 };
        var len = Math.hypot(to.x - mid.x, to.y - mid.y) + Math.hypot(last.x - mid.x, last.y - mid.y);
        var n = Math.max(1, Math.ceil(len / 0.8));
        for (var i = 1; i <= n; i++) {
          var t = i / n, q = 1 - t;
          dot(q * q * mid.x + 2 * q * t * last.x + t * t * to.x, q * q * mid.y + 2 * q * t * last.y + t * t * to.y, mix(mid.r, to.r, t));
        }
        mid = to; last = next;
      },
      up: function () { last = mid = null; }
    };
  };
  var fit = function (canvas, w, h) {
    var d = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = Math.round(w * d); canvas.height = Math.round(h * d);
    var ctx = canvas.getContext('2d');
    ctx.setTransform(d, 0, 0, d, 0, 0);
    return ctx;
  };
  /* The harbour: pen strokes as [x, y, radius] on a sheet 1536 x 1024. In the
     file each point is its distance from the one before, x and y in halves and
     the radius in fifths. */
  var harbour = null;
  var drawing = function () {
    return harbour || (harbour = fetch(new URL('assets/world/harbour.json', here)).then(function (r) { return r.json(); }).then(function (data) {
      return { boat: data.boat, left: data.left, strokes: data.strokes.map(function (flat) {
        var x = 0, y = 0, pts = [];
        for (var i = 0; i < flat.length; i += 3) { x += flat[i]; y += flat[i + 1]; pts.push([x / 2, y / 2, flat[i + 2] / 5]); }
        return pts;
      }) };
    }));
  };
  var length = function (pts) { var n = 0; for (var i = 1; i < pts.length; i++) n += Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]); return n; };

  /* --- The desk --------------------------------------------------------------
     Everything is in the drawing's units (see home.css) until the last step.
     M is the monitor's place, P the iPad's; the painting is pinned to the
     monitor, so the iPad's copy moves by where it stands beside it. */
  var desk = $('#desk');
  if (desk) (function () {
    var rig = $('.rig', desk), mon = $('.mon', desk), pad = $('.pad', desk), screen = $('.pad-screen', desk);
    var view = $('.pad-view', desk), edge = $('.edge', desk), cursor = $('.cursor', desk), peek = $('.peek', desk);
    var monWorld = $('.mon .world', desk), padWorld = $('.pad .world', desk);
    var docks = { left: $('.dock-left', desk), right: $('.dock-right', desk) };
    var W = 768.6, H = 433, BX = 8, BY = 7.4, PW = 430, PH = 286, PX = 16.3, PY = 17.3, WORLD_X = 640, WORLD_Y = 360;
    var narrow = window.matchMedia('(max-width: 760px)');
    var place = function (side) {
      if (narrow.matches) return { m: 0, x: side === 'left' ? 22 : 300, y: 474 };
      return side === 'left' ? { m: 486, x: 0, y: 66 } : { m: 0, x: 808, y: 66 };
    };
    var side = 'right', mode = 'second', u = 1, k = 1;
    var M = 0, P = { x: 0, y: 0 }, mirror = 0, touched = false, moving = 0;

    /* Windows live in the world; each has a copy in both screens. */
    var wins = {};
    $$('.win', monWorld).forEach(function (el) {
      var twin = el.cloneNode(true);
      twin.setAttribute('aria-hidden', 'true');
      $$('button', twin).concat(twin).forEach(function (b) { if (b.tagName === 'BUTTON') b.tabIndex = -1; });
      padWorld.appendChild(twin);
      wins[el.getAttribute('data-win')] = { els: [el, twin], x: 0, y: 0, w: 0, h: 0, on: 'mon' };
    });

    var draw = function () {
      mon.style.transform = 'translate(' + M * u + 'px,0)';
      pad.style.transform = 'translate(' + P.x * u + 'px,' + P.y * u + 'px)';
      // Second screen shows the part of the world behind it; Mirror shows the
      // monitor's part, whole, with bars.
      var s = PW / W, bar = (PH - H * s) / 2;
      var tx = mix(-(P.x + PX - M - BX + WORLD_X), -WORLD_X * s, mirror);
      var ty = mix(-(P.y + PY - BY + WORLD_Y), bar - WORLD_Y * s, mirror);
      padWorld.style.transform = 'translate(' + tx * u + 'px,' + ty * u + 'px) scale(' + mix(1, s, mirror) + ')';
      view.style.clipPath = mirror ? 'inset(' + bar * mirror * u + 'px 0)' : '';
    };
    var put = function (w) {
      var t = 'translate(' + w.x * u + 'px,' + w.y * u + 'px)';
      w.els[0].style.transform = t; w.els[1].style.transform = t;
    };
    var measure = function () {
      u = mon.offsetWidth / 784;
      k = parseFloat(getComputedStyle(desk).getPropertyValue('--k')) || 1;
      Object.keys(wins).forEach(function (id) {
        var w = wins[id];
        w.w = w.els[0].offsetWidth / u; w.h = w.els[0].offsetHeight / u;
      });
    };
    /* The part of the world a screen shows. */
    var area = function (on) {
      return on === 'pad'
        ? { x: P.x + PX - M - BX + WORLD_X, y: P.y + PY - BY + WORLD_Y, w: PW, h: PH }
        : { x: WORLD_X, y: WORLD_Y, w: W, h: H - 32 };
    };
    var inside = function (w, a) {
      var gap = 12;
      return {
        x: w.w + 2 * gap > a.w ? a.x + (a.w - w.w) / 2 : clamp(w.x, a.x + gap, a.x + a.w - w.w - gap),
        y: w.h + 2 * gap > a.h ? a.y + gap : clamp(w.y, a.y + gap, a.y + a.h - w.h - gap)
      };
    };
    var glide = function (w, to, ms) {
      var x = w.x, y = w.y, id = (w.move = (w.move || 0) + 1);
      return tween(ms || 420, function (t) { var e = 1 - Math.pow(1 - t, 4); w.x = mix(x, to.x, e); w.y = mix(y, to.y, e); put(w); }, function () { return w.move !== id; });
    };
    var share = function (w, a) {
      return Math.max(0, Math.min(w.x + w.w, a.x + a.w) - Math.max(w.x, a.x)) * Math.max(0, Math.min(w.y + w.h, a.y + a.h) - Math.max(w.y, a.y));
    };
    /* A dropped window settles on the screen that shows most of it. */
    var settle = function (w) {
      if (mode === 'second') w.on = share(w, area('pad')) > share(w, area('mon')) ? 'pad' : 'mon';
      else w.on = 'mon';
      return glide(w, inside(w, area(w.on)));
    };
    var home = function () {
      var at = narrow.matches
        ? { pdf: [676, 398], list: [1010, 390], song: [984, 614] }
        : { pdf: [690, 406], list: [1078, 398], song: [1112, 642] };
      Object.keys(wins).forEach(function (id) { var w = wins[id]; w.x = at[id][0]; w.y = at[id][1]; w.on = 'mon'; put(w); });
    };

    var stand = function () { var at = place(side); M = at.m; P.x = at.x; P.y = at.y; };
    var light = function () {
      if (narrow.matches) edge.style.transform = 'translate(' + (P.x + 80) * u + 'px,' + 458 * u + 'px)';
      else edge.style.transform = 'translate(' + (side === 'right' ? P.x - 15 : P.x + 471) * u + 'px,' + 104 * u + 'px)';
      edge.classList.remove('lit'); void edge.offsetWidth; edge.classList.add('lit');
    };
    /* The iPad (and, when it changes sides, the monitor) springs to its place. */
    var dock = function (to) {
      var id = ++moving, at = place(to), changed = to !== side;
      side = to; desk.setAttribute('data-side', to);
      var vx = 0, vy = 0, vm = 0, before = P.x - M, last = performance.now();
      desk.classList.remove('is-moving');
      docks.left.classList.remove('is-near'); docks.right.classList.remove('is-near');
      var carry = function (dx, dy) { if (dx || dy) Object.keys(wins).forEach(function (w) { w = wins[w]; if (w.on === 'pad') { w.x += dx; w.y += dy; put(w); } }); };
      var end = function () {
        var rel = P.x - M, y = P.y; M = at.m; P.x = at.x; P.y = at.y; carry(P.x - M - rel, P.y - y);
        draw(); light(); peek.style.visibility = '';
        Object.keys(wins).forEach(function (w) { w = wins[w]; if (w.on === 'pad' && mode === 'second') glide(w, inside(w, area('pad'))); });
      };
      if (still) { end(); return; }
      var step = function (now) {
        if (id !== moving) return;
        var dt = Math.min(now - last, 32) / 1000; last = now;
        var pull = 260, damp = 27, rel = P.x - M, y = P.y;
        for (var i = 0; i < 4; i++) {
          var h = dt / 4;
          vx += ((at.x - P.x) * pull - vx * damp) * h; P.x += vx * h;
          vy += ((at.y - P.y) * pull - vy * damp) * h; P.y += vy * h;
          vm += ((at.m - M) * pull - vm * damp) * h; M += vm * h;
        }
        carry(P.x - M - rel, P.y - y);
        draw(); look();
        if (Math.abs(at.x - P.x) + Math.abs(at.y - P.y) + Math.abs(at.m - M) < 0.6 && Math.abs(vx) + Math.abs(vy) + Math.abs(vm) < 6) end();
        else requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
      return changed || before;
    };

    /* Carried up over the headline, the iPad shows the headline too. */
    var title = $('#hero-title'), copy = null, copied = '';
    var look = function () {
      if (mode !== 'second') return;
      var s = screen.getBoundingClientRect(), t = title.getBoundingClientRect();
      if (s.top > t.bottom || s.bottom < t.top) { peek.style.visibility = ''; return; }
      if (copied !== title.textContent + t.width) {
        copied = title.textContent + t.width;
        peek.textContent = '';
        copy = document.createElement('div');
        copy.textContent = title.textContent;
        var css = getComputedStyle(title);
        ['fontSize', 'fontWeight', 'letterSpacing', 'lineHeight', 'fontFamily', 'direction', 'textAlign'].forEach(function (p) { copy.style[p] = css[p]; });
        copy.style.textWrap = 'balance';
        copy.style.width = t.width + 'px';
        peek.appendChild(copy);
      }
      copy.style.transform = 'translate(' + (t.left - s.left) + 'px,' + (t.top - s.top) + 'px)';
      peek.style.visibility = 'visible';
    };

    var mine = function () { touched = true; cursor.classList.remove('on'); };
    var grab = $('.pad-grab', pad);
    var held = null;
    pad.addEventListener('pointerdown', function (e) {
      if (e.button || e.target.closest('.win, .dk') || (mode === 'tablet' && e.target.closest('.pad-tablet'))) return;
      mine(); moving++;
      held = { id: e.pointerId, x: e.clientX, y: e.clientY, px: P.x, py: P.y, far: 0 };
      try { pad.setPointerCapture(e.pointerId); } catch (err) {}
      desk.classList.add('is-moving');
    });
    pad.addEventListener('pointermove', function (e) {
      if (!held || e.pointerId !== held.id) return;
      var dx = (e.clientX - held.x) / u, dy = (e.clientY - held.y) / u;
      held.far = Math.max(held.far, Math.abs(dx) + Math.abs(dy));
      // As far as the painting goes, and on the page.
      var room = rig.getBoundingClientRect(), left = -room.left / u - 60, right = (window.innerWidth - room.left) / u - 402;
      var x = clamp(held.px + dx, Math.max(left, M - WORLD_X + BX - PX), Math.min(right, M + 2048 - WORLD_X - PW + BX - PX));
      var y = clamp(held.py + dy, BY - PY - WORLD_Y, 1152 - WORLD_Y - PH + BY - PY);
      var ox = x - P.x, oy = y - P.y;
      P.x = x; P.y = y;
      Object.keys(wins).forEach(function (id) { var w = wins[id]; if (w.on === 'pad' && mode === 'second') { w.x += ox; w.y += oy; put(w); } });
      draw(); look();
      var near = x + 231 > M + 392 ? 'right' : 'left';
      docks.left.classList.toggle('is-near', near === 'left'); docks.right.classList.toggle('is-near', near === 'right');
    });
    var drop = function (e) {
      if (!held || e.pointerId !== held.id) return;
      var tap = held.far < 12 && e.type === 'pointerup', near = P.x + 231 > M + 392 ? 'right' : 'left'; held = null;
      if (e.type === 'pointerup') desk.classList.add('was-moved');
      // A tap on the iPad, or on its label, takes it to the other side.
      dock(tap ? (side === 'left' ? 'right' : 'left') : near);
    };
    pad.addEventListener('pointerup', drop);
    pad.addEventListener('pointercancel', drop);
    grab.addEventListener('keydown', function (e) {
      var to = { ArrowLeft: 'left', ArrowRight: 'right', Enter: side === 'left' ? 'right' : 'left', ' ': side === 'left' ? 'right' : 'left' }[e.key];
      if (!to) return;
      e.preventDefault(); mine(); desk.classList.add('was-moved'); dock(to);
    });

    /* Windows: drag either copy; Enter sends one to the other screen. */
    var lift = 1;
    /* Its x closes it, for a moment. */
    var shut = function (w) {
      w.els.forEach(function (c) { c.classList.add('is-shut'); setTimeout(function () { c.classList.remove('is-shut'); }, 1400); });
    };
    Object.keys(wins).forEach(function (id) {
      var w = wins[id];
      w.els.forEach(function (el, i) {
        var from = null;
        el.addEventListener('pointerdown', function (e) {
          if (e.button || e.target.closest('.song-play, .tick')) return;
          // On a phone a window moves by its bar; the rest of it scrolls the page.
          if (e.pointerType === 'touch' && narrow.matches && !e.target.closest('.win-bar')) return;
          mine(); w.move = (w.move || 0) + 1;
          var scale = i && mode === 'mirror' ? PW / W : 1, bar = $('.win-bar', el).getBoundingClientRect();
          from = { id: e.pointerId, x: e.clientX, y: e.clientY, wx: w.x, wy: w.y, s: scale, far: 0, shut: e.clientY < bar.bottom && e.clientX > bar.right - bar.height * 1.2 };
          try { el.setPointerCapture(e.pointerId); } catch (err) {}
          lift++; w.els.forEach(function (c) { c.classList.add('is-held'); c.style.zIndex = lift; });
        });
        el.addEventListener('pointermove', function (e) {
          if (!from || e.pointerId !== from.id) return;
          w.x = from.wx + (e.clientX - from.x) / u / from.s; w.y = from.wy + (e.clientY - from.y) / u / from.s;
          from.far = Math.max(from.far, Math.hypot(e.clientX - from.x, e.clientY - from.y));
          put(w);
        });
        var up = function (e) {
          if (!from || e.pointerId !== from.id) return;
          if (from.shut && from.far < 6 && e.type === 'pointerup') shut(w);
          from = null; w.els.forEach(function (c) { c.classList.remove('is-held'); });
          settle(w);
        };
        el.addEventListener('pointerup', up);
        el.addEventListener('pointercancel', up);
      });
      // The keyboard's focus sits in the monitor's copy; both show it.
      w.els[0].addEventListener('focusin', function (e) { if (e.target.matches(':focus-visible')) w.els.forEach(function (c) { c.classList.add('is-focus'); }); });
      w.els[0].addEventListener('focusout', function () { w.els.forEach(function (c) { c.classList.remove('is-focus'); }); });
      $('.win-bar', w.els[0]).addEventListener('click', function (e) {
        if (e.detail || mode !== 'second') return; // a pointer already moved it
        mine(); send(w, w.on === 'pad' ? 'mon' : 'pad');
      });
    });
    var send = function (w, on) {
      var a = area(on); w.on = on;
      return glide(w, { x: a.x + (a.w - w.w) / 2, y: a.y + (a.h - w.h) / 2 }, 700);
    };

    /* The song plays without a sound: only its bars. */
    var playing = false, keys = {};
    $$('.pad-deck .dk', desk).forEach(function (b) { keys[b.getAttribute('data-dk')] = b; });
    var play = function (on) {
      playing = on;
      $$('.win-song', desk).forEach(function (el) {
        el.classList.toggle('is-playing', on);
        $('.song-play', el).setAttribute('aria-pressed', on ? 'true' : 'false');
      });
      if (keys.song) keys.song.setAttribute('aria-pressed', on ? 'true' : 'false');
    };
    $$('.song-play', desk).forEach(function (b) { b.addEventListener('click', function () { mine(); play(!playing); }); });

    /* The list ticks, in both copies. */
    var lists = [monWorld, padWorld].map(function (w) { return $$('.tick', w); });
    // Someone who has the webcam on further down has called Mom.
    document.addEventListener('em:mom', function () { lists.forEach(function (l) { l[2].setAttribute('aria-checked', 'true'); }); });
    lists.forEach(function (own) {
      own.forEach(function (b, i) {
        b.addEventListener('click', function () {
          mine();
          var on = b.getAttribute('aria-checked') !== 'true';
          lists.forEach(function (l) { l[i].setAttribute('aria-checked', on ? 'true' : 'false'); });
        });
      });
    });

    /* Graphics tablet: what is drawn on the iPad appears on the monitor. */
    var inkMon = $('.mon .ink', desk), inkPad = $('.pad .ink', desk), pens = null, sketching = 0;
    var MX = 13.7, MY = 29.5, MS = 402.6 / W; // the marked area on the iPad
    var drawnInk = []; // every step so far, to draw it again at another size
    var sheets = function () {
      var a = fit(inkMon, W * u, H * u), b = fit(inkPad, PW * u, PH * u);
      pens = [pen(a, '#e8ff47', 3 * u, 13 * u), pen(b, '#e8ff47', 2 * u, 7.5 * u)];
      drawnInk.splice(0).forEach(function (step) { both.apply(null, step); });
    };
    var both = function (what, x, y, p, r) {
      drawnInk.push([what, x, y, p, r]);
      pens[0][what](x * u, y * u, p, r === undefined ? r : r * u);
      pens[1][what]((MX + x * MS) * u, (MY + y * MS + (PH - 2 * MY - H * MS) / 2) * u, p, r === undefined ? r : r * MS * 1.15 * u);
    };
    var sketched = 0;
    var sketch = function () {
      var id = ++sketching, off = function () { return id !== sketching || mode !== 'tablet'; };
      drawing().then(function (art) {
        var boat = art.strokes.slice(art.boat[0], art.boat[1]);
        var next = function () {
          if (off() || sketched >= boat.length) return;
          var pts = boat[sketched], n = 0;
          var upto = function (to) { for (; n < to; n++) both(n ? 'move' : 'down', (pts[n][0] - 443) * 0.8 + 384, (pts[n][1] - 424) * 0.78 + 8, 0, Math.max(1.3, pts[n][2] * 0.86)); };
          tween(clamp(length(pts) * 0.75, 120, 700), function (t) { upto(Math.ceil(ease(t) * pts.length)); }, off).then(function (ok) {
            both('up');
            if (ok) { sketched++; setTimeout(next, still ? 0 : 60); }
          });
        };
        next();
      });
    };
    var sheet = $('.pad-tablet', desk), hand = null;
    var spot = function (e) {
      var r = screen.getBoundingClientRect(), x = (e.clientX - r.left) / u, y = (e.clientY - r.top) / u;
      return [(x - MX) / MS, (y - MY - (PH - 2 * MY - H * MS) / 2) / MS];
    };
    sheet.addEventListener('pointerdown', function (e) {
      if (e.button) return;
      e.preventDefault(); mine(); sketching++; both('up');
      hand = { id: e.pointerId, t: performance.now(), p: 0.35, at: spot(e) };
      try { sheet.setPointerCapture(e.pointerId); } catch (err) {}
      both('down', hand.at[0], hand.at[1], e.pointerType === 'pen' ? e.pressure : 0.35);
    });
    sheet.addEventListener('pointermove', function (e) {
      if (!hand || e.pointerId !== hand.id) return;
      (e.getCoalescedEvents ? e.getCoalescedEvents() : [e]).concat(e.getCoalescedEvents && e.getCoalescedEvents().length ? [] : [e]).forEach(function (c) {
        var at = spot(c), far = Math.hypot(at[0] - hand.at[0], at[1] - hand.at[1]);
        hand.p = c.pointerType === 'pen' ? c.pressure : mix(hand.p, clamp(1 - far / 40, 0.12, 0.9), 0.2);
        both('move', at[0], at[1], hand.p); hand.at = at;
      });
    });
    var lay = function (e) { if (hand && e.pointerId === hand.id) { hand = null; both('up'); } };
    sheet.addEventListener('pointerup', lay);
    sheet.addEventListener('pointercancel', lay);

    /* Deck: the iPad's buttons work the monitor. */
    var shown = null, stopTape = null, flying = 0;
    var open = function (id, on) { wins[id].els.forEach(function (c) { c.classList.toggle('is-closed', !on); if (on) c.style.zIndex = ++lift; }); if (shown) shown[id] = on; };
    var volume = level(keys.vol, function (v) {
      desk.style.setProperty('--v', v.toFixed(3));
      var f = $('.flyout', desk); f.classList.add('on'); clearTimeout(flying); flying = setTimeout(function () { f.classList.remove('on'); }, 1300);
    });
    var hit = function (id) {
      if (id === 'song') play(!playing);
      else if (id === 'pdf' || id === 'list') open(id, !shown[id]);
      else if (id === 'mic') { var off = desk.classList.toggle('is-muted'); keys.mic.setAttribute('aria-pressed', off ? 'true' : 'false'); }
      else if (id === 'rec') {
        var on = !stopTape; keys.rec.setAttribute('aria-pressed', on ? 'true' : 'false'); desk.classList.toggle('is-taping', on);
        if (on) stopTape = clockOn(function (t) { $('.tb-rec', desk).lastChild.nodeValue = t; }); else { stopTape(); stopTape = null; }
      }
    };
    Object.keys(keys).forEach(function (id) { if (id !== 'vol') keys[id].addEventListener('click', function () { shows++; mine(); hit(id); }); });
    keys.vol.addEventListener('pointerdown', function () { shows++; mine(); });
    keys.vol.addEventListener('keydown', function () { shows++; });
    // The first time, it presses three of them itself.
    var shows = 0, showed = false;
    var presses = function () {
      if (showed || still) return;
      showed = true;
      var id = ++shows, off = function () { return id !== shows || mode !== 'deck'; };
      var tap = function (key) { return function () { if (off()) return; keys[key].classList.add('tapped'); return wait(170).then(function () { keys[key].classList.remove('tapped'); if (!off()) hit(key); return wait(800); }); }; };
      wait(900).then(tap('pdf')).then(function () { return off() || playing || tap('song')(); }).then(function () { if (off()) return; var from = volume.get(); return tween(900, function (t) { volume.to(mix(from, 0.95, ease(t))); }, off); }).then(tap('list'));
    };

    var setMode = function (to) {
      if (to === mode) return;
      var from = mode; mode = to;
      desk.setAttribute('data-mode', to);
      desk.classList.remove('is-moving'); held = null; peek.style.visibility = '';
      var id = ++moving, a = mirror, b = to === 'mirror' ? 1 : 0;
      stand();
      // Without a second screen its windows go home, and come back with it.
      Object.keys(wins).forEach(function (n) {
        var w = wins[n];
        if (from === 'second' && w.on === 'pad') { w.away = true; w.on = 'mon'; glide(w, { x: WORLD_X + 40 + (n === 'song' ? 380 : 0), y: WORLD_Y + 60 }, 600); }
        else if (to === 'second' && w.away) { w.away = false; send(w, 'pad'); }
      });
      tween(560, function (t) { mirror = mix(a, b, ease(t)); draw(); }, function () { return id !== moving; }).then(function (done) { if (!done && id !== moving) { mirror = mode === 'mirror' ? 1 : 0; draw(); } });
      if (to === 'tablet') sketch(); else sketching++;
      // The deck starts with an empty desktop; the other modes have the windows back.
      if (to === 'deck') { measure(); shown = {}; open('pdf', false); open('list', false); presses(); }
      else if (from === 'deck') { shows++; open('pdf', true); open('list', true); shown = null; if (stopTape) hit('rec'); $('.flyout', desk).classList.remove('on'); }
    };
    $$('.modes input').forEach(function (input) {
      input.addEventListener('change', function () { mine(); setMode(input.value); });
      if (input.checked && input.value !== 'second') setTimeout(function () { setMode(input.value); }, 0);
    });

    /* Once, on arrival: a hand takes a window over, unless the visitor does. */
    var show = function () {
      var w = wins.pdf, stop = function () { return touched; };
      var at = { x: M + 420, y: 470 };
      var point = function () { cursor.style.transform = 'translate(' + at.x * u + 'px,' + at.y * u + 'px)'; };
      var go = function (x, y, ms) { var a = at.x, b = at.y; return tween(ms, function (t) { t = ease(t); at.x = mix(a, x, t); at.y = mix(b, y, t); point(); }, stop); };
      var bar = function (w) { return [M + BX + w.x - WORLD_X + w.w * 0.42, BY + w.y - WORLD_Y + 14 * k]; };
      point(); cursor.classList.add('on');
      var b = bar(w);
      go(b[0], b[1], 700).then(function (ok) {
        if (!ok) return;
        var a = area('pad'), x = w.x, y = w.y, tx = a.x + (a.w - w.w) / 2, ty = a.y + (a.h - w.h) / 2 + 4;
        w.els.forEach(function (c) { c.style.zIndex = ++lift; });
        return tween(1250, function (t) { t = ease(t); w.x = mix(x, tx, t); w.y = mix(y, ty, t) - Math.sin(Math.PI * t) * 26; put(w); var p = bar(w); at.x = p[0]; at.y = p[1]; point(); }, stop);
      }).then(function (ok) {
        if (touched) { if (ok !== undefined) settle(w); return; }
        w.on = 'pad';
        var s = wins.song;
        return go(M + BX + s.x - WORLD_X + 90 * k, BY + s.y - WORLD_Y + 62 * k, 900).then(function (ok) { if (ok) play(true); return wait(500); });
      }).then(function () { cursor.classList.remove('on'); });
    };

    measure(); stand(); home(); draw(); sheets();
    if (still) { send(wins.pdf, 'pad'); wins.pdf.on = 'pad'; }
    else {
      var seen = false;
      watch(desk, function (on) { if (on && !seen) { seen = true; setTimeout(function () { if (!touched && !document.hidden) show(); }, 1500); } }, 0.4);
    }
    watch(desk, function (on) { desk.classList.toggle('is-away', !on); });
    // The desk's size also changes when the note above the page is closed.
    // Windows and ink are in the desk's own units, so they stay where they were.
    var drawn = mon.offsetWidth, slim = narrow.matches, later = 0;
    var again = function () {
      if (mon.offsetWidth === drawn && slim === narrow.matches) return;
      drawn = mon.offsetWidth; moving++; held = null; desk.classList.remove('is-moving');
      mirror = mode === 'mirror' ? 1 : 0; peek.style.visibility = '';
      measure(); stand();
      if (slim !== narrow.matches) { slim = narrow.matches; var on = {}; Object.keys(wins).forEach(function (id) { on[id] = wins[id].on; }); home(); Object.keys(on).forEach(function (id) { wins[id].on = on[id]; }); }
      Object.keys(wins).forEach(function (id) { var w = wins[id], to = inside(w, area(w.on)); w.move = (w.move || 0) + 1; w.x = to.x; w.y = to.y; put(w); });
      draw(); sheets();
    };
    var soon = function () { cancelAnimationFrame(later); later = requestAnimationFrame(again); };
    if ('ResizeObserver' in window) new ResizeObserver(soon).observe(mon); else window.addEventListener('resize', soon);
  })();

  /* --- Draw -------------------------------------------------------------------
     A pencil draws a small harbour until someone takes over. A real Apple
     Pencil sends its own pressure and tilt; a mouse or a finger presses harder
     the slower it goes. */
  var field = $('.draw');
  if (field) (function () {
    var canvas = $('#draw-ink'), pencil = $('#pencil'), feel = $('.feel');
    var INK = '#0c0d04', w = 0, h = 0, ctx = null, line = null, own = false, running = 0, visible = false, done = 0, log = [];
    var at = { x: 0, y: 0, a: 32 }, up = 1;
    var hold = function (x, y, angle, lifted) {
      at.x = x; at.y = y; at.a = angle;
      pencil.style.transform = 'translate(' + (x - pencil.clientWidth / 2 + lifted * 10) + 'px,' + (y - lifted * 14) + 'px) rotate(' + angle + 'deg)';
    };
    var show = function (p, tilt) { feel.style.setProperty('--p', (0.1 + 0.9 * clamp(p, 0, 1)).toFixed(3)); feel.style.setProperty('--t', tilt.toFixed(1) + 'deg'); };
    var size = function () {
      w = field.clientWidth; h = field.clientHeight;
      ctx = fit(canvas, w, h);
      var big = clamp(w / 1440, 0.62, 1.25);
      var nib = pen(ctx, INK, 1.6 * big, 34 * big);
      // Keeps every step, so a drawing survives a change of size.
      line = {
        down: function (x, y, p, r) { log.push(['down', x / w, y / w, p, r === undefined ? r : r / w]); nib.down(x, y, p, r); },
        move: function (x, y, p, r) { log.push(['move', x / w, y / w, p, r === undefined ? r : r / w]); nib.move(x, y, p, r); },
        up: function () { log.push(['up']); nib.up(); }
      };
    };
    var redraw = function () { log.splice(0).forEach(function (n) { line[n[0]](n[1] * w, n[2] * w, n[3], n[4] === undefined ? n[4] : n[4] * w); }); };
    var auto = function () {
      var id = ++running, off = function () { return id !== running; };
      drawing().then(function (art) {
        if (off()) return;
        // Wide: beside the words, off the right edge. A phone: under them, from the boat on.
        var phone = w < 760, foot = $('.draw-note', field).offsetHeight;
        var s = phone ? w / 1310 : Math.min(w * 0.8 / 1536, (h - foot) * 0.98 / 1024);
        var ox = phone ? -236 * s : w - 1530 * s, oy = h - foot - 1006 * s;
        var X = function (p) { return ox + p[0] * s; }, Y = function (p) { return oy + p[1] * s; }, R = function (p) { return Math.max(0.7, p[2] * s); };
        var lay = function (pts, from, to) { for (; from < to; from++) line[from ? 'move' : 'down'](X(pts[from]), Y(pts[from]), 0, R(pts[from])); };
        // A phone has no sea to the left of the boat.
        var strokes = phone ? art.strokes.filter(function (pts, n) { return n < art.left[0] || n >= art.left[1]; }) : art.strokes;
        log = [];
        strokes.forEach(function (pts, n) { if (still || n < done) { lay(pts, 0, pts.length); line.up(); } });
        if (still || done >= strokes.length) return;
        field.classList.add('has-pencil');
        var next = function () {
          if (off()) return;
          if (done >= strokes.length) { hold(at.x, at.y, at.a, 6); field.classList.remove('has-pencil'); show(0.3, 28); return; }
          if (!visible) { setTimeout(next, 200); return; }
          var pts = strokes[done], n = 0, fx = at.x, fy = at.y, x0 = X(pts[0]), y0 = Y(pts[0]);
          tween(done ? clamp(Math.hypot(x0 - fx, y0 - fy) * 0.5, 50, 300) : 1, function (t) { t = ease(t); hold(mix(fx, x0, t), mix(fy, y0, t), at.a, Math.sin(Math.PI * t) * 1.6); }, off).then(function (ok) {
            if (!ok) return;
            return tween(clamp(length(pts) * s * 0.55, 90, 850), function (t) {
              var to = Math.max(1, Math.ceil((t * 0.4 + ease(t) * 0.6) * pts.length)), p;
              lay(pts, n, to); n = Math.max(n, to); p = pts[n - 1];
              var lean = 28 + Math.sin(p[0] * 0.012) * 10;
              hold(X(p), Y(p), lean, 0); show(p[2] / 12, lean);
            }, off);
          }).then(function (ok) { if (ok) { line.up(); done++; next(); } });
        };
        hold(X(strokes[done][0]), Y(strokes[done][0]), 32, 0);
        next();
      });
    };
    var stroke = null;
    var take = function () { if (!own) { own = true; running++; line.up(); } };
    var spot = function (x, y) { var r = canvas.getBoundingClientRect(); return [x - r.left, y - r.top]; };
    var begin = function (id, x, y, p, tilt) { var s = spot(x, y), first = !own; take(); stroke = { id: id, x: s[0], y: s[1], p: p, first: first, from: log.length }; field.classList.add('was-drawn'); line.down(s[0], s[1], p); show(p, tilt); };
    var go = function (x, y, p, tilt) {
      var s = spot(x, y), far = Math.hypot(s[0] - stroke.x, s[1] - stroke.y);
      // No sensor: slow is heavy, fast is light.
      if (p === null) p = mix(stroke.p, clamp(1.05 - far / 34, 0.08, 1), 0.16);
      line.move(s[0], s[1], p); stroke.x = s[0]; stroke.y = s[1]; stroke.p = p; show(p, tilt);
      return s;
    };
    var end = function () { if (stroke) { line.up(); stroke = null; } };
    // A finger that was only scrolling past leaves no mark.
    var undo = function () {
      if (!stroke) return;
      var s = stroke; end(); log.length = s.from; ctx.clearRect(0, 0, w, h);
      if (s.first) { own = false; field.classList.remove('was-drawn'); if (begun) { auto(); return; } }
      redraw();
    };
    var lean = function (e) { return clamp(Math.hypot(e.tiltX || 0, e.tiltY || 0), 0, 70) * ((e.tiltX || 0) < 0 ? -1 : 1); };
    canvas.addEventListener('pointerdown', function (e) {
      if (e.button || stylus) return;
      if (e.pointerType !== 'touch') e.preventDefault();
      if (e.pointerType === 'mouse') field.classList.add('has-pencil'); else field.classList.remove('has-pencil');
      try { canvas.setPointerCapture(e.pointerId); } catch (err) {}
      begin(e.pointerId, e.clientX, e.clientY, e.pointerType === 'pen' ? e.pressure : 0.4, e.pointerType === 'pen' ? lean(e) : 30);
      if (e.pointerType === 'mouse') hold(stroke.x, stroke.y, 30, 0);
    });
    canvas.addEventListener('pointermove', function (e) {
      if (stylus) return;
      if (!stroke) {
        if (e.pointerType !== 'mouse') return;
        if (own) { var s = spot(e.clientX, e.clientY); field.classList.add('has-pencil'); hold(s[0], s[1], 30, 1); }
        return;
      }
      if (e.pointerId !== stroke.id) return;
      var all = e.getCoalescedEvents ? e.getCoalescedEvents() : [];
      if (!all.length) all = [e];
      var last = null;
      all.forEach(function (c) { last = go(c.clientX, c.clientY, e.pointerType === 'pen' ? c.pressure : null, e.pointerType === 'pen' ? lean(c) : 30); });
      if (e.pointerType === 'mouse') hold(last[0], last[1], 30, 0);
    });
    canvas.addEventListener('pointerup', end);
    canvas.addEventListener('pointercancel', undo);
    canvas.addEventListener('pointerleave', function () { if (own && !stroke) field.classList.remove('has-pencil'); });
    // Safari on iPad: a finger scrolls the page, Apple Pencil draws. Only touch
    // events can tell them apart early enough to stop the scroll.
    var stylus = false;
    var pencilTouch = function (e) { var t = e.changedTouches[0]; return t && t.touchType === 'stylus' ? t : null; };
    canvas.addEventListener('touchstart', function (e) {
      var t = pencilTouch(e); if (!t) return;
      e.preventDefault(); stylus = true; field.classList.remove('has-pencil');
      begin('pencil', t.clientX, t.clientY, t.force, 90 - (t.altitudeAngle || 1) * 57.3);
    }, { passive: false });
    canvas.addEventListener('touchmove', function (e) {
      var t = pencilTouch(e); if (!t || !stroke) return;
      e.preventDefault(); go(t.clientX, t.clientY, t.force, 90 - (t.altitudeAngle || 1) * 57.3);
    }, { passive: false });
    ['touchend', 'touchcancel'].forEach(function (n) { canvas.addEventListener(n, function () { if (stylus) { end(); setTimeout(function () { stylus = false; }, 60); } }); });
    $('#draw-clear').addEventListener('click', function () { take(); log = []; ctx.clearRect(0, 0, w, h); field.classList.remove('has-pencil'); show(0.3, 28); });

    size();
    var begun = false;
    watch(field, function (on) { visible = on; if (on && !begun && !own) { begun = true; auto(); } }, 0.3);
    var lastW = w, wait2 = 0;
    window.addEventListener('resize', function () {
      if (field.clientWidth === lastW) return; // a phone's bars coming and going
      clearTimeout(wait2);
      wait2 = setTimeout(function () { lastW = field.clientWidth; running++; size(); if (own) redraw(); else if (begun) auto(); }, 200);
    });
  })();

  /* --- Deck ------------------------------------------------------------------------
     Press a button, hold one to move it, or let an agent add one. */
  var deck = $('.deck');
  if (deck) (function () {
    var grid = $('#deck-keys'), more = $('#deck-more'), WORDS = ['muted', 'opened', 'copied', 'done', 'again', 'islive'];
    // Read when needed, so they follow the page's language.
    var word = function (id) { return $$('.deck-words li', deck)[WORDS.indexOf(id)].textContent; };
    var tell = function (el, text, ms) { var s = $('small', el), n = (el.told = (el.told || 0) + 1); s.textContent = text; if (ms) setTimeout(function () { if (el.told === n) s.textContent = ''; }, ms); };
    var pressed = function (el) { return el.getAttribute('aria-pressed') === 'true'; };
    var stops = {};
    var press = function (el) {
      var id = el.getAttribute('data-dk'), on = !pressed(el);
      if (id === 'song' || id === 'mic' || id === 'rec') el.setAttribute('aria-pressed', on ? 'true' : 'false');
      if (id === 'song') el.classList.toggle('is-playing', on);
      else if (id === 'mic') tell(el, on ? word('muted') : '');
      else if (id === 'rec') { if (on) stops.rec = clockOn(function (t) { tell(el, t); }); else { stops.rec(); tell(el, ''); } }
      else if (id === 'live') {
        // Going live takes a second tap, as in the app.
        if (pressed(el)) { el.setAttribute('aria-pressed', 'false'); tell(el, ''); }
        else if (el.sure) { el.sure = false; el.setAttribute('aria-pressed', 'true'); tell(el, word('islive')); }
        else { el.sure = true; tell(el, word('again'), 4000); setTimeout(function () { el.sure = false; }, 4000); }
      } else if (id !== 'vol') tell(el, word({ web: 'opened', calc: 'opened', copy: 'copied' }[id] || 'done'), 1400);
    };
    /* Others make room: each glides from where it was. */
    var glide = function (change, but) {
      var els = $$('.dk, .slot', grid), was = els.map(function (e) { return [e.offsetLeft, e.offsetTop]; });
      change();
      els.forEach(function (e, i) {
        var x = was[i][0] - e.offsetLeft, y = was[i][1] - e.offsetTop;
        if (e !== but && !still && e.isConnected && (x || y) && e.animate) e.animate([{ transform: 'translate(' + x + 'px,' + y + 'px)' }, { transform: 'none' }], { duration: 320, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' });
      });
    };
    var held = null, moved = false;
    var follow = function () {
      held.el.style.translate = '';
      held.el.style.translate = (held.x - held.dx - held.el.offsetLeft) + 'px ' + (held.y - held.dy - held.el.offsetTop) + 'px';
    };
    var lift = function () {
      moved = true; held.up = true; grid.classList.add('is-sorting'); held.el.classList.add('is-lifted');
      if (navigator.vibrate) try { navigator.vibrate(8); } catch (err) {}
    };
    var ready = function (el) {
      if (el.getAttribute('data-dk') === 'vol') { var l = level(el, function () {}); l.to(0.6); }
      el.addEventListener('pointerdown', function (e) {
        if (e.button) return;
        var box = grid.getBoundingClientRect();
        moved = false;
        held = { el: el, id: e.pointerId, sx: e.clientX, sy: e.clientY, x: e.clientX - box.left, y: e.clientY - box.top, dx: e.clientX - box.left - el.offsetLeft, dy: e.clientY - box.top - el.offsetTop, up: false };
        try { el.setPointerCapture(e.pointerId); } catch (err) {}
        held.timer = setTimeout(function () { if (held) lift(); }, 380);
      });
      el.addEventListener('pointermove', function (e) {
        if (!held || held.id !== e.pointerId) return;
        var box = grid.getBoundingClientRect();
        held.x = e.clientX - box.left; held.y = e.clientY - box.top;
        if (!held.up) {
          if (Math.hypot(e.clientX - held.sx, e.clientY - held.sy) < 9) return;
          clearTimeout(held.timer);
          // A mouse needn't wait; the volume's own pull and a scrolling finger go first.
          if (e.pointerType === 'mouse' && el.getAttribute('data-dk') !== 'vol') lift(); else { held = null; return; }
        }
        follow();
        var over = $$('.dk', grid).filter(function (o) { return o !== el && held.x > o.offsetLeft && held.x < o.offsetLeft + o.offsetWidth && held.y > o.offsetTop && held.y < o.offsetTop + o.offsetHeight && !(o.getAnimations && o.getAnimations().length); })[0];
        if (over) { glide(function () { var all = $$('.dk', grid); grid.insertBefore(el, all.indexOf(el) < all.indexOf(over) ? over.nextSibling : over); }, el); follow(); }
      });
      var drop = function (e) {
        if (!held || held.id !== e.pointerId) return;
        clearTimeout(held.timer);
        if (held.up) {
          var from = el.style.translate; el.style.translate = ''; el.classList.remove('is-lifted'); grid.classList.remove('is-sorting');
          if (!still && el.animate) el.animate([{ translate: from }, { translate: '0 0' }], { duration: 260, easing: 'cubic-bezier(0.2, 0.8, 0.2, 1)' });
        }
        held = null;
      };
      el.addEventListener('pointerup', drop);
      el.addEventListener('pointercancel', drop);
      el.addEventListener('click', function () { if (!moved) press(el); moved = false; });
      el.addEventListener('contextmenu', function (e) { if (held) e.preventDefault(); });
    };
    // A finger that has picked a button up doesn't scroll the page.
    grid.addEventListener('touchmove', function (e) { if (held && held.up && e.cancelable) e.preventDefault(); }, { passive: false });
    [1, 2, 3].forEach(function () { var slot = document.createElement('span'); slot.className = 'slot'; grid.appendChild(slot); });
    $$('.dk', grid).forEach(ready);
    $$('.dk-song', grid).forEach(function (el) { el.classList.add('is-playing'); });

    var added = {}, used = false;
    var add = function (b) {
      var id = b.getAttribute('data-add');
      if (b.classList.contains('is-busy')) return Promise.resolve();
      if (added[id]) {
        var old = added[id]; added[id] = null; b.classList.remove('is-added');
        glide(function () { var slot = document.createElement('span'); slot.className = 'slot'; old.remove(); grid.appendChild(slot); });
        return Promise.resolve();
      }
      b.classList.add('is-busy');
      return wait(still ? 0 : 700).then(function () {
        var el = $('[data-dk="' + id + '"]', more.content).cloneNode(true), slot = $('.slot', grid);
        ready(el); el.classList.add('is-new'); added[id] = el;
        glide(function () { grid.insertBefore(el, slot); slot.remove(); });
        b.classList.remove('is-busy'); b.classList.add('is-added');
      });
    };
    $$('.say', deck).forEach(function (b) { b.addEventListener('click', function () { used = true; add(b); }); });
    var seen = still;
    watch($('.says', deck), function (on) {
      if (!on || seen) return;
      seen = true;
      wait(1100).then(function () { if (used) return; var b = $('.say', deck); b.classList.add('tapped'); return wait(180).then(function () { b.classList.remove('tapped'); if (!used) add(b); }); });
    }, 0.9);
    watch(deck, function (on) { deck.classList.toggle('is-away', !on); });
  })();

  /* --- Webcam ---------------------------------------------------------------------------
     The PC asks, the phone answers. Moving the phone moves the picture. */
  var cam = $('.cam');
  if (cam) (function () {
    var phone = $('.cam-phone', cam), me = $('.call-me', cam), P = { x: 0, y: 0 }, V = { x: 0, y: 0 }, base = null, used = false, away = true, ticking = false, t0 = 0;
    var set = function (to) {
      var inside = $('.cam-screen', cam).contains(document.activeElement);
      cam.setAttribute('data-cam', to);
      if (to === 'front') document.dispatchEvent(new CustomEvent('em:mom'));
      if (inside) { var b = $(to === 'ask' ? '.cam-ask .btn' : to === 'off' ? '.cam-idle .btn' : '.cam-on .btn', cam); if (b) b.focus({ preventScroll: true }); }
      kick();
    };
    $$('[data-cam-to]', cam).forEach(function (b) { b.addEventListener('click', function () { used = true; set(b.getAttribute('data-cam-to')); }); });
    var on = function () { return /front|back/.test(cam.getAttribute('data-cam')); };
    var place = function () { phone.style.transform = P.x || P.y ? 'translate(' + P.x.toFixed(1) + 'px,' + P.y.toFixed(1) + 'px) rotate(' + (P.x * 0.03).toFixed(2) + 'deg)' : ''; };
    // The picture follows the phone a little late, and a held phone is never quite still.
    var tick = function (now) {
      if (away || !on()) { ticking = false; return; }
      t0 = t0 || now;
      var s = (now - t0) / 1000, r = phone.offsetWidth || 1;
      var x = clamp(-P.x / r * 14, -6.5, 6.5) + Math.sin(s * 0.9) * 0.5, y = clamp(-P.y / r * 14, -9.5, 9.5) + Math.sin(s * 1.3 + 1) * 0.55;
      V.x = mix(V.x, x, 0.16); V.y = mix(V.y, y, 0.16);
      me.style.setProperty('--ax', V.x.toFixed(2)); me.style.setProperty('--ay', V.y.toFixed(2));
      requestAnimationFrame(tick);
    };
    var kick = function () { if (!ticking && !still) { ticking = true; requestAnimationFrame(tick); } else if (still) { me.style.setProperty('--ax', clamp(-P.x / phone.offsetWidth * 14, -6.5, 6.5)); me.style.setProperty('--ay', clamp(-P.y / phone.offsetWidth * 14, -9.5, 9.5)); } };
    phone.addEventListener('pointerdown', function (e) {
      if (e.button || e.target.closest('button')) return;
      base = { id: e.pointerId, x: e.clientX - P.x, y: e.clientY - P.y }; used = true;
      try { phone.setPointerCapture(e.pointerId); } catch (err) {}
      phone.classList.add('is-held');
    });
    phone.addEventListener('pointermove', function (e) {
      if (!base || e.pointerId !== base.id) return;
      P.x = clamp(e.clientX - base.x, -150, 60); P.y = clamp(e.clientY - base.y, -70, 90); place(); kick();
      if (on()) phone.classList.add('was-tried');
    });
    ['pointerup', 'pointercancel'].forEach(function (n) {
      phone.addEventListener(n, function (e) {
        if (!base || e.pointerId !== base.id) return;
        base = null; phone.classList.remove('is-held');
        var x = P.x, y = P.y;
        tween(500, function (t) { var q = 1 - Math.pow(1 - t, 3); P.x = mix(x, 0, q); P.y = mix(y, 0, q); if (t === 1) P.x = P.y = 0; place(); kick(); }, function () { return !!base; });
      });
    });
    watch(cam, function (v) { away = !v; if (v) kick(); });
    if (still) return;
    set('ask');
    var seen = false;
    watch(phone, function (v) {
      if (!v || seen) return;
      seen = true;
      wait(1500).then(function () {
        if (used) return;
        var b = $('[data-cam-to="front"]', cam); b.classList.add('tapped');
        return wait(220).then(function () { b.classList.remove('tapped'); if (!used) set('front'); });
      });
    }, 0.6);
  })();

  /* --- Controls on the iPad ---------------------------------------------------- */
  var ctl = $('.ctl');
  if (ctl) (function () {
    var viewEl = $('.tab-view', ctl), panel = $('.panel', ctl), busy = false, timer = 0, inView = false;
    var OTHER = { right: 'left', left: 'right', side: 'up', up: 'side', ipad: 'pc', pc: 'ipad' };
    var set = function (what, to) {
      if (ctl.getAttribute('data-' + what) === to) return;
      ctl.setAttribute('data-' + what, to);
      $$('[data-set="' + what + '"]', panel).forEach(function (b) { b.setAttribute('aria-pressed', b.getAttribute('data-to') === to ? 'true' : 'false'); });
      if (what === 'turn') { viewEl.classList.remove('swap'); void viewEl.offsetWidth; viewEl.classList.add('swap'); }
      if (what === 'sound' && to === 'ipad') { ctl.classList.remove('sings'); void ctl.offsetWidth; ctl.classList.add('sings'); }
    };
    var press = function (b) {
      if (b.hasAttribute('data-flip')) { var what = b.getAttribute('data-flip'); set(what, OTHER[ctl.getAttribute('data-' + what)]); }
      else set(b.getAttribute('data-set'), b.getAttribute('data-to'));
    };
    panel.addEventListener('click', function (e) {
      var b = e.target.closest('button');
      if (b) { busy = true; clearTimeout(timer); press(b); }
    });
    // Until someone does, it shows what each one does.
    var TOUR = ['[data-set="text"][data-to="3"]', '[data-flip="turn"]', '[data-set="text"][data-to="2"]', '[data-set="mode"][data-to="tablet"]', '[data-flip="turn"]', '[data-flip="side"]', '[data-set="mode"][data-to="deck"]', '[data-set="mode"][data-to="second"]', '[data-flip="sound"]', '[data-flip="side"]', '[data-flip="sound"]'];
    var step = 0;
    var tour = function () {
      clearTimeout(timer);
      if (busy || still || !inView) return;
      timer = setTimeout(function () {
        if (busy || !inView) return;
        var b = $(TOUR[step++ % TOUR.length], panel), tile = b.closest('.tile') || b;
        tile.classList.add('tapped');
        setTimeout(function () { tile.classList.remove('tapped'); if (!busy) press(b); tour(); }, 170);
      }, step ? 1900 : 1400);
    };
    panel.addEventListener('pointerenter', function () { busy = true; clearTimeout(timer); });
    panel.addEventListener('focusin', function () { busy = true; clearTimeout(timer); });
    watch($('.ctl-stage', ctl), function (on) { inView = on; if (on) tour(); else clearTimeout(timer); }, 0.45);
  })();

  /* --- Fix it --------------------------------------------------------------------- */
  var fix = $('.fix');
  if (fix) (function () {
    var tabs = $$('[role="tab"]', fix), run = $('.fix-run', fix), round = 0, begun = false, chosen = false;
    var open = function (i, live) {
      var id = ++round, box = $('#' + tabs[i].getAttribute('aria-controls'));
      tabs.forEach(function (t, n) { t.setAttribute('aria-selected', n === i ? 'true' : 'false'); t.tabIndex = n === i ? 0 : -1; });
      $$('.fix-case', fix).forEach(function (c) { c.hidden = c !== box; });
      run.setAttribute('data-case', String(i + 1));
      var rows = $$('li', box), done = $('.fixed', box);
      if (!live || still) { run.classList.remove('is-broken'); run.classList.add('is-fixed'); return; }
      run.classList.add('is-broken'); run.classList.remove('is-fixed');
      rows.forEach(function (r) { r.classList.remove('run'); r.classList.add('wait'); });
      done.classList.add('wait');
      var n = 0;
      var next = function () {
        if (id !== round) return;
        if (n === rows.length) {
          done.classList.remove('wait'); run.classList.remove('is-broken'); run.classList.add('is-fixed');
          return;
        }
        rows[n].classList.remove('wait'); rows[n].classList.add('run');
        setTimeout(function () { if (id !== round) return; rows[n].classList.remove('run'); n++; setTimeout(next, 160); }, 560 + n * 130);
      };
      setTimeout(next, 420);
    };
    tabs.forEach(function (t, i) {
      t.addEventListener('click', function () { chosen = true; open(i, true); });
      t.addEventListener('keydown', function (e) {
        var to = { ArrowDown: i + 1, ArrowRight: i + 1, ArrowUp: i - 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key];
        if (to === undefined) return;
        e.preventDefault(); chosen = true; to = (to + tabs.length) % tabs.length; tabs[to].focus(); open(to, true);
      });
    });
    open(0, false);
    watch(run, function (on) { if (on && !begun) { begun = true; if (!chosen) open(0, true); } }, 0.5);
  })();

  /* --- 120: the number leaves its frames behind it ----------------------------------- */
  var speed = $('.speed');
  if (speed) (function () {
    var canvas = $('#speed-trail'), num = $('#speed-n'), ctx = null, w = 0, h = 0, font = '', x = 0, y = 0, on = false, pull = null, now = 0, ticking = false;
    var FRAMES = 16;
    var size = function () {
      var a = speed.getBoundingClientRect(), b = num.getBoundingClientRect(), css = getComputedStyle(num);
      w = a.width; h = a.height; ctx = fit(canvas, w, h);
      font = css.fontWeight + ' ' + css.fontSize + ' ' + css.fontFamily;
      ctx.font = font; ctx.letterSpacing = css.letterSpacing;
      x = b.left - a.left;
      // The baseline: where an empty box on the line comes to rest.
      var rest = document.createElement('i'); rest.style.display = 'inline-block';
      num.appendChild(rest); y = rest.getBoundingClientRect().bottom - a.top; num.removeChild(rest);
    };
    // From the page's black to lime, one flat colour a frame.
    var shade = function (t) { return 'rgb(' + Math.round(mix(10, 232, t)) + ',' + Math.round(mix(10, 255, t)) + ',' + Math.round(mix(11, 71, t)) + ')'; };
    var paint = function () {
      ctx.clearRect(0, 0, w, h);
      ctx.font = font; ctx.letterSpacing = getComputedStyle(num).letterSpacing;
      for (var i = FRAMES; i > 0; i--) {
        ctx.fillStyle = shade(Math.pow(1 - i / (FRAMES + 1), 2.1) * 0.62);
        ctx.fillText('120', x + now * i, y);
      }
    };
    var target = function () {
      if (still) return 0.014 * w;
      if (pull !== null) return pull;
      var r = speed.getBoundingClientRect(), t = clamp((window.innerHeight - r.top) / (window.innerHeight + r.height), 0, 1);
      return mix(0.3, 2.5, Math.sin(Math.PI * t)) * w / 100;
    };
    var tick = function () {
      ticking = false;
      if (!on) return;
      var to = target();
      now = still ? to : mix(now, to, 0.14);
      paint();
      if (!still && Math.abs(to - now) > 0.05) kick();
    };
    var kick = function () { if (!ticking) { ticking = true; requestAnimationFrame(tick); } };
    var ready = document.fonts && document.fonts.ready ? document.fonts.ready : Promise.resolve();
    ready.then(function () {
      size();
      watch(speed, function (v) { on = v; if (v) kick(); });
      window.addEventListener('scroll', function () { if (on) kick(); }, { passive: true });
      speed.addEventListener('pointermove', function (e) { if (still || e.pointerType === 'touch') return; pull = (e.clientX / w - 0.32) * w * 0.05; kick(); });
      speed.addEventListener('pointerleave', function () { pull = null; kick(); });
      window.addEventListener('resize', function () { size(); kick(); });
      document.addEventListener('em:language', function () { size(); kick(); });
    });
  })();

  /* --- iPhone Duo: unfold it --------------------------------------------------------- */
  var fam = $('#family');
  if (fam) (function () {
    var duo = $('.duo', fam), body = $('.duo-body', fam), open = 1, id = 0, used = false, drag = null;
    var small = window.matchMedia('(max-width: 760px)');
    // The drawing on the Mac crosses to the phone while its second half opens.
    var pose = function (v) {
      open = v; body.style.setProperty('--open', v.toFixed(4));
      var t = clamp((v - 0.42) / 0.58, 0, 1); t = t * t * (3 - 2 * t);
      fam.style.setProperty('--wx', mix(small.matches ? 500 : 505, small.matches ? 880 : 1023, t).toFixed(1));
      fam.style.setProperty('--wy', mix(232, 216, t).toFixed(1));
      fam.classList.toggle('is-open', v > 0.5);
    };
    var to = function (v, ms) {
      var mineId = ++id, from = open;
      duo.setAttribute('aria-pressed', v ? 'true' : 'false');
      return tween(ms || 900, function (t) { pose(mix(from, v, ms ? ease(t) : 1 - Math.pow(1 - t, 3))); }, function () { return mineId !== id; });
    };
    var use = function () { used = true; fam.classList.add('was-folded'); };
    pose(0);
    // Once, on arrival, it shows what it does and closes again.
    var shown = still;
    watch(duo, function (on) {
      if (!on || shown) return;
      shown = true;
      wait(500).then(function () { return !used && to(1, 1700); }).then(function (ok) { return ok && wait(1900); }).then(function () { if (!used && !drag) to(0, 1300); });
    }, 0.6);
    duo.addEventListener('pointerdown', function (e) { if (e.button) return; id++; drag = { id: e.pointerId, x: e.clientX, from: open, far: 0 }; try { duo.setPointerCapture(e.pointerId); } catch (err) {} });
    duo.addEventListener('pointermove', function (e) {
      if (!drag || e.pointerId !== drag.id) return;
      var dx = e.clientX - drag.x; drag.far = Math.max(drag.far, Math.abs(dx));
      if (drag.far > 4) { use(); pose(clamp(drag.from - dx / (duo.clientWidth * 0.85), 0, 1)); }
    });
    var up = function (e) {
      if (!drag || e.pointerId !== drag.id) return;
      var far = drag.far, from = drag.from; drag = null;
      if (far > 4 || e.type === 'pointercancel') to(open > 0.5 ? 1 : 0);
      else { use(); to(from > 0.5 ? 0 : 1); }
    };
    duo.addEventListener('pointerup', up);
    duo.addEventListener('pointercancel', up);
    duo.addEventListener('click', function (e) { if (!e.detail) { use(); to(open > 0.5 ? 0 : 1); } });
    $('.duo-hint', fam).addEventListener('click', function () { use(); to(open > 0.5 ? 0 : 1); });
    // The tower tells the visitor's time.
    var clock = $('.clock', fam);
    var tell = function () {
      var d = new Date(), m = d.getMinutes(), hr = d.getHours() % 12 + m / 60;
      $('.clock-h', clock).setAttribute('transform', 'rotate(' + hr * 30 + ')');
      $('.clock-m', clock).setAttribute('transform', 'rotate(' + m * 6 + ')');
      clock.classList.add('on');
    };
    tell(); setInterval(tell, 20000);
  })();

  /* --- Things to try ----------------------------------------------------------------
     Each picture is 1000 units wide (see --q in home.css). Each shows itself
     once when it comes into view, one after the other, then waits for a hand. */
  var toy = function (el, demo, turn) {
    var me = { touched: false, q: function () { return el.clientWidth / 1000; } }, seen = still;
    watch(el, function (on) {
      el.classList.toggle('is-away', !on);
      if (on && !seen) { seen = true; setTimeout(function () { if (!me.touched) demo(); }, 500 + (window.innerWidth > 760 ? turn * 1500 : 0)); }
    }, 0.6);
    return me;
  };
  /* Drags el: start(), move(x, y) in units from where it was, end(moved). A
     press that didn't move is a click, and so is Enter. */
  var pull = function (el, q, on) {
    var from = null, moved = false;
    el.addEventListener('pointerdown', function (e) {
      if (e.button) return;
      moved = false; from = { id: e.pointerId, x: e.clientX, y: e.clientY };
      try { el.setPointerCapture(e.pointerId); } catch (err) {}
      on.start();
    });
    el.addEventListener('pointermove', function (e) {
      if (!from || e.pointerId !== from.id) return;
      var x = (e.clientX - from.x) / q(), y = (e.clientY - from.y) / q();
      if (Math.abs(x) + Math.abs(y) > 12) moved = true;
      if (moved) on.move(x, y);
    });
    ['pointerup', 'pointercancel'].forEach(function (n) {
      el.addEventListener(n, function (e) { if (from && e.pointerId === from.id) { from = null; on.end(moved || n === 'pointercancel'); } });
    });
    el.addEventListener('click', function (e) { if (!e.detail) { on.start(); on.end(false); } });
  };

  /* USB or Wi-Fi: carry the plug to the iPad. */
  var wire = $('#wire');
  if (wire) (function () {
    var plug = $('.wire-plug', wire), path = $('.wire-cable', wire);
    var REST = { x: 556, y: 512, a: -52 }, PORT = { x: 793, y: 462, a: 0 };
    var P = { x: PORT.x, y: PORT.y, a: 0 }, base = null, id = 0, on = true;
    var me = toy(wire, function () {
      go(PORT, 1100).then(function (ok) { return ok && wait(2600); }).then(function (ok) { if (ok !== false && !me.touched) go(REST, 800); });
    }, 0);
    var draw = function () {
      var r = P.a * Math.PI / 180, sin = Math.sin(r), cos = Math.cos(r);
      var tx = P.x - sin * 96, ty = P.y + cos * 96;
      plug.style.transform = 'translate(' + P.x * me.q() + 'px,' + P.y * me.q() + 'px) rotate(' + P.a + 'deg)';
      path.setAttribute('d', 'M322 440C322 ' + (560 + (ty - 500) * 0.5) + ' ' + (tx - sin * 150 - 60) + ' ' + (ty + cos * 130) + ' ' + tx + ' ' + ty);
    };
    var set = function (v) { if (v !== on) { on = v; wire.classList.toggle('is-plugged', v); plug.setAttribute('aria-pressed', v ? 'true' : 'false'); } };
    var go = function (to, ms) {
      var mine = ++id, a = { x: P.x, y: P.y, a: P.a };
      if (to === REST) set(false);
      return tween(ms, function (t) {
        // In from below, so the plug goes in straight.
        var e = ease(t), up = to === PORT ? ease(clamp(t * 1.25 - 0.25, 0, 1)) : e;
        P.x = mix(a.x, to.x, to === PORT ? ease(clamp(t * 1.3, 0, 1)) : e); P.y = mix(a.y, to.y, up) + (to === PORT ? Math.sin(Math.PI * t) * 40 : 0); P.a = mix(a.a, to.a, ease(clamp(t * 1.3, 0, 1)));
        draw();
      }, function () { return mine !== id; }).then(function (ok) { if (ok && to === PORT) set(true); return ok; });
    };
    pull(plug, me.q, {
      start: function () { me.touched = true; id++; base = { x: P.x, y: P.y, on: on }; wire.classList.add('is-held', 'was-tried'); },
      move: function (x, y) {
        var at = { x: clamp(base.x + x, 60, 940), y: clamp(base.y + y, 90, 610) };
        // The iPad is solid.
        if (at.x > 660 && at.x < 926 && at.y < PORT.y) at.y = PORT.y;
        var far = Math.hypot(at.x - PORT.x, at.y - PORT.y);
        if (far < (on ? 84 : 56)) { P.x = PORT.x; P.y = PORT.y; P.a = 0; set(true); }
        else { P.x = at.x; P.y = at.y; P.a = REST.a * clamp((far - 60) / 260, 0, 1); set(false); }
        draw();
      },
      end: function (moved) { wire.classList.remove('is-held'); if (!moved) go(base.on ? REST : PORT, 700); else if (!on) go(REST, 600); }
    });
    $('.play-hint', wire).addEventListener('click', function () { me.touched = true; wire.classList.add('was-tried'); go(PORT, 900); });
    var again = function () { draw(); };
    if ('ResizeObserver' in window) new ResizeObserver(again).observe(wire); else window.addEventListener('resize', again);
    if (!still) { P = { x: REST.x, y: REST.y, a: REST.a }; set(false); }
    draw();
  })();

  /* Scan to pair: the iPad's camera shows what is behind it. */
  var scan = $('#scan');
  if (scan) (function () {
    var pad = $('.scan-pad', scan), view = $('.scan-view', scan);
    var REST = { x: 500, y: 655 }, CODE = { x: 500, y: 370 }, W = 430, H = 297; // the iPad, and the middle of the code
    var P = { x: REST.x, y: REST.y }, base = null, id = 0;
    var draw = function () {
      var q = me.q();
      pad.style.transform = 'translate(' + P.x * q + 'px,' + P.y * q + 'px)';
      view.style.transform = 'translate(' + -(P.x + W * 0.0353) * q + 'px,' + -(P.y + H * 0.0542) * q + 'px)';
      if (!scan.classList.contains('is-paired') && Math.hypot(P.x + W / 2 - CODE.x, P.y + H / 2 - CODE.y) < 62) scan.classList.add('is-paired');
    };
    var go = function (to, ms) {
      var mine = ++id, a = { x: P.x, y: P.y };
      return tween(ms, function (t) { t = ease(t); P.x = mix(a.x, to.x, t); P.y = mix(a.y, to.y, t); draw(); }, function () { return mine !== id; });
    };
    var demo = function () {
      scan.classList.remove('is-paired');
      return go({ x: CODE.x - W / 2, y: CODE.y - H / 2 }, 1300).then(function (ok) { return ok && wait(900); }).then(function (ok) { return ok !== false && !base && go(REST, 900); })
        // Shown on arrival, the code comes back for the visitor to scan.
        .then(function (ok) { return ok && !me.touched && wait(1600); }).then(function () { if (!me.touched) scan.classList.remove('is-paired'); });
    };
    view.appendChild($('.dv-mon', scan).cloneNode(true));
    var me = toy(scan, demo, 1);
    pull(pad, me.q, {
      start: function () { me.touched = true; id++; base = { x: P.x, y: P.y }; scan.classList.add('is-held', 'was-tried'); },
      move: function (x, y) {
        if (base.x === REST.x && base.y === REST.y && !base.fresh) { base.fresh = true; scan.classList.remove('is-paired'); }
        P.x = clamp(base.x + x, -40, 610); P.y = clamp(base.y + y, 20, 690); draw();
      },
      end: function (moved) { base = null; scan.classList.remove('is-held'); if (moved) go(REST, 700); else demo(); }
    });
    $('.play-hint', scan).addEventListener('click', function () { me.touched = true; scan.classList.add('was-tried'); demo(); });
    var again = function () { draw(); };
    if ('ResizeObserver' in window) new ResizeObserver(again).observe(scan); else window.addEventListener('resize', again);
    if (!still) scan.classList.remove('is-paired');
    draw();
  })();

  /* Back after a restart: switch the PC off and on. */
  var back = $('#back');
  if (back) (function () {
    var id = 0;
    var run = function () {
      var mine = ++id, step = function (name, ms) { return function () { if (mine !== id) return; back.setAttribute('data-power', name); return wait(ms); }; };
      Promise.resolve().then(step('off', still ? 500 : 750)).then(step('starts', still ? 900 : 1500)).then(step('pc', 850)).then(step('on', 0));
    };
    var me = toy(back, run, 2);
    $('button', back).addEventListener('click', function () { me.touched = true; run(); });
  })();

  /* A touchscreen: slide, pinch, or the arrow keys, + and -. */
  var touch = $('#touch');
  if (touch) (function () {
    var board = $('.touch-pad', touch), views = $$('.tp-in', touch), dots = $$('.finger', touch), id = 0;
    var S = { x: -0.22, y: -0.14, z: 1.5 }, hands = {}, last = null;
    var pic = $('.tp', board);
    var set = function (x, y, z) {
      z = clamp(z, 1, 3.4); S.z = z; S.x = clamp(x, 1 - z, 0); S.y = clamp(y, 1 - z, 0);
      views.forEach(function (v) { v.style.setProperty('--tx', (S.x * 100).toFixed(2) + '%'); v.style.setProperty('--ty', (S.y * 100).toFixed(2) + '%'); v.style.setProperty('--tz', S.z.toFixed(3)); });
    };
    /* Grows around a point of the picture's window (0..1). */
    var zoom = function (cx, cy, z) { z = clamp(z, 1, 3.4); var k = z / S.z; set(cx - (cx - S.x) * k, cy - (cy - S.y) * k, z); };
    var dot = function (i, x, y, on) { var r = touch.getBoundingClientRect(); dots[i].style.transform = 'translate(' + (x - r.left) + 'px,' + (y - r.top) + 'px)'; dots[i].classList.toggle('on', on); };
    var look = function () {
      var all = Object.keys(hands).map(function (k) { return hands[k]; }), r = pic.getBoundingClientRect();
      dots.forEach(function (d, i) { if (all[i]) dot(i, all[i].x, all[i].y, true); else d.classList.remove('on'); });
      if (!all.length) return null;
      var a = all[0], b = all[1] || a;
      return { n: Math.min(all.length, 2), x: ((a.x + b.x) / 2 - r.left) / r.width, y: ((a.y + b.y) / 2 - r.top) / r.height, d: Math.hypot(a.x - b.x, a.y - b.y) };
    };
    board.addEventListener('pointerdown', function (e) {
      if (e.button) return;
      me.touched = true; id++; touch.classList.add('was-tried');
      if (Object.keys(hands).length < 2) hands[e.pointerId] = { x: e.clientX, y: e.clientY };
      try { board.setPointerCapture(e.pointerId); } catch (err) {}
      last = look();
    });
    board.addEventListener('pointermove', function (e) {
      if (!hands[e.pointerId]) return;
      hands[e.pointerId] = { x: e.clientX, y: e.clientY };
      var now = look();
      if (last && now.n === last.n) { set(S.x + now.x - last.x, S.y + now.y - last.y, S.z); if (now.n === 2 && last.d > 8) zoom(now.x, now.y, S.z * now.d / last.d); }
      last = now;
    });
    ['pointerup', 'pointercancel'].forEach(function (n) { board.addEventListener(n, function (e) { delete hands[e.pointerId]; last = look(); }); });
    board.addEventListener('keydown', function (e) {
      var d = { ArrowLeft: [0.12, 0], ArrowRight: [-0.12, 0], ArrowUp: [0, 0.12], ArrowDown: [0, -0.12] }[e.key];
      if (d) set(S.x + d[0], S.y + d[1], S.z); else if (e.key === '+' || e.key === '=') zoom(0.5, 0.5, S.z * 1.25); else if (e.key === '-') zoom(0.5, 0.5, S.z / 1.25); else return;
      e.preventDefault(); me.touched = true; id++;
    });
    var me = toy(touch, function () {
      // Two fingers go apart over the clock tower, then one slides.
      var mine = ++id, off = function () { return mine !== id; }, r = pic.getBoundingClientRect(), z = S.z;
      var at = function (x, y) { r = pic.getBoundingClientRect(); return [r.left + x * r.width, r.top + y * r.height]; };
      tween(1300, function (t) { t = ease(t); var g = mix(0.05, 0.2, t), a = at(0.42 - g, 0.45 + g), b = at(0.42 + g, 0.45 - g); dot(0, a[0], a[1], true); dot(1, b[0], b[1], true); zoom(0.42, 0.45, mix(z, 2.6, t)); }, off)
        .then(function (ok) { if (ok) dots.forEach(function (d) { d.classList.remove('on'); }); return ok && wait(500); })
        .then(function (ok) { if (ok === false || off()) return; var x = S.x, y = S.y; return tween(1200, function (t) { t = ease(t); var p = at(mix(0.7, 0.35, t), 0.6); dot(0, p[0], p[1], true); set(x - 0.35 * t, y, S.z); }, off); })
        .then(function (ok) { if (ok) dots[0].classList.remove('on'); });
    }, 3);
    $('.play-hint', touch).addEventListener('click', function () { touch.classList.add('was-tried'); zoom(0.5, 0.5, S.z > 2.4 ? 1 : 2.8); });
    set(S.x, S.y, S.z);
  })();

  /* Private: pull the line across. On its right is what the Wi-Fi carries. */
  var priv = $('#private');
  if (priv) (function () {
    var line = $('.cut', priv), canvas = $('.snow', priv), ctx = canvas.getContext('2d'), cut = 50, id = 0, held = null, visible = false, timer = 0, labels = $$('.see', priv);
    var W = 240, H = 134; canvas.width = W; canvas.height = H;
    var set = function (v) {
      cut = clamp(v, 0, 100); priv.style.setProperty('--cut', cut.toFixed(2) + '%'); line.setAttribute('aria-valuenow', String(Math.round(cut)));
      // A label goes when its side has no room for it.
      var w = priv.clientWidth, at = w * cut / 100;
      priv.classList.toggle('hide-you', at < labels[0].offsetWidth + 24); priv.classList.toggle('hide-them', w - at < labels[1].offsetWidth + 24);
    };
    // New numbers every time, as in the real thing: nothing in it repeats.
    var data = ctx.createImageData(W, H), words = new Uint32Array(data.data.buffer), rnd = new Uint32Array(W * H / 4);
    var noise = function () {
      for (var i = 0; i < rnd.length; i += 8192) crypto.getRandomValues(rnd.subarray(i, i + 8192));
      var b = new Uint8Array(rnd.buffer);
      for (var j = 0; j < words.length; j++) { var n = b[j]; words[j] = n > 250 ? 0xff47ffe8 : 0xff000000 | ((n >> 2) + 18) * 0x010101; }
      ctx.putImageData(data, 0, 0);
    };
    var run = function () { clearTimeout(timer); if (!visible || still) return; noise(); timer = setTimeout(run, 90); };
    var me = toy(priv, function () {
      var mine = ++id, off = function () { return mine !== id; };
      tween(900, function (t) { set(mix(50, 78, ease(t))); }, off).then(function (ok) { return ok && tween(1300, function (t) { set(mix(78, 30, ease(t))); }, off); }).then(function (ok) { return ok && tween(800, function (t) { set(mix(30, 52, ease(t))); }, off); });
    }, 4);
    var to = function (e) { var r = priv.getBoundingClientRect(); set((e.clientX - r.left) / r.width * 100); };
    priv.addEventListener('pointerdown', function (e) { if (e.button) return; me.touched = true; id++; held = e.pointerId; try { priv.setPointerCapture(e.pointerId); } catch (err) {} if (e.pointerType === 'mouse' || e.target.closest('.cut')) to(e); });
    priv.addEventListener('pointermove', function (e) { if (e.pointerId === held) to(e); });
    ['pointerup', 'pointercancel'].forEach(function (n) { priv.addEventListener(n, function () { held = null; }); });
    line.addEventListener('keydown', function (e) {
      var d = { ArrowLeft: -6, ArrowDown: -6, ArrowRight: 6, ArrowUp: 6, Home: -100, End: 100 }[e.key];
      if (d) { e.preventDefault(); me.touched = true; id++; set(cut + d); }
    });
    noise(); set(50);
    watch(priv, function (on) { visible = on; run(); });
  })();

  /* --- Get it ---------------------------------------------------------------------------------- */
  var get = $('.get');
  if (get) $$('input', get).forEach(function (input) {
    var apply = function () { if (input.checked) get.setAttribute('data-' + input.name, input.value); };
    input.addEventListener('change', apply); apply();
  });
})();
