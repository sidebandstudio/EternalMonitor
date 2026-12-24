/* The Beta's night sky on download.html. script.js loads this the first time
   someone goes for the Beta, so Stable never pays for it.

   Night spreads out from the Beta button, each star flares as it arrives, and
   the moon comes up from behind the picker. It is the moon as it is tonight:
   drag it and the days go by. Click the sky for a shooting star.

   Drawn with WebGL into .night-sky, which keeps a plain gradient for browsers
   without it. Rests while out of view, in a hidden tab, or after a minute with
   nobody there; with reduced motion it is a still. */
(function () {
  'use strict';

  var root = document.documentElement, sky = document.querySelector('.night-sky');
  var button = document.querySelector('[data-channel="beta"]'), pick = document.getElementById('pick');
  var here = document.currentScript.src, canvas = document.createElement('canvas');
  var gl = canvas.getContext('webgl', { antialias: false, powerPreference: 'low-power' });
  if (!gl) { sky.classList.add('no-gl'); return; }

  // ---- Shaders. Positions are CSS pixels from the sky's top left corner. ----
  var HEAD = 'precision highp float; uniform vec2 uSize; uniform float uDpr, uTime, uWave; uniform vec2 uFrom, uMoon; uniform float uMoonR;\n';
  var FULL = 'attribute vec2 a; void main() { gl_Position = vec4(a, 0., 1.); }';
  // Thin cloud (r) and one slow noise (g), at a quarter of the size.
  var CLOUD = HEAD + [
    'uniform vec2 uGrid;',
    'float h(vec2 p) { vec3 q = fract(p.xyx * .1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }',
    'float n(vec2 p) { vec2 i = floor(p), f = fract(p); f = f * f * (3. - 2. * f);',
    '  return mix(mix(h(i), h(i + vec2(1, 0)), f.x), mix(h(i + vec2(0, 1)), h(i + 1.), f.x), f.y); }',
    'float fbm(vec2 p) { float s = 0., a = .5; for (int i = 0; i < 5; i++) { s += a * n(p); p = mat2(1.6, 1.2, -1.2, 1.6) * p + 7.; a *= .5; } return s; }',
    'void main() {',
    '  vec2 p = vec2(gl_FragCoord.x, uGrid.y - gl_FragCoord.y) / uGrid * uSize;',
    '  vec2 u = p / vec2(560., 190.) + vec2(uTime * .011, 0.);',
    '  float w = fbm(u * .8 + vec2(3.1, uTime * .006));',
    '  float d = fbm(u * 1.5 + vec2(w * 1.9, w * .7));',
    '  gl_FragColor = vec4(smoothstep(.47, .86, d), fbm(p / 340. + 19.), 0., 1.);',
    '}'].join('\n');
  var SKY = HEAD + [
    'uniform float uLit, uHigh, uFlash, uHasMoon; uniform vec3 uSun; uniform vec4 uStreak; uniform float uStreakOn;',
    'uniform sampler2D uCloud, uFace;',
    'float h(vec2 p) { vec3 q = fract(p.xyx * .1031); q += dot(q, q.yzx + 33.33); return fract((q.x + q.y) * q.z); }',
    'float face(vec2 m, float k) { return texture2D(uFace, vec2((clamp(m.x * .5 + .5, .006, .994) + k) / 3., m.y * .5 + .5)).r; }',
    'void main() {',
    '  vec2 p = vec2(gl_FragCoord.x, uSize.y * uDpr - gl_FragCoord.y) / uDpr, q = p / uSize;',
    '  vec2 c = texture2D(uCloud, vec2(q.x, 1. - q.y)).rg;',
    '  float night = smoothstep(0., 1., (uWave - distance(p, uFrom) + (c.g - .5) * 420.) / 300.);',
    '  if (night <= 0.) { gl_FragColor = vec4(0.); return; }',
    '  vec3 col = mix(vec3(.022, .028, .092), vec3(.052, .068, .235), smoothstep(0., .42, q.y));',
    '  col = mix(col, vec3(.105, .098, .335), smoothstep(.25, .75, q.y));',
    '  col += vec3(.085, .02, .15) * smoothstep(.45, 1., q.x) * smoothstep(.15, .6, q.y) * c.g * 1.5;',
    '  col += vec3(0., .035, .12) * smoothstep(.5, 0., q.x) * smoothstep(.1, .6, q.y) * c.g * 1.5;',
    '  float d = distance(p, uMoon) / uMoonR, out_ = max(d - 1., 0.);',
    '  vec3 warm = mix(vec3(1., .62, .34), vec3(.60, .70, 1.), uHigh);',
    '  float glow = (exp(-out_ * 5.) * .3 + exp(-out_ * 1.1) * .2 + exp(-out_ * .3) * .1) * uLit;',
    '  col += warm * glow;',
    '  float cloud = c.r * smoothstep(1., .55, q.y);',
    '  col = mix(col, vec3(.085, .1, .3) + warm * glow * 1.5, cloud * .42);',
    '  if (d < 1.03 && uHasMoon > 0.) {',
    '    vec2 m = (p - uMoon) / uMoonR; float r = min(length(m), .999), e = .35 / (uMoonR * uDpr);',
    '    float tone = (face(m + vec2(e, e), 0.) + face(m + vec2(-e, e), 0.) + face(m + vec2(e, -e), 0.) + face(m - vec2(e, e), 0.)) * .25;',
    '    vec3 nrm = normalize(vec3(m + vec2(face(m, 1.) - .5, .5 - face(m, 2.)) * 1.7 * smoothstep(1., .72, r), sqrt(1. - r * r)));',
    // Moon dust throws light straight back, so a full moon is as bright at its edge.
    '    float sun = max(dot(nrm, uSun), 0.), light = min(sun * 1.9 / (sun + max(nrm.z, .06)), 1.12);',
    '    vec3 ground = mix(vec3(.47, .51, .65), vec3(1.04, 1.03, 1.), pow(tone, .8));',
    '    vec3 disc = ground * mix(vec3(1., .76, .52), vec3(1.), uHigh) * light + ground * vec3(.035, .045, .085);',
    '    float inside = smoothstep(1. + 1.2 / (uMoonR * uDpr), 1. - 1.2 / (uMoonR * uDpr), length(m)) * uHasMoon;',
    '    col = mix(col, disc + col * .6 * (1. - min(light, 1.)), inside * (1. - cloud * .16));',
    '  }',
    '  if (uStreakOn > 0.) {',
    '    vec2 ab = uStreak.zw - uStreak.xy, ap = p - uStreak.xy; float t = clamp(dot(ap, ab) / max(dot(ab, ab), 1.), 0., 1.);',
    '    float s = distance(ap, ab * t);',
    '    col += vec3(.86, .9, 1.) * uStreakOn * (exp(-s * s / (.5 + t * 1.6)) * t * t + exp(-dot(p - uStreak.zw, p - uStreak.zw) / 26.) * .8);',
    '  }',
    '  col += vec3(.30, .38, .95) * night * (1. - night) * uFlash;',
    '  col += (h(gl_FragCoord.xy) - .5) / 160.;',
    '  float a = night * smoothstep(1., .5, q.y);',
    '  gl_FragColor = vec4(col * a, a);',
    '}'].join('\n');
  var STAR_V = HEAD + [
    'attribute vec4 a; attribute vec2 b; varying vec3 vTint; varying float vOn, vBig; uniform vec2 uLook;',
    'void main() {',
    '  vec2 p = a.xy + uLook * a.z * 5.;',
    '  float since = (uWave - distance(p, uFrom)) / 420.;',
    '  vOn = a.w * smoothstep(0., .35, since) * (1. + 2.6 * exp(-max(since, 0.) * 1.7)) * smoothstep(1., .45, p.y / uSize.y);',
    '  vOn *= .74 + .26 * sin(uTime * (.5 + b.x * 1.7) + b.x * 40.);',
    '  vOn *= smoothstep(1., 3.4, distance(p, uMoon) / uMoonR);',
    '  vBig = smoothstep(.62, 1., a.w);',
    '  vTint = mix(vec3(1., .87, .74), vec3(.76, .84, 1.), b.y);',
    '  gl_Position = vec4(p / uSize * vec2(2., -2.) + vec2(-1., 1.), 0., 1.);',
    '  gl_PointSize = (3.4 + a.z * 2.6 + vBig * 15.) * uDpr;',
    '}'].join('\n');
  var STAR_F = 'precision mediump float; varying vec3 vTint; varying float vOn, vBig;' +
    'void main() { float d = length(gl_PointCoord - .5) * 2.; float s = exp(-d * d * mix(7., 90., vBig)) + exp(-d * 5.) * .3 * vBig; gl_FragColor = vec4(vTint, .6) * s * vOn * step(d, 1.); }';

  var build = function (vs, fs) {
    var p = gl.createProgram();
    [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]].forEach(function (s) {
      var o = gl.createShader(s[0]); gl.shaderSource(o, s[1]); gl.compileShader(o); gl.attachShader(p, o);
    });
    gl.linkProgram(p);
    var at = {}, set = {
      p: p,
      at: function (n) { return n in at ? at[n] : (at[n] = gl.getAttribLocation(p, n)); },
      u: function (n) { return n in at ? at[n] : (at[n] = gl.getUniformLocation(p, n)); }
    };
    return gl.getProgramParameter(p, gl.LINK_STATUS) ? set : null;
  };
  var clouds = build(FULL, CLOUD), air = build(FULL, SKY), stars = build(STAR_V, STAR_F);
  if (!clouds || !air || !stars) { sky.classList.add('no-gl'); return; }

  var quad = gl.createBuffer(), field = gl.createBuffer(), count = 0;
  gl.bindBuffer(gl.ARRAY_BUFFER, quad);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  var texture = function () {
    var t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
    [[gl.TEXTURE_MIN_FILTER, gl.LINEAR], [gl.TEXTURE_MAG_FILTER, gl.LINEAR], [gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE], [gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE]]
      .forEach(function (o) { gl.texParameteri(gl.TEXTURE_2D, o[0], o[1]); });
    return t;
  };
  var cloudMap = texture(), cloudBuffer = gl.createFramebuffer(), grid = [1, 1];
  var faceMap = texture(), hasFace = 0;
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, 1, 1, 0, gl.RGB, gl.UNSIGNED_BYTE, new Uint8Array(3));
  // The near side from NASA's CGI Moon Kit (public domain): brightness, then the
  // ground's slope across and down, side by side.
  var img = new Image();
  img.onload = function () {
    gl.bindTexture(gl.TEXTURE_2D, faceMap);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, img);
    hasFace = 1; rise(); wake();
  };
  img.src = new URL('assets/night/moon.webp', here).href;

  // ---- What moves, each from wherever it is now. ----
  var still = window.matchMedia('(prefers-reduced-motion: reduce)');
  var out3 = function (t) { return 1 - Math.pow(1 - t, 3); };
  var inOut = function (t) { return t < 0.5 ? 2 * t * t : 1 - Math.pow(2 - 2 * t, 2) / 2; };
  var Move = function (v) { this.v = this.a = this.b = v; this.t0 = 0; this.ms = 0; };
  Move.prototype.to = function (b, ms, wait, ease) {
    this.a = this.v; this.b = b; this.ms = still.matches ? 0 : ms; this.t0 = performance.now() + (still.matches ? 0 : wait || 0); this.ease = ease || out3;
    if (!this.ms) this.v = b;
  };
  Move.prototype.at = function (now) {
    if (this.v !== this.b || now < this.t0 + this.ms) {
      var t = this.ms ? Math.min(Math.max((now - this.t0) / this.ms, 0), 1) : 1;
      this.v = t === 1 ? this.b : this.a + (this.b - this.a) * this.ease(t);
    }
    return this.v;
  };
  Move.prototype.busy = function (now) { return this.v !== this.b || now < this.t0 + this.ms; };
  var wave = new Move(0), up = new Move(0), days = new Move(0);

  // ---- Where everything stands. ----
  var W = 0, H = 0, dpr = 1, from = [0, 0], reach = 1, moon = { x: 0, y: 0, r: 50 }, rest = { x: 0, y: 0, r: 50 }, low = 0;
  var hold = document.createElement('div'), date = document.createElement('span');
  hold.className = 'moon-hold'; date.className = 'moon-date';
  hold.setAttribute('aria-hidden', 'true');
  hold.appendChild(date); document.body.appendChild(hold);

  var rand = function (seed) { return function () { seed = (seed * 16807) % 2147483647; return seed / 2147483647; }; };
  var layout = function () {
    var box = sky.getBoundingClientRect();
    var place = function (r) { return { l: r.left - box.left, r: r.right - box.left, t: r.top - box.top, b: r.bottom - box.top }; };
    W = box.width; H = box.height; if (!W) return;
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    var w = Math.round(W * dpr), h = Math.round(H * dpr);
    if (canvas.width !== w || canvas.height !== h) {
      canvas.width = w; canvas.height = h;
      grid = [Math.ceil(W / 4), Math.ceil(H / 4)];
      gl.bindTexture(gl.TEXTURE_2D, cloudMap);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, grid[0], grid[1], 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      gl.bindFramebuffer(gl.FRAMEBUFFER, cloudBuffer);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, cloudMap, 0);
    }
    var b = place(button.getBoundingClientRect());
    from = [(b.l + b.r) / 2, (b.t + b.b) / 2];
    reach = Math.hypot(Math.max(from[0], W - from[0]), H) + 520;
    low = place(pick.getBoundingClientRect()).t;

    // The words, line by line: no star behind them, and the moon beside them.
    var words = [], top = place(document.querySelector('.page-head').getBoundingClientRect()).t;
    document.querySelectorAll('.page-head h1, .page-head .lead, .channel-switch, .beta-note' + (window.scrollY < 8 ? ', .nav a' : '')).forEach(function (el) {
      var range = document.createRange(); range.selectNodeContents(el);
      [].forEach.call(range.getClientRects(), function (r) { if (r.width) words.push(place(r)); });
    });
    var clear = function (x, y, gap) { return words.every(function (r) { return x < r.l - gap || x > r.r + gap || y < r.t - gap || y > r.b + gap; }); };
    var inner = document.querySelector('.page-head .container').getBoundingClientRect(), css = getComputedStyle(document.querySelector('.page-head .container'));
    var rtl = root.dir === 'rtl', edge = rtl ? inner.left - box.left + parseFloat(css.paddingLeft) : inner.right - box.left - parseFloat(css.paddingRight);
    rest = null;
    for (var r = Math.min(80, 34 + W * 0.034); r >= 24 && !rest; r -= 4) {
      for (var y = top + r + 14; y + r < low - 14 && !rest; y += 6) {
        var x = edge + (rtl ? 1 : -1) * (r + (W > 1100 ? 44 : 0));
        var hit = words.some(function (o) { var dx = Math.max(o.l - x, 0, x - o.r), dy = Math.max(o.t - y, 0, y - o.b); return Math.hypot(dx, dy) < r + 14; });
        if (!hit) rest = { x: x, y: y, r: r };
      }
    }
    rest = rest || { x: edge - 24, y: top + 34, r: 24 };
    // Let it hang a little lower when there is room.
    if (W > 1100) for (var k = 0; k < 6; k++) { var ny = rest.y + 6; if (ny + rest.r > low - 60 || !words.every(function (o) { return Math.hypot(Math.max(o.l - rest.x, 0, rest.x - o.r), Math.max(o.t - ny, 0, ny - o.b)) > rest.r + 22; })) break; rest.y = ny; }

    var next = rand(20261224), data = [], n = Math.round(W * H / 3000);
    for (var i = 0; i < n * 2; i++) {
      var sx = next() * W, sy = next() * H, dim = i >= n;
      // Half of them, the faint ones, gather along a band across the sky.
      if (dim) sy = H * (0.62 - 0.5 * sx / W) + (next() + next() + next() - 1.5) * H * 0.24;
      var mag = Math.pow(next(), dim ? 3 : 4.5), depth = next();
      if (!clear(sx, sy, 7)) { next(); next(); continue; }
      data.push(sx, sy, depth, (dim ? 0.12 : 0.2) + mag * (dim ? 0.35 : 0.8), next(), next());
    }
    count = data.length / 6;
    gl.bindBuffer(gl.ARRAY_BUFFER, field);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(data), gl.STATIC_DRAW);
    hold.style.cssText = 'left:' + (box.left + window.scrollX + rest.x - rest.r) + 'px;top:' + (box.top + window.scrollY + rest.y - rest.r) + 'px;width:' + rest.r * 2 + 'px;height:' + rest.r * 2 + 'px';
  };

  // ---- The moon's age, from a new moon on 6 January 2000 and the average month. ----
  var MONTH = 29.530588853, NEW = Date.UTC(2000, 0, 6, 18, 14);
  var phase = function (d) {
    var f = (((Date.now() - NEW) / 864e5 + d) / MONTH) % 1;
    return f;
  };

  // ---- Drawing. ----
  var look = [0, 0], want = [0, 0], streak = null;
  var shared = function (g, now) {
    gl.useProgram(g.p);
    gl.uniform2f(g.u('uSize'), W, H); gl.uniform1f(g.u('uDpr'), dpr); gl.uniform1f(g.u('uTime'), still.matches ? 40 : now / 1000 % 3600);
    gl.uniform1f(g.u('uWave'), wave.v * reach - 220 * (1 - wave.v)); gl.uniform2f(g.u('uFrom'), from[0], from[1]);
    gl.uniform2f(g.u('uMoon'), moon.x, moon.y); gl.uniform1f(g.u('uMoonR'), moon.r);
  };
  var fill = function (g) {
    gl.bindBuffer(gl.ARRAY_BUFFER, quad); gl.enableVertexAttribArray(g.at('a')); gl.vertexAttribPointer(g.at('a'), 2, gl.FLOAT, false, 0, 0);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };
  var draw = function (now) {
    wave.at(now); up.at(now); days.at(now);
    look[0] += (want[0] - look[0]) * 0.06; look[1] += (want[1] - look[1]) * 0.06;
    var u = up.v, side = root.dir === 'rtl' ? -1 : 1;
    // Up fast and level later, so it climbs along a curve.
    moon.r = rest.r;
    moon.x = rest.x - side * Math.pow(1 - u, 1.6) * Math.min(W * 0.16, 220) + look[0] * 3;
    moon.y = low + rest.r * 1.3 + (rest.y - low - rest.r * 1.3) * u + look[1] * 3;
    var f = phase(days.v) * 2 * Math.PI, lit = (1 - Math.cos(f)) / 2;

    gl.disable(gl.BLEND);
    gl.bindFramebuffer(gl.FRAMEBUFFER, cloudBuffer); gl.viewport(0, 0, grid[0], grid[1]);
    shared(clouds, now); gl.uniform2f(clouds.u('uGrid'), grid[0], grid[1]); fill(clouds);

    gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.viewport(0, 0, canvas.width, canvas.height);
    shared(air, now);
    gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, faceMap); gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, cloudMap);
    gl.uniform1i(air.u('uCloud'), 0); gl.uniform1i(air.u('uFace'), 1);
    gl.uniform1f(air.u('uLit'), (0.22 + 0.78 * lit) * Math.min(1, u * 1.6) * hasFace); gl.uniform1f(air.u('uHigh'), Math.pow(u, 2.2)); gl.uniform1f(air.u('uHasMoon'), hasFace);
    gl.uniform3f(air.u('uSun'), Math.sin(f), 0, -Math.cos(f));
    gl.uniform1f(air.u('uFlash'), wave.busy(now) ? 1.5 : 0);
    var on = 0;
    if (streak) {
      var t = (now - streak.t) / streak.ms;
      if (t >= 1) streak = null;
      else {
        var d = out3(Math.max(t, 0)) * streak.go, tail = Math.max(0, d - streak.len * Math.sin(Math.PI * Math.min(t * 1.15 + 0.05, 1)));
        gl.uniform4f(air.u('uStreak'), streak.x + streak.dx * tail, streak.y + streak.dy * tail, streak.x + streak.dx * d, streak.y + streak.dy * d);
        on = Math.min(1, t * 12) * Math.pow(1 - Math.max(t, 0), 0.8) * (t < 0 ? 0 : 1);
      }
    }
    gl.uniform1f(air.u('uStreakOn'), on);
    fill(air);

    gl.enable(gl.BLEND); gl.blendFunc(gl.ONE, gl.ONE);
    shared(stars, now); gl.uniform2f(stars.u('uLook'), look[0], look[1]);
    gl.bindBuffer(gl.ARRAY_BUFFER, field);
    gl.enableVertexAttribArray(stars.at('a')); gl.vertexAttribPointer(stars.at('a'), 4, gl.FLOAT, false, 24, 0);
    gl.enableVertexAttribArray(stars.at('b')); gl.vertexAttribPointer(stars.at('b'), 2, gl.FLOAT, false, 24, 16);
    gl.drawArrays(gl.POINTS, 0, count);
    gl.disableVertexAttribArray(stars.at('b'));
  };

  // At the top of the page the sky goes on behind the bar.
  var bar = function () { root.classList.toggle('sky-top', beta && window.scrollY < 8); };

  // ---- The clock: every frame while something moves, half as often at rest. ----
  var frame = 0, last = 0, seen = performance.now(), inView = true, beta = false, nextStreak = 0;
  // From x, y, or through it for someone's click.
  var shoot = function (x, y, dir, through) {
    var a = through ? 0.2 : 0.28 + Math.random() * 0.2, go = Math.min(W * 0.5, 420) + Math.random() * 160;
    if (through) { x -= dir * Math.cos(a) * go * 0.45; y -= Math.sin(a) * go * 0.45; }
    streak = { x: x, y: y, dx: dir * Math.cos(a), dy: Math.sin(a), go: go, len: go * 0.5, ms: 950 + Math.random() * 350, t: performance.now() };
  };
  var tick = function (now) {
    frame = 0;
    if (!inView || document.hidden) return;
    var busy = wave.busy(now) || up.busy(now) || days.busy(now) || streak || drag;
    if (!beta && !wave.busy(now) && wave.v === 0) { sky.classList.remove('is-lit'); return; }
    if (busy || now - last > 30) {
      last = now;
      if (beta && !still.matches && !streak && up.v === 1 && now > nextStreak) {
        if (nextStreak) shoot(W * (0.35 + Math.random() * 0.6), H * (0.02 + Math.random() * 0.12), -1);
        nextStreak = now + 7000 + Math.random() * 9000;
      }
      draw(now);
    }
    if (busy || (!still.matches && now - seen < 60000)) frame = requestAnimationFrame(tick);
  };
  var wake = function () { seen = performance.now(); if (!frame) frame = requestAnimationFrame(tick); };

  var rise = function () { if (beta && hasFace) up.to(1, 2100, 450, function (t) { return 1 - Math.pow(1 - t, 3.4); }); };
  var turn = function () {
    var on = root.classList.contains('channel-beta'); if (on === beta) return;
    beta = on;
    if (on) { sky.classList.add('is-lit'); layout(); wave.to(1, 1700, 0, function (t) { return 1 - Math.pow(1 - t, 2.2); }); rise(); nextStreak = performance.now() + 2300; }
    else { wave.to(0, 900, 60, inOut); up.to(0, 700, 0, inOut); days.to(0, 0); }
    hold.hidden = !on; bar();
    wake();
  };
  new MutationObserver(turn).observe(root, { attributes: true, attributeFilter: ['class'] });

  // ---- Hands on. ----
  var drag = null;
  hold.addEventListener('mousedown', function (e) { e.preventDefault(); });
  hold.addEventListener('pointerdown', function (e) {
    if (up.v < 1 || e.button) return;
    drag = { x: e.clientX, days: days.v }; hold.setPointerCapture(e.pointerId); hold.classList.add('is-held'); show(); wake();
  });
  var show = function () {
    var d = Math.round(days.v);
    date.textContent = new Intl.DateTimeFormat(root.lang || 'en', { month: 'long', day: 'numeric' }).format(Date.now() + d * 864e5);
  };
  hold.addEventListener('pointermove', function (e) {
    if (!drag) return;
    days.v = days.a = days.b = drag.days + (drag.x - e.clientX) / (rest.r * 4) * MONTH / 2; show(); wake();
  });
  var drop = function () { if (!drag) return; drag = null; hold.classList.remove('is-held'); days.to(0, 900, 250, inOut); wake(); };
  hold.addEventListener('pointerup', drop); hold.addEventListener('pointercancel', drop);
  document.addEventListener('pointerdown', function (e) {
    if (!beta || still.matches || e.button || e.target.closest('a, button, input, label, summary, nav, #pick, .moon-hold')) return;
    var box = sky.getBoundingClientRect(), x = e.clientX - box.left, y = e.clientY - box.top;
    if (y < H * 0.6 && e.target.closest('.page-head')) { shoot(x, y, x > W / 2 ? -1 : 1, true); wake(); }
  });
  document.addEventListener('pointermove', function (e) {
    if (!beta || !inView) return;
    if (e.pointerType === 'mouse' && !still.matches) want = [e.clientX / window.innerWidth - 0.5, e.clientY / window.innerHeight - 0.5].map(function (v) { return -v * 2; });
    wake();
  }, { passive: true });
  window.addEventListener('scroll', function () { if (!beta) return; bar(); if (inView) wake(); }, { passive: true });
  document.addEventListener('visibilitychange', wake);
  new IntersectionObserver(function (e) { inView = e[e.length - 1].isIntersecting; wake(); }).observe(sky);
  var relay = function () { if (beta) { layout(); wake(); } };
  new ResizeObserver(relay).observe(document.querySelector('.page-head'));
  window.addEventListener('resize', relay);
  if (document.fonts) document.fonts.ready.then(relay);
  canvas.addEventListener('webglcontextlost', function () { sky.classList.add('no-gl'); });

  sky.appendChild(canvas);
  turn();
})();
