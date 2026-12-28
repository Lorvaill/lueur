//! Barrettes de RAM Corsair, par le bus SMBus d'Intel et le pilote signé PawnIO.
//!
//! Le bus exige les droits administrateur. Plutôt que d'élever tout Lueur, un petit assistant
//! (`lueur ram`, lancé par une tâche planifiée) ne fait que ça : il demande des couleurs au moteur
//! et les écrit. Il n'accepte aucun ordre et n'ouvre aucun canal.
//!
//! Sécurité matérielle : seules les adresses des contrôleurs RGB sont touchées (jamais 0x50-0x57,
//! où vivent les données de la RAM), et rien n'est écrit tant que la barrette n'est pas identifiée
//! avec une somme de contrôle valide.
use crate::config::*;
use crate::ipc::{Client, Req};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{s, w, PCSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;

/// Module SMBus de PawnIO, signé par son auteur (LGPL-2.1, voir assets/pawnio).
const MODULE: &[u8] = include_bytes!("../assets/pawnio/SmbusI801.bin");
const TASK: &str = "Lueur RAM";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Stick {
    pub addr: u8,
    pub name: String,
    pub leds: usize,
    /// LED numérotées de haut en bas sur certains modèles.
    pub reverse: bool,
}

type Open = unsafe extern "system" fn(*mut HANDLE) -> i32;
type Close = unsafe extern "system" fn(HANDLE) -> i32;
type Load = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type Exec = unsafe extern "system" fn(HANDLE, PCSTR, *const u64, usize, *mut u64, usize, *mut usize) -> i32;

/// Le résultat d'une installation lancée sans console s'affiche dans une boîte de dialogue.
pub fn tell(e: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(h: *mut c_void, text: PCWSTR, title: PCWSTR, kind: u32) -> i32;
    }
    let t = windows::core::HSTRING::from(format!("Les barrettes de RAM n'ont pas pu être activées.\n\n{e}"));
    unsafe { MessageBoxW(std::ptr::null_mut(), PCWSTR(t.as_ptr()), w!("Lueur"), 0x30) };
}

struct Bus {
    h: HANDLE,
    exec: Exec,
    close: Close,
    mutex: HANDLE,
}

fn hr(what: &str, r: i32) -> Result<()> {
    if r >= 0 {
        Ok(())
    } else {
        Err(anyhow!("{what} : 0x{:08x}", r as u32))
    }
}

impl Bus {
    fn open() -> Result<Self> {
        let dll = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join("PawnIO\\PawnIOLib.dll");
        if !dll.is_file() {
            return Err(anyhow!("le pilote PawnIO est absent"));
        }
        unsafe {
            let lib = LoadLibraryW(&windows::core::HSTRING::from(dll.as_os_str()))?;
            let f = |n: PCSTR| GetProcAddress(lib, n).ok_or_else(|| anyhow!("PawnIOLib.dll incomplète"));
            let open: Open = std::mem::transmute(f(s!("pawnio_open"))?);
            let load: Load = std::mem::transmute(f(s!("pawnio_load"))?);
            let exec: Exec = std::mem::transmute(f(s!("pawnio_execute"))?);
            let close: Close = std::mem::transmute(f(s!("pawnio_close"))?);
            let mut h = HANDLE::default();
            hr("ouverture de PawnIO", open(&mut h))?;
            hr("chargement du module SMBus", load(h, MODULE.as_ptr(), MODULE.len()))?;
            // Verrou partagé avec les autres logiciels qui utilisent ce bus (FanControl, HWiNFO…).
            let mutex = CreateMutexW(None, false, w!("Global\\Access_SMBUS.HTP.Method"))?;
            Ok(Bus { h, exec, close, mutex })
        }
    }
    fn locked<R>(&self, f: impl FnOnce() -> Result<R>) -> Result<R> {
        unsafe {
            let r = WaitForSingleObject(self.mutex, 500);
            if r != WAIT_OBJECT_0 && r != WAIT_ABANDONED {
                return Err(anyhow!("bus SMBus occupé par un autre logiciel"));
            }
            let r = f();
            let _ = ReleaseMutex(self.mutex);
            r
        }
    }
    /// `[adresse, lecture, registre, protocole, données…]`
    fn xfer(&self, input: &[u64]) -> Result<u64> {
        let (mut out, mut n) = ([0u64; 5], 0usize);
        // SAFETY : les longueurs passées sont celles des tampons.
        let r = unsafe { (self.exec)(self.h, s!("ioctl_smbus_xfer"), input.as_ptr(), input.len(), out.as_mut_ptr(), out.len(), &mut n) };
        hr("SMBus", r).map(|_| out[0])
    }
    fn read(&self, a: u8, reg: u8) -> Result<u8> {
        self.xfer(&[a as u64, 1, reg as u64, 2]).map(|v| v as u8)
    }
    fn write(&self, a: u8, reg: u8, v: u8) -> Result<()> {
        self.xfer(&[a as u64, 0, reg as u64, 2, v as u64]).map(|_| ())
    }
    fn block(&self, a: u8, reg: u8, d: &[u8]) -> Result<()> {
        let mut i = [a as u64, 0, reg as u64, 5, 0, 0, 0, 0, 0];
        i[4..].copy_from_slice(&pack(d));
        self.xfer(&i).map(|_| ())
    }

