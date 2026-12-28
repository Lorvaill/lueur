//! Pilote WLED natif : découverte mDNS, état JSON, flux UDP temps réel (DNRGB, port 21324).
use crate::config::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use windows::core::{w, HSTRING, PWSTR};
use windows::Win32::Foundation::DNS_REQUEST_PENDING;
use windows::Win32::NetworkManagement::Dns::*;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const LEDS_PER_PACKET: usize = 485;

pub fn uid(mac: &str) -> String {
    format!("wled:{mac}")
}
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).build().into()
}
fn get(ip: &str, path: &str) -> Option<Value> {
    let s = agent().get(format!("http://{ip}{path}")).call().ok()?.body_mut().read_to_string().ok()?;
    serde_json::from_str(&s).ok()
}
fn post(ip: &str, v: Value) -> bool {
    let r = agent().post(format!("http://{ip}/json/state"));
    r.header("Content-Type", "application/json").send(v.to_string()).is_ok()
}

/// Interroge une IP : renvoie la description si c'est bien un WLED.
pub fn probe(ip: &str) -> Option<WledCfg> {
    let ip: IpAddr = ip.trim().parse().ok()?;
    let v = get(&ip.to_string(), "/json/info")?;
    if v["brand"] != "WLED" {
        return None;
    }
    let mac = v["mac"].as_str()?.to_lowercase();
    let name = match v["name"].as_str() {
        Some(n) if n != "WLED" && !n.is_empty() => n.to_string(),
        _ => format!("wled-{}", mac.get(6..).unwrap_or(&mac)),
    };
    Some(WledCfg { mac, name, ip: ip.to_string(), leds: v["leds"]["count"].as_u64().unwrap_or(0) as usize, linked: false })
}

/// Enregistre un WLED trouvé. Un nouvel appareil n'est jamais piloté sans accord explicite.
pub fn remember(sh: &Shared, w: WledCfg, link: bool) {
    let known = sh.cfg.lock().unwrap().wled.iter().find(|x| x.mac == w.mac).cloned();
    match known {
        Some(k) if k.ip == w.ip && k.leds == w.leds && k.name == w.name && (k.linked || !link) => {}
        _ => sh.edit(|c| {
            log(&format!("WLED trouvé : {} à {} ({} LED)", w.name, w.ip, w.leds));
            match c.wled.iter_mut().find(|x| x.mac == w.mac) {
                Some(x) => *x = WledCfg { linked: x.linked || link, ..w.clone() },
                None => c.wled.push(WledCfg { linked: link, ..w.clone() }),
            }
            let d = c.devices.entry(uid(&w.mac)).or_default();
            let ch = d.channels.entry("Bande".into()).or_default();
            if ch.is_empty() && w.leds > 0 {
                ch.push(Component::strip(new_id(), w.leds));
            }
        }),
    }
}

static FOUND: Mutex<Option<Sender<Found>>> = Mutex::new(None);
enum Found {
    Service(HSTRING),
    Ip(Ipv4Addr),
}
fn found(f: Found) {
    if let Some(tx) = &*FOUND.lock().unwrap() {
        let _ = tx.send(f);
    }
}
unsafe extern "system" fn on_browse(_: u32, _: *const c_void, rec: *const DNS_RECORDW) {
    unsafe {
        let mut r = rec;
        while let Some(d) = r.as_ref() {
            if d.wType == DNS_TYPE_PTR.0 && !d.Data.PTR.pNameHost.is_null() {
                found(Found::Service(d.Data.PTR.pNameHost.to_hstring()));
            }
            r = d.pNext;
        }
        if !rec.is_null() {
            DnsFree(Some(rec as _), DnsFreeRecordList);
        }
    }
}
unsafe extern "system" fn on_resolve(_: u32, _: *const c_void, inst: *const DNS_SERVICE_INSTANCE) {
    unsafe {
        if let Some(i) = inst.as_ref() {
            if let Some(ip) = i.ip4Address.as_ref() {
                // Entier dans l'ordre réseau : les octets en mémoire sont déjà a.b.c.d.
                found(Found::Ip(Ipv4Addr::from(ip.to_ne_bytes())));
            }
            DnsServiceFreeInstance(inst);
        }
    }
}

