//! Dialogue daemon ↔ interface : canal nommé local, une requête JSON par ligne.
use crate::config::*;
use crate::{effect, engine, import, ram, update, wled};
use anyhow::{anyhow, Result};
use base64::Engine as _;
use interprocess::local_socket::{prelude::*, GenericNamespaced, ListenerOptions};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::Ordering::*;
use std::sync::Arc;

const PIPE: &str = "lueur-ipc-v1";
/// Aperçu envoyé à l'interface (moitié du canvas : 4 fois moins de données).
pub const PW: usize = W / 2;
pub const PH: usize = H / 2;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "cmd")]
pub enum Req {
    State,
    Frame,
    Effects,
    Library,
    SetEffect { id: String },
    SetProp { name: String, value: Value },
    ResetProps,
    Brightness { v: u8 },
    Fps { v: u32 },
    Enable { uid: String, on: bool },
    Setting { uid: String, name: String, value: Value },
    Place { key: String, p: Option<Placement> },
    Channels { uid: String, channel: String, comps: Vec<Component> },
    LinkWled { mac: String, on: bool },
    AddWled { ip: String },
    Pause { on: bool },
    Rescan,
    Import,
    Autostart { on: bool },
    /// Façon de répartir l'effet : "chacun", "ensemble" ou "manuel".
    Layout { mode: String },
    Places { p: Vec<(String, Placement)> },
    RemoveEffect { id: String },
    Wled { on: bool },
    RamSetup { on: bool },
    /// Recherche automatique des mises à jour.
    Updates { on: bool },
    UpdateCheck,
    Update,
    /// Réservé à l'assistant RAM.
    Ram { sticks: Vec<ram::Stick> },
    Quit,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct State {
    pub cfg: Config,
    pub devices: Vec<DevInfo>,
    pub paused: bool,
    pub user_paused: bool,
    pub conflicts: Vec<String>,
    pub effect_error: String,
    pub effect_fps: u32,
    pub first_light_ms: u64,
    pub autostart: bool,
    pub can_import: bool,
    pub ram_installed: bool,
    pub version: String,
    pub update: update::Update,
}

#[derive(Serialize, Deserialize)]
struct Resp {
    ok: bool,
    #[serde(default)]
    data: Value,
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
fn autostart() -> bool {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(RUN_KEY);
    k.is_ok_and(|k| k.get_value::<String, _>("Lueur").is_ok())
}
fn set_autostart(on: bool) -> Result<()> {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_SET_VALUE)?;
    if on {
        k.set_value("Lueur", &format!("\"{}\" --tray", std::env::current_exe()?.display()))?;
    } else if autostart() {
        k.delete_value("Lueur")?;
    }
    Ok(())
}

pub fn do_import(sh: &Shared) -> Result<String> {
    let (p, c, e) = import::files()?;
    let r = sh.edit(import::settings).unwrap_or_else(|e| format!("réglages non repris ({e})"));
    sh.reindex.store(true, SeqCst);
    sh.rescan.store(true, SeqCst);
    let s = format!("{p} plugins, {c} composants, {e} effets · {r}");
    log(&format!("import SignalRGB : {s}"));
    Ok(s)
}

fn handle(sh: &Arc<Shared>, r: Req) -> Result<Value> {
    let done = Ok(Value::Null);
    match r {
        Req::State => {
            let cfg = sh.cfg.lock().unwrap().clone();
            let devices = sh.devices.lock().unwrap().values().cloned().collect();
            Ok(serde_json::to_value(State {
                cfg,
                devices,
                paused: sh.paused.load(Relaxed),
                user_paused: sh.user_paused.load(Relaxed),
                conflicts: sh.conflicts.lock().unwrap().clone(),
                effect_error: sh.effect_error.lock().unwrap().clone(),
                effect_fps: sh.effect_fps.load(Relaxed),
                first_light_ms: sh.first_light_ms.load(Relaxed),
                autostart: autostart(),
                can_import: import::available(),
                ram_installed: ram::installed(),
                version: update::VERSION.into(),
                update: sh.update.lock().unwrap().clone(),
            })?)
        }
        Req::Frame => {
            let f = sh.frame.read().unwrap().clone();
            let mut o = Vec::with_capacity(PW * PH * 3);
            for y in 0..PH {
                for x in 0..PW {
                    let i = (y * 2 * W + x * 2) * 3;
                    o.extend_from_slice(&f[i..i + 3]);
                }
            }
            Ok(base64::engine::general_purpose::STANDARD.encode(o).into())
        }
        Req::Effects => Ok(serde_json::to_value(effect::list())?),
        Req::Library => Ok(serde_json::to_value(import::library())?),
        Req::SetEffect { id } => {
            effect::load(&id)?;
            sh.edit(|c| c.effect = id);
            done
        }
        Req::SetProp { name, value } => {
            sh.edit(|c| c.effect_settings.entry(c.effect.clone()).or_default().insert(name, value));
            done
        }
        Req::ResetProps => {
            sh.edit(|c| c.effect_settings.remove(&c.effect));
            done
        }
        Req::Brightness { v } => {
            sh.edit(|c| c.brightness = v.min(100));
            done
        }
        Req::Fps { v } => {
            sh.edit(|c| c.fps = v.clamp(10, 120));
            done
        }
        Req::Enable { uid, on } => {
            sh.edit(|c| c.devices.entry(uid).or_default().enabled = on);
            done
        }
        Req::Setting { uid, name, value } => {
            sh.edit(|c| c.devices.entry(uid).or_default().settings.insert(name, value));
            done
        }
        Req::Place { key, p } => {
            let ok = |p: &Placement| [p.x, p.y, p.sx, p.sy].iter().all(|v| v.is_finite() && v.abs() < 10_000.0) && p.sx > 0.0 && p.sy > 0.0;
            if p.as_ref().is_some_and(|p| !ok(p)) {
                return Err(anyhow!("placement invalide"));
            }
            sh.edit(|c| match p {
                Some(p) => drop(c.placements.insert(key, p)),
                None => drop(c.placements.remove(&key)),
            });
            done
        }
        Req::Channels { uid, channel, mut comps } => {
            if comps.iter().any(|c| c.leds.is_empty() || c.leds.len() > 2048 || c.map.len() != c.leds.len()) {
                return Err(anyhow!("composant invalide"));
            }
            sh.edit(|c| {
                let mut seen = c
                    .devices
                    .iter()
                    .flat_map(|(u, d)| d.channels.iter().map(move |(n, l)| (u, n, l)))
                    .filter(|x| !(*x.0 == uid && *x.1 == channel))
                    .flat_map(|x| x.2.iter().map(|c| c.id.clone()))
                    .collect();
                unique_ids(&mut comps, &mut seen);
                c.devices.entry(uid).or_default().channels.insert(channel, comps);
            });
            done
        }
        Req::LinkWled { mac, on } => {
            sh.edit(|c| c.wled.iter_mut().filter(|w| w.mac == mac).for_each(|w| w.linked = on));
            done
        }
        Req::AddWled { ip } => {
            let w = wled::probe(&ip).ok_or_else(|| anyhow!("aucun WLED à l'adresse {ip}"))?;
            let s = format!("{} ajouté ({} LED)", w.name, w.leds);
            wled::remember(sh, w, true);
            Ok(s.into())
        }
        Req::Pause { on } => {
            sh.user_paused.store(on, SeqCst);
            done
        }
        Req::Rescan => {
            sh.reindex.store(true, SeqCst);
            sh.rescan.store(true, SeqCst);
            done
        }
        Req::Import => Ok(do_import(sh)?.into()),
        Req::Autostart { on } => set_autostart(on).map(|_| Value::Null),
        Req::Layout { mode } => {
            if !["chacun", "ensemble", "manuel"].contains(&mode.as_str()) {
                return Err(anyhow!("disposition inconnue"));
            }
            let devs: Vec<DevInfo> = sh.devices.lock().unwrap().values().filter(|d| d.status != "désactivé").cloned().collect();
            sh.edit(|c| {
                // Superposés, les blocs seraient impossibles à attraper : on part de la version étalée.
                if mode == "manuel" && c.layout == "chacun" {
                    c.placements.extend(arrange("ensemble", &devs));
                }
                c.layout = mode;
            });
            done
        }
        Req::Places { p } => {
            let ok = |p: &Placement| [p.x, p.y, p.sx, p.sy].iter().all(|v| v.is_finite() && v.abs() < 10_000.0) && p.sx > 0.0 && p.sy > 0.0;
            if !p.iter().all(|p| ok(&p.1)) {
                return Err(anyhow!("placement invalide"));
            }
            sh.edit(|c| c.placements.extend(p));
            done
        }
        Req::RemoveEffect { id } => {
            effect::load(&id)?; // valide aussi le chemin
            if id.starts_with("builtin/") {
                return Err(anyhow!("cet effet fait partie de Lueur"));
            }
            // Mis de côté, pas détruit.
            let to = data_dir().join("effets-retires");
            std::fs::create_dir_all(&to)?;
            let f = effect::dir().join(&id);
            std::fs::rename(&f, to.join(f.file_name().unwrap_or_default()))?;
            sh.edit(|c| {
                if c.effect == id {
                    c.effect = Config::default().effect;
                }
            });
            Ok("Effet retiré de la liste. Le fichier reste dans le dossier effets-retires.".into())
        }
        Req::Wled { on } => {
            sh.edit(|c| c.wled_on = on);
            done
        }
        Req::RamSetup { on } => {
            ram::elevate(if on { "ram-installer" } else { "ram-retirer" })?;
            done
        }
        Req::Updates { on } => {
            sh.edit(|c| c.updates = on);
            done
        }
        // Une version trouvée s'affiche d'elle-même dans la fenêtre.
        Req::UpdateCheck => Ok(if update::check(sh)? { Value::Null } else { "Tu as déjà la dernière version.".into() }),
        Req::Update => update::begin(sh).map(|_| Value::Null),
        Req::Ram { sticks } => Ok(serde_json::to_value(ram::colors(sh, &sticks))?),
        Req::Quit => {
            sh.quit.store(true, SeqCst);
            done
        }
    }
}

/// Ouvre le canal. Échoue si un autre daemon l'occupe déjà (instance unique).
pub fn serve(sh: Arc<Shared>) -> Result<()> {
    let l = ListenerOptions::new().name(PIPE.to_ns_name::<GenericNamespaced>()?).create_sync()?;
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let sh = sh.clone();
            std::thread::spawn(move || {
                let mut c = BufReader::new(c);
                let mut s = String::new();
                while { s.clear(); matches!((&mut c).take(4 << 20).read_line(&mut s), Ok(n) if n > 0) } {
                    let r = serde_json::from_str::<Req>(&s).map_err(|e| anyhow!("{e}")).and_then(|r| handle(&sh, r));
                    let r = match r {
                        Ok(data) => Resp { ok: true, data },
                        Err(e) => Resp { ok: false, data: e.to_string().into() },
                    };
                    let mut b = serde_json::to_vec(&r).unwrap_or_default();
                    b.push(b'\n');
                    if c.get_mut().write_all(&b).is_err() {
                        break;
                    }
                }
            });
        }
    });
    Ok(())
}

