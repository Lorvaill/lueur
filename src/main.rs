//! Lueur : un seul petit daemon natif pour piloter le RGB de tout le PC.
#![windows_subsystem = "windows"]
mod audio;
mod c2d;
mod config;
mod effect;
mod engine;
mod hid;
mod import;
mod ipc;
mod plugin;
mod ram;
mod screen;
mod tray;
mod ui;
mod update;
mod wled;

use config::*;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HELP: &str = r#"lueur               démarre le moteur et ouvre l'interface
lueur --tray        démarre le moteur seul (icône près de l'horloge)
lueur ui            ouvre l'interface d'un moteur déjà lancé
lueur version       affiche le numéro de version
lueur quitter       arrête le moteur proprement
lueur cmd <json>    envoie un ordre au moteur, ex. {"cmd":"SetEffect","id":"builtin/Feu"}
lueur import        reprend plugins, effets et disposition d'un SignalRGB installé
lueur appareils [-v]  liste le matériel détecté, sans rien envoyer
lueur effets [n] [planche.png]  exécute chaque effet n images, signale ceux qui échouent
lueur son <s>       affiche ce que Lueur entend, sortie par sortie
lueur essai <s>     pilote le matériel s secondes sans interface, puis affiche un bilan"#;

fn main() {
    // Exécutable sans console : se rattacher à celle du terminal appelant, s'il y en a une.
    unsafe {
        use windows::Win32::System::Console::*;
        if GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| h.is_invalid() || h.0.is_null()) || GetStdHandle(STD_OUTPUT_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    let a: Vec<String> = std::env::args().skip(1).collect();
    let num = |d: u64| a.get(1).and_then(|s| s.parse().ok()).unwrap_or(d);
    let r = match a.first().map(|s| s.as_str()) {
        None => daemon(true),
        Some("--tray") => daemon(false),
        Some("ui") => ui::run(&a[1..]),
        Some("version") => {
            println!("{}", update::VERSION);
            Ok(())
        }
        Some("apres-maj") => {
            update::wait_for(num(0) as u32);
            daemon(true)
        }
        Some("quitter") => ipc::Client::connect().and_then(|mut c| c.call::<serde_json::Value>(&ipc::Req::Quit)).map(|_| ()),
        Some("cmd") => serde_json::from_str::<ipc::Req>(&a[1..].join(" "))
            .map_err(Into::into)
            .and_then(|r| ipc::Client::connect()?.call::<serde_json::Value>(&r))
            .map(|v| println!("{v}")),
        Some("import") => {
            let sh = Shared::new(Config::load());
            let r = ipc::do_import(&sh).map(|s| println!("{s}"));
            sh.flush();
            r
        }
        Some("ram") => {
            ram::helper_log();
            ram::helper(false)
        }
        Some("ram-installer") => {
            ram::helper_log();
            ram::install().inspect_err(|e| ram::tell(&e.to_string()))
        }
        Some("ram-retirer") => ram::uninstall(),
        Some("ram-detecter") => ram::helper(true),
        Some("appareils") => devices(a.get(1)),
        Some("effets") => {
            effects(num(120) as usize, a.get(2));
            Ok(())
        }
        Some("son") => audio::report(num(10)),
        Some("essai") => trial(num(10)),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = r {
        log(&format!("erreur : {e}"));
        std::process::exit(1);
    }
}

fn daemon(show: bool) -> anyhow::Result<()> {
    ECHO.store(false, SeqCst);
    if ipc::Client::connect().is_ok() {
        // Déjà lancé : on montre simplement la fenêtre.
        if show {
            tray::open_ui();
        }
        return Ok(());
    }
    let sh = Shared::new(Config::load());
    ipc::serve(sh.clone())?;
    first_import(&sh);
    let th = ipc::start(&sh);
    update::watch(sh.clone());
    if show {
        tray::open_ui();
    }
    let r = tray::run(sh.clone());
    stop(&sh, th);
    r
}

fn first_import(sh: &Arc<Shared>) {
    import::install_builtin();
    if !sh.cfg.lock().unwrap().imported && import::available() {
        if let Err(e) = ipc::do_import(sh) {
            log(&format!("import : {e}"));
        }
        sh.rescan.store(false, SeqCst);
    }
}

fn stop(sh: &Shared, th: Vec<std::thread::JoinHandle<()>>) {
    sh.quit.store(true, SeqCst);
    let end = Instant::now() + Duration::from_secs(6);
    for t in th {
        while !t.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    sh.flush();
}

fn devices(a: Option<&String>) -> anyhow::Result<()> {
    import::install_builtin();
    let sh = Shared::new(Config::load());
    let devs = hid::enumerate();
    let vids: Vec<u16> = devs.iter().map(|d| d.vid).collect();
    let t = Instant::now();
    let idx = engine::index(&sh, &vids);
    println!("{} plugins candidats, index en {:?}", idx.len(), t.elapsed());
    for d in devs {
        let p = idx.iter().rev().find(|p| p.vids.contains(&d.vid) && p.pids.contains(&d.pid));
        let name = p.map(|p| format!("{} [{}]", p.name, p.path.file_name().unwrap_or_default().to_string_lossy()));
        println!("{:04x}:{:04x} {:<32} {}", d.vid, d.pid, d.product, name.unwrap_or("-".into()));
        if a.is_some() {
            println!("          uid {}", d.uid);
            for e in &d.endpoints {
                println!("          interface {} usage {:04x}:{:04x} {}", e.interface, e.usage_page, e.usage, e.path.to_string_lossy());
            }
        }
    }
    Ok(())
}

fn effects(n: usize, sheet: Option<&String>) {
    let (mut ok, mut bad) = (0, 0);
    let all = effect::list();
    let mut img = image::RgbImage::new(6 * 168, (all.len().div_ceil(6) * 108) as u32);
    for (k, (id, m)) in all.into_iter().enumerate() {
        let t = Instant::now();
        let r = effect::load(&id).and_then(|h| effect::Engine::new(&h, Default::default())).and_then(|mut e| {
            let t0 = t.elapsed();
            let t1 = Instant::now();
            let mut lit = 0;
            for i in 1..=n {
                e.tick(i as f64 * 1000.0 / 60.0)?;
                lit += e.rgb().iter().any(|v| *v > 24) as usize;
            }
            let f = e.rgb();
            for (x, y) in (0..160u32).flat_map(|x| (0..100u32).map(move |y| (x, y))) {
                let o = ((y * 2 * 320 + x * 2) * 3) as usize;
                img.put_pixel((k % 6) as u32 * 168 + x, (k / 6) as u32 * 108 + y, image::Rgb([f[o], f[o + 1], f[o + 2]]));
            }
            Ok((t0, t1.elapsed() / n as u32, lit, e.error()))
        });
        let (s, good) = match r {
            Ok((l, f, lit, e)) => (format!("charge {l:>8.1?}  image {f:>8.2?}  allumées {lit:>3}/{n}  {}", e.replace('\n', " | ")), e.is_empty()),
            Err(e) => (e.to_string(), false),
        };
        if good { ok += 1 } else { bad += 1 }
        println!("{} {:<34} {s}", if good { "OK " } else { "ERR" }, m.title);
    }
    if let Some(p) = sheet {
        if let Err(e) = img.save(p) {
            println!("planche : {e}");
        }
    }
    println!("{ok} effets sans erreur, {bad} en erreur");
}

fn trial(secs: u64) -> anyhow::Result<()> {
    let sh = Shared::new(Config::load());
    ipc::serve(sh.clone())?;
    first_import(&sh);
    let th = ipc::start(&sh);
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end && !sh.stopping() {
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("première lumière : {} ms, effet : {} img/s {}", sh.first_light_ms.load(Relaxed), sh.effect_fps.load(Relaxed), sh.effect_error.lock().unwrap());
    println!("conflits : {:?}, en pause : {}", sh.conflicts.lock().unwrap(), sh.paused.load(Relaxed));
    for d in sh.devices.lock().unwrap().values() {
        println!("{:<28} {:<14} {:>5.1} img/s {:>2} zones {:>4} LED  {} {}", d.name, d.status, d.fps, d.zones.len(), d.zones.iter().map(|z| z.leds.len()).sum::<usize>(), d.plugin, d.error);
    }
    stop(&sh, th);
    Ok(())
}