/// Découverte par le service DNS de Windows : pas de socket à ouvrir, donc pas d'alerte du pare-feu.
pub fn discover(sh: Arc<Shared>) {
    let (tx, rx) = channel();
    *FOUND.lock().unwrap() = Some(tx);
    while !sh.stopping() {
        if !sh.cfg.lock().unwrap().wled_on {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        let mut stop = DNS_SERVICE_CANCEL::default();
        let req = DNS_SERVICE_BROWSE_REQUEST {
            Version: 1, // DNS_QUERY_REQUEST_VERSION1
            QueryName: w!("_wled._tcp.local"),
            Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 { pBrowseCallback: Some(on_browse) },
            ..Default::default()
        };
        let r = unsafe { DnsServiceBrowse(&req, &mut stop) };
        // On relance chaque minute : un WLED rallumé peut avoir changé d'adresse.
        let end = Instant::now() + Duration::from_secs(60);
        let mut asked: Vec<(HSTRING, Box<DNS_SERVICE_CANCEL>)> = vec![];
        while Instant::now() < end && !sh.stopping() {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(Found::Service(n)) if !asked.iter().any(|a| a.0 == n) => {
                    let mut c = Box::new(DNS_SERVICE_CANCEL::default());
                    let q = DNS_SERVICE_RESOLVE_REQUEST {
                        Version: 1,
                        QueryName: PWSTR(n.as_ptr() as *mut u16),
                        pResolveCompletionCallback: Some(on_resolve),
                        ..Default::default()
                    };
                    unsafe { DnsServiceResolve(&q, &mut *c) };
                    asked.push((n, c));
                }
                Ok(Found::Ip(ip)) => {
                    if let Some(w) = probe(&ip.to_string()) {
                        remember(&sh, w, false);
                    }
                }
                _ => {}
            }
        }
        if r == DNS_REQUEST_PENDING {
            unsafe { DnsServiceBrowseCancel(&stop) };
        }
    }
}

pub fn packets(rgb: &[u8]) -> Vec<Vec<u8>> {
    let f = |(i, c): (usize, &[u8])| {
        let start = i * LEDS_PER_PACKET;
        // 4 = DNRGB, 2 = secondes avant que WLED reprenne la main si le flux s'arrête
        let mut p = vec![4, 2, (start >> 8) as u8, start as u8];
        p.extend_from_slice(c);
        p
    };
    rgb.chunks(LEDS_PER_PACKET * 3).enumerate().map(f).collect()
}

type Comps = Vec<(Component, Placement)>;

fn comps(c: &Config, u: &str) -> Comps {
    let l = c.devices.get(u).and_then(|d| d.channels.get("Bande"));
    l.into_iter().flatten().map(|k| (k.clone(), placement(c, &k.id, k.w, k.h))).collect()
}

