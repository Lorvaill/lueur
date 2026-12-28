//! Capture du son système (WASAPI loopback), active seulement quand un effet s'en sert.
use crate::config::log;
use rustfft::{num_complex::Complex, FftPlanner};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

#[derive(Clone)]
pub struct Audio {
    /// dB, de -100 (silence) à 0.
    pub level: f64,
    pub density: f64,
    /// 200 bandes de 50 Hz, amplitude 0..255.
    pub freq: [u8; 200],
    /// Les mêmes en dB (-100 à 0) : `freq` est trop grossier pour les aigus.
    pub db: [f32; 200],
}
const SILENCE: Audio = Audio { level: -100.0, density: 0.0, freq: [0; 200], db: [-100.0; 200] };
static CUR: Mutex<Audio> = Mutex::new(SILENCE);
static USED: AtomicU64 = AtomicU64::new(0);
static RUNNING: Mutex<bool> = Mutex::new(false);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
pub static FAKE: Mutex<Option<Audio>> = Mutex::new(None);

pub fn get() -> Audio {
    #[cfg(test)]
    return FAKE.lock().unwrap().clone().unwrap_or(SILENCE);
    #[cfg(not(test))]
    live()
}

#[cfg_attr(test, allow(dead_code))]
fn live() -> Audio {
    USED.store(now_ms(), Relaxed);
    let mut r = RUNNING.lock().unwrap();
    if !*r {
        *r = true;
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(|| {
                while used() {
                    if let Err(e) = unsafe { capture() } {
                        log(&format!("audio : {e}"));
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
                *CUR.lock().unwrap() = SILENCE;
                *RUNNING.lock().unwrap() = false;
            })
            .ok();
    }
    drop(r);
    CUR.lock().unwrap().clone()
}
fn used() -> bool {
    now_ms().saturating_sub(USED.load(Relaxed)) < 5000
}

struct Output {
    dev: IMMDevice,
    id: String,
    name: String,
    meter: Option<IAudioMeterInformation>,
    default: bool,
    /// Vraie prise ou vrai casque, par opposition aux sorties créées par un logiciel (Sonar, câble virtuel).
    real: bool,
}
impl Output {
    /// Toutes les vraies sorties, plus celle par défaut. Les autres sorties virtuelles sont laissées
    /// de côté : leur son ressort de toute façon sur une vraie, et l'une d'elles peut porter le micro.
    fn wanted(&self) -> bool {
        self.real || self.default
    }
    unsafe fn peak(&self) -> f32 {
        self.meter.as_ref().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0)
    }
}
const AUDIBLE: f32 = 0.0005;

unsafe fn outputs(en: &IMMDeviceEnumerator) -> windows::core::Result<Vec<Output>> {
    let def = en.GetDefaultAudioEndpoint(eRender, eConsole).and_then(|d| d.GetId()).map(|i| i.to_string().unwrap_or_default()).unwrap_or_default();
    let l = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    let mut v = vec![];
    for i in 0..l.GetCount()? {
        let dev = l.Item(i)?;
        let id = dev.GetId()?.to_string().unwrap_or_default();
        let store = dev.OpenPropertyStore(STGM_READ)?;
        let text = |k: &PROPERTYKEY| store.GetValue(k).map(|p| p.to_string()).unwrap_or_default();
        // PKEY_Device_EnumeratorName
        let bus = text(&PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 24 });
        v.push(Output {
            default: id == def,
            real: !matches!(bus.to_uppercase().as_str(), "ROOT" | "SWD"),
            meter: dev.Activate(CLSCTX_ALL, None).ok(),
            name: text(&PKEY_Device_FriendlyName),
            dev,
            id,
        });
    }
    Ok(v)
}

/// `lueur son <s>` : ce que Lueur entend, pour comprendre un effet qui ne réagit pas.
pub fn report(secs: u64) -> anyhow::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        for _ in 0..secs * 2 {
            let a = live();
            let l: Vec<String> = outputs(&en)?.iter().map(|o| format!("{}{}{} {:.4}", if o.default { "*" } else { "" }, if o.real { "" } else { "~" }, o.name, o.peak())).collect();
            let bars: Vec<u8> = a.freq.iter().take(12).cloned().collect();
            println!("niveau {:>6.1} dB  bandes {bars:?}  | {}", a.level, l.join(" ; "));
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    Ok(())
}

