//! Effets : analyse des fichiers HTML/JS et boucle de rendu 320x200.
use crate::c2d::{css_filter, C2d, Style};
use crate::config::*;
use crate::{audio, screen};
use anyhow::{anyhow, Result};
use base64::Engine as _;
use rquickjs::{context::EvalOptions, function::Rest, CatchResultExt, Context, Ctx, Function, Object, Runtime, TypedArray};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const API: &str = include_str!("js/effect_api.js");

macro_rules! builtin {
    ($($n:literal),* $(,)?) => { &[$(($n, include_str!(concat!("../assets/effects/", $n, ".html")))),*] };
}
/// Effets livrés avec Lueur (écrits pour ce projet).
const BUILTIN: &[(&str, &str)] = builtin!(
    "Vague arc-en-ciel", "Couleur unie", "Respiration", "Dégradé fluide", "Feu", "Pluie", "Comètes",
    "Égaliseur musical", "Battement musical", "Ambiance écran",
);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prop {
    pub name: String,
    pub label: String,
    pub kind: String,
    pub default: String,
    pub min: f64,
    pub max: f64,
    pub values: Vec<String>,
    pub tooltip: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Meta {
    pub title: String,
    pub desc: String,
    pub props: Vec<Prop>,
}
#[derive(Default)]
pub struct Parsed {
    pub meta: Meta,
    pub canvases: Vec<(String, f64, f64)>,
    pub scripts: Vec<String>,
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// Attributs d'une balise ; renvoie aussi l'index du `>` final.
fn attrs(b: &[u8], mut i: usize) -> (Vec<(String, String)>, usize) {
    let mut v = vec![];
    let s = |a: usize, z: usize| String::from_utf8_lossy(&b[a..z]).to_string();
    while i < b.len() && b[i] != b'>' {
        if b[i].is_ascii_whitespace() || b[i] == b'/' {
            i += 1;
            continue;
        }
        let a = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'>' && !(b[i] == b'/' && b.get(i + 1) == Some(&b'>')) {
            i += 1;
        }
        let name = s(a, i).to_lowercase();
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let mut val = String::new();
        if b.get(j) == Some(&b'=') {
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            match b.get(j) {
                Some(q @ (b'"' | b'\'')) => {
                    let e = (j + 1..b.len()).find(|k| b[*k] == *q).unwrap_or(b.len());
                    val = s(j + 1, e);
                    i = (e + 1).min(b.len());
                }
                _ => {
                    let a = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    val = s(a, j);
                    i = j;
                }
            }
        }
        if i == a {
            i += 1; // caractère isolé inattendu : toujours progresser
        }
        v.push((name, unescape(&val)));
    }
    (v, i)
}

pub fn parse(html: &str) -> Parsed {
    let mut p = Parsed::default();
    let low = html.to_ascii_lowercase();
    let b = html.as_bytes();
    let mut i = 0;
    while let Some(o) = low[i..].find('<') {
        i += o;
        let rest = &low[i..];
        let tag = |t: &str| rest.starts_with(t) && rest.as_bytes().get(t.len()).is_none_or(|c| !c.is_ascii_alphanumeric());
        if rest.starts_with("<!--") {
            i += rest.find("-->").map(|e| e + 3).unwrap_or(rest.len());
        } else if tag("<title") {
            let a = i + rest.find('>').unwrap_or(6) + 1;
            let e = low[a.min(low.len())..].find("</title").map(|e| a + e).unwrap_or(a);
            p.meta.title = unescape(html.get(a..e).unwrap_or("").trim());
            i = e.max(i + 1);
        } else if tag("<script") {
            let (_, e) = attrs(b, i + 7);
            let a = (e + 1).min(low.len());
            let z = low[a..].find("</script").map(|z| a + z).unwrap_or(low.len());
            p.scripts.push(html[a..z].to_string());
            i = z.max(i + 1);
        } else if tag("<meta") || tag("<canvas") {
            let is_meta = tag("<meta");
            let (at, e) = attrs(b, i + if is_meta { 5 } else { 7 });
            let g = |k: &str| at.iter().find(|x| x.0 == k).map(|x| x.1.clone());
            if !is_meta {
                let n = |k: &str, d: f64| g(k).and_then(|v| v.trim_end_matches("px").parse().ok()).unwrap_or(d);
                p.canvases.push((g("id").unwrap_or_default(), n("width", 300.0), n("height", 150.0)));
            } else if let Some(d) = g("description") {
                p.meta.desc = d;
            } else if let Some(name) = g("property") {
                let ok = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
                if ok && !name.starts_with(|c: char| c.is_ascii_digit()) {
                    let num = |k: &str, d: f64| g(k).and_then(|v| v.parse().ok()).unwrap_or(d);
                    p.meta.props.push(Prop {
                        label: g("label").unwrap_or_else(|| name.clone()),
                        kind: g("type").unwrap_or_default().to_lowercase(),
                        default: g("default").unwrap_or_default(),
                        min: num("min", 0.0),
                        max: num("max", 100.0),
                        values: g("values").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                        tooltip: g("tooltip").unwrap_or_default(),
                        name,
                    });
                }
            }
            i = e.max(i + 1);
        } else {
            i += 1;
        }
    }
    p
}

pub fn dir() -> PathBuf {
    data_dir().join("effects")
}

/// Identifiants : `builtin/Nom` ou chemin relatif au dossier `effects`.
pub fn list() -> Vec<(String, Meta)> {
    let mut v: Vec<(String, Meta)> = BUILTIN
        .iter()
        .map(|(n, h)| {
            let mut m = parse(h).meta;
            m.title = n.to_string();
            (format!("builtin/{n}"), m)
        })
        .collect();
    let mut st = vec![dir()];
    let mut own = vec![];
    while let Some(d) = st.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                st.push(p);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("html")) {
                let Ok(b) = std::fs::read(&p) else { continue };
                let mut m = parse(&String::from_utf8_lossy(&b)).meta;
                if m.title.is_empty() {
                    m.title = p.file_stem().unwrap_or_default().to_string_lossy().into();
                }
                let rel = p.strip_prefix(dir()).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                own.push((rel, m));
            }
        }
    }
    own.sort_by_key(|a| a.1.title.to_lowercase());
    v.extend(own);
    v
}