/// Publie l'état des WLED connus et garde un thread par contrôleur piloté :
/// un ruban éteint ne ralentit donc jamais les autres.
pub fn run(sh: Arc<Shared>) {
    let mut ver = 0;
    let mut want: Vec<WledCfg> = vec![];
    let mut live: HashMap<String, (WledCfg, JoinHandle<()>)> = HashMap::new();
    while !sh.stopping() {
        let v = sh.version.load(SeqCst);
        if v != ver {
            ver = v;
            let c = sh.cfg.lock().unwrap().clone();
            want.clear();
            if !c.wled_on {
                sh.devices.lock().unwrap().retain(|k, _| !k.starts_with("wled:"));
            }
            for w in c.wled.iter().filter(|_| c.wled_on) {
                let u = uid(&w.mac);
                let on = w.linked && c.devices.get(&u).is_none_or(|d| d.enabled);
                let ks = comps(&c, &u);
                sh.dev(&u, |i| {
                    i.name = w.name.clone();
                    i.kind = "wled".into();
                    i.plugin = "WLED (pilote natif)".into();
                    if !w.linked {
                        i.status = "à associer".into();
                    } else if !on {
                        i.status = "désactivé".into();
                    } else if w.ip.is_empty() {
                        i.status = "recherche".into();
                    }
                    if !on {
                        i.fps = 0.0;
                        i.error.clear();
                    }
                    i.channels = vec![ChannelInfo { name: "Bande".into(), limit: w.leds }];
                    let z = |(k, p): &(Component, Placement)| Zone { key: k.id.clone(), name: format!("{} · {}", w.name, k.name), w: k.w, h: k.h, leds: k.leds.clone(), place: *p, group: String::new() };
                    i.zones = if w.linked { ks.iter().map(z).collect() } else { vec![] };
                });
                if on && !w.ip.is_empty() {
                    want.push(w.clone());
                }
            }
        }
        live.retain(|_, t| !t.1.is_finished());
        if !sh.halted() {
            for w in &want {
                if !live.contains_key(&w.mac) {
                    let (s2, w2) = (sh.clone(), w.clone());
                    live.insert(w.mac.clone(), (w.clone(), std::thread::spawn(move || drive(s2, w2))));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    for (_, t) in live {
        let _ = t.1.join();
    }
}

fn drive(sh: Arc<Shared>, w: WledCfg) {
    let u = uid(&w.mac);
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return log("WLED : socket UDP impossible") };
    // État d'origine (allumé, luminosité), rendu à l'arrêt.
    let st = get(&w.ip, "/json/state");
    if st.is_none() || !post(&w.ip, json!({ "on": true, "bri": 255 })) {
        sh.dev(&u, |i| {
            i.status = "erreur".into();
            i.fps = 0.0;
            i.error = format!("{} ne répond pas (éteint ou hors réseau ?)", w.ip);
        });
        for _ in 0..100 {
            if sh.halted() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return;
    }
    let st = st.unwrap();
    let before = json!({ "on": st["on"].as_bool().unwrap_or(true), "bri": st["bri"].as_u64().unwrap_or(128).max(1), "live": false });
    log(&format!("WLED {} piloté à {} ms", w.name, sh.started.elapsed().as_millis()));
    sh.lit();
    sh.dev(&u, |i| {
        i.status = "ok".into();
        i.error.clear();
    });
    let (mut ver, mut ks, mut bright) = (0, vec![], 100);
    let (mut last, mut sent) = (vec![], Instant::now());
    let (mut t0, mut n) = (Instant::now(), 0u32);
    while !sh.halted() {
        let t = Instant::now();
        let v = sh.version.load(SeqCst);
        if v != ver {
            ver = v;
            let c = sh.cfg.lock().unwrap().clone();
            let same = c.wled_on && c.wled.iter().any(|x| x.mac == w.mac && x.linked && x.ip == w.ip && x.leds == w.leds);
            if !same || c.devices.get(&u).is_some_and(|d| !d.enabled) {
                break;
            }
            ks = comps(&c, &u);
            bright = c.brightness.min(100) as u32;
        }
        let frame = sh.frame.read().unwrap().clone();
        let mut rgb: Vec<u8> = ks.iter().flat_map(|(c, p)| component_colors(&frame, c, p, bright)).collect();
        rgb.truncate(w.leds * 3);
        // Image fixe : un rappel par demi-seconde suffit, inutile de charger le Wi-Fi.
        if rgb != last || sent.elapsed() > Duration::from_millis(500) {
            for p in packets(&rgb) {
                let _ = sock.send_to(&p, (w.ip.as_str(), 21324));
            }
            last = rgb;
            sent = Instant::now();
        }
        n += 1;
        if t0.elapsed() >= Duration::from_secs(2) {
            let fps = n as f32 / t0.elapsed().as_secs_f32();
            sh.dev(&u, |i| i.fps = fps);
            t0 = Instant::now();
            n = 0;
        }
        std::thread::sleep(Duration::from_millis(25).saturating_sub(t.elapsed()).max(Duration::from_millis(1)));
    }
    post(&w.ip, before);
    sh.dev(&u, |i| {
        i.fps = 0.0;
        if i.status == "ok" {
            i.status = "en pause".into();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_long_strips() {
        let p = packets(&vec![7u8; 600 * 3]);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].len(), 4 + 485 * 3);
        assert_eq!(p[1][..4], [4, 2, 1, 0xE5]);
        assert_eq!(p[1].len(), 4 + 115 * 3);
    }
}
