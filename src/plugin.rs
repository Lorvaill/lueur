//! Hôte des plugins de périphériques : un thread et un petit moteur JS par appareil.
use crate::config::*;
use crate::hid::{Endpoint, Open, UsbDevice};
use anyhow::{anyhow, Result};
use base64::Engine as _;
use rquickjs::{
    loader::{ImportAttributes, Loader, Resolver},
    module::Declared,
    CatchResultExt, Context, Ctx, Function, Module, Object, Runtime, TypedArray,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

const API: &str = include_str!("js/plugin_api.js");

struct PlugResolver;
impl Resolver for PlugResolver {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if name.starts_with('@') || !name.starts_with('.') {
            return Ok(name.to_string());
        }
        let p = Path::new(base).parent().unwrap_or(Path::new("")).join(name);
        Ok(p.to_string_lossy().replace('\\', "/"))
    }
}
struct PlugLoader;
impl Loader for PlugLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        if let Some(n) = name.strip_prefix("@SignalRGB/") {
            let n = n.trim_end_matches(".js");
            let src = match n {
                "Errors" => "const m=globalThis.__mod.Errors;export default m.default;export const Assert=m.Assert,ContextError=m.ContextError,globalContext=m.globalContext;".to_string(),
                "systeminfo" | "base64" => format!("export default globalThis.__mod.{n}.default;"),
                // LCD, série, réseau… : présents mais inertes, le reste du plugin peut tourner.
                _ => "export default globalThis.__mod.other.default;".to_string(),
            };
            return Module::declare(ctx.clone(), name, src);
        }
        Module::declare(ctx.clone(), name, std::fs::read(name)?)
    }
}

/// État natif vu par les fonctions JS d'un appareil.
struct Dev {
    shared: Arc<Shared>,
    uid: String,
    usb: Option<UsbDevice>,
    api: Option<&'static hidapi::HidApi>,
    open: Vec<(usize, Open)>,
    cur: Option<usize>,
    stop: Arc<AtomicBool>,
    io_errors: u32,
    last_error: String,
    // Instantané lu une fois par image
    frame: Frame,
    bright: u32,
    cfg: DeviceCfg,
    main: Placement,
    size: (f32, f32),
    default_place: Option<Placement>,
    subs: Vec<(String, Placement)>,
    chans: Vec<Chan>,
    version: u64,
    snap: Value,
}
struct Chan {
    name: String,
    limit: usize,
    comps: Vec<(Component, Placement)>,
}