pub fn load(id: &str) -> Result<String> {
    if let Some(n) = id.strip_prefix("builtin/") {
        return BUILTIN.iter().find(|b| b.0 == n).map(|b| b.1.to_string()).ok_or_else(|| anyhow!("effet inconnu : {id}"));
    }
    if id.split('/').any(|s| s == "..") || id.contains(':') || id.starts_with('/') {
        return Err(anyhow!("chemin d'effet refusé"));
    }
    Ok(String::from_utf8_lossy(&std::fs::read(dir().join(id))?).to_string())
}

struct Out {
    rgb: Vec<u8>,
    fail: String,
}

pub struct Engine {
    ctx: Context,
    _rt: Runtime,
    out: Rc<RefCell<Out>>,
    budget: Rc<RefCell<Instant>>,
    meta: Meta,
    vals: Map<String, Value>,
}

fn data_url(s: &str) -> Option<Vec<u8>> {
    let (head, body) = s.strip_prefix("data:")?.split_once(',')?;
    head.ends_with("base64").then(|| base64::engine::general_purpose::STANDARD.decode(body.trim()).ok()).flatten()
}

impl Engine {
    pub fn new(html: &str, vals: Map<String, Value>) -> Result<Self> {
        let mut p = parse(html);
        if p.canvases.is_empty() {
            p.canvases.push((String::new(), W as f64, H as f64));
        }
        let rt = Runtime::new()?;
        rt.set_memory_limit(192 << 20);
        rt.set_max_stack_size(768 << 10);
        let budget = Rc::new(RefCell::new(Instant::now() + Duration::from_secs(5)));
        let b2 = budget.clone();
        rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > *b2.borrow())));
        let ctx = Context::full(&rt)?;
        let out = Rc::new(RefCell::new(Out { rgb: vec![0; W * H * 3], fail: String::new() }));
        let mut e = Engine { ctx, _rt: rt, out, budget, meta: p.meta.clone(), vals: Map::new() };
        let ctx = e.ctx.clone();
        ctx.with(|ctx| -> Result<()> {
            Self::install(&ctx, &e.out, &p).catch(&ctx).map_err(|e| anyhow!("{e}"))?;
            e.vals = vals;
            for i in 0..e.meta.props.len() {
                e.push(&ctx, i, false);
            }
            for s in &p.scripts {
                let mut o = EvalOptions::default();
                o.strict = false;
                o.global = true;
                if let Err(x) = ctx.eval_with_options::<(), _>(s.as_str(), o).catch(&ctx) {
                    e.out.borrow_mut().fail = x.to_string();
                }
            }
            for ev in ["DOMContentLoaded", "load"] {
                let _ = ctx.globals().get::<_, Function>("__fire").and_then(|f| f.call::<_, ()>((ev,)));
            }
            for i in 0..e.meta.props.len() {
                e.notify(&ctx, &e.meta.props[i].name);
            }
            let _ = ctx.drain_jobs();
            Ok(())
        })?;
        Ok(e)
    }

    fn push(&self, ctx: &Ctx, i: usize, notify: bool) {
        let p = &self.meta.props[i];
        let v = self.vals.get(&p.name);
        let s = match v {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => p.default.clone(),
        };
        let g = ctx.globals();
        let _ = match p.kind.as_str() {
            "boolean" => g.set(p.name.as_str(), matches!(s.as_str(), "1" | "true" | "1.0")),
            "number" | "hue" => g.set(p.name.as_str(), s.trim().parse::<f64>().unwrap_or(0.0)),
            _ => g.set(p.name.as_str(), s),
        };
        if notify {
            self.notify(ctx, &p.name);
        }
    }
    fn notify(&self, ctx: &Ctx, name: &str) {
        let _ = ctx.globals().get::<_, Function>("__notify").and_then(|f| f.call::<_, ()>((name,)));
    }
    pub fn update(&mut self, vals: Map<String, Value>) {
        let old = std::mem::replace(&mut self.vals, vals);
        *self.budget.borrow_mut() = Instant::now() + Duration::from_secs(2);
        let ctx = self.ctx.clone();
        ctx.with(|ctx| {
            for i in 0..self.meta.props.len() {
                let n = &self.meta.props[i].name;
                if old.get(n) != self.vals.get(n) {
                    self.push(&ctx, i, true);
                }
            }
        });
    }
    /// Avance d'une image. `t` : temps de l'effet en millisecondes.
    pub fn tick(&mut self, t: f64) -> Result<()> {
        *self.budget.borrow_mut() = Instant::now() + Duration::from_secs(1);
        let ctx = self.ctx.clone();
        ctx.with(|ctx| {
            let r = ctx.globals().get::<_, Function>("__tick").and_then(|f| f.call::<_, ()>((t,))).catch(&ctx).map_err(|e| anyhow!("{e}"));
            let _ = ctx.drain_jobs();
            r
        })
    }
    pub fn rgb(&self) -> Vec<u8> {
        self.out.borrow().rgb.clone()
    }
    pub fn error(&self) -> String {
        self.out.borrow().fail.clone()
    }

    fn install<'js>(ctx: &Ctx<'js>, out: &Rc<RefCell<Out>>, p: &Parsed) -> rquickjs::Result<()> {
        let c2d = Rc::new(RefCell::new(C2d::new()));
        let (n, e) = (Object::new(ctx.clone())?, Object::new(ctx.clone())?);
        macro_rules! f {
            ($o:ident, $name:literal, |$($a:ident : $t:ty),*| -> $r:ty $b:block) => {
                $o.set($name, Function::new(ctx.clone(), move |$($a: $t),*| -> $r { $b })?)?;
            };
        }
        let c = c2d.clone();
        f!(n, "op", |code: i32, id: usize, a: Rest<f64>| -> () { c.borrow_mut().op(code, id, &a.0) });
        let c = c2d.clone();
        f!(n, "create", |w: f64, h: f64| -> usize { c.borrow_mut().create(w, h) });
        let c = c2d.clone();
        f!(n, "color", |id: usize, k: bool, s: String| -> () { c.borrow_mut().set_color(id, k, &s) });
        let c = c2d.clone();
        f!(n, "gradient", |id: usize, k: bool, p: Vec<f64>, o: Vec<f64>, s: Vec<String>| -> () { c.borrow_mut().set_gradient(id, k, &p, &o, &s) });
        let c = c2d.clone();
        f!(n, "pattern", |id: usize, k: bool, src: usize| -> () { c.borrow_mut().set_style(id, k, Style::Pattern { src }) });
        let c = c2d.clone();
        f!(n, "transform", |id: usize| -> Vec<f64> { c.borrow().transform_of(id) });
        let c = c2d.clone();
        f!(n, "measure", |id: usize, s: String| -> f64 { c.borrow_mut().measure(id, &s) });
        let c = c2d.clone();
        f!(n, "text", |id: usize, s: String, x: f64, y: f64, k: bool| -> () { c.borrow_mut().text(id, &s, x, y, k) });
        let c = c2d.clone();
        f!(n, "getImage", |ctx: Ctx<'js>, id: usize, x: i32, y: i32, w: i32, h: i32| -> rquickjs::Result<TypedArray<'js, u8>> {
            TypedArray::new(ctx, c.borrow().get_image(id, x, y, w, h))
        });
        let c = c2d.clone();
        f!(n, "putImage", |id: usize, d: TypedArray<'js, u8>, w: i32, h: i32, x: i32, y: i32| -> () {
            // SAFETY : aucun JS ne s'exécute pendant la copie.
            if let Some(b) = unsafe { d.as_bytes() } { c.borrow_mut().put_image(id, b, w, h, x, y) }
        });
        let c = c2d.clone();
        f!(n, "loadImage", |s: String| -> Vec<f64> {
            let mut c = c.borrow_mut();
            match data_url(&s).and_then(|b| c.load_image(&b)) {
                Some(id) => vec![id as f64, c.canv[id].pm.width() as f64, c.canv[id].pm.height() as f64],
                None => vec![],
            }
        });
        let (c, o) = (c2d.clone(), out.clone());
        f!(n, "show", |ids: Vec<usize>, filter: String| -> () {
            let (c, mut o) = (c.borrow(), o.borrow_mut());
            let rgb = &mut o.rgb;
            rgb.fill(0);
            for id in ids {
                let Some(cv) = c.canv.get(id) else { continue };
                let (w, h) = (cv.pm.width() as usize, cv.pm.height() as usize);
                let px = cv.pm.data();
                for y in 0..h.min(H) {
                    for x in 0..w.min(W) {
                        let (s, d) = ((y * w + x) * 4, (y * W + x) * 3);
                        let ia = 255 - px[s + 3] as u32; // prémultiplié
                        for k in 0..3 {
                            rgb[d + k] = (px[s + k] as u32 + rgb[d + k] as u32 * ia / 255).min(255) as u8;
                        }
                    }
                }
            }
            if !filter.is_empty() { css_filter(rgb, W, H, &filter); }
        });

        let cv: Vec<Value> = p.canvases.iter().map(|c| serde_json::json!({ "id": c.0, "w": c.1, "h": c.2 })).collect();
        let cv = Value::from(cv).to_string();
        f!(e, "canvases", | | -> String { cv.clone() });
        f!(e, "log", |s: String| -> () { log(&format!("[effet] {s}")) });
        let o = out.clone();
        f!(e, "fail", |s: String| -> () { o.borrow_mut().fail = s });
        f!(e, "level", | | -> f64 { audio::get().level });
        f!(e, "density", | | -> f64 { audio::get().density });
        f!(e, "db", | | -> Vec<f32> { audio::get().db.to_vec() });
        f!(e, "freq", | | -> Vec<i32> { audio::get().freq.iter().map(|v| *v as i32).collect() });
        f!(e, "zone", |k: usize| -> Vec<i32> { screen::get().hsl[k.min(2)].iter().map(|v| *v as i32).collect() });
        f!(e, "image", |ctx: Ctx<'js>| -> rquickjs::Result<TypedArray<'js, u8>> { TypedArray::new(ctx, screen::get().rgba.clone()) });
        ctx.globals().set("__c", n)?;
        ctx.globals().set("__e", e)?;
        ctx.eval::<(), _>(API)
    }
}