pub struct Client(BufReader<std::fs::File>);
impl Client {
    pub fn connect() -> Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        // SECURITY_IDENTIFICATION : le serveur du canal ne peut pas emprunter nos droits,
        // ce qui compte pour l'assistant RAM, seul processus élevé.
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).security_qos_flags(0x0001_0000);
        let path = format!(r"\\.\pipe\{PIPE}");
        for _ in 0..20 {
            match o.open(&path) {
                Err(e) if e.raw_os_error() == Some(231) => std::thread::sleep(std::time::Duration::from_millis(25)), // toutes les instances occupées
                r => return Ok(Client(BufReader::new(r?))),
            }
        }
        Err(anyhow!("moteur occupé"))
    }
    pub fn call<T: DeserializeOwned>(&mut self, r: &Req) -> Result<T> {
        let mut b = serde_json::to_vec(r)?;
        b.push(b'\n');
        self.0.get_mut().write_all(&b)?;
        let mut s = String::new();
        if self.0.read_line(&mut s)? == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        let r: Resp = serde_json::from_str(&s)?;
        if !r.ok {
            return Err(anyhow!("{}", r.data.as_str().unwrap_or("erreur")));
        }
        Ok(serde_json::from_value(r.data)?)
    }
}

/// Threads du moteur, démarrés en parallèle.
pub fn start(sh: &Arc<Shared>) -> Vec<std::thread::JoinHandle<()>> {
    let go = |n: &str, f: fn(Arc<Shared>)| {
        let s = sh.clone();
        std::thread::Builder::new().name(n.into()).stack_size(4 << 20).spawn(move || f(s)).unwrap()
    };
    vec![go("effet", effect::run), go("appareils", engine::manager), go("wled", wled::run), go("mdns", wled::discover)]
}
