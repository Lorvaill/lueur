//! Reprise des réglages d'une installation SignalRGB locale : disposition, composants, plugins
//! et effets déjà téléchargés. Lecture seule côté SignalRGB ; les copies restent sur ce PC.
use crate::config::*;
use anyhow::{anyhow, Result};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const ROOT: &str = r"Software\WhirlwindFX\SignalRgb";

pub fn plugins_dir() -> PathBuf {
    data_dir().join("plugins")
}
/// Pilotes écrits pour Lueur, déposés à côté des autres (prioritaires sur ceux de SignalRGB).
pub fn install_builtin() {
    let (d, f, s) = (plugins_dir().join("lueur"), "Corsair_Sabre.js", include_str!("../assets/plugins/Corsair_Sabre.js"));
    if std::fs::read_to_string(d.join(f)).ok().as_deref() != Some(s) {
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(f), s);
    }
}
fn cache() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("WhirlwindFX/SignalRgb/cache");
    p.is_dir().then_some(p)
}
fn app_dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("VortxEngine");
    let mut v: Vec<_> = std::fs::read_dir(d).ok()?.flatten().map(|e| e.path().join("Signal-x64")).filter(|p| p.is_dir()).collect();
    v.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    v.pop()
}
pub fn available() -> bool {
    cache().is_some() || app_dir().is_some()
}

/// Copie seulement si la source a changé (la copie garde la date d'origine).
fn copy(from: &Path, to: &Path) -> bool {
    let id = |p: &Path| std::fs::metadata(p).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    let src = id(from);
    src.is_some() && (src == id(to) || std::fs::copy(from, to).is_ok())
}

fn copy_tree(from: &Path, to: &Path, exts: &[&str], n: &mut usize) {
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name();
        if p.is_dir() {
            if !name.to_string_lossy().starts_with('.') {
                copy_tree(&p, &to.join(name), exts, n);
            }
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| exts.contains(&x.to_lowercase().as_str())) {
            let _ = std::fs::create_dir_all(to);
            if copy(&p, &to.join(name)) {
                *n += 1;
            }
        }
    }
}

pub fn component(v: &Value) -> Option<Component> {
    let leds: Vec<[f32; 2]> = v["LedCoordinates"]
        .as_array()?
        .iter()
        .filter_map(|p| Some([p[0].as_f64()? as f32, p[1].as_f64()? as f32]))
        .collect();
    if leds.is_empty() || leds.len() > 2048 {
        return None;
    }
    let map: Vec<usize> = v["LedMapping"].as_array().into_iter().flatten().filter_map(|x| x.as_u64()).map(|x| x as usize).collect();
    let uniq: HashSet<_> = map.iter().collect();
    let valid = map.len() == leds.len() && uniq.len() == leds.len() && map.iter().all(|i| *i < leds.len());
    Some(Component {
        id: v["ComponentId"].as_str().unwrap_or("").to_string(),
        name: v["DisplayName"].as_str().or(v["ProductName"].as_str()).unwrap_or("Composant").to_string(),
        w: v["Width"].as_f64().unwrap_or(1.0) as f32,
        h: v["Height"].as_f64().unwrap_or(1.0) as f32,
        map: if valid { map } else { (0..leds.len()).collect() },
        leds,
    })
}

/// Bibliothèque de composants (ventilateurs, bandes…) copiée depuis SignalRGB.
pub fn library() -> Vec<Component> {
    let mut v = vec![];
    let mut st = vec![data_dir().join("components")];
    while let Some(d) = st.pop() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                st.push(p);
            } else if let Some(c) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()).and_then(|j| component(&j)) {
                v.push(Component { id: String::new(), ..c });
            }
        }
    }
    v.sort_by_key(|a: &Component| a.name.to_lowercase());
    v.dedup_by(|a, b| a.name == b.name && a.leds.len() == b.leds.len());
    v
}

