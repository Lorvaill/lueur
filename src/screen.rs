//! Capture d'écran réduite (DXGI Desktop Duplication + mipmaps GPU), à la demande.
use crate::audio::now_ms;
use crate::config::log;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

pub const SW: usize = 160;
pub const SH: usize = 100;

#[derive(Default)]
pub struct Screen {
    /// RGBA 160x100
    pub rgba: Vec<u8>,
    /// Teinte 0-360, saturation et luminosité 0-100, grille 28x20.
    pub hsl: [Vec<i16>; 3],
}
static CUR: Mutex<Option<Arc<Screen>>> = Mutex::new(None);
static USED: AtomicU64 = AtomicU64::new(0);
static RUNNING: Mutex<bool> = Mutex::new(false);

pub fn get() -> Arc<Screen> {
    USED.store(now_ms(), Relaxed);
    let mut r = RUNNING.lock().unwrap();
    if !*r {
        *r = true;
        std::thread::Builder::new()
            .name("ecran".into())
            .spawn(|| {
                while used() {
                    if let Err(e) = unsafe { capture() } {
                        // Bureau verrouillé, changement de mode, jeu plein écran exclusif…
                        if e.code() != DXGI_ERROR_ACCESS_LOST {
                            log(&format!("écran : {e}"));
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                }
                *CUR.lock().unwrap() = None;
                *RUNNING.lock().unwrap() = false;
            })
            .ok();
    }
    drop(r);
    CUR.lock().unwrap().clone().unwrap_or_else(|| Arc::new(build(vec![0; SW * SH * 4])))
}
fn used() -> bool {
    now_ms().saturating_sub(USED.load(Relaxed)) < 5000
}

unsafe fn capture() -> windows::core::Result<()> {
    let (mut dev, mut ctx) = (None, None);
    D3D11CreateDevice(
        None,
        D3D_DRIVER_TYPE_HARDWARE,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
    )?;
    let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
    let ad = dev.cast::<IDXGIDevice>()?.GetAdapter()?;
    let out: IDXGIOutput1 = ad.EnumOutputs(0)?.cast()?;
    let dup = out.DuplicateOutput(&dev)?;
    let mut tex: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, ID3D11Texture2D, u32, u32, u32)> = None;
    while used() {
        let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        match dup.AcquireNextFrame(100, &mut info, &mut res) {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
            Err(e) => return Err(e),
        }
        if let (true, Some(r)) = (info.LastPresentTime != 0, res) {
            let src: ID3D11Texture2D = r.cast()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            if tex.is_none() {
                // Plus petit niveau de mip encore au moins aussi grand que la cible.
                let mut lvl = 0;
                while (d.Width >> (lvl + 1)) >= SW as u32 && (d.Height >> (lvl + 1)) >= SH as u32 {
                    lvl += 1;
                }
                let mut md = d;
                md.MipLevels = lvl + 1;
                md.ArraySize = 1;
                md.Usage = D3D11_USAGE_DEFAULT;
                md.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
                md.CPUAccessFlags = 0;
                md.MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32;
                md.SampleDesc = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
                let mut mip = None;
                dev.CreateTexture2D(&md, None, Some(&mut mip))?;
                let mip: ID3D11Texture2D = mip.unwrap();
                let mut srv = None;
                dev.CreateShaderResourceView(&mip, None, Some(&mut srv))?;
                let (w, h) = ((d.Width >> lvl).max(1), (d.Height >> lvl).max(1));
                let mut sd = md;
                sd.Width = w;
                sd.Height = h;
                sd.MipLevels = 1;
                sd.Usage = D3D11_USAGE_STAGING;
                sd.BindFlags = 0;
                sd.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                sd.MiscFlags = 0;
                let mut st = None;
                dev.CreateTexture2D(&sd, None, Some(&mut st))?;
                tex = Some((mip, srv.unwrap(), st.unwrap(), w, h, lvl));
            }
            let (mip, srv, st, w, h, lvl) = tex.as_ref().unwrap();
            ctx.CopySubresourceRegion(mip, 0, 0, 0, 0, &src, 0, None);
            ctx.GenerateMips(srv);
            ctx.CopySubresourceRegion(st, 0, 0, 0, 0, mip, *lvl, None);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut rgba = vec![255u8; SW * SH * 4];
            for y in 0..SH {
                let row = (m.pData as *const u8).add(y * *h as usize / SH * m.RowPitch as usize);
                for x in 0..SW {
                    let p = std::slice::from_raw_parts(row.add(x * *w as usize / SW * 4), 4);
                    let o = (y * SW + x) * 4;
                    rgba[o..o + 3].copy_from_slice(&[p[2], p[1], p[0]]);
                }
            }
            ctx.Unmap(st, 0);
            *CUR.lock().unwrap() = Some(Arc::new(build(rgba)));
        }
        dup.ReleaseFrame()?;
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn build(rgba: Vec<u8>) -> Screen {
    let mut hsl = [vec![0i16; 560], vec![0; 560], vec![0; 560]];
    for gy in 0..20 {
        for gx in 0..28 {
            let (x0, x1) = (gx * SW / 28, (gx + 1) * SW / 28);
            let (y0, y1) = (gy * SH / 20, (gy + 1) * SH / 20);
            let (mut s, mut n) = ([0u32; 3], 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let o = (y * SW + x) * 4;
                    (0..3).for_each(|k| s[k] += rgba[o + k] as u32);
                    n += 1;
                }
            }
            let c = s.map(|v| v as f32 / n as f32 / 255.0);
            let (h, sa, l) = rgb_hsl(c[0], c[1], c[2]);
            let i = gy * 28 + gx;
            hsl[0][i] = h.round() as i16;
            hsl[1][i] = (sa * 100.0).round() as i16;
            hsl[2][i] = (l * 100.0).round() as i16;
        }
    }
    Screen { rgba, hsl }
}

pub fn rgb_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((mx + mn) / 2.0, mx - mn);
    if d < 1e-6 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if mx == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s.min(1.0), l)
}
