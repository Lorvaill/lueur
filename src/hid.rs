//! Accès HID : énumération groupée par appareil USB physique, lecture/écriture.
use hidapi::{HidApi, HidDevice};
use std::collections::BTreeMap;
use std::ffi::CString;
use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{CloseHandle, DEVPROPKEY, HANDLE};
use windows::Win32::Storage::FileSystem::*;

#[derive(Clone, Debug)]
pub struct Endpoint {
    pub path: CString,
    pub interface: i32,
    pub usage: u16,
    pub usage_page: u16,
    pub collection: i32,
}

#[derive(Clone, Debug)]
pub struct UsbDevice {
    /// Même format que SignalRGB (`vid:pid:instance`) pour pouvoir reprendre ses réglages.
    pub uid: String,
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub endpoints: Vec<Endpoint>,
}

/// Contexte partagé pour ouvrir des appareils. Sa recherche automatique est coupée, voir `enumerate`.
pub fn api() -> anyhow::Result<&'static HidApi> {
    static API: std::sync::OnceLock<HidApi> = std::sync::OnceLock::new();
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if API.get().is_none() {
        HidApi::disable_device_discovery();
        let _ = API.set(HidApi::new()?);
    }
    Ok(API.get().unwrap())
}

fn wide(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())])
}