/// Copie plugins, composants et effets. Renvoie (plugins, composants, effets).
pub fn files() -> Result<(usize, usize, usize)> {
    let (c, a) = (cache(), app_dir());
    if c.is_none() && a.is_none() {
        return Err(anyhow!("aucune installation de SignalRGB trouvée"));
    }
    let (mut np, mut nc, mut ne) = (0, 0, 0);
    if let Some(a) = &a {
        copy_tree(&a.join("Plugins"), &plugins_dir().join("signalrgb"), &["js"], &mut np);
        copy_tree(&a.join("Components"), &data_dir().join("components"), &["json"], &mut nc);
        copy_tree(&a.join("Effects"), &crate::effect::dir().join("signalrgb"), &["html"], &mut ne);
    }
    if let Some(c) = &c {
        // Le cache CDN est plus récent que la version livrée : il écrase.
        copy_tree(&c.join("plugin_cdn/main/Plugins"), &plugins_dir().join("signalrgb"), &["js"], &mut np);
        copy_tree(&c.join("plugin_cdn/main/Components"), &data_dir().join("components"), &["json"], &mut nc);
        copy_tree(&c.join("addons"), &plugins_dir().join("addons"), &["js"], &mut np);
        for e in std::fs::read_dir(c.join("effects")).into_iter().flatten().flatten() {
            let id = e.file_name().to_string_lossy().to_string();
            let to = crate::effect::dir().join("signalrgb");
            let _ = std::fs::create_dir_all(&to);
            if copy(&e.path().join("effect.html"), &to.join(format!("{id}.html"))) {
                ne += 1;
            }
        }
    }
    Ok((np, nc, ne))
}

fn num(k: &RegKey, n: &str) -> Option<f32> {
    if let Ok(s) = k.get_value::<String, _>(n) {
        return s.parse().ok();
    }
    k.get_value::<u32, _>(n).ok().map(|v| v as i32 as f32)
}

/// Couleur enregistrée par Qt : texte UTF-16 `@Variant(` puis QColor sérialisé
/// (type 0x43, espace de couleur, alpha, puis trois canaux sur 16 bits).
fn qcolor(b: &[u8]) -> Option<String> {
    let v: Vec<u8> = b.chunks_exact(2).map(|c| if c[1] == 0 { c[0] } else { 0 }).collect();
    let d = v.strip_prefix(b"@Variant(")?;
    if d.get(..4)? != [0, 0, 0, 0x43] {
        return None;
    }
    let n = |i: usize| Some(u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]) as f32);
    let (x, y, z) = (n(7)?, n(9)? / 65535.0, n(11)? / 65535.0);
    let hue = if x > 35999.0 { 0.0 } else { x / 100.0 };
    let c = match d[4] {
        1 => csscolorparser::Color::new(x / 65535.0, y, z, 1.0),
        2 => csscolorparser::Color::from_hsva(hue, y, z, 1.0),
        4 => csscolorparser::Color::from_hsla(hue, y, z, 1.0),
        _ => return None,
    };
    let [r, g, b, _] = c.to_rgba8();
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Effet sélectionné et réglages de chaque effet.
fn effects(root: &RegKey, c: &mut Config) {
    let dir = crate::effect::dir().join("signalrgb");
    for id in root.enum_keys().flatten() {
        if !dir.join(format!("{id}.html")).is_file() {
            continue;
        }
        let Ok(k) = root.open_subkey(&id) else { continue };
        let mut m = serde_json::Map::new();
        for (n, v) in k.enum_values().flatten() {
            if n.starts_with('-') || n == "current_preset" {
                continue;
            }
            let v = match v.vtype {
                winreg::enums::REG_SZ => k.get_value::<String, _>(&n).ok().map(Value::from),
                winreg::enums::REG_DWORD => k.get_value::<u32, _>(&n).ok().map(|v| Value::from(v as i32)),
                winreg::enums::REG_BINARY => qcolor(&v.bytes).map(Value::from),
                _ => None,
            };
            if let Some(v) = v {
                m.insert(n, v);
            }
        }
        c.effect_settings.insert(format!("signalrgb/{id}.html"), m);
    }
    let sel = root.open_subkey("selected").and_then(|k| k.get_value::<String, _>("id"));
    if let Ok(id) = sel {
        if dir.join(format!("{id}.html")).is_file() {
            c.effect = format!("signalrgb/{id}.html");
        }
    }
}