impl Dev {
    fn io(&mut self, r: Result<(), String>) -> bool {
        match r {
            Ok(()) => {
                self.io_errors = 0;
                true
            }
            Err(e) => {
                self.io_errors += 1;
                self.last_error = e;
                false
            }
        }
    }
    fn hid(&self) -> Option<&Open> {
        let c = self.cur?;
        self.open.iter().find(|o| o.0 == c).map(|o| &o.1)
    }
    fn select(&mut self, idx: usize) -> Result<(), String> {
        if !self.open.iter().any(|o| o.0 == idx) {
            let api = self.api.ok_or("pas d'accès HID")?;
            let ep = &self.usb.as_ref().ok_or("pas d'appareil")?.endpoints[idx];
            self.open.push((idx, Open::new(api, ep)?));
        }
        self.cur = Some(idx);
        Ok(())
    }
    fn find(&self, i: i32, u: i32, p: i32, c: i32) -> Option<usize> {
        let eps = &self.usb.as_ref()?.endpoints;
        let ok = |e: &Endpoint, coll: bool| {
            e.interface == i && e.usage as i32 == u && e.usage_page as i32 == p && (!coll || e.collection == c)
        };
        (c >= 0).then(|| eps.iter().position(|e| ok(e, true))).flatten().or_else(|| eps.iter().position(|e| ok(e, false)))
    }
    /// Recalcule placements et composants à partir de la config et de la description du plugin.
    fn refresh(&mut self) {
        self.version = self.shared.version.load(SeqCst);
        let g = self.shared.cfg.lock().unwrap();
        self.bright = g.brightness.min(100) as u32;
        self.cfg = g.devices.get(&self.uid).cloned().unwrap_or_default();
        let n = |v: &Value, i: usize| v[i].as_f64().unwrap_or(1.0) as f32;
        let s = &self.snap;
        self.size = (n(&s["size"], 0), n(&s["size"], 1));
        self.main = g
            .placements
            .get(&self.uid)
            .copied()
            .or(self.default_place)
            .unwrap_or_else(|| Placement::fit(self.size.0, self.size.1));
        let leds = |v: &Value| -> Vec<[f32; 2]> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .map(|p| [p[0].as_f64().unwrap_or(0.0) as f32, p[1].as_f64().unwrap_or(0.0) as f32])
                        .collect()
                })
                .unwrap_or_default()
        };
        let name = s["name"].as_str().unwrap_or("Périphérique").to_string();
        let mut zones = vec![];
        let ml = leds(&s["leds"]);
        if !ml.is_empty() {
            zones.push(Zone { key: self.uid.clone(), name: name.clone(), w: self.size.0, h: self.size.1, leds: ml, place: self.main, group: String::new() });
        }
        self.subs.clear();
        for sub in s["subs"].as_array().into_iter().flatten() {
            let k = sub["key"].as_str().unwrap_or("").to_string();
            let key = format!("{}:{}", self.uid, k);
            let (w, h) = (n(&sub["size"], 0), n(&sub["size"], 1));
            let place = placement(&g, &key, w, h);
            self.subs.push((k.clone(), place));
            zones.push(Zone { key, name: k, w, h, leds: leds(&sub["leds"]), place, group: String::new() });
        }
        self.chans.clear();
        let mut infos = vec![];
        for c in s["channels"].as_array().into_iter().flatten() {
            let cname = c["name"].as_str().unwrap_or("").to_string();
            let mut limit = c["limit"].as_u64().unwrap_or(0) as usize;
            if limit == 0 {
                limit = s["ledLimit"].as_u64().filter(|v| *v > 0).unwrap_or(1024) as usize;
            }
            let mut comps = vec![];
            for co in self.cfg.channels.get(&cname).into_iter().flatten() {
                let p = placement(&g, &co.id, co.w, co.h);
                zones.push(Zone { key: co.id.clone(), name: format!("{} · {}", cname, co.name), w: co.w, h: co.h, leds: co.leds.clone(), place: p, group: cname.clone() });
                comps.push((co.clone(), p));
            }
            infos.push(ChannelInfo { name: cname.clone(), limit });
            self.chans.push(Chan { name: cname, limit, comps });
        }
        let props = s["props"].as_array().cloned().unwrap_or_default();
        drop(g);
        self.shared.dev(&self.uid, |d| {
            d.name = name;
            d.zones = zones;
            d.channels = infos;
            d.props = props;
        });
    }
    fn channel_count(&self, name: &str) -> usize {
        self.chans
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.comps.iter().map(|x| x.0.leds.len()).sum::<usize>().min(c.limit))
            .unwrap_or(0)
    }
    fn channel_colors(&self, name: &str) -> Vec<u8> {
        let Some(c) = self.chans.iter().find(|c| c.name == name) else { return vec![] };
        let mut out = Vec::with_capacity(c.limit * 3);
        for (co, p) in &c.comps {
            if out.len() >= c.limit * 3 {
                break;
            }
            out.extend(component_colors(&self.frame, co, p, self.bright));
        }
        out.truncate(c.limit * 3);
        out
    }
}

fn bytes(a: &TypedArray<u8>) -> Vec<u8> {
    // SAFETY : la copie est faite immédiatement, sans exécuter de JS entre-temps.
    unsafe { a.as_bytes() }.unwrap_or(&[]).to_vec()
}

fn sysinfo(kind: &str) -> Value {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS");
    let g = |n: &str| k.as_ref().ok().and_then(|k| k.get_value::<String, _>(n).ok()).unwrap_or_default();
    match kind {
        "board" => json!({ "model": g("BaseBoardProduct"), "manufacturer": g("BaseBoardManufacturer"), "version": g("BaseBoardVersion") }),
        _ => json!({ "manufacturer": g("BIOSVendor"), "version": g("BIOSVersion"), "releaseDate": g("BIOSReleaseDate") }),
    }
}