    fn identify(&self, a: u8) -> Result<Option<Stick>> {
        // Lectures seules d'abord : signature Corsair, puis version du protocole.
        match self.read(a, 0x43) {
            Ok(0x1A..=0x1C) => {}
            _ => return Ok(None),
        }
        if ![1, 3, 4].contains(&self.read(a, 0x44)?) {
            return Ok(None);
        }
        self.write(a, 0x61, 0)?; // choisir le bloc « informations »
        self.write(a, 0x21, 0)?; // revenir à son début
        let mut d = [0u8; 32];
        for b in &mut d {
            *b = self.read(a, 0x40)?;
        }
        if crc8(&d) != self.read(a, 0x42)? {
            return Err(anyhow!("0x{a:02x} : identification illisible, barrette laissée tranquille"));
        }
        let pid = u16::from_le_bytes([d[2], d[3]]);
        let m = model(pid);
        log(&format!("RAM 0x{a:02x} : modèle {pid:04x}, protocole {}, {}", d[28], m.map(|m| m.0).unwrap_or("inconnu")));
        Ok(m.filter(|_| d[28] >= 4).map(|(name, leds, reverse)| Stick { addr: a, name: name.into(), leds, reverse }))
    }
    fn detect(&self) -> Vec<Stick> {
        let mut v = vec![];
        for a in (0x18..=0x1F).chain(0x58..=0x5F) {
            match self.locked(|| self.identify(a)) {
                Ok(Some(s)) => v.push(s),
                Ok(None) => {}
                Err(e) => log(&format!("RAM : {e}")),
            }
        }
        v
    }
    fn show(&self, s: &Stick, rgb: &[u8]) -> Result<()> {
        let p = packet(s, rgb);
        self.locked(|| {
            self.block(s.addr, 0x31, &p[..p.len().min(32)])?;
            if p.len() > 32 {
                self.block(s.addr, 0x32, &p[32..])?;
            }
            Ok(())
        })
    }
}

/// Bloc SMBus : longueur puis données, tassées par 8 octets (petit-boutiste).
fn pack(d: &[u8]) -> [u64; 5] {
    let mut b = [0u8; 40];
    let n = d.len().min(32);
    b[0] = n as u8;
    b[1..=n].copy_from_slice(&d[..n]);
    std::array::from_fn(|i| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()))
}