/// Lit le registre de SignalRGB et complète `c`.
pub fn settings(c: &mut Config) -> Result<String> {
    let root = RegKey::predef(HKEY_CURRENT_USER).open_subkey(ROOT)?;
    let mut seen = HashSet::new();
    let (mut nd, mut nco, mut npl) = (0, 0, 0);
    if let Ok(devs) = root.open_subkey("devices") {
        for uid in devs.enum_keys().flatten() {
            let Ok(k) = devs.open_subkey(&uid) else { continue };
            let is_wled = !uid.contains(':') && uid.len() == 12 && uid.chars().all(|c| c.is_ascii_hexdigit());
            let key = if is_wled { crate::wled::uid(&uid) } else { uid.clone() };
            let mut hit = false;
            for (name, _) in k.enum_values().flatten() {
                let Ok(s) = k.get_value::<String, _>(&name) else { continue };
                if s.starts_with('[') {
                    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(&s) else { continue };
                    let mut list: Vec<Component> = a.iter().filter_map(component).collect();
                    unique_ids(&mut list, &mut seen);
                    if list.is_empty() {
                        continue;
                    }
                    nco += list.len();
                    if is_wled {
                        c.devices.entry(key.clone()).or_default().channels.insert("Bande".into(), list);
                        // Déjà associé dans SignalRGB : l'accord de l'utilisateur est acquis.
                        if !c.wled.iter().any(|w| w.mac == uid) {
                            c.wled.push(WledCfg { mac: uid.clone(), name: name.clone(), linked: true, ..Default::default() });
                        }
                    } else {
                        c.devices.entry(key.clone()).or_default().channels.insert(name, list);
                    }
                    hit = true;
                } else if matches!(name.as_str(), "LightingMode" | "ForceAllZonesActive" | "ArduinoCompatibilityMode") {
                    let d = c.devices.entry(key.clone()).or_default();
                    d.settings.insert(name, if s == "true" || s == "false" { Value::Bool(s == "true") } else { s.into() });
                    hit = true;
                }
            }
            nd += hit as usize;
        }
    }
    if let Ok(eps) = root.open_subkey(r"lighting\endpoint") {
        for key in eps.enum_keys().flatten() {
            let (Ok(k), Ok(p)) = (eps.open_subkey(&key), eps.open_subkey(format!(r"{key}\position"))) else { continue };
            let (Some(x), Some(y)) = (num(&p, "x"), num(&p, "y")) else { continue };
            let sc = k.get_value::<String, _>("scale").ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
            // Sans échelle enregistrée, SignalRGB applique son ajustement automatique : nous aussi.
            if let Some((sx, sy)) = sc.and_then(|s| Some((s["x"].as_f64()? as f32, s["y"].as_f64()? as f32))) {
                if sx > 0.0 && sy > 0.0 {
                    c.placements.insert(key, Placement { x, y, sx, sy });
                    npl += 1;
                }
            }
        }
    }
    if let Ok(k) = root.open_subkey("effects") {
        effects(&k, c);
    }
    if let Ok(l) = root.open_subkey("layouts") {
        if let Some(b) = num(&l, "globalBrightness") {
            c.brightness = b.clamp(0.0, 100.0) as u8;
        }
    }
    c.imported = true;
    Ok(format!("{nd} appareils, {nco} composants, {npl} placements"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_qt_colors() {
        let wide = |v: &[u8]| v.iter().flat_map(|b| [*b, 0]).collect::<Vec<u8>>();
        let mut hsl = b"@Variant(\0\0\0\x43\x04\xff\xff\0\0\xff\xff\x80\x00\0\0)".to_vec();
        assert_eq!(qcolor(&wide(&hsl)).unwrap(), "#ff0000");
        hsl[13] = 1; // même octets lus en RVB
        assert_eq!(qcolor(&wide(&hsl)).unwrap(), "#00ff80");
        assert!(qcolor(b"rien").is_none());
    }

    #[test]
    fn bad_mapping_falls_back_to_identity() {
        let j = serde_json::json!({"LedCoordinates": [[0,0],[1,0]], "LedMapping": [5,5], "Width": 2, "Height": 1});
        assert_eq!(component(&j).unwrap().map, [0, 1]);
        let j = serde_json::json!({"LedCoordinates": [[0,0],[1,0]], "LedMapping": [1,0], "Width": 2, "Height": 1});
        assert_eq!(component(&j).unwrap().map, [1, 0]);
    }
}