/// Boucle de rendu : un seul effet actif à la fois, coupée quand rien n'est piloté.
pub fn run(sh: Arc<Shared>) {
    let mut cur: Option<(String, Engine)> = None;
    let mut ver = 0;
    let mut t = 0.0f64;
    let (mut t0, mut n) = (Instant::now(), 0u32);
    let mut next = Instant::now();
    while !sh.stopping() {
        if sh.paused.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            next = Instant::now();
            continue;
        }
        let v = sh.version.load(SeqCst);
        if v != ver {
            ver = v;
            let (id, vals) = {
                let g = sh.cfg.lock().unwrap();
                (g.effect.clone(), g.effect_settings.get(&g.effect).cloned().unwrap_or_default())
            };
            match &mut cur {
                Some((c, e)) if *c == id => e.update(vals),
                _ => {
                    cur = None; // libère l'ancien moteur avant de charger le nouveau
                    match load(&id).and_then(|h| Engine::new(&h, vals)) {
                        Ok(e) => cur = Some((id, e)),
                        Err(x) => {
                            log(&format!("effet « {id} » : {x}"));
                            *sh.effect_error.lock().unwrap() = x.to_string();
                        }
                    }
                }
            }
        }
        let fps = sh.cfg.lock().unwrap().fps.clamp(10, 120);
        if let Some((_, e)) = &mut cur {
            t += 1000.0 / fps as f64;
            let r = e.tick(t);
            let mut msg = e.error();
            if let Err(x) = r {
                msg = x.to_string();
            }
            let mut g = sh.effect_error.lock().unwrap();
            if *g != msg {
                *g = msg;
            }
            drop(g);
            let f: Frame = Arc::new(e.rgb());
            *sh.frame.write().unwrap() = f;
        }
        n += 1;
        if t0.elapsed() >= Duration::from_secs(1) {
            sh.effect_fps.store((n as f32 / t0.elapsed().as_secs_f32()).round() as u32, Relaxed);
            t0 = Instant::now();
            n = 0;
        }
        next += Duration::from_secs_f64(1.0 / fps as f64);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now; // en retard : on ne cherche pas à rattraper par rafales
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loose_html() {
        let p = parse(r##"<head><title>A &amp; B</title><!-- <meta property="no" type="number"> -->
          <meta property="speed" label="Vitesse" type="number" min="1" max="9" default="3">
          <meta property='mode' type='combobox' values='A,B , C' default='B'/>
          <meta property="bad name" type="number"></head><canvas id="c" width="320" height="200"></canvas>
          <script>if (1<2) { var a = "<b>"; }</script>"##);
        assert_eq!(p.meta.title, "A & B");
        assert_eq!(p.meta.props.len(), 2);
        assert_eq!(p.meta.props[0].max, 9.0);
        assert_eq!(p.meta.props[1].values, ["A", "B", "C"]);
        assert_eq!(p.canvases, [("c".to_string(), 320.0, 200.0)]);
        assert!(p.scripts[0].contains("<b>"));
    }

    #[test]
    fn effect_reacts_to_settings() {
        let html = r##"<meta property="col" type="color" default="#ff0000"><canvas id="k" width="320" height="200"></canvas>
          <script>const x = document.getElementById("k").getContext("2d"); let calls = 0;
          function oncolChanged(){ calls++; }
          function f(){ x.fillStyle = col; x.fillRect(0,0,320,200); requestAnimationFrame(f); } f();</script>"##;
        let mut e = Engine::new(html, Map::new()).unwrap();
        e.tick(16.0).unwrap();
        assert_eq!(e.error(), "");
        assert_eq!(&e.rgb()[..3], [255, 0, 0]);
        let mut m = Map::new();
        m.insert("col".into(), "#0000ff".into());
        e.update(m);
        e.tick(32.0).unwrap();
        assert_eq!(&e.rgb()[..3], [0, 0, 255]);
    }

    #[test]
    fn infinite_loop_is_interrupted() {
        let mut e = Engine::new("<script>requestAnimationFrame(()=>{while(true){}})</script>", Map::new()).unwrap();
        let t = Instant::now();
        let _ = e.tick(1.0);
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn builtins_render_something() {
        for (n, h) in BUILTIN {
            let mut e = Engine::new(h, Map::new()).unwrap();
            let mut lit = false;
            for i in 1..90 {
                e.tick(i as f64 * 16.7).unwrap();
                lit |= e.rgb().iter().any(|v| *v > 20);
            }
            assert_eq!(e.error(), "", "{n}");
            if !n.contains("musical") && !n.contains("écran") {
                assert!(lit, "{n} reste noir");
            }
        }
    }

    #[test]
    fn effect_path_cannot_escape() {
        assert!(load("../config.json").is_err());
        assert!(load("C:/Windows/win.ini").is_err());
    }
}
