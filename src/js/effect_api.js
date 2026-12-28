// Environnement minimal de type navigateur pour les effets (canvas 2D uniquement).
(function () {
  const G = globalThis, C = G.__c, E = G.__e;
  delete G.__c; delete G.__e;
  const BL = ["source-over", "source-in", "source-out", "source-atop", "destination-over", "destination-in", "destination-out", "destination-atop", "lighter", "copy", "xor", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light", "soft-light", "difference", "exclusion", "hue", "saturation", "color", "luminosity"];
  const noop = () => {};

  class CanvasGradient {
    constructor(p) { this.p = p.map(Number); this.o = []; this.c = []; }
    addColorStop(o, c) { this.o.push(+o); this.c.push(String(c)); }
  }
  class CanvasPattern { constructor(id) { this.id = id; } setTransform() {} }
  class DOMMatrix {
    constructor(v) { v = v && v.length === 6 ? v : [1, 0, 0, 1, 0, 0]; [this.a, this.b, this.c, this.d, this.e, this.f] = v; }
  }
  class ImageData {
    constructor(a, b, c) {
      if (typeof a === "number") { this.width = a | 0; this.height = b | 0; this.data = new Uint8ClampedArray(this.width * this.height * 4); }
      else { this.data = a; this.width = b | 0; this.height = c ? c | 0 : (a.length / 4 / b) | 0; }
    }
  }
  // Chemin enregistré, rejoué sur le contexte au moment du tracé.
  class Path2D {
    constructor(d) { this.o = []; if (d instanceof Path2D) this.o = [...d.o]; else if (d) this._svg(String(d)); }
    addPath(p) { this.o.push(...p.o); }
    _svg(d) {
      const t = d.match(/[a-z]|[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi) || [];
      const N = { m: 2, l: 2, h: 1, v: 1, c: 6, s: 4, q: 4, t: 2, a: 7, z: 0 };
      let i = 0, c = "", x = 0, y = 0, sx = 0, sy = 0, px = 0, py = 0, prev = "";
      while (i < t.length) {
        if (/[a-z]/i.test(t[i])) c = t[i++];
        const k = c.toLowerCase(), n = N[k]; if (n === undefined) { i++; continue; }
        const a = t.slice(i, i + n).map(Number); if (a.length < n || a.some(Number.isNaN)) break;
        i += n; const r = c === k ? [x, y] : [0, 0];
        const P = (j) => [a[j] + r[0], a[j + 1] + r[1]];
        if (k === "z") { this.closePath(); x = sx; y = sy; if (i < t.length && !/[a-z]/i.test(t[i])) break; }
        else if (k === "m") { [x, y] = P(0); sx = x; sy = y; this.moveTo(x, y); c = c === "m" ? "l" : "L"; }
        else if (k === "l") { [x, y] = P(0); this.lineTo(x, y); }
        else if (k === "h") { x = a[0] + r[0]; this.lineTo(x, y); }
        else if (k === "v") { y = a[0] + r[1]; this.lineTo(x, y); }
        else if (k === "c" || k === "s") {
          const o = k === "s" ? 0 : 2, p1 = k === "c" ? P(0) : /[cs]/.test(prev) ? [2 * x - px, 2 * y - py] : [x, y];
          [px, py] = P(o); [x, y] = P(o + 2); this.bezierCurveTo(...p1, px, py, x, y);
        } else if (k === "q" || k === "t") {
          const p1 = k === "q" ? P(0) : /[qt]/.test(prev) ? [2 * x - px, 2 * y - py] : [x, y];
          [px, py] = p1; [x, y] = P(k === "q" ? 2 : 0); this.quadraticCurveTo(px, py, x, y);
        } else if (k === "a") { const e = P(5); this._arc(x, y, a[0], a[1], a[2] * Math.PI / 180, !!a[3], !!a[4], e[0], e[1]); [x, y] = e; }
        prev = k;
      }
    }
    // Arc SVG (extrémités) → arc de canvas (centre), formules de l'annexe B.2.4 de la norme SVG.
    _arc(x1, y1, rx, ry, phi, large, sweep, x2, y2) {
      rx = Math.abs(rx); ry = Math.abs(ry); if (!rx || !ry) return this.lineTo(x2, y2);
      const c = Math.cos(phi), s = Math.sin(phi), dx = (x1 - x2) / 2, dy = (y1 - y2) / 2, u = c * dx + s * dy, v = c * dy - s * dx;
      const l = (u * u) / (rx * rx) + (v * v) / (ry * ry); if (l > 1) { rx *= Math.sqrt(l); ry *= Math.sqrt(l); }
      const d = rx * rx * v * v + ry * ry * u * u, k = (large === sweep ? -1 : 1) * Math.sqrt(Math.max(0, (rx * rx * ry * ry - d) / (d || 1)));
      const a = k * rx * v / ry, b = -k * ry * u / rx, cx = c * a - s * b + (x1 + x2) / 2, cy = s * a + c * b + (y1 + y2) / 2;
      this.ellipse(cx, cy, rx, ry, phi, Math.atan2((v - b) / ry, (u - a) / rx), Math.atan2((-v - b) / ry, (-u - a) / rx), !sweep);
    }
  }
  for (const f of ["moveTo", "lineTo", "bezierCurveTo", "quadraticCurveTo", "arc", "arcTo", "ellipse", "rect", "roundRect", "closePath"])
    Path2D.prototype[f] = function (...a) { this.o.push([f, a]); };
  // Bruit de Simplex (algorithme public de K. Perlin / S. Gustavson) : certains effets le chargent
  // d'ordinaire depuis un CDN, ce que Lueur ne fait jamais.
  class SimplexNoise {
    constructor(rnd) {
      const r = typeof rnd === "function" ? rnd : Math.random, p = Uint8Array.from({ length: 256 }, (_, i) => i);
      for (let i = 255; i > 0; i--) { const j = Math.floor(r() * (i + 1)); [p[i], p[j]] = [p[j], p[i]]; }
      this.p = Uint8Array.from({ length: 512 }, (_, i) => p[i & 255]);
    }
    noise2D(x, y) { return this._n([x, y]); }
    noise3D(x, y, z) { return this._n([x, y, z]); }
    noise4D(x, y, z, w) { return this._n([x, y, z, w]); }
    _n(v) {
      const n = v.length, F = (Math.sqrt(n + 1) - 1) / n, K = (1 - 1 / Math.sqrt(n + 1)) / n, s = v.reduce((a, b) => a + b, 0) * F;
      const c = v.map((q) => Math.floor(q + s)), t = c.reduce((a, b) => a + b, 0) * K, d = v.map((q, i) => q - c[i] + t);
      const o = d.map((_, i) => i).sort((a, b) => d[b] - d[a]), at = new Array(n).fill(0); let sum = 0;
      for (let k = 0; k <= n; k++) {
        if (k) at[o[k - 1]] = 1;
        let m = n === 2 ? 0.5 : 0.6; const e = d.map((q, i) => q - at[i] + k * K); for (const q of e) m -= q * q;
        if (m > 0) {
          let h = 0; for (let i = n - 1; i >= 0; i--) h = this.p[(h + c[i] + at[i]) & 255];
          let g = 0;
          if (n === 2) { const a = (h & 7) * Math.PI / 4; g = (Math.cos(a) * e[0] + Math.sin(a) * e[1]) * 1.41; }
          else { const z = h % n; e.forEach((q, i) => { if (i !== z) g += (h >> (3 + i)) & 1 ? q : -q; }); }
          m *= m; sum += m * m * g;
        }
      }
      return Math.max(-1, Math.min(1, sum * (n === 2 ? 70 : n === 3 ? 32 : 27)));
    }
  }
  class CanvasRenderingContext2D {
    constructor(cv) { this.canvas = cv; this._reset(); }
    _reset() { this._s = { f: "#000000", s: "#000000", a: 1, lw: 1, cap: "butt", join: "miter", ml: 10, gco: "source-over", font: "10px sans-serif", ta: "start", tb: "alphabetic" }; this._st = []; }
    _style(k, v) {
      const id = this.canvas._id;
      if (v instanceof CanvasGradient) C.gradient(id, k, v.p, v.o, v.c);
      else if (v instanceof CanvasPattern) C.pattern(id, k, v.id);
      else C.color(id, k, String(v));
    }
    get fillStyle() { return this._s.f; }
    set fillStyle(v) { if (v === this._s.f && typeof v === "string") return; this._s.f = v; this._style(false, v); }
    get strokeStyle() { return this._s.s; }
    set strokeStyle(v) { if (v === this._s.s && typeof v === "string") return; this._s.s = v; this._style(true, v); }
    get globalAlpha() { return this._s.a; }
    set globalAlpha(v) { v = +v; if (v >= 0 && v <= 1) { this._s.a = v; C.op(23, this.canvas._id, v); } }
    get lineWidth() { return this._s.lw; }
    set lineWidth(v) { v = +v; if (v > 0) { this._s.lw = v; C.op(24, this.canvas._id, v); } }
    get lineCap() { return this._s.cap; }
    set lineCap(v) { this._s.cap = v; C.op(25, this.canvas._id, Math.max(0, ["butt", "round", "square"].indexOf(v))); }
    get lineJoin() { return this._s.join; }
    set lineJoin(v) { this._s.join = v; C.op(26, this.canvas._id, Math.max(0, ["miter", "round", "bevel"].indexOf(v))); }
    get miterLimit() { return this._s.ml; }
    set miterLimit(v) { this._s.ml = +v; C.op(27, this.canvas._id, +v); }
    get globalCompositeOperation() { return this._s.gco; }
    set globalCompositeOperation(v) { const i = BL.indexOf(v); if (i >= 0) { this._s.gco = v; C.op(28, this.canvas._id, i); } }
    get font() { return this._s.font; }
    set font(v) { this._s.font = String(v); const m = /([\d.]+)px/.exec(v); if (m) C.op(33, this.canvas._id, +m[1]); }
    get textAlign() { return this._s.ta; }
    set textAlign(v) { this._s.ta = v; C.op(34, this.canvas._id, v === "center" ? 1 : v === "right" || v === "end" ? 2 : 0); }
    get textBaseline() { return this._s.tb; }
    set textBaseline(v) { this._s.tb = v; C.op(35, this.canvas._id, v === "middle" ? 1 : v === "top" || v === "hanging" ? 2 : v === "bottom" ? 3 : 0); }
    save() { this._st.push({ ...this._s }); C.op(0, this.canvas._id); }
    restore() { if (this._st.length) { this._s = this._st.pop(); C.op(1, this.canvas._id); } }
    setTransform(a, b, c, d, e, f) { if (a && typeof a === "object") ({ a, b, c, d, e, f } = a); C.op(2, this.canvas._id, +a, +b, +c, +d, +e, +f); }
    getTransform() { return new DOMMatrix(C.transform(this.canvas._id)); }
    transform(a, b, c, d, e, f) { C.op(3, this.canvas._id, +a, +b, +c, +d, +e, +f); }
    translate(x, y) { C.op(4, this.canvas._id, +x, +y); }
    rotate(a) { C.op(5, this.canvas._id, +a); }
    scale(x, y) { C.op(6, this.canvas._id, +x, +y); }
    resetTransform() { C.op(7, this.canvas._id); }
    beginPath() { C.op(8, this.canvas._id); }
    moveTo(x, y) { C.op(9, this.canvas._id, +x, +y); }
    lineTo(x, y) { C.op(10, this.canvas._id, +x, +y); }
    bezierCurveTo(a, b, c, d, e, f) { C.op(11, this.canvas._id, +a, +b, +c, +d, +e, +f); }
    quadraticCurveTo(a, b, c, d) { C.op(12, this.canvas._id, +a, +b, +c, +d); }
    arc(x, y, r, s, e, ccw) { C.op(13, this.canvas._id, +x, +y, +r, +s, +e, ccw ? 1 : 0); }
    arcTo(a, b, c, d, r) { C.op(32, this.canvas._id, +a, +b, +c, +d, +r); }
    ellipse(x, y, rx, ry, rot, s, e, ccw) { C.op(14, this.canvas._id, +x, +y, +rx, +ry, +rot, +s, +e, ccw ? 1 : 0); }
    rect(x, y, w, h) { C.op(15, this.canvas._id, +x, +y, +w, +h); }
    roundRect(x, y, w, h, r) {
      r = Math.min(+(Array.isArray(r) ? r[0] : r) || 0, Math.abs(w) / 2, Math.abs(h) / 2);
      this.moveTo(x + r, y); this.arcTo(x + w, y, x + w, y + h, r); this.arcTo(x + w, y + h, x, y + h, r);
      this.arcTo(x, y + h, x, y, r); this.arcTo(x, y, x + w, y, r); this.closePath();
    }
    closePath() { C.op(16, this.canvas._id); }
    _path(p) { if (p instanceof Path2D) { this.beginPath(); for (const [f, a] of p.o) this[f](...a); return true; } return false; }
    fill(p, r) { if (!this._path(p)) r = p; C.op(17, this.canvas._id, r === "evenodd" ? 1 : 0); }
    stroke(p) { this._path(p); C.op(18, this.canvas._id); }
    clip(p, r) { if (!this._path(p)) r = p; C.op(19, this.canvas._id, r === "evenodd" ? 1 : 0); }
    fillRect(x, y, w, h) { C.op(20, this.canvas._id, +x, +y, +w, +h); }
    strokeRect(x, y, w, h) { C.op(21, this.canvas._id, +x, +y, +w, +h); }
    clearRect(x, y, w, h) { C.op(22, this.canvas._id, +x, +y, +w, +h); }
    drawImage(im, a, b, c, d, e, f, g, h) {
      const id = im && im._id; if (id === undefined || id < 0) return;
      const w = im.width, hh = im.height;
      if (e !== undefined) C.op(29, this.canvas._id, id, +a, +b, +c, +d, +e, +f, +g, +h);
      else if (c !== undefined) C.op(29, this.canvas._id, id, 0, 0, w, hh, +a, +b, +c, +d);
      else C.op(29, this.canvas._id, id, 0, 0, w, hh, +a, +b, w, hh);
    }
    createLinearGradient(a, b, c, d) { return new CanvasGradient([a, b, c, d]); }
    createRadialGradient(a, b, c, d, e, f) { return new CanvasGradient([a, b, c, d, e, f]); }
    createPattern(im) { return new CanvasPattern(im._id); }
    createImageData(w, h) { return typeof w === "object" ? new ImageData(w.width, w.height) : new ImageData(w, h); }
    getImageData(x, y, w, h) { return new ImageData(new Uint8ClampedArray(C.getImage(this.canvas._id, x | 0, y | 0, w | 0, h | 0).buffer), w | 0, h | 0); }
    putImageData(d, x, y) { const s = d.data; C.putImage(this.canvas._id, new Uint8Array(s.buffer, s.byteOffset, s.byteLength), d.width, d.height, x | 0, y | 0); }
    measureText(t) { return { width: C.measure(this.canvas._id, String(t)) }; }
    fillText(t, x, y) { C.text(this.canvas._id, String(t), +x, +y, false); }
    strokeText(t, x, y) { C.text(this.canvas._id, String(t), +x, +y, true); }
    setLineDash() {}
    getLineDash() { return []; }
  }

  const mkStyle = () => new Proxy({}, { get: (o, k) => (k in o ? o[k] : k === "setProperty" ? (a, b) => { o[a] = b; } : ""), set: (o, k, v) => { o[k] = v; return true; } });
  const listeners = {}, visible = [];
  const show = (c) => { if (!visible.includes(c)) visible.push(c); };
  const hide = (c) => { const i = visible.indexOf(c); if (i >= 0) visible.splice(i, 1); };
  class Element {
    constructor(tag) { this.tagName = String(tag || "div").toUpperCase(); this.style = mkStyle(); this.children = []; this.childNodes = this.children; this.dataset = {}; this.innerHTML = ""; this.textContent = ""; this.classList = { add: noop, remove: noop, toggle: noop, contains: () => false }; }
    appendChild(c) { this.children.push(c); if (c) { c.parentElement = c.parentNode = this; if (c instanceof HTMLCanvasElement) show(c); } return c; }
    append(...c) { c.forEach((x) => this.appendChild(x)); }
    removeChild(c) { const i = this.children.indexOf(c); if (i >= 0) this.children.splice(i, 1); hide(c); return c; }
    remove() { hide(this); }
    setAttribute(k, v) { this[k] = v; }
    getAttribute(k) { return this[k] ?? null; }
    addEventListener() {}
    removeEventListener() {}
    getBoundingClientRect() { return { x: 0, y: 0, left: 0, top: 0, width: this.width || 320, height: this.height || 200, right: 320, bottom: 200 }; }
    querySelector() { return null; }
    querySelectorAll() { return []; }
    get clientWidth() { return this.width || 320; }
    get clientHeight() { return this.height || 200; }
    get offsetWidth() { return this.clientWidth; }
    get offsetHeight() { return this.clientHeight; }
  }
  class HTMLCanvasElement extends Element {
    constructor(w = 300, h = 150) { super("canvas"); this._w = w; this._h = h; this._id = C.create(w, h); }
    get width() { return this._w; }
    set width(v) { this._w = Math.max(0, v | 0); this._rs(); }
    get height() { return this._h; }
    set height(v) { this._h = Math.max(0, v | 0); this._rs(); }
    _rs() { C.op(30, this._id, this._w, this._h); if (this._x) this._x._reset(); }
    getContext(t) {
      if (t !== "2d") { if (!this._warn) { this._warn = 1; E.fail("contexte « " + t + " » non pris en charge (canvas 2D seulement)"); } return null; }
      return (this._x ??= new CanvasRenderingContext2D(this));
    }
    toDataURL() { return "data:,"; }
  }
  class Image extends Element {
    constructor() { super("img"); this._id = -1; this.width = this.height = this.naturalWidth = this.naturalHeight = 0; this.complete = false; }
    get src() { return this._src || ""; }
    set src(v) {
      this._src = String(v);
      const r = C.loadImage(this._src), ok = r.length === 3;
      if (ok) { [this._id, this.width, this.height] = r; this.naturalWidth = this.width; this.naturalHeight = this.height; this.complete = true; }
      G.setTimeout(() => { const f = ok ? this.onload : this.onerror; if (typeof f === "function") f.call(this, { target: this }); }, 0);
    }
  }

  const byId = {}, body = new Element("body"), head = new Element("head"), root = new Element("html");
  for (const c of JSON.parse(E.canvases())) {
    const el = new HTMLCanvasElement(c.w, c.h);
    el.id = c.id; el.parentElement = el.parentNode = body; body.children.push(el);
    if (c.id) byId[c.id] = el;
    show(el);
  }
  G.document = {
    body, head, documentElement: root, readyState: "complete", hidden: false, visibilityState: "visible", title: "",
    getElementById: (i) => byId[i] ?? null,
    querySelector: (s) => (s === "body" ? body : /canvas/.test(s) ? visible[0] ?? null : s[0] === "#" ? byId[s.slice(1)] ?? null : null),
    querySelectorAll: (s) => (/canvas/.test(s) ? [...visible] : []),
    getElementsByTagName: (s) => (s === "canvas" ? [...visible] : s === "body" ? [body] : []),
    getElementsByClassName: () => [],
    createElement: (t) => (/^canvas$/i.test(t) ? new HTMLCanvasElement() : /^img$/i.test(t) ? new Image() : new Element(t)),
    addEventListener: (t, f) => G.addEventListener(t, f), removeEventListener: noop,
  };

  // --- Temps
  let now = 0, seq = 1, raf = [], timers = new Map();
  G.requestAnimationFrame = (f) => { const id = seq++; raf.push([id, f]); return id; };
  G.webkitRequestAnimationFrame = G.requestAnimationFrame;
  G.cancelAnimationFrame = (id) => { raf = raf.filter((r) => r[0] !== id); };
  G.setTimeout = (f, d, ...a) => { const id = seq++; timers.set(id, { f, a, at: now + (+d || 0) }); return id; };
  G.setInterval = (f, d, ...a) => { const id = seq++; d = Math.max(4, +d || 0); timers.set(id, { f, a, at: now + d, every: d }); return id; };
  G.clearTimeout = G.clearInterval = (id) => { timers.delete(id); };
  G.performance = { now: () => now, mark: noop, measure: noop };
  G.addEventListener = (t, f) => { (listeners[t] ??= []).push(f); };
  G.removeEventListener = noop;
  const fmt = (a) => a.map((x) => { try { return typeof x === "object" ? JSON.stringify(x) : String(x); } catch { return "?"; } }).join(" ");
  G.console = { log: noop, info: noop, debug: noop, clear: noop, warn: noop, table: noop, time: noop, timeEnd: noop, error: (...a) => E.log(fmt(a)) };
  Object.assign(G, { window: G, self: G, top: G, parent: G, innerWidth: 320, innerHeight: 200, outerWidth: 320, outerHeight: 200, devicePixelRatio: 1, screen: { width: 320, height: 200 }, navigator: { userAgent: "Lueur", language: "fr" }, location: { href: "", search: "", hash: "" }, HTMLCanvasElement, CanvasRenderingContext2D, CanvasGradient, Path2D, Image, ImageData, DOMMatrix, alert: noop, getComputedStyle: () => mkStyle() });
  // Redéfinissable : un effet peut embarquer sa propre version.
  Object.defineProperty(G, "SimplexNoise", { value: SimplexNoise, writable: true, configurable: true });
  G.localStorage = G.sessionStorage = { getItem: () => null, setItem: noop, removeItem: noop, clear: noop };
  // Comme dans un navigateur, un élément avec un id est accessible en variable globale.
  for (const [k, v] of Object.entries(byId)) if (!(k in G)) G[k] = v;

  // --- engine.*
  const meters = new Proxy({}, { get: () => 0 });
  G.engine = {
    audio: { get level() { return E.level(); }, get density() { return E.density(); }, get width() { return 0; }, get freq() { return E.freq(); }, get db() { return E.db(); } },
    zone: { get hue() { return E.zone(0); }, get saturation() { return E.zone(1); }, get lightness() { return E.zone(2); }, get imagedata() { return E.image(); } },
    vision: meters, meter: meters, meters, media: meters,
  };

  let errs = 0;
  const call = (f, ...a) => {
    try { typeof f === "function" ? f(...a) : (0, eval)(String(f)); }
    catch (e) { if (errs++ < 3) { E.log(String(e) + "\n" + ((e && e.stack) || "")); E.fail(String(e)); } }
  };
  Object.defineProperties(G, {
    __tick: { value: (t) => {
      now = t;
      for (const [id, x] of [...timers]) if (x.at <= now && timers.has(id)) { if (x.every) x.at = now + x.every; else timers.delete(id); call(x.f, ...x.a); }
      const q = raf; raf = [];
      for (const r of q) call(r[1], now);
      C.show(visible.map((c) => c._id), String(visible[0] ? visible[0].style.filter || "" : ""));
      return raf.length + timers.size;
    } },
    __fire: { value: (t) => { (listeners[t] || []).forEach((f) => call(f, { type: t })); if (typeof G["on" + t] === "function") call(G["on" + t], { type: t }); } },
    __notify: { value: (k) => { let f; try { f = (0, eval)("typeof on" + k + "Changed==='function'?on" + k + "Changed:null"); } catch { f = null; } if (f) call(f); } },
  });
})();