fn install<'js>(ctx: &Ctx<'js>, dev: &Rc<RefCell<Dev>>) -> rquickjs::Result<()> {
    let n = Object::new(ctx.clone())?;
    macro_rules! f {
        ($name:literal, $d:ident, |$($a:ident : $t:ty),*| -> $r:ty $b:block) => {{
            let $d = dev.clone();
            n.set($name, Function::new(ctx.clone(), move |$($a: $t),*| -> $r { $b })?)?;
        }};
    }
    f!("write", d, |a: TypedArray<u8>| -> bool {
        let mut d = d.borrow_mut();
        let r = d.hid().ok_or_else(|| "aucun point d'accès ouvert".to_string()).and_then(|h| h.write(&bytes(&a)));
        d.io(r)
    });
    f!("sendFeature", d, |a: TypedArray<u8>| -> bool {
        let mut d = d.borrow_mut();
        let r = d.hid().ok_or_else(|| "aucun point d'accès ouvert".to_string()).and_then(|h| h.send_feature(&bytes(&a)));
        d.io(r)
    });
    f!("getFeature", d, |a: TypedArray<u8>| -> Vec<u8> {
        let mut d = d.borrow_mut();
        let mut b = bytes(&a);
        let r = d.hid().ok_or_else(|| "aucun point d'accès ouvert".to_string()).and_then(|h| h.get_feature(&mut b));
        if d.io(r) { b } else { vec![] }
    });
    f!("inputReport", d, |a: TypedArray<u8>| -> Vec<u8> {
        let mut d = d.borrow_mut();
        let mut b = bytes(&a);
        let r = d.hid().ok_or_else(|| "aucun point d'accès ouvert".to_string()).and_then(|h| h.input_report(&mut b));
        if d.io(r) { b } else { vec![] }
    });
    f!("read", d, |_id: i32, len: i32, timeout: i32| -> Vec<u8> {
        let mut d = d.borrow_mut();
        match d.hid().map(|h| h.read(len.max(0) as usize, timeout.clamp(0, 2000))) {
            Some(Ok(b)) => b,
            Some(Err(e)) => { d.io(Err(e)); vec![] }
            None => vec![],
        }
    });
    f!("clearRead", d, | | -> () {
        let d = d.borrow();
        if let Some(h) = d.hid() {
            for _ in 0..64 {
                if !matches!(h.read(1024, 0), Ok(b) if !b.is_empty()) { break }
            }
        }
    });
    f!("setEndpoint", d, |i: i32, u: i32, p: i32, c: i32| -> bool {
        let mut d = d.borrow_mut();
        match d.find(i, u, p, c) {
            Some(idx) => { let r = d.select(idx); d.io(r) }
            None => false,
        }
    });
    f!("endpoints", d, | | -> String {
        let d = d.borrow();
        let v: Vec<Value> = d.usb.iter().flat_map(|u| &u.endpoints)
            .map(|e| json!({ "interface": e.interface, "usage": e.usage, "usage_page": e.usage_page, "collection": e.collection }))
            .collect();
        Value::from(v).to_string()
    });
    f!("vid", d, | | -> i32 { d.borrow().usb.as_ref().map(|u| u.vid as i32).unwrap_or(0) });
    f!("pid", d, | | -> i32 { d.borrow().usb.as_ref().map(|u| u.pid as i32).unwrap_or(0) });
    f!("pause", d, |ms: f64| -> () {
        // Découpée pour rester interruptible à l'arrêt.
        let stop = d.borrow().stop.clone();
        let end = Instant::now() + Duration::from_secs_f64((ms / 1000.0).min(10.0));
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || (stop.load(Relaxed) && left > Duration::from_millis(20)) { break }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    });
    f!("log", d, |s: String| -> () { log(&format!("[{}] {s}", d.borrow().uid)); });
    f!("color", d, |zone: String, x: f64, y: f64| -> i32 {
        let d = d.borrow();
        let p = if zone.is_empty() { d.main } else {
            match d.subs.iter().find(|s| s.0 == zone) { Some(s) => s.1, None => d.main }
        };
        let c = sample(&d.frame, &p, x as f32, y as f32, d.bright);
        (c[0] as i32) << 16 | (c[1] as i32) << 8 | c[2] as i32
    });
    f!("channelCount", d, |s: String| -> i32 { d.borrow().channel_count(&s) as i32 });
    {
        let d = dev.clone();
        n.set("channelColors", Function::new(ctx.clone(), move |ctx: Ctx<'js>, s: String| -> rquickjs::Result<TypedArray<'js, u8>> {
            TypedArray::new(ctx, d.borrow().channel_colors(&s))
        })?)?;
    }
    f!("componentNames", d, |s: String| -> Vec<String> {
        d.borrow().chans.iter().filter(|c| c.name == s).flat_map(|c| c.comps.iter().map(|x| x.0.name.clone())).collect()
    });
    f!("componentColors", d, |s: String, i: i32| -> Vec<u8> {
        let d = d.borrow();
        d.chans.iter().find(|c| c.name == s).and_then(|c| c.comps.get(i.max(0) as usize))
            .map(|(c, p)| component_colors(&d.frame, c, p, d.bright)).unwrap_or_default()
    });
    f!("setting", d, |k: String| -> String {
        d.borrow().cfg.settings.get(&k).cloned().unwrap_or(Value::Null).to_string()
    });
    f!("publish", d, |s: String| -> () {
        let mut d = d.borrow_mut();
        d.snap = serde_json::from_str(&s).unwrap_or(Value::Null);
        d.refresh();
    });
    f!("sysinfo", _d, |k: String| -> String { sysinfo(&k).to_string() });
    f!("b64", _d, |a: TypedArray<u8>| -> String { base64::engine::general_purpose::STANDARD.encode(bytes(&a)) });
    f!("unb64", _d, |s: String| -> Vec<u8> { base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default() });
    ctx.globals().set("__n", n)?;
    ctx.eval::<(), _>(API)
}