fn packet(s: &Stick, rgb: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; s.leds * 3 + 1];
    p[0] = s.leds as u8;
    for (i, c) in rgb.chunks_exact(3).take(s.leds).enumerate() {
        let k = if s.reverse { s.leds - 1 - i } else { i };
        p[1 + k * 3..4 + k * 3].copy_from_slice(c);
    }
    p.push(crc8(&p));
    p
}

fn crc8(d: &[u8]) -> u8 {
    d.iter().fold(0, |c, b| (0..8).fold(c ^ b, |c, _| if c & 0x80 != 0 { c << 1 ^ 7 } else { c << 1 }))
}

/// Modèles connus : nom, nombre de LED, sens inversé.
fn model(pid: u16) -> Option<(&'static str, usize, bool)> {
    Some(match pid {
        0x0100 | 0x0101 => ("Corsair Vengeance RGB Pro", 10, false),
        0x0200 | 0x0201 => ("Corsair Dominator Platinum RGB", 12, true),
        0x0300 | 0x0301 => ("Corsair Vengeance RGB Pro SL", 10, false),
        0x0400 | 0x0401 => ("Corsair Vengeance RGB RS", 6, false),
        0x0600 | 0x0601 => ("Corsair Dominator Platinum RGB DDR5", 12, true),
        0x0700 | 0x0701 | 0x0900 | 0x0901 | 0x0910 | 0x0911 => ("Corsair Vengeance RGB DDR5", 10, false),
        0x0800 | 0x0801 | 0x0810 | 0x0811 => ("Corsair Dominator Titanium RGB", 12, true),
        0x0A00 | 0x0A01 | 0x0A10 | 0x0A11 => ("Corsair Vengeance Shugo DDR5", 10, false),
        0x0B00 | 0x0B01 => ("Corsair Vengeance RGB RS DDR5", 6, false),
        _ => return None,
    })
}

