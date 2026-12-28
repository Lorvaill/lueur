//! Configuration persistante et état partagé entre threads.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, RwLock};

pub const W: usize = 320;
pub const H: usize = 200;

pub fn data_dir() -> PathBuf {
    let p = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_else(|| ".".into())).join("Lueur");
    let _ = std::fs::create_dir_all(&p);
    p
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub sx: f32,
    pub sy: f32,
}

impl Placement {
    /// Placement par défaut : centré, à l'échelle la plus grande qui reste confortable.
    pub fn fit(w: f32, h: f32) -> Self {
        let s = (272.0 / w.max(1.0)).min(160.0 / h.max(1.0)).min(40.0);
        Placement { x: (W as f32 - w * s) / 2.0, y: (H as f32 - h * s) / 2.0, sx: s, sy: s }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Component {
    pub id: String,
    pub name: String,
    pub w: f32,
    pub h: f32,
    /// Position de chaque point lumineux dans la grille du composant.
    pub leds: Vec<[f32; 2]>,
    /// `map[j]` = rang physique, sur le fil, du point `leds[j]`.
    pub map: Vec<usize>,
}

impl Component {
    pub fn strip(id: String, n: usize) -> Self {
        Component {
            id,
            name: format!("Bande {n} LED"),
            w: n as f32,
            h: 1.0,
            leds: (0..n).map(|i| [i as f32, 0.0]).collect(),
            map: (0..n).collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceCfg {
    pub enabled: bool,
    pub settings: Map<String, Value>,
    pub channels: BTreeMap<String, Vec<Component>>,
}
impl Default for DeviceCfg {
    fn default() -> Self {
        DeviceCfg { enabled: true, settings: Map::new(), channels: BTreeMap::new() }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WledCfg {
    pub mac: String,
    pub name: String,
    pub ip: String,
    pub leds: usize,
    /// L'utilisateur a accepté de piloter cet appareil.
    pub linked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub effect: String,
    pub effect_settings: HashMap<String, Map<String, Value>>,
    pub brightness: u8,
    pub fps: u32,
    pub devices: BTreeMap<String, DeviceCfg>,
    pub placements: BTreeMap<String, Placement>,
    pub wled: Vec<WledCfg>,
    pub imported: bool,
    /// "chacun" : chaque appareil montre tout l'effet ; "ensemble" : l'effet traverse le setup ;
    /// "manuel" : blocs placés par l'utilisateur.
    pub layout: String,
    /// Chercher et piloter des contrôleurs WLED (rubans Wi-Fi). Éteint par défaut.
    pub wled_on: bool,
    /// Chercher une nouvelle version au démarrage puis chaque jour.
    pub updates: bool,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            effect: "builtin/Vague arc-en-ciel".into(),
            effect_settings: HashMap::new(),
            brightness: 100,
            fps: 60,
            devices: BTreeMap::new(),
            placements: BTreeMap::new(),
            wled: vec![],
            imported: false,
            layout: "chacun".into(),
            wled_on: false,
            updates: true,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let p = data_dir().join("config.json");
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b).map(Config::migrate).unwrap_or_else(|e| {
                // On ne détruit jamais une config illisible : on la met de côté.
                log(&format!("config.json illisible ({e}), copie dans config.bad.json"));
                let _ = std::fs::copy(&p, data_dir().join("config.bad.json"));
                Config::default()
            }),
            Err(_) => Config::default(),
        }
    }
    /// Effets renommés depuis la première version.
    fn migrate(mut self) -> Self {
        for (a, b) in [("builtin/Spectre audio", "builtin/Égaliseur musical"), ("builtin/Pulsation audio", "builtin/Battement musical")] {
            if self.effect == a {
                self.effect = b.into();
            }
            if let Some(s) = self.effect_settings.remove(a) {
                self.effect_settings.insert(b.into(), s);
            }
        }
        self
    }
    fn save(&self) -> std::io::Result<()> {
        let d = data_dir();
        let tmp = d.join("config.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, d.join("config.json"))
    }
}

/// Zone lumineuse plaçable sur le canvas (périphérique, sous-zone ou composant).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Zone {
    pub key: String,
    pub name: String,
    pub w: f32,
    pub h: f32,
    pub leds: Vec<[f32; 2]>,
    pub place: Placement,
    /// Canal d'origine : les zones d'un même canal forment un seul bloc à l'écran.
    #[serde(default)]
    pub group: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub name: String,
    pub limit: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DevInfo {
    pub uid: String,
    pub name: String,
    pub kind: String,
    pub plugin: String,
    /// "ok" | "erreur" | "désactivé" | "non pris en charge" | "démarrage" | "en pause"
    pub status: String,
    pub error: String,
    pub fps: f32,
    pub zones: Vec<Zone>,
    pub channels: Vec<ChannelInfo>,
    pub props: Vec<Value>,
}

pub type Frame = Arc<Vec<u8>>; // RGB, W*H*3

pub struct Shared {
    pub frame: RwLock<Frame>,
    pub cfg: Mutex<Config>,
    /// Incrémentée à chaque changement : les threads relisent alors leur part.
    pub version: AtomicU64,
    save_due: AtomicBool,
    pub devices: Mutex<BTreeMap<String, DevInfo>>,
    pub paused: AtomicBool,
    pub user_paused: AtomicBool,
    pub suspended: AtomicBool,
    pub quit: AtomicBool,
    pub rescan: AtomicBool,
    pub reindex: AtomicBool,
    /// Dernière demande de l'assistant RAM (ms).
    pub ram_seen: AtomicU64,
    pub effect_error: Mutex<String>,
    pub effect_fps: AtomicU32,
    pub conflicts: Mutex<Vec<String>>,
    pub update: Mutex<crate::update::Update>,
    pub started: std::time::Instant,
    pub first_light_ms: AtomicU64,
}

impl Shared {
    pub fn new(cfg: Config) -> Arc<Self> {
        Arc::new(Shared {
            frame: RwLock::new(Arc::new(vec![0; W * H * 3])),
            cfg: Mutex::new(cfg),
            version: AtomicU64::new(1),
            save_due: AtomicBool::new(false),
            devices: Mutex::new(BTreeMap::new()),
            paused: AtomicBool::new(false),
            user_paused: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            rescan: AtomicBool::new(false),
            reindex: AtomicBool::new(false),
            ram_seen: AtomicU64::new(0),
            effect_error: Mutex::new(String::new()),
            effect_fps: AtomicU32::new(0),
            conflicts: Mutex::new(vec![]),
            update: Default::default(),
            started: std::time::Instant::now(),
            first_light_ms: AtomicU64::new(0),
        })
    }
    pub fn edit<R>(&self, f: impl FnOnce(&mut Config) -> R) -> R {
        let r = f(&mut self.cfg.lock().unwrap());
        self.version.fetch_add(1, SeqCst);
        self.save_due.store(true, SeqCst);
        r
    }
    /// Écrit la config si elle a changé (appelé périodiquement : évite une écriture par glissement).
    pub fn flush(&self) {
        if self.save_due.swap(false, SeqCst) {
            let c = self.cfg.lock().unwrap().clone();
            if let Err(e) = c.save() {
                log(&format!("sauvegarde impossible : {e}"));
            }
        }
    }
    pub fn stopping(&self) -> bool {
        self.quit.load(Relaxed)
    }
    pub fn halted(&self) -> bool {
        self.paused.load(Relaxed) || self.quit.load(Relaxed)
    }
    pub fn dev<R>(&self, uid: &str, f: impl FnOnce(&mut DevInfo) -> R) -> R {
        let mut g = self.devices.lock().unwrap();
        f(g.entry(uid.to_string()).or_insert_with(|| DevInfo { uid: uid.into(), ..Default::default() }))
    }
    pub fn lit(&self) {
        let ms = self.started.elapsed().as_millis() as u64;
        let _ = self.first_light_ms.compare_exchange(0, ms.max(1), SeqCst, SeqCst);
    }
}

/// Couleur d'un point : moyenne de la zone du canvas couverte par la LED.
pub fn sample(frame: &[u8], p: &Placement, lx: f32, ly: f32, bright: u32) -> [u8; 3] {
    let (cx, cy) = (p.x + (lx + 0.5) * p.sx, p.y + (ly + 0.5) * p.sy);
    let r = (p.sx.abs().min(p.sy.abs()) * 0.3).clamp(0.0, 6.0) as i32;
    let (cx, cy) = (cx as i32, cy as i32);
    let mut s = [0u32; 3];
    let mut n = 0u32;
    let step = if r > 3 { 2 } else { 1 };
    let mut y = cy - r;
    while y <= cy + r {
        let yy = y.clamp(0, H as i32 - 1) as usize;
        let mut x = cx - r;
        while x <= cx + r {
            let xx = x.clamp(0, W as i32 - 1) as usize;
            let o = (yy * W + xx) * 3;
            for k in 0..3 {
                s[k] += frame[o + k] as u32;
            }
            n += 1;
            x += step;
        }
        y += step;
    }
    s.map(|v| (v / n * bright / 100) as u8)
}

/// Couleurs d'un composant remises dans l'ordre du fil.
pub fn component_colors(frame: &[u8], c: &Component, p: &Placement, bright: u32) -> Vec<u8> {
    let mut out = vec![0u8; c.leds.len() * 3];
    for (j, l) in c.leds.iter().enumerate() {
        let i = c.map.get(j).copied().unwrap_or(j);
        if i < c.leds.len() {
            out[i * 3..i * 3 + 3].copy_from_slice(&sample(frame, p, l[0], l[1], bright));
        }
    }
    out
}

pub fn placement(c: &Config, key: &str, w: f32, h: f32) -> Placement {
    c.placements.get(key).copied().unwrap_or_else(|| Placement::fit(w, h))
}

/// Blocs d'un appareil : un par canal, plus un pour l'appareil lui-même.
pub fn blocks(d: &DevInfo) -> Vec<(String, Vec<&Zone>)> {
    let mut v: Vec<(String, Vec<&Zone>)> = vec![];
    for z in &d.zones {
        match v.iter_mut().find(|b| b.0 == z.group) {
            Some(b) => b.1.push(z),
            None => v.push((z.group.clone(), vec![z])),
        }
    }
    v
}

/// Remplit le rectangle (x, y, w, h) avec les zones d'un bloc, en grille.
fn fill(zones: &[&Zone], r: (f32, f32, f32, f32), out: &mut BTreeMap<String, Placement>) {
    let n = zones.len();
    if n == 0 {
        return;
    }
    let tall = zones[0].h > zones[0].w * 2.0; // barrettes de RAM : côte à côte
    let cols = if tall { n } else { ((n as f32 * r.2 / r.3).sqrt().ceil() as usize).clamp(1, n) };
    let rows = n.div_ceil(cols);
    let (cw, ch) = (r.2 / cols as f32, r.3 / rows as f32);
    let pad = if n > 1 { 0.92 } else { 1.0 };
    for (i, z) in zones.iter().enumerate() {
        let (w, h) = (z.w.max(0.1), z.h.max(0.1));
        let (mut sx, mut sy) = (cw * pad / w, ch * pad / h);
        // Un ventilateur reste rond ; une bande, elle, s'étire sur toute la largeur.
        if n > 1 && (0.5..=2.0).contains(&(w / h)) {
            sx = sx.min(sy);
            sy = sx;
        }
        let (x, y) = (r.0 + (i % cols) as f32 * cw, r.1 + (i / cols) as f32 * ch);
        out.insert(z.key.clone(), Placement { x: x + (cw - w * sx) / 2.0, y: y + (ch - h * sy) / 2.0, sx, sy });
    }
}

/// Disposition automatique. Vide en mode manuel.
pub fn arrange(mode: &str, devs: &[DevInfo]) -> BTreeMap<String, Placement> {
    let mut out = BTreeMap::new();
    let all: Vec<_> = devs.iter().flat_map(blocks).collect();
    let (w, h) = (W as f32, H as f32);
    match mode {
        "manuel" => {}
        "ensemble" => {
            let cols = ((all.len() as f32 * 1.3).sqrt().ceil() as usize).max(1);
            let rows = all.len().div_ceil(cols).max(1);
            let (cw, ch) = (w / cols as f32, h / rows as f32);
            for (i, b) in all.iter().enumerate() {
                let r = ((i % cols) as f32 * cw + 6.0, (i / cols) as f32 * ch + 6.0, cw - 12.0, ch - 12.0);
                fill(&b.1, r, &mut out);
            }
        }
        _ => all.iter().for_each(|b| fill(&b.1, (0.0, 0.0, w, h), &mut out)),
    }
    out
}

/// Retire des composants les identifiants dupliqués (sinon deux zones partagent un placement).
pub fn unique_ids(list: &mut [Component], seen: &mut HashSet<String>) {
    for c in list {
        while c.id.is_empty() || !seen.insert(c.id.clone()) {
            c.id = new_id();
        }
    }
}

pub fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u8(1);
    format!("c{:016x}", h.finish())
}

static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);
/// Recopie du journal dans le terminal. Coupée pour le moteur : une sortie que personne ne lit
/// se remplit et bloquerait les threads des appareils.
pub static ECHO: AtomicBool = AtomicBool::new(true);
pub static LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static LOG_BYTES: AtomicU64 = AtomicU64::new(0);

pub fn log(s: &str) {
    use std::io::Write;
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let t = T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f32();
    let line = format!("[{t:9.3}] {s}\n");
    if ECHO.load(Relaxed) {
        let _ = std::io::stderr().write_all(line.as_bytes());
        // Une commande ponctuelle n'écrase pas le journal du moteur.
        if LOG_FILE.get().is_none() {
            return;
        }
    }
    // Un plugin bavard ne doit pas pouvoir remplir le disque.
    if LOG_BYTES.fetch_add(line.len() as u64, Relaxed) > 4_000_000 {
        return;
    }
    let mut g = LOG.lock().unwrap();
    if g.is_none() {
        *g = std::fs::File::create(LOG_FILE.get().cloned().unwrap_or_else(|| data_dir().join("lueur.log"))).ok();
    }
    if let Some(f) = g.as_mut() {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_placement_matches_measured_layout() {
        // Valeurs relevées dans une installation réelle : bande de 60 → 4.533, zone 3x3 → 40 à (100,40).
        assert!((Placement::fit(60.0, 1.0).sx - 4.5333).abs() < 0.001);
        assert_eq!(Placement::fit(3.0, 3.0), Placement { x: 100.0, y: 40.0, sx: 40.0, sy: 40.0 });
        assert_eq!(Placement::fit(4.0, 4.0), Placement { x: 80.0, y: 20.0, sx: 40.0, sy: 40.0 });
    }

    #[test]
    fn automatic_layouts_stay_on_canvas() {
        let z = |k: &str, w: f32, h: f32, g: &str| Zone { key: k.into(), w, h, group: g.into(), ..Default::default() };
        let mut fans: Vec<Zone> = (0..26).map(|i| z(&format!("f{i}"), 4.0, 4.0, "Canal 1")).collect();
        fans.push(z("bande", 60.0, 1.0, "Canal 2"));
        let devs = [DevInfo { zones: fans, ..Default::default() }, DevInfo { zones: vec![z("r1", 1.0, 10.0, ""), z("r2", 1.0, 10.0, "")], ..Default::default() }];
        for m in ["chacun", "ensemble"] {
            let p = arrange(m, &devs);
            assert_eq!(p.len(), 29);
            for (k, p) in &p {
                let z = devs.iter().flat_map(|d| &d.zones).find(|z| z.key == *k).unwrap();
                assert!(p.x > -0.1 && p.y > -0.1 && p.x + z.w * p.sx < 320.1 && p.y + z.h * p.sy < 200.1, "{m} {k} {p:?}");
            }
        }
        assert_eq!(arrange("chacun", &devs)["bande"].sx, 320.0 / 60.0);
        assert!(arrange("manuel", &devs).is_empty());
    }

    #[test]
    fn mapping_goes_from_grid_to_wire() {
        let mut f = vec![0u8; W * H * 3];
        // moitié droite blanche
        for y in 0..H {
            for x in W / 2..W {
                f[(y * W + x) * 3] = 255;
            }
        }
        let c = Component { leds: vec![[0.0, 0.0], [1.0, 0.0]], map: vec![1, 0], w: 2.0, h: 1.0, ..Default::default() };
        let p = Placement { x: 0.0, y: 0.0, sx: 160.0, sy: 200.0 };
        let v = component_colors(&f, &c, &p, 100);
        assert_eq!((v[0], v[3]), (255, 0));
    }

    #[test]
    fn sampling_outside_canvas_is_clamped() {
        let f = vec![9u8; W * H * 3];
        let p = Placement { x: -500.0, y: 900.0, sx: 3.0, sy: 3.0 };
        assert_eq!(sample(&f, &p, 0.0, 0.0, 100), [9, 9, 9]);
        assert_eq!(sample(&f, &p, 0.0, 0.0, 0), [0, 0, 0]);
    }
}