fn runtime(budget: Arc<std::sync::Mutex<Instant>>) -> Result<(Runtime, Context)> {
    let rt = Runtime::new()?;
    rt.set_memory_limit(64 << 20);
    rt.set_max_stack_size(512 << 10);
    rt.set_loader(PlugResolver, PlugLoader);
    // Un plugin parti en boucle infinie est coupé au lieu de bloquer l'application.
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > *budget.lock().unwrap())));
    let ctx = Context::full(&rt)?;
    Ok((rt, ctx))
}

fn err<T>(ctx: &Ctx, r: rquickjs::Result<T>) -> Result<T> {
    r.catch(ctx).map_err(|e| anyhow!("{e}"))
}

fn blank(shared: &Arc<Shared>, uid: &str, stop: Arc<AtomicBool>) -> Dev {
    Dev {
        shared: shared.clone(),
        uid: uid.into(),
        usb: None,
        api: None,
        open: vec![],
        cur: None,
        stop,
        io_errors: 0,
        last_error: String::new(),
        frame: shared.frame.read().unwrap().clone(),
        bright: 100,
        cfg: DeviceCfg::default(),
        main: Placement::fit(1.0, 1.0),
        size: (1.0, 1.0),
        default_place: None,
        subs: vec![],
        chans: vec![],
        version: 0,
        snap: Value::Null,
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Plugin {
    pub path: PathBuf,
    pub name: String,
    pub kind: String,
    pub vids: Vec<u16>,
    pub pids: Vec<u16>,
}

/// Lit l'identité d'un plugin (nom, VID/PID, type) sans toucher au matériel.
pub fn describe(shared: &Arc<Shared>, path: &Path) -> Result<Plugin> {
    let stop = Arc::new(AtomicBool::new(false));
    let budget = Arc::new(std::sync::Mutex::new(Instant::now() + Duration::from_secs(2)));
    let (_rt, ctx) = runtime(budget)?;
    let dev = Rc::new(RefCell::new(blank(shared, "?", stop)));
    let file = path.to_string_lossy().replace('\\', "/");
    let js: String = ctx.with(|ctx| {
        let r = (|| {
            install(&ctx, &dev)?;
            let (m, p) = Module::declare(ctx.clone(), file.as_str(), std::fs::read(path)?)?.eval()?;
            p.finish::<()>()?;
            let host: Object = ctx.globals().get("__host")?;
            host.get::<_, Function>("describe")?.call::<_, String>((m.namespace()?,))
        })();
        err(&ctx, r)
    })?;
    let v: Value = serde_json::from_str(&js)?;
    let ids = |k: &str| v[k].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|x| x as u16).collect();
    Ok(Plugin {
        path: path.into(),
        name: v["name"].as_str().unwrap_or("").into(),
        kind: v["type"].as_str().unwrap_or("hid").into(),
        vids: ids("vids"),
        pids: ids("pids"),
    })
}

/// Boucle d'un appareil. Rend la main à l'arrêt, au débranchement ou sur erreur.
pub fn run(shared: Arc<Shared>, usb: UsbDevice, plugin: Plugin, stop: Arc<AtomicBool>) -> Result<()> {
    let budget = Arc::new(std::sync::Mutex::new(Instant::now() + Duration::from_secs(20)));
    let grant = |s: u64| *budget.lock().unwrap() = Instant::now() + Duration::from_secs(s);
    let (_rt, ctx) = runtime(budget.clone())?;
    let mut d = blank(&shared, &usb.uid, stop.clone());
    d.api = Some(crate::hid::api()?);
    d.usb = Some(usb.clone());
    d.cfg = shared.cfg.lock().unwrap().devices.get(&usb.uid).cloned().unwrap_or_default();
    let dev = Rc::new(RefCell::new(d));
    let file = plugin.path.to_string_lossy().replace('\\', "/");

    ctx.with(|ctx| -> Result<()> {
        let r = (|| {
            install(&ctx, &dev)?;
            let (m, p) = Module::declare(ctx.clone(), file.as_str(), std::fs::read(&plugin.path)?)?.eval()?;
            p.finish::<()>()?;
            let host: Object = ctx.globals().get("__host")?;
            let s = host.get::<_, Function>("attach")?.call::<_, String>((m.namespace()?,))?;
            Ok((host, s))
        })();
        let (host, info) = err(&ctx, r)?;
        let info: Value = serde_json::from_str(&info)?;
        let valid: Vec<usize> = info["eps"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, v)| v.as_bool() == Some(true))
            .map(|(i, _)| i)
            .collect();
        if valid.is_empty() {
            return Err(anyhow!("aucune interface HID compatible avec le plugin"));
        }
        {
            let mut d = dev.borrow_mut();
            let mut last = String::new();
            // Le dernier ouvert est le premier déclaré valide : c'est lui le point d'accès par défaut.
            for i in valid.iter().rev() {
                if let Err(e) = d.select(*i) {
                    last = e;
                }
            }
            if d.open.is_empty() {
                return Err(anyhow!("ouverture HID refusée : {last}"));
            }
            if !d.open.iter().any(|o| Some(o.0) == d.cur) {
                d.cur = d.open.last().map(|o| o.0);
            }
            let s = info["scale"].as_f64().unwrap_or(1.0) as f32;
            let p = &info["position"];
            if let (Some(x), Some(y)) = (p[0].as_f64(), p[1].as_f64()) {
                // Échelle 1 = valeur neutre des plugins : on préfère alors un placement ajusté.
                d.default_place = (s > 1.0).then_some(Placement { x: x as f32, y: y as f32, sx: s, sy: s });
            }
        }
        shared.dev(&usb.uid, |i| {
            i.plugin = plugin.name.clone();
            i.kind = info["kind"].as_str().unwrap_or("other").into();
            i.status = "démarrage".into();
            i.error.clear();
        });
        let f = |n: &str| host.get::<_, Function>(n);
        grant(30);
        err(&ctx, f("init").and_then(|f| f.call::<_, ()>(())))?;

        let (render, changed, keys) = (err(&ctx, f("render"))?, err(&ctx, f("changed"))?, err(&ctx, f("keys"))?);
        let mut fails = 0u32;
        let (mut t0, mut n) = (Instant::now(), 0u32);
        let mut first = true;
        let mut result = Ok(());
        while !stop.load(Relaxed) && !shared.halted() {
            let tick = Instant::now();
            let ver = shared.version.load(SeqCst);
            let stale = dev.borrow().version != ver;
            if stale {
                dev.borrow_mut().refresh();
                for k in keys.call::<_, Vec<String>>(()).unwrap_or_default() {
                    grant(5);
                    if let Err(e) = err(&ctx, changed.call::<_, ()>((k,))) {
                        log(&format!("[{}] réglage : {e}", usb.uid));
                    }
                }
            }
            {
                let fr = shared.frame.read().unwrap().clone();
                dev.borrow_mut().frame = fr;
            }
            grant(5);
            let mut target = 0.0;
            match err(&ctx, render.call::<_, f64>(())) {
                Ok(v) => {
                    target = v;
                    fails = 0;
                }
                Err(e) => {
                    fails += 1;
                    if fails <= 3 {
                        log(&format!("[{}] rendu : {e}", usb.uid));
                    }
                    if fails > 30 {
                        result = Err(anyhow!("le plugin échoue en boucle : {e}"));
                        break;
                    }
                }
            }
            let (ioe, le) = {
                let d = dev.borrow();
                (d.io_errors, d.last_error.clone())
            };
            if ioe > 60 {
                result = Err(anyhow!("l'appareil ne répond plus : {le}"));
                break;
            }
            if first && fails == 0 && ioe == 0 {
                first = false;
                shared.lit();
                log(&format!("[{}] allumé à {} ms", usb.uid, shared.started.elapsed().as_millis()));
                shared.dev(&usb.uid, |i| i.status = "ok".into());
            }
            n += 1;
            if t0.elapsed() >= Duration::from_secs(2) {
                let fps = n as f32 / t0.elapsed().as_secs_f32();
                shared.dev(&usb.uid, |i| i.fps = fps);
                t0 = Instant::now();
                n = 0;
                let _ = ctx.drain_jobs();
            }
            let period = Duration::from_secs_f64(1.0 / if target > 0.0 { target } else { 33.0 });
            // Toujours céder un peu de temps, même si l'appareil est plus lent que la cible.
            std::thread::sleep(period.saturating_sub(tick.elapsed()).max(Duration::from_millis(1)));
        }
        grant(3);
        let sus = shared.suspended.load(Relaxed);
        if result.is_ok() {
            let _ = err(&ctx, f("shutdown").and_then(|f| f.call::<_, ()>((sus,))));
        }
        result
    })
}