/// Une sortie écoutée.
struct Tap {
    id: String,
    client: IAudioClient,
    cap: IAudioCaptureClient,
    ring: Ring,
    idle: u32,
}
impl Tap {
    unsafe fn open(o: &Output) -> windows::core::Result<Self> {
        let client: IAudioClient = o.dev.Activate(CLSCTX_ALL, None)?;
        // Format imposé, Windows convertit : pas de cas particuliers à gérer.
        let (rate, ch) = (48000u32, 2u16);
        let fmt = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: ch,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * ch as u32 * 4,
            nBlockAlign: ch * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &fmt, None)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok(Tap { id: o.id.clone(), client, cap, ring: Ring::new(), idle: 0 })
    }
    /// Récupère le son arrivé depuis la dernière fois ; vrai s'il y en avait.
    unsafe fn pull(&mut self) -> windows::core::Result<bool> {
        let mut got = false;
        while self.cap.GetNextPacketSize()? > 0 {
            let (mut p, mut n, mut fl) = (std::ptr::null_mut(), 0u32, 0u32);
            self.cap.GetBuffer(&mut p, &mut n, &mut fl, None, None)?;
            if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null() {
                (0..n).for_each(|_| self.ring.push(0.0));
            } else {
                let s = std::slice::from_raw_parts(p as *const f32, n as usize * 2);
                s.chunks_exact(2).for_each(|c| self.ring.push((c[0] + c[1]) * 0.5));
            }
            self.cap.ReleaseBuffer(n)?;
            got = true;
        }
        // Aucun paquet n'arrive quand rien ne joue : on oublie alors la fin du dernier son.
        self.idle = if got { 0 } else { self.idle.saturating_add(1) };
        if self.idle == 8 {
            self.ring.buf.fill(0.0);
        }
        Ok(got)
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY : client démarré par `open`.
        let _ = unsafe { self.client.Stop() };
    }
}

