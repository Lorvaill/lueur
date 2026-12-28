// API hôte des plugins de périphériques, écrite d'après la documentation publique
// (docs.signalrgb.com) et l'usage observé dans les plugins.
(function () {
  const G = globalThis, N = G.__n;
  delete G.__n;
  const noop = () => {};
  const str = (x) => { if (typeof x === "string") return x; try { return x instanceof Error ? String(x) : JSON.stringify(x) ?? String(x); } catch { return String(x); } };
  const log = (...a) => N.log(a.filter((x) => !(x && typeof x === "object" && "toFile" in x)).map(str).join(" "));

  // Les plugins passent des tableaux troués, négatifs ou > 255 : on normalise ici.
  const pack = (d, len) => {
    const src = Array.isArray(d) || ArrayBuffer.isView(d) ? d : [d];
    len = len === undefined ? src.length : Math.max(0, len | 0);
    const u = new Uint8Array(len), n = Math.min(len, src.length);
    for (let i = 0; i < n; i++) u[i] = src[i];
    return u;
  };
  const hex2rgb = (h) => {
    if (Array.isArray(h)) return [h[0] | 0, h[1] | 0, h[2] | 0];
    const m = /^#?([a-f\d]{2})([a-f\d]{2})([a-f\d]{2})/i.exec(String(h));
    return m ? [parseInt(m[1], 16), parseInt(m[2], 16), parseInt(m[3], 16)] : [0, 0, 0];
  };
  const order = (o) => { o = String(o || "RGB").toUpperCase(); return /^(?=.*R)(?=.*G)(?=.*B)[RGB]{3}$/.test(o) ? [..."012"].map((i) => "RGB".indexOf(o[i])) : [0, 1, 2]; };
  // `flat` : Uint8Array RGBRGB… → format attendu par le plugin.
  const format = (flat, mode, ord) => {
    const o = order(ord), n = (flat.length / 3) | 0;
    if (/^inline$/i.test(mode)) {
      const out = new Array(n * 3);
      for (let i = 0; i < n; i++) for (let k = 0; k < 3; k++) out[i * 3 + k] = flat[i * 3 + o[k]];
      return out;
    }
    const out = [new Array(n), new Array(n), new Array(n)];
    for (let i = 0; i < n; i++) for (let k = 0; k < 3; k++) out[k][i] = flat[i * 3 + o[k]];
    return out;
  };

  const meta = { name: "", size: [1, 1], leds: [], names: [], subs: {}, channels: {}, props: [], ledLimit: 0, features: [] };
  let dirty = true, lastRead = 0, fps = 0;
  const touch = () => { dirty = true; };
  const subs = new Map(), chans = new Map(), props = new Map();

  class Channel {
    constructor(name, limit, pulse) { this.name = name; this.ledLimit = limit || 0; this.pulse = pulse || limit || 0; this.index = chans.size; }
    get ledCount() { return N.channelCount(this.name); }
    LedCount() { return this.ledCount; }
    LedLimit() { return this.ledLimit; }
    SetLedLimit(n) { this.ledLimit = n; touch(); }
    shouldPulseColors() { return this.ledCount === 0; }
    getColors(mode, ord) { return format(N.channelColors(this.name), mode || "Separate", ord); }
    getComponentNames() { return N.componentNames(this.name); }
    getComponentData() { return []; }
    getComponentColors(i, mode, ord) { return format(N.componentColors(this.name, i | 0), mode || "Separate", ord); }
  }

  const pulse = () => { const k = Math.round((Math.sin(Date.now() / 700) * 0.5 + 0.5) * 255); return "#" + [k * 0.1, k * 0.6, k].map((v) => Math.round(v).toString(16).padStart(2, "0")).join(""); };
  const unpack = (c) => [(c >> 16) & 255, (c >> 8) & 255, c & 255];

  const device = {
    // Entrées / sorties HID
    write: (d, len) => N.write(pack(d, len)),
    send_report: (d, len) => N.sendFeature(pack(d, len)),
    get_report: (d, len) => { const r = N.getFeature(pack(d, len)); lastRead = r.length; return r; },
    read: (d, len, timeout) => { const r = N.read((d && d[0]) | 0, (len ?? 64) | 0, timeout === undefined ? 100 : timeout | 0); lastRead = r.length; return r; },
    input_report: (d, len) => { const r = N.inputReport(pack(d, len)); lastRead = r.length; return r; },
    getLastReadSize: () => lastRead,
    clearReadBuffer: () => N.clearRead(),
    flush: () => N.clearRead(),
    set_endpoint: (i, u, p, c) => N.setEndpoint(i | 0, u | 0, p | 0, c === undefined ? -1 : c | 0),
    getHidEndpoints: () => JSON.parse(N.endpoints()),
    getHidInfo: () => JSON.parse(N.endpoints())[0] ?? {},
    getDeviceInfo: () => ({ vendorId: N.vid(), productId: N.pid(), product: meta.name, serial: "" }),
    bulk_transfer: () => { throw new Error("USB brut non pris en charge"); },
    control_transfer: () => { throw new Error("USB brut non pris en charge"); },
    pause: (ms) => N.pause(Math.max(0, +ms || 0)),
    log, notify: (a, b) => log("Notification :", a, b ?? ""),
    vendorId: () => N.vid(), productId: () => N.pid(),
    // Description
    setName: (n) => { meta.name = String(n); touch(); }, getName: () => meta.name,
    setSize: (w, h) => { meta.size = Array.isArray(w) ? w.map(Number) : [+w, +h]; touch(); },
    setControllableLeds: (n, p) => { meta.names = [...(n || [])]; meta.leds = [...(p || [])]; touch(); },
    setImageFromUrl: noop, setImageFromBase64: noop, setImage: noop, setImageUrl: noop,
    addFeature: noop, removeFeature: noop, showModal: noop, SetIsSubdeviceController: noop,
    setFrameRateTarget: (f) => { fps = Math.min(120, Math.max(1, +f || 30)); }, getFrameRateTarget: () => fps || 33,
    getBrightness: () => 100,
    // Couleurs
    color: (x, y) => unpack(N.color("", +x || 0, +y || 0)),
    subdeviceColor: (s, x, y) => unpack(N.color(String(s), +x || 0, +y || 0)),
    createColorArray: (c, n, mode, ord) => {
      const [r, g, b] = hex2rgb(c); n = Math.max(0, n | 0);
      const f = new Uint8Array(n * 3);
      for (let i = 0; i < n; i++) { f[i * 3] = r; f[i * 3 + 1] = g; f[i * 3 + 2] = b; }
      return format(f, mode || "Separate", ord);
    },
    getChannelPulseColor: pulse,
    // Sous-périphériques
    createSubdevice: (n) => { subs.set(String(n), { name: String(n), size: [1, 1], leds: [], names: [] }); touch(); },
    removeSubdevice: (n) => { subs.delete(String(n)); touch(); },
    setSubdeviceName: (n, v) => { const s = subs.get(String(n)); if (s) { s.name = String(v); touch(); } },
    setSubdeviceSize: (n, w, h) => { const s = subs.get(String(n)); if (s) { s.size = [+w, +h]; touch(); } },
    setSubdeviceLeds: (n, a, p) => { const s = subs.get(String(n)); if (s) { s.names = a; s.leds = p; touch(); } },
    setSubdeviceImage: noop, setSubdeviceImageUrl: noop,
    getCurrentSubdevices: () => [...subs.keys()],
    // Canaux ARGB
    SetLedLimit: (n) => { meta.ledLimit = n | 0; touch(); }, getLedLimit: () => meta.ledLimit,
    getLedCount: () => { let t = 0; for (const c of chans.values()) t += c.ledCount; return t; },
    addChannel: (n, limit, p) => { chans.set(String(n), new Channel(String(n), limit | 0, p)); touch(); N.publish(snapshot()); },
    removeChannel: (n) => { chans.delete(String(n)); touch(); },
    channel: (n) => chans.get(String(n)) ?? null,
    getChannelNames: () => [...chans.keys()],
    // Propriétés dynamiques
    addProperty: (p) => { if (!p) return; props.set(p.property, p); if (!(p.property in G)) setProp(p); touch(); },
    removeProperty: (k) => { props.delete(k); touch(); },
    getProperty: (k) => { const p = props.get(k); return p ? { ...p, value: G[k] } : undefined; },
    setUserProperty: noop,
    // Ventilation et sondes : volontairement laissées au BIOS.
    fanControlDisabled: () => true, createFanControl: noop, removeFanControl: noop, setRPM: noop, getFanlevel: () => 0, getNormalizedFanlevel: () => 0,
    createTemperatureSensor: noop, removeTemperatureSensor: noop, SetTemperature: noop,
    lcdControlAllowed: () => false, reportLcdSupport: noop,
  };
  G.device = device;
  G.battery = { setBatteryState: noop, setBatteryLevel: noop };
  G.keyboard = { sendHid: noop, sendEvent: noop, sendKey: noop };
  G.mouse = { sendEvent: noop };
  G.service = { log, controllers: [], getSetting: () => undefined, saveSetting: noop, removeSetting: noop, addController: noop, updateController: noop, removeController: noop, announceController: noop, getController: () => undefined, suppressController: noop, broadcast: noop, resolve: noop };
  G.console = { log, info: log, warn: log, error: log, debug: noop };
  G.hexToRgb ??= hex2rgb;

  function coerce(p, v) {
    const raw = v === undefined || v === null ? p.default : v;
    switch (p.type) {
      case "boolean": return raw === true || raw === 1 || /^(true|1)$/i.test(String(raw));
      case "number": case "hue": { const n = Number(raw); return Number.isFinite(n) ? n : 0; }
      default: return raw === undefined ? "" : String(raw);
    }
  }
  function setProp(p, v) { G[p.property] = coerce(p, v ?? JSON.parse(N.setting(p.property))); }
  function snapshot() {
    return JSON.stringify({ name: meta.name, size: meta.size, leds: meta.leds, names: meta.names, ledLimit: meta.ledLimit,
      subs: [...subs].map(([key, s]) => ({ key, ...s })), channels: [...chans.values()].map((c) => ({ name: c.name, limit: c.ledLimit })), props: [...props.values()] });
  }

  // --- Modules @SignalRGB/*
  const fail = (m) => log("Assertion :", m);
  const Assert = { isOk: (v, m) => { if (!v) fail(m); return !!v; }, softIsDefined: (v, m) => { if (v === undefined || v === null) { fail(m); return false; } return true; }, isEqual: (a, b, m) => { if (a !== b) fail(m); return a === b; }, fail, unreachable: fail };
  class ContextError extends Error { constructor(m, c) { super(m); this.context = c; } }
  const quiet = new Proxy({}, { get: (o, k) => (k === "then" ? undefined : k in o ? o[k] : () => undefined), set: (o, k, v) => { o[k] = v; return true; } });
  const mod = {
    Errors: { Assert, ContextError, globalContext: { set: noop, clear: noop, get: noop }, default: Assert },
    systeminfo: { default: { GetMotherboardInfo: () => JSON.parse(N.sysinfo("board")), GetBiosInfo: () => JSON.parse(N.sysinfo("bios")), GetRamInfo: () => [], GetGpuInfo: () => [] } },
    base64: { default: { Encode: (d) => N.b64(pack(d)), Decode: (s) => N.unb64(String(s)) } },
    other: { default: quiet },
  };
  Object.defineProperty(G, "__mod", { value: mod });

  const list = (v) => (v === undefined || v === null ? [] : Array.isArray(v) ? v : [v]).map(Number).filter(Number.isFinite);
  let ex = null;
  Object.defineProperty(G, "__host", { value: {
    describe(m) {
      const t = typeof m.Type === "function" ? String(m.Type()) : "hid";
      return JSON.stringify({ name: typeof m.Name === "function" ? String(m.Name()) : "", type: t.toLowerCase(), vids: typeof m.VendorId === "function" ? list(m.VendorId()) : [], pids: typeof m.ProductId === "function" ? list(m.ProductId()) : [], conflicts: typeof m.ConflictingProcesses === "function" ? m.ConflictingProcesses() : [] });
    },
    attach(m) {
      ex = m;
      const g = (f, d) => { try { return typeof m[f] === "function" ? m[f]() ?? d : d; } catch (e) { log(f, e); return d; } };
      meta.name ||= g("Name", "Périphérique"); meta.kind = g("DeviceType", "other");
      meta.size = g("Size", [1, 1]); meta.names = g("LedNames", []); meta.leds = g("LedPositions", []);
      for (const p of g("ControllableParameters", [])) props.set(p.property, p);
      for (const p of props.values()) setProp(p);
      return JSON.stringify({ kind: meta.kind, position: g("DefaultPosition", [0, 0]), scale: g("DefaultScale", 1), eps: JSON.parse(N.endpoints()).map((e) => { try { return typeof m.Validate === "function" ? !!m.Validate(e) : true; } catch { return false; } }) });
    },
    init() { ex.Initialize?.(); N.publish(snapshot()); dirty = false; },
    changed(k) {
      const p = props.get(k); if (!p) return;
      const v = coerce(p, JSON.parse(N.setting(k)) ?? undefined);
      if (v === G[k]) return;
      G[k] = v; const f = ex["on" + k + "Changed"]; if (typeof f === "function") f();
    },
    render() { ex.Render?.(); if (dirty) { dirty = false; N.publish(snapshot()); } return fps; },
    shutdown(s) { ex.Shutdown?.(!!s); },
    keys: () => [...props.keys()],
  } });
})();