/// Remonte de l'interface HID au périphérique USB physique : identifiant et nom.
fn usb_parent(hid_path: &str) -> Option<(String, String)> {
    // \\?\hid#vid_048d&pid_5711&mi_01#7&239e9679&0&0000#{guid} -> HID\VID_...\7&...
    let p = hid_path.strip_prefix(r"\\?\")?;
    let id = p.split('#').take(3).collect::<Vec<_>>().join("\\");
    unsafe {
        let mut node = 0u32;
        let h = HSTRING::from(id);
        if CM_Locate_DevNodeW(&mut node, PCWSTR(h.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return None;
        }
        for _ in 0..6 {
            let mut up = 0u32;
            if CM_Get_Parent(&mut up, node, 0) != CR_SUCCESS {
                return None;
            }
            node = up;
            let mut buf = [0u16; 256];
            if CM_Get_Device_IDW(node, &mut buf, 0) != CR_SUCCESS {
                return None;
            }
            let s = wide(&buf).to_uppercase();
            if s.starts_with("USB\\VID_") && !s.contains("&MI_") {
                // Nom annoncé par l'appareil au branchement, gardé en mémoire par Windows.
                let key = DEVPROPKEY { fmtid: GUID::from_u128(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2), pid: 4 };
                let (mut kind, mut name, mut n) = (Default::default(), [0u16; 256], 512u32);
                let r = CM_Get_DevNode_PropertyW(node, &key, &mut kind, Some(name.as_mut_ptr().cast()), &mut n, 0);
                return Some((s, if r == CR_SUCCESS { wide(&name).trim().to_string() } else { String::new() }));
            }
        }
    }
    None
}

/// Usage et page d'usage, lus dans le descripteur que Windows a en cache.
fn usage(path: &str) -> Option<(u16, u16)> {
    #[link(name = "hid")]
    unsafe extern "system" {
        fn HidD_GetPreparsedData(h: HANDLE, d: *mut isize) -> bool;
        fn HidD_FreePreparsedData(d: isize) -> bool;
        fn HidP_GetCaps(d: isize, caps: *mut [u16; 32]) -> i32;
    }
    unsafe {
        let p = HSTRING::from(path);
        // Accès nul : suffisant pour le descripteur, et permis même sur un clavier ou une souris.
        let h = CreateFileW(&p, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, Default::default(), None).ok()?;
        let (mut d, mut caps) = (0isize, [0u16; 32]);
        let ok = HidD_GetPreparsedData(h, &mut d);
        if ok {
            HidP_GetCaps(d, &mut caps);
            HidD_FreePreparsedData(d);
        }
        let _ = CloseHandle(h);
        ok.then_some((caps[0], caps[1]))
    }
}

/// Chemins de toutes les interfaces HID présentes.
fn paths() -> Vec<String> {
    let hid = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);
    for _ in 0..4 {
        unsafe {
            let mut n = 0u32;
            if CM_Get_Device_Interface_List_SizeW(&mut n, &hid, None, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
                break;
            }
            let mut b = vec![0u16; n as usize + 1];
            // Échoue si un branchement a allongé la liste entre les deux appels : on recommence.
            if CM_Get_Device_Interface_ListW(&hid, None, &mut b, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) == CR_SUCCESS {
                return b.split(|c| *c == 0).filter(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
            }
        }
    }
    vec![]
}

/// Liste le matériel **sans rien lui demander** : tout vient de ce que Windows sait déjà.
/// L'énumération de hidapi interroge chaque appareil ; un seul qui ne répond pas la fige une minute,
/// et l'interroger pendant qu'on pilote ses LED peut justement le bloquer.
pub fn enumerate() -> Vec<UsbDevice> {
    let mut out: BTreeMap<String, UsbDevice> = BTreeMap::new();
    for path in paths() {
        let low = path.to_lowercase();
        let hex = |k: &str, n: usize| low.split(k).nth(1).and_then(|s| u16::from_str_radix(s.get(..n)?, 16).ok());
        let (Some(vid), Some(pid)) = (hex("vid_", 4), hex("pid_", 4)) else {
            continue; // périphérique virtuel créé par un logiciel : aucune LED derrière
        };
        let Some((usage, usage_page)) = usage(&path) else { continue };
        let (id, product) = usb_parent(&path).unwrap_or_default();
        let inst = if id.is_empty() { "0".into() } else { id.rsplit('\\').next().unwrap_or("").replace('&', "-") };
        let uid = format!("{vid:04x}:{pid:04x}:{inst}");
        let e = out.entry(uid.clone()).or_insert_with(|| UsbDevice { uid, vid, pid, product, endpoints: vec![] });
        e.endpoints.push(Endpoint {
            path: CString::new(path.as_str()).unwrap_or_default(),
            interface: hex("&mi_", 2).unwrap_or(0) as i32,
            usage,
            usage_page,
            collection: hex("&col", 2).unwrap_or(0) as i32,
        });
    }
    for d in out.values_mut() {
        d.endpoints.sort_by_key(|e| (e.interface, e.collection));
    }
    out.into_values().collect()
}

/// Le descripteur déclare-t-il des « Report ID » (item global 0x84) ?
pub fn uses_report_ids(desc: &[u8]) -> bool {
    let mut i = 0;
    while i < desc.len() {
        let b = desc[i];
        if b == 0xFE {
            i += 3 + desc.get(i + 1).copied().unwrap_or(0) as usize;
            continue;
        }
        if b & 0xFC == 0x84 {
            return true;
        }
        i += 1 + [0, 1, 2, 4][(b & 3) as usize];
    }
    false
}

pub struct Open {
    dev: HidDevice,
    report_ids: bool,
}

impl Open {
    pub fn new(api: &HidApi, e: &Endpoint) -> Result<Self, String> {
        let dev = api.open_path(&e.path).map_err(|e| e.to_string())?;
        let mut d = vec![0u8; 4096];
        let n = dev.get_report_descriptor(&mut d).unwrap_or(0);
        Ok(Open { dev, report_ids: uses_report_ids(&d[..n]) })
    }
    pub fn write(&self, d: &[u8]) -> Result<(), String> {
        self.dev.write(d).map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn send_feature(&self, d: &[u8]) -> Result<(), String> {
        self.dev.send_feature_report(d).map_err(|e| e.to_string())
    }
    pub fn get_feature(&self, d: &mut Vec<u8>) -> Result<(), String> {
        let n = self.dev.get_feature_report(d).map_err(|e| e.to_string())?;
        d.truncate(n);
        Ok(())
    }
    pub fn input_report(&self, d: &mut Vec<u8>) -> Result<(), String> {
        let n = self.dev.get_input_report(d).map_err(|e| e.to_string())?;
        d.truncate(n);
        Ok(())
    }
    /// Renvoie le rapport tel que Windows le fournit : l'octet d'ID reste présent même s'il vaut 0
    /// (hidapi le retire, alors que les plugins comptent dessus).
    pub fn read(&self, len: usize, timeout: i32) -> Result<Vec<u8>, String> {
        let mut b = vec![0u8; len.clamp(1, 8192)];
        let n = self.dev.read_timeout(&mut b, timeout).map_err(|e| e.to_string())?;
        b.truncate(n);
        if n > 0 && !self.report_ids {
            b.insert(0, 0);
            b.truncate(len);
        }
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_report_ids() {
        // Usage Page, Usage, Collection, Report ID(1)
        assert!(uses_report_ids(&[0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x01]));
        // 0x85 comme donnée d'un autre item ne compte pas
        assert!(!uses_report_ids(&[0x06, 0x85, 0xFF, 0x09, 0x85, 0xA1, 0x01]));
    }
}