/// Écoute en même temps toutes les sorties où du son passe. Une sortie n'est ouverte qu'à son
/// premier son, puis le reste : la réaction suivante est immédiate et un casque inutilisé dort.
unsafe fn capture() -> windows::core::Result<()> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let (mut an, mut taps) = (Analyzer::new(), Vec::<Tap>::new());
    let (mut outs, mut listed, mut polled) = (outputs(&en)?, Instant::now(), None::<Instant>);
    while used() {
        if listed.elapsed() > Duration::from_secs(3) {
            listed = Instant::now();
            outs = outputs(&en)?;
            taps.retain(|t| outs.iter().any(|o| o.id == t.id && o.wanted()));
        }
        if polled.is_none_or(|t| t.elapsed() > Duration::from_millis(150)) {
            polled = Some(Instant::now());
            for o in outs.iter().filter(|o| o.wanted()) {
                if !taps.iter().any(|t| t.id == o.id) && o.peak() > AUDIBLE {
                    if let Ok(t) = Tap::open(o) {
                        taps.push(t);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
        let mut got = false;
        // Sortie débranchée ou reconfigurée : on la lâche, la liste la rouvrira si besoin.
        taps.retain_mut(|t| t.pull().map(|g| got |= g).is_ok());
        let live: Vec<&Ring> = taps.iter().filter(|t| t.idle < 8).map(|t| &t.ring).collect();
        if live.is_empty() {
            *CUR.lock().unwrap() = SILENCE;
        } else if got {
            *CUR.lock().unwrap() = an.analyze(&live, Instant::now());
        }
    }
    Ok(())
}

/// Les dernières millisecondes d'une sortie.
struct Ring {
    buf: Vec<f32>,
    pos: usize,
}
impl Ring {
    fn new() -> Self {
        Ring { buf: vec![0.0; N], pos: 0 }
    }
    fn push(&mut self, v: f32) {
        self.buf[self.pos] = v;
        self.pos = (self.pos + 1) % N;
    }
}

const N: usize = 2048;
struct Analyzer {
    win: Vec<f32>,
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    /// Volume de référence : le plus fort entendu récemment.
    loud: f32,
    last: Option<Instant>,
}
/// Volume moyen visé (-15 dB, une musique normale) et volume le plus faible encore amplifié (-76 dB).
const TARGET: f32 = 0.178;
const FAINT: f32 = 0.00016;
impl Analyzer {
    fn new() -> Self {
        let win = (0..N)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())
            .collect();
        Analyzer { win, fft: FftPlanner::new().plan_fft_forward(N), loud: FAINT, last: None }
    }
    /// Mélange les sorties en gardant, pour chaque fréquence, la plus forte : le même son présent
    /// sur deux sorties ne compte donc pas double.
    fn analyze(&mut self, rings: &[&Ring], now: Instant) -> Audio {
        let (mut rms, mut mag) = (0f32, vec![0f32; N / 2]);
        for r in rings {
            let e = (r.buf.iter().map(|v| v * v).sum::<f32>() / N as f32).sqrt();
            if e < 1e-5 {
                continue;
            }
            rms = rms.max(e);
            let mut b: Vec<Complex<f32>> = (0..N).map(|i| Complex::new(r.buf[(r.pos + i) % N] * self.win[i], 0.0)).collect();
            self.fft.process(&mut b);
            // Hann : gain cohérent 0,5 → amplitude = 4|X|/N
            mag.iter_mut().zip(&b).for_each(|(m, c)| *m = m.max(c.norm() * 4.0 / N as f32));
        }
        // Réglage automatique : les effets reçoivent un son d'intensité normale quel que soit le
        // volume de Windows. Monte tout de suite, redescend de moitié en 3 s pour garder le relief.
        let dt = self.last.replace(now).map(|t| now.saturating_duration_since(t).as_secs_f32()).unwrap_or(0.0);
        self.loud = (self.loud * 0.5f32.powf(dt / 3.0)).max(rms).max(FAINT);
        let gain = (TARGET / self.loud).max(1.0);
        mag.iter_mut().for_each(|m| *m *= gain);
        let hz = 48000.0 / N as f32;
        let (mut freq, mut db) = ([0u8; 200], [-100f32; 200]);
        for (i, f) in freq.iter_mut().enumerate() {
            let lo = ((i as f32 * 50.0) / hz).round() as usize;
            let hi = (((i + 1) as f32 * 50.0) / hz).round() as usize;
            let m = mag[lo.max(1)..hi.max(lo + 1).max(2)].iter().cloned().fold(0.0, f32::max);
            db[i] = (20.0 * m.max(1e-5).log10()).min(0.0);
            *f = (m * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        // Platitude spectrale : 0 pour un son pur, 1 pour un bruit blanc.
        let bins = &mag[2..426];
        let (mut lg, mut ar) = (0.0f64, 0.0f64);
        for m in bins {
            let p = (*m as f64).powi(2) + 1e-14;
            lg += p.ln();
            ar += p;
        }
        let k = bins.len() as f64;
        let density = if rms > 1e-5 { ((lg / k).exp() / (ar / k)).clamp(0.0, 1.0) } else { 0.0 };
        Audio { level: (20.0 * (if rms > 1e-5 { rms * gain } else { 1e-5 } as f64).log10()).clamp(-100.0, 0.0), density, freq, db }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sine_lands_in_its_band() {
        let mut a = Ring::new();
        for i in 0..N {
            a.push(0.5 * (std::f32::consts::TAU * 1020.0 * i as f32 / 48000.0).sin());
        }
        let r = Analyzer::new().analyze(&[&a], Instant::now());
        let peak = r.freq.iter().enumerate().max_by_key(|v| v.1).unwrap();
        assert!((19..=21).contains(&peak.0), "bande {}", peak.0);
        assert!((110..=135).contains(peak.1), "amplitude {}", peak.1);
        assert!((r.level + 9.0).abs() < 0.5, "niveau {}", r.level);
        assert!(r.density < 0.05);
    }
    #[test]
    fn hears_every_output_at_once() {
        let tone = |hz: f32| {
            let mut r = Ring::new();
            (0..N).for_each(|i| r.push(0.3 * (std::f32::consts::TAU * hz * i as f32 / 48000.0).sin()));
            r
        };
        let (a, b, quiet) = (tone(1020.0), tone(4020.0), Ring::new());
        let one = Analyzer::new().analyze(&[&a], Instant::now());
        let all = Analyzer::new().analyze(&[&a, &quiet, &b, &a], Instant::now());
        assert!(all.freq[20] > 60 && all.freq[80] > 60);
        assert_eq!(one.freq[20], all.freq[20]); // entendu deux fois, compté une fois
    }
    #[test]
    fn silence() {
        let r = Analyzer::new().analyze(&[], Instant::now());
        assert_eq!((r.level, r.density), (-100.0, 0.0));
    }

    /// Grosse caisse deux fois par seconde + fond, joués très bas ou très fort : l'effet doit
    /// réagir pareil, et rester exactement sur la couleur de repos sans son.
    #[test]
    fn effects_react_at_any_volume() {
        use crate::effect::{load, Engine};
        for name in ["Égaliseur musical", "Battement musical"] {
            let html = load(&format!("builtin/{name}")).unwrap();
            for vol in [1.0f32, 0.05, 0.001] {
                let set = [("c1".to_string(), "#ff0000".into()), ("c2".to_string(), "#200000".into())].into_iter().collect();
                let (mut e, mut an, mut a, t0) = (Engine::new(&html, set).unwrap(), Analyzer::new(), Ring::new(), Instant::now());
                *FAKE.lock().unwrap() = None;
                (1..30).for_each(|i| e.tick(i as f64 * 16.67).unwrap());
                assert!(e.rgb().chunks(3).all(|p| p == [255, 0, 0]), "{name} : repos");
                let (mut lo, mut hi) = (255u8, 0u8);
                for i in 0..360 {
                    for k in 0..800 {
                        let t = (i * 800 + k) as f32 / 48000.0;
                        let hit = (-(t % 0.5) * 14.0).exp();
                        let s = 0.6 * hit * (std::f32::consts::TAU * 60.0 * t).sin() + 0.05 * (std::f32::consts::TAU * 700.0 * t).sin();
                        a.push(s * vol);
                    }
                    *FAKE.lock().unwrap() = Some(an.analyze(&[&a], t0 + Duration::from_micros(16667 * i)));
                    e.tick((30 + i) as f64 * 16.67).unwrap();
                    if i > 120 {
                        // LED du milieu de l'image, celle des bandes et du clavier
                        let v = e.rgb()[(100 * 320 + 20) * 3];
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                }
                println!("{name} volume {vol} : rouge de {lo} à {hi}");
                assert!(lo < 80 && hi > 190, "{name} volume {vol} : {lo}..{hi}");
            }
        }
        *FAKE.lock().unwrap() = None;
    }
}