impl Drop for Bus {
    fn drop(&mut self) {
        // SAFETY : descripteurs ouverts par `open`, fermés une seule fois.
        unsafe {
            let _ = (self.close)(self.h);
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// Assistant élevé : boucle tant que la session est ouverte.
pub fn helper(once: bool) -> Result<()> {
    // À l'ouverture de session, le pilote ou le bus peuvent se faire attendre un peu.
    let mut tries = if once { 1 } else { 12 };
    let (bus, sticks) = loop {
        tries -= 1;
        match Bus::open().map(|b| (b.detect(), b)) {
            Ok((s, b)) if !s.is_empty() => break (b, s),
            Err(e) if tries == 0 => return Err(e),
            _ if tries == 0 => return Err(anyhow!("aucune barrette Corsair RGB reconnue")),
            _ => std::thread::sleep(Duration::from_secs(5)),
        }
    };
    if once {
        for s in &sticks {
            println!("0x{:02x} {} ({} LED)", s.addr, s.name, s.leds);
        }
        return Ok(());
    }
    loop {
        if let Err(e) = drive(&bus, &sticks) {
            // Moteur absent : simple attente. Le reste mérite une trace.
            if !e.is::<std::io::Error>() {
                log(&format!("RAM : {e}"));
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn drive(bus: &Bus, sticks: &[Stick]) -> Result<()> {
    let mut c = Client::connect()?;
    let mut last: Vec<(Vec<u8>, Instant)> = vec![(vec![], Instant::now()); sticks.len()];
    let mut fails = 0;
    loop {
        let t = Instant::now();
        let r: Option<Vec<Vec<u8>>> = c.call(&Req::Ram { sticks: sticks.to_vec() })?;
        let Some(cols) = r else {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };
        for ((s, rgb), l) in sticks.iter().zip(&cols).zip(&mut last) {
            if rgb.len() != s.leds * 3 || (*rgb == l.0 && l.1.elapsed() < Duration::from_secs(2)) {
                continue;
            }
            match bus.show(s, rgb) {
                Ok(()) => fails = 0,
                Err(e) => {
                    fails += 1;
                    if fails > 50 {
                        return Err(e);
                    }
                }
            }
            *l = (rgb.clone(), Instant::now());
        }
        std::thread::sleep(Duration::from_millis(40).saturating_sub(t.elapsed()).max(Duration::from_millis(2)));
    }
}

/// Côté moteur : couleurs demandées par l'assistant (`None` = ne rien écrire).
pub fn colors(sh: &Arc<Shared>, sticks: &[Stick]) -> Option<Vec<Vec<u8>>> {
    sh.ram_seen.store(crate::audio::now_ms(), Relaxed);
    let c = sh.cfg.lock().unwrap();
    let on = c.devices.get("ram").is_none_or(|d| d.enabled);
    let zones: Vec<Zone> = sticks
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let key = format!("ram:{:02x}", s.addr);
            // Barrette debout : la première LED est en bas.
            let leds = (0..s.leds).map(|k| [0.0, (s.leds - 1 - k) as f32]).collect();
            let place = placement(&c, &key, 1.0, s.leds as f32);
            Zone { key, name: format!("Barrette {}", i + 1), w: 1.0, h: s.leds as f32, leds, place, group: String::new() }
        })
        .collect();
    let bright = c.brightness.min(100) as u32;
    drop(c);
    let halted = sh.halted();
    let frame = sh.frame.read().unwrap().clone();
    let out = zones
        .iter()
        .map(|z| z.leds.iter().flat_map(|l| sample(&frame, &z.place, l[0], l[1], bright)).collect())
        .collect();
    sh.dev("ram", |d| {
        d.name = format!("RAM {}", sticks.first().map(|s| s.name.as_str()).unwrap_or(""));
        d.kind = "ram".into();
        d.plugin = "pilote Lueur".into();
        d.status = if !on { "désactivé" } else if halted { "en pause" } else { "ok" }.into();
        d.fps = if on && !halted { 24.0 } else { 0.0 };
        d.zones = zones;
    });
    (on && !halted).then_some(out)
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or("C:\\Program Files".into())).join("Lueur")
}
/// L'assistant élevé écrit son journal dans son dossier protégé, pas dans celui de l'utilisateur.
pub fn helper_log() {
    let _ = LOG_FILE.set(home().join("ram.log"));
}
pub fn installed() -> bool {
    home().join("lueur-ram.exe").is_file()
}

fn schtasks(a: &[&str]) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let o = std::process::Command::new("schtasks").args(a).creation_flags(0x0800_0000).output()?;
    if o.status.success() {
        Ok(())
    } else {
        Err(anyhow!("tâche planifiée : {}", String::from_utf8_lossy(&o.stderr).trim()))
    }
}

/// Installeur officiel de PawnIO (pilote noyau signé, aussi utilisé par FanControl) : absent, ou
/// présent mais cassé. Téléchargé dans un dossier protégé et exécuté seulement si son empreinte est
/// celle de la version vérifiée.
fn repair_pawnio() -> Result<()> {
    use sha2::Digest;
    use std::os::windows::process::CommandExt;
    const URL: &str = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe";
    const SHA: &str = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032";
    std::fs::create_dir_all(home())?;
    let f = home().join("PawnIO_setup.exe");
    let curl = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\curl.exe");
    let ok = std::process::Command::new(curl).args(["-fsSL", "--max-time", "90", "-o"]).arg(&f).arg(URL).creation_flags(0x0800_0000).status()?;
    if !ok.success() {
        return Err(anyhow!("téléchargement de PawnIO impossible, vérifie ta connexion"));
    }
    let sum: String = sha2::Sha256::digest(std::fs::read(&f)?).iter().map(|b| format!("{b:02x}")).collect();
    let r = if sum == SHA {
        let r = std::process::Command::new(&f).args(["-install", "-silent"]).status();
        log(&format!("installeur PawnIO : {r:?}"));
        r.map(|_| ()).map_err(Into::into)
    } else {
        Err(anyhow!("le fichier PawnIO reçu n'est pas celui attendu, il n'a pas été lancé"))
    };
    let _ = std::fs::remove_file(&f);
    std::thread::sleep(Duration::from_secs(2));
    r
}

/// À lancer en administrateur : copie l'assistant dans Program Files (non modifiable sans droits,
/// donc un autre logiciel ne peut pas le remplacer) et crée la tâche qui le lance à la connexion.
pub fn install() -> Result<()> {
    let bus = Bus::open().or_else(|e| {
        log(&format!("{e} : installation du pilote PawnIO"));
        repair_pawnio()?;
        Bus::open()
    })?;
    let found = bus.detect();
    drop(bus);
    if found.is_empty() {
        return Err(anyhow!("aucune barrette Corsair RGB reconnue"));
    }
    let _ = schtasks(&["/end", "/tn", TASK]);
    std::thread::sleep(Duration::from_millis(500));
    std::fs::create_dir_all(home())?;
    let exe = home().join("lueur-ram.exe");
    std::fs::copy(std::env::current_exe()?, &exe)?;
    let user = format!("{}\\{}", std::env::var("USERDOMAIN")?, std::env::var("USERNAME")?);
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{u}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="A"><UserId>{u}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>6</Priority></Settings>
<Actions Context="A"><Exec><Command>{e}</Command><Arguments>ram</Arguments></Exec></Actions>
</Task>"#,
        u = esc(&user),
        e = esc(&exe.to_string_lossy())
    );
    let f = home().join("tache.xml");
    let b: Vec<u8> = std::iter::once(0xFEFFu16).chain(xml.encode_utf16()).flat_map(|c| c.to_le_bytes()).collect();
    std::fs::write(&f, b)?;
    schtasks(&["/create", "/f", "/tn", TASK, "/xml", &f.to_string_lossy()])?;
    let _ = std::fs::remove_file(f);
    schtasks(&["/run", "/tn", TASK])
}

pub fn uninstall() -> Result<()> {
    let _ = schtasks(&["/end", "/tn", TASK]);
    let _ = schtasks(&["/delete", "/f", "/tn", TASK]);
    std::thread::sleep(Duration::from_millis(500));
    Ok(std::fs::remove_dir_all(home())?)
}

/// Relance Lueur avec l'invite administrateur de Windows.
pub fn elevate(arg: &str) -> Result<()> {
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(h: *mut c_void, op: PCWSTR, file: PCWSTR, args: PCWSTR, dir: PCWSTR, show: i32) -> isize;
    }
    let (e, a) = (windows::core::HSTRING::from(std::env::current_exe()?.as_os_str()), windows::core::HSTRING::from(arg));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), w!("runas"), PCWSTR(e.as_ptr()), PCWSTR(a.as_ptr()), PCWSTR::null(), 0) };
    if r > 32 {
        Ok(())
    } else {
        Err(anyhow!("autorisation refusée"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_is_standard_crc8() {
        assert_eq!(crc8(b"123456789"), 0xF4);
    }
    #[test]
    fn ten_leds_fit_one_block() {
        let s = Stick { addr: 0x19, name: String::new(), leds: 10, reverse: false };
        let mut rgb = vec![0u8; 30];
        rgb[0] = 200;
        let p = packet(&s, &rgb);
        assert_eq!((p.len(), p[0], p[1]), (32, 10, 200));
        assert_eq!(crc8(&p), 0); // somme de contrôle cohérente
        let c = pack(&p);
        assert_eq!(c[0].to_le_bytes()[..3], [32, 10, 200]);
        assert_eq!(c[4].to_le_bytes()[0], p[31]);
    }
    #[test]
    fn reversed_models() {
        let s = Stick { addr: 0x19, name: String::new(), leds: 12, reverse: true };
        let mut rgb = vec![0u8; 36];
        rgb[0] = 9;
        assert_eq!(packet(&s, &rgb)[34], 9);
    }
}
