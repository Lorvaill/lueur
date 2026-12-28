//! Icône de la zone de notification et messages système (veille, arrêt, branchement).
use crate::config::*;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

static SH: OnceLock<Arc<Shared>> = OnceLock::new();

unsafe extern "system" fn wnd(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(sh) = SH.get() {
        match m {
            WM_DEVICECHANGE => sh.rescan.store(true, SeqCst),
            WM_POWERBROADCAST => match wp.0 as u32 {
                PBT_APMSUSPEND => {
                    // Couper proprement avant la veille : Windows laisse environ 2 s.
                    sh.suspended.store(true, SeqCst);
                    sh.paused.store(true, SeqCst);
                    std::thread::sleep(Duration::from_millis(900));
                }
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                    if sh.suspended.swap(false, SeqCst) {
                        sh.rescan.store(true, SeqCst);
                    }
                }
                _ => {}
            },
            WM_ENDSESSION if wp.0 != 0 => {
                sh.quit.store(true, SeqCst);
                sh.flush();
                std::thread::sleep(Duration::from_millis(1200));
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

/// Anneau arc-en-ciel dessiné à la volée : pas de fichier d'icône à livrer.
pub fn icon_rgba(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n * n * 4];
    let c = n as f32 / 2.0;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            let d = (dx * dx + dy * dy).sqrt() / c;
            let a = ((0.98 - d) * c).clamp(0.0, 1.0) * ((d - 0.5) * c).clamp(0.0, 1.0);
            let h = (dy.atan2(dx) / std::f32::consts::TAU + 0.5) as f64 * 360.0;
            let k = csscolorparser::Color::from_hsla(h as f32, 0.95, 0.6, 1.0).to_rgba8();
            let o = (y * n + x) * 4;
            v[o..o + 4].copy_from_slice(&[k[0], k[1], k[2], (a * 255.0) as u8]);
        }
    }
    v
}

pub fn open_ui() {
    if let Ok(e) = std::env::current_exe() {
        let _ = std::process::Command::new(e).arg("ui").spawn();
    }
}

/// Boucle de messages ; rend la main quand l'utilisateur quitte.
pub fn run(sh: Arc<Shared>) -> anyhow::Result<()> {
    let _ = SH.set(sh.clone());
    unsafe {
        let hi = GetModuleHandleW(None)?.into();
        let c = WNDCLASSW { lpfnWndProc: Some(wnd), hInstance: hi, lpszClassName: w!("LueurCache"), ..Default::default() };
        RegisterClassW(&c);
        // Fenêtre normale jamais affichée : les fenêtres « message-only » ne reçoivent pas ces diffusions.
        CreateWindowExW(WINDOW_EX_STYLE(0), w!("LueurCache"), w!("Lueur moteur"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(hi), None)?;
    }
    let menu = Menu::new();
    let open = MenuItem::new("Ouvrir Lueur", true, None);
    let pause = CheckMenuItem::new("Mettre en pause", true, false, None);
    let quit = MenuItem::new("Quitter", true, None);
    menu.append_items(&[&open, &pause, &PredefinedMenuItem::separator(), &quit])?;
    let _tray = TrayIconBuilder::new()
        .with_tooltip("Lueur")
        .with_icon(Icon::from_rgba(icon_rgba(32), 32, 32)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    unsafe {
        let _ = SetTimer(None, 0, 250, None);
        let mut m = MSG::default();
        while !sh.stopping() && GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
            while let Ok(e) = MenuEvent::receiver().try_recv() {
                if e.id == open.id() {
                    open_ui();
                } else if e.id == pause.id() {
                    sh.user_paused.store(pause.is_checked(), SeqCst);
                } else if e.id == quit.id() {
                    sh.quit.store(true, SeqCst);
                }
            }
            while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                if matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                    open_ui();
                }
            }
            let p = sh.user_paused.load(Relaxed);
            if pause.is_checked() != p {
                pause.set_checked(p);
            }
        }
    }
    Ok(())
}
