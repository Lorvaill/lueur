//! Gestion des appareils : index des plugins, branchement à chaud, conflits.
use crate::config::*;
use crate::hid::{self, UsbDevice};
use crate::{import, plugin};
use std::collections::{hash_map::DefaultHasher, BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;

struct Running {
    stop: Arc<AtomicBool>,
    th: JoinHandle<()>,
}

/// Fichiers JS d'un dossier + empreinte (chemin, taille, date) lue sans ouvrir les fichiers.
fn js_files(d: &Path, v: &mut Vec<PathBuf>, sig: &mut DefaultHasher) {
    let mut e: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| (e.path(), e.metadata().ok())).collect();
    e.sort_by(|a, b| a.0.cmp(&b.0));
    for (p, m) in e {
        let Some(m) = m else { continue };
        if m.is_dir() {
            js_files(&p, v, sig);
        } else if p.extension().is_some_and(|x| x == "js") && !p.to_string_lossy().contains(".test") {
            (&p, m.len(), m.modified().ok()).hash(sig);
            v.push(p);
        }
    }
}

/// Plugins compatibles avec les VID branchés. On ne lance le moteur JS que sur les fichiers
/// qui mentionnent un de ces VID, et le résultat est gardé tant que rien ne change sur le disque.
pub fn index(sh: &Arc<Shared>, vids: &[u16]) -> Vec<plugin::Plugin> {
    let mut sig = DefaultHasher::new();
    (env!("CARGO_PKG_VERSION"), vids).hash(&mut sig);
    let mut files = vec![];
    // Ordre de priorité croissant : le dernier plugin trouvé pour un appareil gagne.
    for d in ["signalrgb", "addons", "lueur", "perso"] {
        js_files(&import::plugins_dir().join(d), &mut files, &mut sig);
    }
    let sig = sig.finish();
    let cache = data_dir().join("index.json");
    if let Some((s, v)) = std::fs::read(&cache).ok().and_then(|b| serde_json::from_slice::<(u64, Vec<plugin::Plugin>)>(&b).ok()) {
        if s == sig {
            return v;
        }
    }
    let pats: Vec<String> = vids.iter().flat_map(|v| [format!("0x{v:04x}"), format!("0x{v:x}")]).collect();
    let read = |f: &PathBuf| -> Option<plugin::Plugin> {
        let s = String::from_utf8_lossy(&std::fs::read(f).ok()?).to_ascii_lowercase();
        if !s.contains("vendorid") || !pats.iter().any(|p| s.contains(p.as_str())) {
            return None;
        }
        match plugin::describe(sh, f) {
            Ok(p) => (!p.vids.is_empty() && !p.pids.is_empty()).then_some(p), // sinon : module auxiliaire
            Err(e) => {
                log(&format!("plugin ignoré {} : {e}", f.file_name().unwrap_or_default().to_string_lossy()));
                None
            }
        }
    };
    // Lecture en parallèle : le premier passage attend surtout le disque et l'antivirus.
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(12);
    let out: Vec<plugin::Plugin> = std::thread::scope(|s| {
        let hs: Vec<_> = files
            .chunks(files.len().div_ceil(n).max(1))
            .map(|c| std::thread::Builder::new().stack_size(2 << 20).spawn_scoped(s, || c.iter().filter_map(&read).collect::<Vec<_>>()).unwrap())
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    if let Ok(b) = serde_json::to_vec(&(sig, &out)) {
        let _ = std::fs::write(cache, b);
    }
    out
}

pub fn processes() -> Vec<String> {
    let mut v = vec![];
    unsafe {
        let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return v };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(h, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
            v.push(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
            ok = Process32NextW(h, &mut e).is_ok();
        }
        let _ = CloseHandle(h);
    }
    v
}

/// Logiciels qui écrivent sur le même matériel. On prévient, on ne ferme jamais rien.
const CONFLICTS: &[(&str, &str)] = &[
    ("icue.exe", "Corsair iCUE"),
    ("corsair.service.exe", "Service Corsair iCUE"),
    ("rgbfusion.exe", "Gigabyte RGB Fusion"),
    ("gcc.exe", "Gigabyte Control Center"),
    ("lghub.exe", "Logitech G HUB"),
    ("razer synapse 3.exe", "Razer Synapse"),
    ("armourycrate.service.exe", "Asus Armoury Crate"),
    ("openrgb.exe", "OpenRGB"),
];

/// Tient la disposition automatique à jour et signale un assistant RAM arrêté.
fn housekeeping(sh: &Shared) {
    let devs: Vec<DevInfo> = {
        let mut g = sh.devices.lock().unwrap();
        if let Some(d) = g.get_mut("ram") {
            if crate::audio::now_ms().saturating_sub(sh.ram_seen.load(Relaxed)) > 4000 {
                d.status = "arrêté".into();
                d.fps = 0.0;
            }
        }
        g.values().filter(|d| d.status != "désactivé").cloned().collect()
    };
    let p = {
        let c = sh.cfg.lock().unwrap();
        let mut p = arrange(&c.layout, &devs);
        p.retain(|k, v| c.placements.get(k) != Some(v));
        p
    };
    if !p.is_empty() {
        sh.edit(|c| c.placements.extend(p));
    }
}

pub fn manager(sh: Arc<Shared>) {
    let mut run: HashMap<String, Running> = HashMap::new();
    let mut idx: Vec<plugin::Plugin> = vec![];
    let mut indexed: Vec<u16> = vec![];
    let mut devs: BTreeMap<String, UsbDevice> = BTreeMap::new();
    let mut retry: HashMap<String, (Instant, u32)> = HashMap::new();
    let mut proc_check = Instant::now() - Duration::from_secs(60);
    let mut scan = true;
    let mut srgb = false;
    let mut arranged = Instant::now();
    while !sh.stopping() {
        if arranged.elapsed() > Duration::from_millis(250) {
            arranged = Instant::now();
            housekeeping(&sh);
        }
        if proc_check.elapsed() > Duration::from_secs(4) {
            proc_check = Instant::now();
            let ps = processes();
            let mut c: Vec<String> =
                CONFLICTS.iter().filter(|x| ps.iter().any(|p| p == x.0)).map(|x| x.1.to_string()).collect();
            srgb = ps.iter().any(|p| p == "signalrgb.exe");
            if srgb {
                c.insert(0, "SignalRGB (Lueur se met en pause)".into());
            }
            *sh.conflicts.lock().unwrap() = c;
            sh.flush();
        }
        let p = srgb || sh.user_paused.load(Relaxed) || sh.suspended.load(Relaxed);
        if sh.paused.swap(p, SeqCst) != p {
            log(if p { "en pause" } else { "reprise" });
            scan = true;
            retry.clear();
        }
        if sh.rescan.swap(false, SeqCst) {
            scan = true;
            retry.clear();
            // Laisse Windows finir d'installer les interfaces du périphérique.
            std::thread::sleep(Duration::from_millis(400));
        }
        if scan && !sh.paused.load(Relaxed) {
            scan = false;
            let t = Instant::now();
            devs = hid::enumerate().into_iter().map(|d| (d.uid.clone(), d)).collect();
            let mut vids: Vec<u16> = devs.values().map(|d| d.vid).collect();
            vids.sort();
            vids.dedup();
            let t1 = t.elapsed();
            if vids != indexed || sh.reindex.swap(false, SeqCst) {
                idx = index(&sh, &vids);
                indexed = vids;
            }
            log(&format!("{} appareils HID en {:?}, {} plugins candidats en {:?}", devs.len(), t1, idx.len(), t.elapsed() - t1));
            // Oublier les appareils débranchés
            sh.devices.lock().unwrap().retain(|k, _| k == "ram" || k.starts_with("wled:") || devs.contains_key(k));
        }
        // Threads terminés (débranchement, erreur, pause)
        let done: Vec<String> = run.iter().filter(|r| r.1.th.is_finished()).map(|r| r.0.clone()).collect();
        for k in done {
            let r = run.remove(&k).unwrap();
            let _ = r.th.join();
        }
        if !sh.paused.load(Relaxed) {
            for (uid, d) in &devs {
                let Some(p) = idx.iter().rev().find(|p| p.vids.contains(&d.vid) && p.pids.contains(&d.pid)) else { continue };
                let on = sh.cfg.lock().unwrap().devices.get(uid).map(|c| c.enabled).unwrap_or(true);
                if !on {
                    if let Some(r) = run.get(uid) {
                        r.stop.store(true, SeqCst);
                    }
                    sh.dev(uid, |i| {
                        i.status = "désactivé".into();
                        i.fps = 0.0;
                        if i.name.is_empty() {
                            i.name = if d.product.is_empty() { p.name.clone() } else { d.product.clone() };
                            i.plugin = p.name.clone();
                        }
                    });
                    continue;
                }
                if run.contains_key(uid) || retry.get(uid).is_some_and(|r| r.0 > Instant::now()) {
                    continue;
                }
                if p.kind != "hid" && p.kind != "hybrid" {
                    sh.dev(uid, |i| {
                        i.name = p.name.clone();
                        i.plugin = p.name.clone();
                        i.status = "non pris en charge".into();
                        i.error = format!("type « {} » (USB brut) pas encore géré", p.kind);
                    });
                    continue;
                }
                let n = retry.get(uid).map(|r| r.1).unwrap_or(0) + 1;
                // Nouvel essai de plus en plus espacé : 2, 4, 8… 60 s
                retry.insert(uid.clone(), (Instant::now() + Duration::from_secs((1u64 << n.min(6)).min(60)), n));
                // Visible dès maintenant : un appareil qui tarde à répondre ne disparaît pas de la liste.
                sh.dev(uid, |i| {
                    if i.name.is_empty() {
                        i.name = if d.product.is_empty() { p.name.clone() } else { d.product.clone() };
                        i.plugin = p.name.clone();
                    }
                    if n == 1 {
                        i.status = "démarrage".into();
                    }
                });
                let stop = Arc::new(AtomicBool::new(false));
                let (s2, st2, d2, p2) = (sh.clone(), stop.clone(), d.clone(), p.clone());
                let th = std::thread::Builder::new()
                    .name(format!("dev {uid}"))
                    .stack_size(2 << 20)
                    .spawn(move || {
                        let uid = d2.uid.clone();
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            plugin::run(s2.clone(), d2, p2, st2)
                        }))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("erreur interne")));
                        s2.dev(&uid, |i| {
                            i.fps = 0.0;
                            i.status = if r.is_err() { "erreur" } else { "en pause" }.into();
                            if let Err(e) = &r {
                                i.error = e.to_string();
                            }
                        });
                        if let Err(e) = r {
                            log(&format!("[{uid}] arrêt : {e}"));
                        }
                    });
                if let Ok(th) = th {
                    run.insert(uid.clone(), Running { stop, th });
                }
            }
            for (k, r) in &run {
                if !devs.contains_key(k) {
                    r.stop.store(true, SeqCst);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for (_, r) in run {
        r.stop.store(true, SeqCst);
        let _ = r.th.join();
    }
    sh.flush();
}
