//! Mises à jour : cherche une version plus récente sur GitHub, et ne l'installe que si on le demande.
//!
//! Pour publier une version : changer `version` dans Cargo.toml, compiler, puis
//! `gh release create vX.Y.Z target/release/lueur.exe`. L'étiquette et le nom du fichier comptent.
use crate::config::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Adresse de remplacement fixée à la compilation, pour essayer une mise à jour sans rien publier.
const TEST: Option<&str> = option_env!("LUEUR_MAJ_ESSAI");
const REPO: &str = match TEST {
    Some(u) => u,
    None => "https://github.com/Lorvaill/lueur",
};
const LATEST: &str = match TEST {
    Some(u) => u,
    None => "https://api.github.com/repos/Lorvaill/lueur",
};
const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    /// Version proposée, vide s'il n'y en a pas.
    pub version: String,
    /// "" au repos, "telechargement", puis "relance".
    pub step: String,
    pub error: String,
    #[serde(skip)]
    sha: String,
}

fn numbers(s: &str) -> Option<[u32; 3]> {
    let mut i = s.split('.').map(|p| p.parse().ok().filter(|_| p.bytes().all(|b| b.is_ascii_digit())));
    let v = [i.next()??, i.next()??, i.next()??];
    i.next().is_none().then_some(v)
}

pub fn page(version: &str) -> String {
    format!("{REPO}/releases/tag/v{version}")
}

/// Version et empreinte annoncées par GitHub, si elles sont plus récentes que `mine`.
fn newer(json: &[u8], mine: &str) -> Result<Option<(String, String)>> {
    #[derive(Deserialize)]
    struct Asset {
        name: String,
        #[serde(default)]
        digest: Option<String>,
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        assets: Vec<Asset>,
    }
    let r: Release = serde_json::from_slice(json).context("réponse de GitHub illisible")?;
    // Seule la forme vX.Y.Z est acceptée : la version sert ensuite à construire l'adresse du fichier.
    let Some(v) = r.tag_name.strip_prefix('v').and_then(numbers) else { return Ok(None) };
    if Some(v) <= numbers(mine) {
        return Ok(None);
    }
    let sha = r.assets.iter().find(|a| a.name == "lueur.exe").and_then(|a| a.digest.as_deref()?.strip_prefix("sha256:"));
    // Version publiée mais fichier pas encore déposé : on la proposera au prochain passage.
    Ok(sha.map(|s| (format!("{}.{}.{}", v[0], v[1], v[2]), s.to_lowercase())))
}

fn curl(secs: &str, url: &str) -> Command {
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\curl.exe");
    let mut c = Command::new(exe);
    c.args(["-fsSL", "--connect-timeout", "8", "--max-time", secs, "--max-filesize", "200000000"]);
    if TEST.is_none() {
        c.args(["--proto", "=https", "--proto-redir", "=https"]);
    }
    c.arg(url).creation_flags(NO_WINDOW).stdin(Stdio::null());
    c
}

/// Vrai si une version plus récente est proposée.
pub fn check(sh: &Shared) -> Result<bool> {
    let o = curl("15", &format!("{LATEST}/releases/latest")).output()?;
    if !o.status.success() {
        return Err(anyhow!("GitHub ne répond pas, vérifie ta connexion"));
    }
    let n = newer(&o.stdout, VERSION)?;
    let mut u = sh.update.lock().unwrap();
    if u.step.is_empty() {
        let (version, sha) = n.unwrap_or_default();
        if version != u.version && !version.is_empty() {
            log(&format!("mise à jour disponible : {version}"));
            u.error.clear();
        }
        // L'empreinte change aussi si le fichier d'une même version est remplacé.
        (u.version, u.sha) = (version, sha);
    }
    Ok(!u.version.is_empty())
}

/// `lueur.exe` → `lueur.<tag>.exe`, dans le même dossier : l'échange est alors un simple renommage.
fn beside(exe: &Path, tag: &str) -> PathBuf {
    exe.with_file_name(format!("{}.{tag}.exe", exe.file_stem().unwrap_or_default().to_string_lossy()))
}

fn rename(a: &Path, b: &Path) -> std::io::Result<()> {
    // Un antivirus peut garder un fichier tout neuf ouvert quelques instants.
    for _ in 0..20 {
        if std::fs::rename(a, b).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    std::fs::rename(a, b)
}

fn swap(exe: &Path, new: &Path, old: &Path) -> Result<()> {
    if old.exists() {
        std::fs::remove_file(old).context("l'ancienne version est encore ouverte")?;
    }
    rename(exe, old).context("impossible de remplacer Lueur dans son dossier")?;
    if let Err(e) = rename(new, exe) {
        // Toujours laisser un programme qui marche à sa place.
        rename(old, exe)?;
        return Err(e).context("impossible de remplacer Lueur dans son dossier");
    }
    Ok(())
}

/// Lance le fichier reçu une fois, pour ne pas remplacer Lueur par un programme qui ne démarre pas.
fn answers(new: &Path, version: &str) -> bool {
    let Ok(mut c) = Command::new(new).arg("version").stdout(Stdio::piped()).stdin(Stdio::null()).spawn() else { return false };
    let end = Instant::now() + Duration::from_secs(20);
    while matches!(c.try_wait(), Ok(None)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = c.kill();
    c.wait_with_output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == version)
}

fn install(version: &str, sha: &str) -> Result<()> {
    let exe = std::env::current_exe()?;
    let (new, old) = (beside(&exe, "nouveau"), beside(&exe, "ancien"));
    let r = (|| {
        std::fs::write(&new, b"").context("Lueur n'a pas le droit d'écrire dans son dossier, déplace-le ailleurs")?;
        let ok = curl("900", &format!("{REPO}/releases/download/v{version}/lueur.exe")).arg("-o").arg(&new).status()?;
        if !ok.success() {
            return Err(anyhow!("téléchargement interrompu, réessaie plus tard"));
        }
        let sum: String = sha2::Sha256::digest(std::fs::read(&new)?).iter().map(|b| format!("{b:02x}")).collect();
        if sum != sha {
            return Err(anyhow!("le fichier reçu est abîmé, il n'a pas été installé"));
        }
        if !answers(&new, version) {
            return Err(anyhow!("la nouvelle version ne démarre pas sur ce PC, l'ancienne est gardée"));
        }
        swap(&exe, &new, &old)?;
        // Le nouveau programme attend la fin de celui-ci avant de prendre le relais.
        if let Err(e) = Command::new(&exe).args(["apres-maj", &std::process::id().to_string()]).spawn() {
            rename(&exe, &new)?;
            rename(&old, &exe)?;
            return Err(e.into());
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&new);
    r
}

/// Télécharge, vérifie, remplace et relance, sans bloquer l'appelant.
pub fn begin(sh: &Arc<Shared>) -> Result<()> {
    let (version, sha) = {
        let mut u = sh.update.lock().unwrap();
        if u.version.is_empty() {
            return Err(anyhow!("aucune mise à jour à installer"));
        }
        if !u.step.is_empty() {
            return Ok(());
        }
        u.step = "telechargement".into();
        u.error.clear();
        (u.version.clone(), u.sha.clone())
    };
    let sh = sh.clone();
    std::thread::spawn(move || match install(&version, &sha) {
        Ok(()) => {
            log(&format!("mise à jour {VERSION} → {version}"));
            sh.update.lock().unwrap().step = "relance".into();
            // Le temps que la fenêtre voie l'étape et se ferme.
            std::thread::sleep(Duration::from_millis(1500));
            sh.quit.store(true, SeqCst);
        }
        Err(e) => {
            log(&format!("mise à jour {version} : {e:#}"));
            let mut u = sh.update.lock().unwrap();
            u.step.clear();
            u.error = e.to_string();
        }
    });
    Ok(())
}

/// Attend la fin de l'ancien moteur.
pub fn wait_for(pid: u32) {
    use windows::Win32::{Foundation::CloseHandle, System::Threading::*};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 30_000);
            let _ = CloseHandle(h);
        }
    }
}

/// Une recherche au démarrage puis chaque jour. Thread jamais attendu : il ne retarde pas l'arrêt.
pub fn watch(sh: Arc<Shared>) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        if let Ok(exe) = std::env::current_exe() {
            for t in ["ancien", "nouveau"] {
                let _ = std::fs::remove_file(beside(&exe, t));
            }
        }
        let mut next = Instant::now();
        loop {
            if sh.cfg.lock().unwrap().updates && Instant::now() >= next {
                let ok = check(&sh).is_ok();
                next = Instant::now() + Duration::from_secs(if ok { 24 * 3600 } else { 1800 });
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, asset: &str) -> Vec<u8> {
        format!(r#"{{"tag_name":"{tag}","assets":[{{"name":"notes.txt"}},{{"name":"{asset}","digest":"sha256:AB12"}}]}}"#).into_bytes()
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let v = |tag: &str, mine: &str| newer(&rel(tag, "lueur.exe"), mine).unwrap().map(|v| v.0);
        assert_eq!(v("v0.2.0", "0.1.0").as_deref(), Some("0.2.0"));
        assert_eq!(v("v0.10.0", "0.9.9").as_deref(), Some("0.10.0"));
        assert_eq!(v("v0.2.0", "0.2.0"), None);
        assert_eq!(v("v0.1.9", "0.2.0"), None);
        for bad in ["0.9.0", "v1.0", "v1.0.0-beta", "v1.0.0/../x", "v+1.0.0", "v1.0.0.0"] {
            assert_eq!(v(bad, "0.1.0"), None, "{bad}");
        }
        assert_eq!(newer(&rel("v9.0.0", "lueur.exe"), "0.1.0").unwrap().unwrap().1, "ab12");
        assert!(newer(&rel("v9.0.0", "autre.exe"), "0.1.0").unwrap().is_none());
        assert!(newer(b"<html>", "0.1.0").is_err());
    }

    #[test]
    fn failed_swap_keeps_the_program() {
        let d = std::env::temp_dir().join(format!("lueur-maj-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("lueur.exe");
        let (new, old) = (beside(&exe, "nouveau"), beside(&exe, "ancien"));
        std::fs::write(&exe, "v1").unwrap();
        assert!(swap(&exe, &new, &old).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        std::fs::write(&new, "v2").unwrap();
        swap(&exe, &new, &old).unwrap();
        assert_eq!((std::fs::read(&exe).unwrap(), std::fs::read(&old).unwrap()), (b"v2".to_vec(), b"v1".to_vec()));
        std::fs::remove_dir_all(d).unwrap();
    }
}
