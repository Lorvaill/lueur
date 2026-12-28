//! Interface : processus séparé, lancé à la demande. La fermer libère toute sa mémoire,
//! le moteur continue seul.
use crate::config::{arrange, blocks, data_dir, ChannelInfo, Component, DevInfo, Placement, Zone, H, W};
use crate::effect::{Meta, Prop};
use crate::ipc::{Client, Req, State, PH, PW};
use anyhow::anyhow;
use base64::Engine as _;
use eframe::egui::{Frame, *};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BG: Color32 = Color32::from_rgb(17, 18, 23);
const PANEL: Color32 = Color32::from_rgb(24, 25, 32);
const CARD: Color32 = Color32::from_rgb(31, 33, 42);
const LINE: Color32 = Color32::from_rgb(48, 51, 64);
const TEXT: Color32 = Color32::from_rgb(232, 233, 240);
const DIM: Color32 = Color32::from_rgb(150, 154, 172);
const ACC: Color32 = Color32::from_rgb(255, 138, 76);
const GOOD: Color32 = Color32::from_rgb(92, 211, 145);
const WARN: Color32 = Color32::from_rgb(255, 196, 86);
const BAD: Color32 = Color32::from_rgb(255, 107, 107);

/// Dialogue avec le moteur sur un thread à part : la fenêtre ne se fige jamais.
struct Link {
    st: Mutex<State>,
    frame: Mutex<Vec<u8>>,
    effects: Mutex<Vec<(String, Meta)>>,
    lib: Mutex<Vec<Component>>,
    toast: Mutex<Option<(String, bool, Instant)>>,
    connected: AtomicBool,
    want_frame: AtomicBool,
    pending: AtomicUsize,
}

fn worker(l: Arc<Link>, rx: Receiver<Req>, ctx: Context) {
    loop {
        let r = session(&l, &rx, &ctx);
        l.connected.store(false, SeqCst);
        ctx.request_repaint();
        if r.is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn session(l: &Link, rx: &Receiver<Req>, ctx: &Context) -> anyhow::Result<()> {
    let mut c = Client::connect()?;
    *l.effects.lock().unwrap() = c.call(&Req::Effects)?;
    *l.lib.lock().unwrap() = c.call(&Req::Library)?;
    let mut last = Instant::now() - Duration::from_secs(9);
    loop {
        if last.elapsed() > Duration::from_millis(600) {
            last = Instant::now();
            let s = c.call(&Req::State)?;
            *l.st.lock().unwrap() = s;
            l.connected.store(true, SeqCst);
            ctx.request_repaint();
        }
        if l.want_frame.load(Relaxed) {
            let b: String = c.call(&Req::Frame)?;
            *l.frame.lock().unwrap() = base64::engine::general_purpose::STANDARD.decode(b)?;
            ctx.request_repaint();
        }
        let mut wait = Duration::from_millis(33);
        loop {
            let r = match rx.recv_timeout(wait) {
                Ok(r) => r,
                Err(RecvTimeoutError::Timeout) => break,
                Err(_) => return Ok(()),
            };
            wait = Duration::ZERO;
            let import = matches!(r, Req::Import);
            let relist = import || matches!(r, Req::RemoveEffect { .. });
            let say = |s: String, ok: bool| *l.toast.lock().unwrap() = Some((s, ok, Instant::now()));
            if import {
                say("Import en cours…".into(), true);
                ctx.request_repaint();
            }
            let res = c.call::<Value>(&r);
            l.pending.fetch_sub(1, SeqCst);
            last = Instant::now() - Duration::from_secs(9);
            match res {
                Ok(Value::String(s)) => say(s, true),
                Ok(_) => {}
                Err(e) if e.is::<std::io::Error>() => return Err(e),
                Err(e) => say(e.to_string(), false),
            }
            if relist {
                *l.effects.lock().unwrap() = c.call(&Req::Effects)?;
                *l.lib.lock().unwrap() = c.call(&Req::Library)?;
            }
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Effects,
    Layout,
    Devices,
    Settings,
}

struct App {
    l: Arc<Link>,
    tx: Sender<Req>,
    st: State,
    page: Page,
    tex: TextureHandle,
    frame: Vec<u8>,
    search: String,
    sel: Option<String>,
    lib_search: String,
    strip: usize,
    ip: String,
    /// Version dont la proposition a été remise à plus tard.
    later: String,
    shot: Option<String>,
    born: Instant,
}

/// Ramène au premier plan une fenêtre Lueur déjà ouverte.
fn focus_existing() -> bool {
    use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
    unsafe {
        let Ok(h) = FindWindowW(w!("Window Class"), w!("Lueur")) else { return false };
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        SetForegroundWindow(h).as_bool()
    }
}

pub fn run(args: &[String]) -> anyhow::Result<()> {
    if args.is_empty() && focus_existing() {
        return Ok(());
    }
    if Client::connect().is_err() {
        // Moteur absent : on le démarre, le thread de liaison s'y raccordera.
        std::process::Command::new(std::env::current_exe()?).arg("--tray").spawn()?;
    }
    let icon = IconData { rgba: crate::tray::icon_rgba(64), width: 64, height: 64 };
    let o = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([1120.0, 720.0]).with_min_inner_size([880.0, 560.0]).with_icon(icon),
        ..Default::default()
    };
    // `lueur ui --capture <page> <fichier.png>` : image de la fenêtre, pour la vérification.
    let cap = (args.first().map(|s| s.as_str()) == Some("--capture")).then(|| (args.get(1).cloned(), args.get(2).cloned()));
    eframe::run_native("Lueur", o, Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, cap))))).map_err(|e| anyhow!("{e}"))
}

fn style(ctx: &Context) {
    let mut f = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or("C:\\Windows".into())).join("Fonts");
    for (n, file, fam) in [("ui", "segoeui.ttf", FontFamily::Proportional), ("semi", "seguisb.ttf", FontFamily::Name("semi".into()))] {
        let base = f.families[&FontFamily::Proportional].clone();
        let e = f.families.entry(fam).or_insert(base);
        if let Ok(b) = std::fs::read(dir.join(file)) {
            e.insert(0, n.into());
            f.font_data.insert(n.into(), Arc::new(FontData::from_owned(b)));
        }
    }
    ctx.set_fonts(f);
    ctx.set_theme(Theme::Dark);
    ctx.all_styles_mut(|s| {
        for (t, z) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.0)] {
            s.text_styles.insert(t, FontId::proportional(z));
        }
        s.text_styles.insert(TextStyle::Heading, FontId::new(22.0, FontFamily::Name("semi".into())));
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 6.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.slider_width = 190.0;
        s.spacing.combo_width = 190.0;
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.extreme_bg_color = Color32::from_rgb(12, 13, 17);
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACC;
        v.selection.stroke = Stroke::new(1.0, BG);
        v.slider_trailing_fill = true;
        for (w, c) in [(&mut v.widgets.inactive, CARD), (&mut v.widgets.hovered, Color32::from_rgb(44, 47, 60)), (&mut v.widgets.active, LINE), (&mut v.widgets.open, CARD)] {
            w.bg_fill = c;
            w.weak_bg_fill = c;
            w.corner_radius = CornerRadius::same(7);
            w.bg_stroke = Stroke::new(1.0, LINE);
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

fn semi(s: impl Into<String>, z: f32) -> RichText {
    RichText::new(s).font(FontId::new(z, FontFamily::Name("semi".into())))
}
fn dim(s: impl Into<String>) -> RichText {
    RichText::new(s).color(DIM).size(12.5)
}
fn card<R>(ui: &mut Ui, f: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new().fill(PANEL).corner_radius(10).inner_margin(16).show(ui, |ui| {
        ui.set_width(ui.available_width());
        f(ui)
    }).inner
}
fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (r, mut resp) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let bg = CARD.lerp_to_gamma(ACC, t);
    ui.painter().rect(r, 11.0, bg, Stroke::new(1.0, if resp.has_focus() { TEXT } else { LINE }), StrokeKind::Inside);
    ui.painter().circle_filled(pos2(lerp(r.left() + 11.0..=r.right() - 11.0, t), r.center().y), 7.5, TEXT);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}
fn color_of(s: &str) -> [u8; 3] {
    let c = csscolorparser::parse(s).map(|c| c.to_rgba8()).unwrap_or([255; 4]);
    [c[0], c[1], c[2]]
}

/// Un réglage (effet ou appareil) : même rendu selon le type déclaré.
fn field(ui: &mut Ui, p: &Prop, cur: Option<&Value>) -> Option<Value> {
    let s = match cur {
        Some(Value::String(s)) => s.clone(),
        Some(v) if !v.is_null() => v.to_string(),
        _ => p.default.clone(),
    };
    let mut out = None;
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(205.0, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(205.0);
            ui.spacing_mut().item_spacing.x = 7.0;
            ui.add(Label::new(&p.label).truncate());
            if !p.tooltip.is_empty() {
                // Pastille « ? » : on voit d'un coup d'œil qu'une explication existe.
                let (r, q) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                let c = if q.hovered() { ACC } else { DIM };
                ui.painter().circle_stroke(r.center(), 7.0, Stroke::new(1.0, c));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "?", FontId::proportional(10.5), c);
                q.on_hover_ui(|ui| {
                    ui.set_max_width(300.0);
                    ui.label(&p.tooltip);
                });
            }
        });
        match p.kind.as_str() {
            "boolean" => {
                let mut b = matches!(s.as_str(), "1" | "true" | "1.0");
                if toggle(ui, &mut b).changed() {
                    out = Some(b.into());
                }
            }
            "number" | "hue" => {
                let mut v: f64 = s.trim().parse().unwrap_or(p.min);
                let hi = if p.kind == "hue" { 360.0 } else { p.max.max(p.min + 1e-3) };
                let int = hi - p.min >= 5.0;
                let sl = Slider::new(&mut v, p.min..=hi).step_by(if int { 1.0 } else { 0.0 }).max_decimals(if int { 0 } else { 2 });
                if ui.add(sl).changed() {
                    out = Some(if int { Value::from(v.round() as i64) } else { v.into() });
                }
            }
            "color" => {
                let mut c = color_of(&s);
                if ui.color_edit_button_srgb(&mut c).changed() {
                    out = Some(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]).into());
                }
            }
            "combobox" => {
                ComboBox::from_id_salt(&p.name).selected_text(&s).show_ui(ui, |ui| {
                    for v in &p.values {
                        if ui.selectable_label(*v == s, v).clicked() {
                            out = Some(v.clone().into());
                        }
                    }
                });
            }
            _ => {
                let mut t = s.clone();
                if ui.add(TextEdit::singleline(&mut t).desired_width(190.0)).changed() {
                    out = Some(t.into());
                }
            }
        }
    });
    out
}

fn plugin_prop(v: &Value) -> Option<Prop> {
    let s = |k: &str| match &v[k] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        x => x.to_string(),
    };
    let n = |k: &str, d: f64| v[k].as_f64().or_else(|| v[k].as_str()?.parse().ok()).unwrap_or(d);
    Some(Prop {
        name: v["property"].as_str()?.into(),
        label: s("label"),
        kind: s("type"),
        default: s("default"),
        min: n("min", 0.0),
        max: n("max", 100.0),
        values: v["values"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(|s| s.to_string())).collect(),
        tooltip: s("tooltip"),
    })
}

impl App {
    fn new(ctx: &Context, cap: Option<(Option<String>, Option<String>)>) -> Self {
        style(ctx);
        let l = Arc::new(Link {
            st: Default::default(),
            frame: Mutex::new(vec![]),
            effects: Default::default(),
            lib: Default::default(),
            toast: Default::default(),
            connected: AtomicBool::new(false),
            want_frame: AtomicBool::new(true),
            pending: AtomicUsize::new(0),
        });
        let (tx, rx) = channel();
        let (l2, c2) = (l.clone(), ctx.clone());
        std::thread::spawn(move || worker(l2, rx, c2));
        let (page, shot) = cap.unwrap_or_default();
        App {
            l,
            tx,
            st: State::default(),
            page: match page.as_deref() {
                Some("disposition") => Page::Layout,
                Some("appareils") => Page::Devices,
                Some("reglages") => Page::Settings,
                _ => Page::Effects,
            },
            tex: ctx.load_texture("canvas", ColorImage::filled([PW, PH], Color32::BLACK), TextureOptions::LINEAR),
            frame: vec![0; PW * PH * 3],
            search: String::new(),
            sel: None,
            lib_search: String::new(),
            strip: 30,
            ip: String::new(),
            later: String::new(),
            shot,
            born: Instant::now(),
        }
    }

    fn send(&self, r: Req) {
        self.l.pending.fetch_add(1, SeqCst);
        let _ = self.tx.send(r);
    }

    fn nav(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
            for i in 0..48 {
                let a = i as f32 / 48.0 * std::f32::consts::TAU;
                let c = epaint::Hsva::new(i as f32 / 48.0, 0.75, 1.0, 1.0);
                ui.painter().circle_filled(r.center() + 8.5 * Vec2::angled(a), 2.2, c);
            }
            ui.label(semi("Lueur", 19.0));
        });
        ui.add_space(18.0);
        for (p, t) in [(Page::Effects, "Effets"), (Page::Layout, "Disposition"), (Page::Devices, "Appareils"), (Page::Settings, "Réglages")] {
            let on = self.page == p;
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            if on || resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(r, 8.0, if on { CARD } else { CARD.gamma_multiply(0.6) });
            }
            let font = FontId::new(14.5, if on { FontFamily::Name("semi".into()) } else { FontFamily::Proportional });
            ui.painter().text(r.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, t, font, if on { TEXT } else { DIM });
            if p == Page::Devices && self.st.devices.iter().any(|d| d.status == "erreur") {
                ui.painter().circle_filled(r.right_center() - vec2(14.0, 0.0), 4.0, BAD);
            }
            if resp.clicked() {
                self.page = p;
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(12.0);
            let n = self.st.devices.iter().filter(|d| d.status == "ok").count();
            let up = self.l.connected.load(Relaxed);
            let (c, t) = if !up {
                (BAD, "Moteur arrêté".to_string())
            } else if self.st.paused {
                (WARN, "En pause".to_string())
            } else {
                (GOOD, format!("{n} appareil{} piloté{}", if n > 1 { "s" } else { "" }, if n > 1 { "s" } else { "" }))
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, c);
                ui.label(dim(t));
            });
            let mut b = self.st.cfg.brightness as i32;
            ui.spacing_mut().slider_width = 98.0;
            if ui.add(Slider::new(&mut b, 0..=100).suffix(" %")).changed() {
                self.st.cfg.brightness = b as u8;
                self.send(Req::Brightness { v: b as u8 });
            }
            ui.label(dim("Luminosité"));
            let p = self.st.user_paused;
            if ui.add_enabled(up, Button::new(if p { "Reprendre" } else { "Mettre en pause" })).clicked() {
                self.st.user_paused = !p;
                self.send(Req::Pause { on: !p });
            }
        });
    }

    fn preview(&self, ui: &mut Ui, r: Rect) {
        ui.painter().image(self.tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, LINE), StrokeKind::Outside);
    }

    fn effects(&mut self, ui: &mut Ui) {
        let list = self.l.effects.lock().unwrap().clone();
        Panel::left("fxlist").exact_size(250.0).resizable(false).show_separator_line(false).frame(Frame::new().inner_margin(Margin { right: 16, ..Default::default() })).show(ui, |ui| {
            ui.add(TextEdit::singleline(&mut self.search).hint_text("Rechercher un effet").desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let q = self.search.to_lowercase();
                let mut sect = "";
                for (id, m) in &list {
                    if !m.title.to_lowercase().contains(&q) {
                        continue;
                    }
                    let s = if id.starts_with("builtin/") { "Lueur" } else if id.starts_with("signalrgb/") { "Repris de SignalRGB" } else { "Mes effets" };
                    if s != sect {
                        sect = s;
                        ui.add_space(8.0);
                        ui.label(dim(s));
                    }
                    let on = self.st.cfg.effect == *id;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width() - 6.0, 32.0), Sense::click());
                    if on || resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(r, 7.0, if on { CARD } else { PANEL });
                    }
                    if on {
                        ui.painter().circle_filled(r.left_center() + vec2(12.0, 0.0), 3.5, ACC);
                    }
                    ui.painter().with_clip_rect(r).text(r.left_center() + vec2(24.0, 0.0), Align2::LEFT_CENTER, &m.title, FontId::proportional(14.0), TEXT);
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
                        self.st.cfg.effect = id.clone();
                        self.send(Req::SetEffect { id: id.clone() });
                    }
                }
            });
        });
        let Some((id, m)) = list.iter().find(|e| e.0 == self.st.cfg.effect) else {
            ui.label("Choisis un effet dans la liste.");
            return;
        };
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let w = ui.available_width().min(620.0);
            let (r, _) = ui.allocate_exact_size(vec2(w, w * 0.625 * 0.8), Sense::hover());
            let pw = r.height() / 0.625;
            self.preview(ui, Rect::from_min_size(r.min, vec2(pw, r.height())));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(semi(&m.title, 20.0));
                ui.label(dim(format!("{} img/s", self.st.effect_fps)));
            });
            if !m.desc.is_empty() {
                ui.label(dim(&m.desc));
            }
            if !self.st.effect_error.is_empty() {
                ui.colored_label(BAD, format!("Cet effet signale une erreur : {}", self.st.effect_error.lines().next().unwrap_or("")));
            }
            ui.add_space(6.0);
            if !id.starts_with("builtin/") {
                if ui.button("Retirer cet effet de la liste").clicked() {
                    self.send(Req::RemoveEffect { id: id.clone() });
                }
                ui.add_space(6.0);
            }
            if m.props.is_empty() {
                ui.label(dim("Cet effet n'a pas de réglage."));
                return;
            }
            card(ui, |ui| {
                for p in &m.props {
                    let cur = self.st.cfg.effect_settings.get(id).and_then(|s| s.get(&p.name)).cloned();
                    if let Some(v) = field(ui, p, cur.as_ref()) {
                        self.st.cfg.effect_settings.entry(id.clone()).or_default().insert(p.name.clone(), v.clone());
                        self.send(Req::SetProp { name: p.name.clone(), value: v });
                    }
                }
                ui.add_space(4.0);
                if ui.button("Rétablir les valeurs d'origine").clicked() {
                    self.st.cfg.effect_settings.remove(id);
                    self.send(Req::ResetProps);
                }
            });
        });
    }

    fn place_of(&self, z: &Zone) -> Placement {
        self.st.cfg.placements.get(&z.key).copied().unwrap_or(z.place)
    }

    /// Couleur de l'effet à cet endroit du canvas.
    fn at(&self, x: f32, y: f32) -> Color32 {
        let i = ((y as usize / 2).min(PH - 1) * PW + (x as usize / 2).min(PW - 1)) * 3;
        Color32::from_rgb(self.frame[i], self.frame[i + 1], self.frame[i + 2])
    }

    fn dots(&self, pt: &Painter, z: &Zone, k: f32, o: Pos2) {
        let p = self.place_of(z);
        let rad = (p.sx.min(p.sy) * k * 0.34).clamp(1.2, 6.0);
        for l in &z.leds {
            let (x, y) = (p.x + (l[0] + 0.5) * p.sx, p.y + (l[1] + 0.5) * p.sy);
            pt.circle(o + vec2(x, y) * k, rad, self.at(x, y), Stroke::new(0.6, Color32::from_white_alpha(110)));
        }
    }

    fn layout(&mut self, ui: &mut Ui) {
        ui.label(semi("Disposition", 22.0));
        ui.label(dim("Un effet est une image animée. Ici, tu choisis comment tes appareils se partagent cette image."));
        ui.add_space(4.0);
        let modes = [
            ("chacun", "Chacun montre tout l'effet", "Le plus simple. Rien à régler."),
            ("ensemble", "L'effet traverse le setup", "Une vague passe d'un appareil à l'autre. Rangement automatique."),
            ("manuel", "Je place moi-même", "Pour reproduire la vraie position des appareils sur ton bureau."),
        ];
        ui.columns(3, |c| {
            for (ui, (id, t, h)) in c.iter_mut().zip(modes) {
                let on = self.st.cfg.layout == id;
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::click());
                let edge = if on { ACC } else if resp.hovered() || resp.has_focus() { DIM } else { LINE };
                ui.painter().rect(r, 9.0, if on { CARD } else { PANEL }, Stroke::new(if on { 2.0 } else { 1.0 }, edge), StrokeKind::Inside);
                let w = r.width() - 24.0;
                let g = ui.painter().layout(t.into(), FontId::new(14.5, FontFamily::Name("semi".into())), TEXT, w);
                let y = g.size().y;
                ui.painter().galley(r.min + vec2(12.0, 10.0), g, TEXT);
                let g = ui.painter().layout(h.into(), FontId::proportional(12.5), DIM, w);
                ui.painter().galley(r.min + vec2(12.0, 14.0 + y), g, DIM);
                if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !on {
                    self.st.cfg.layout = id.into();
                    self.sel = None;
                    self.send(Req::Layout { mode: id.into() });
                }
            }
        });
        ui.add_space(6.0);
        let devs: Vec<DevInfo> = self.st.devices.iter().filter(|d| d.status != "désactivé" && !d.zones.is_empty()).cloned().collect();
        let list: Vec<(String, Vec<&Zone>)> = devs
            .iter()
            .flat_map(|d| blocks(d).into_iter().map(|(g, z)| (if g.is_empty() { d.name.clone() } else { format!("{g} · {}", d.name) }, z)))
            .collect();
        if list.is_empty() {
            ui.label(dim("Aucun appareil allumé pour l'instant."));
        } else if self.st.cfg.layout == "chacun" {
            self.tiles(ui, &list);
        } else {
            self.canvas(ui, &list, &devs);
        }
    }

    /// Mode « chacun » : une vignette par appareil, rien à déplacer.
    fn tiles(&self, ui: &mut Ui, list: &[(String, Vec<&Zone>)]) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let n = (ui.available_width() / 230.0).floor().max(1.0);
            let w = (ui.available_width() - 12.0 * (n - 1.0)) / n - 1.0;
            let k = (w - 24.0) / W as f32;
            ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
            ui.horizontal_wrapped(|ui| {
                for (name, zones) in list {
                    let (r, _) = ui.allocate_exact_size(vec2(w, H as f32 * k + 46.0), Sense::hover());
                    ui.painter().rect_filled(r, 9.0, PANEL);
                    let mut job = text::LayoutJob::simple_singleline(name.clone(), FontId::proportional(13.0), TEXT);
                    job.wrap = text::TextWrapping::truncate_at_width(w - 24.0);
                    let g = ui.painter().layout_job(job);
                    ui.painter().galley(r.min + vec2(12.0, 9.0), g, TEXT);
                    let pt = ui.painter().with_clip_rect(r);
                    for z in zones {
                        self.dots(&pt, z, k, r.min + vec2(12.0, 34.0));
                    }
                }
            });
        });
    }

    /// Modes « ensemble » (à regarder) et « manuel » (à déplacer) : un bloc par appareil ou canal.
    fn canvas(&mut self, ui: &mut Ui, list: &[(String, Vec<&Zone>)], devs: &[DevInfo]) {
        let edit = self.st.cfg.layout == "manuel";
        let mut out: Vec<(String, Placement)> = vec![];
        if edit {
            ui.horizontal(|ui| {
                ui.label(dim("Glisse un bloc pour le déplacer, tire son coin orange pour l'agrandir."));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Tout ranger").clicked() {
                        out.extend(arrange("ensemble", devs));
                    }
                });
            });
        }
        let av = ui.available_size();
        let k = (av.x / W as f32).min((av.y - 6.0) / H as f32).max(0.5);
        let (r, bg) = ui.allocate_exact_size(vec2(W as f32 * k, H as f32 * k), Sense::click());
        self.preview(ui, r);
        ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(140));
        if bg.clicked() {
            self.sel = None;
        }
        let pt = ui.painter().with_clip_rect(r);
        // Rectangle englobant de chaque bloc, en coordonnées du canvas.
        let mut boxes: Vec<(Rect, &String, &Vec<&Zone>)> = list
            .iter()
            .map(|(n, zs)| {
                let b = zs.iter().fold(Rect::NOTHING, |b, z| {
                    let p = self.place_of(z);
                    b.union(Rect::from_min_size(pos2(p.x, p.y), vec2(z.w * p.sx, z.h * p.sy)))
                });
                (b, n, zs)
            })
            .collect();
        // Les grands d'abord, le bloc choisi en dernier : les petits restent attrapables.
        boxes.sort_by(|a, b| (self.sel.as_ref() == Some(a.1)).cmp(&(self.sel.as_ref() == Some(b.1))).then(b.0.area().total_cmp(&a.0.area())));
        for (b, name, zs) in boxes {
            let br = Rect::from_min_size(r.min + b.min.to_vec2() * k, b.size() * k).expand(4.0);
            let on = edit && self.sel.as_ref() == Some(name);
            let resp = ui.interact(br.intersect(r), ui.scope_id().with(name), if edit { Sense::click_and_drag() } else { Sense::hover() });
            let hot = resp.hovered() || resp.dragged();
            pt.rect(br, 5.0, Color32::from_black_alpha(if hot || on { 60 } else { 90 }), Stroke::new(if on { 2.0 } else { 1.0 }, if on { ACC } else if hot { TEXT } else { Color32::from_white_alpha(80) }), StrokeKind::Outside);
            for z in zs {
                self.dots(&pt, z, k, r.min);
            }
            // Nom sous le bloc, ou dedans s'il touche le bas de l'image.
            let mut job = text::LayoutJob::simple_singleline(name.clone(), FontId::proportional(11.5), TEXT);
            job.wrap = text::TextWrapping::truncate_at_width(br.width().max(90.0));
            let g = pt.layout_job(job);
            let y = if br.bottom() + g.size().y + 3.0 < r.bottom() { br.bottom() + 2.0 } else { br.bottom() - g.size().y - 2.0 };
            let at = pos2(br.left().clamp(r.left() + 2.0, (r.right() - g.size().x - 2.0).max(r.left() + 2.0)), y);
            pt.rect_filled(Rect::from_min_size(at, g.size()).expand2(vec2(3.0, 0.0)), 3.0, Color32::from_black_alpha(170));
            pt.galley(at, g, TEXT);
            let resp = resp.on_hover_text(name);
            if !edit {
                continue;
            }
            if resp.clicked() || resp.drag_started() {
                self.sel = Some(name.clone());
            }
            if resp.dragged() {
                // Le centre du bloc reste sur l'image : impossible de le perdre.
                let d = resp.drag_delta() / k;
                let c = b.center();
                let d = vec2((c.x + d.x).clamp(0.0, W as f32) - c.x, (c.y + d.y).clamp(0.0, H as f32) - c.y);
                out.extend(zs.iter().map(|z| {
                    let p = self.place_of(z);
                    (z.key.clone(), Placement { x: p.x + d.x, y: p.y + d.y, ..p })
                }));
            }
            resp.on_hover_cursor(CursorIcon::Grab);
            if on {
                let h = Rect::from_center_size(br.max.min(r.max - vec2(6.0, 6.0)), vec2(13.0, 13.0));
                let hr = ui.interact(h.expand(4.0), ui.scope_id().with(("coin", name)), Sense::drag()).on_hover_cursor(CursorIcon::ResizeNwSe);
                pt.rect_filled(h, 3.0, ACC);
                if hr.dragged() {
                    let d = hr.drag_delta() / k;
                    let f = vec2((b.width() + d.x).max(8.0) / b.width().max(0.1), (b.height() + d.y).max(4.0) / b.height().max(0.1));
                    out.extend(zs.iter().map(|z| {
                        let p = self.place_of(z);
                        (z.key.clone(), Placement { x: b.min.x + (p.x - b.min.x) * f.x, y: b.min.y + (p.y - b.min.y) * f.y, sx: p.sx * f.x, sy: p.sy * f.y })
                    }));
                }
            }
        }
        if !out.is_empty() {
            self.st.cfg.placements.extend(out.iter().cloned());
            self.send(Req::Places { p: out });
        }
    }

    fn devices(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(semi("Appareils", 22.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Rechercher à nouveau").clicked() {
                    self.send(Req::Rescan);
                }
            });
        });
        if !self.st.conflicts.is_empty() {
            ui.colored_label(WARN, format!("Autre logiciel RGB actif : {}. Deux logiciels qui écrivent sur le même matériel font clignoter les LED.", self.st.conflicts.join(", ")));
        }
        let mut devs = self.st.devices.clone();
        devs.sort_by_key(|d| (d.status != "ok", d.name.to_lowercase()));
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if devs.is_empty() {
                ui.label(dim("Aucun appareil compatible détecté. Vérifie les branchements puis relance la recherche."));
            }
            if !devs.iter().any(|d| d.uid == "ram" && d.status != "arrêté") {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width((ui.available_width() - 130.0).max(200.0));
                            ui.label(semi("Barrettes de RAM Corsair", 15.5));
                            ui.label(dim(if self.st.ram_installed { "L'assistant est installé mais ne répond pas." } else { "La RAM n'est accessible qu'en administrateur. Ce bouton installe un petit assistant et, si besoin, répare PawnIO, le pilote signé qu'utilise aussi FanControl. Windows demande ton accord une seule fois." }));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(if self.st.ram_installed { "Réparer" } else { "Activer" }).clicked() {
                                self.send(Req::RamSetup { on: true });
                            }
                        });
                    });
                });
                ui.add_space(4.0);
            }
            for d in devs.iter().filter(|d| d.uid != "ram" || d.status != "arrêté") {
                card(ui, |ui| self.device(ui, d));
                ui.add_space(4.0);
            }
        });
    }

    fn device(&mut self, ui: &mut Ui, d: &DevInfo) {
        let wled = d.uid.strip_prefix("wled:").map(|s| s.to_string());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(semi(if d.name.is_empty() { &d.uid } else { &d.name }, 15.5));
                let n: usize = d.zones.iter().map(|z| z.leds.len()).sum();
                let c = match d.status.as_str() { "ok" => GOOD, "erreur" => BAD, _ => WARN };
                ui.horizontal(|ui| {
                    let t = if d.status == "ok" { "piloté" } else { &d.status };
                    ui.label(RichText::new(t).color(c).size(12.5));
                    ui.label(dim(format!("{n} LED  ·  {:.0} img/s  ·  {}", d.fps, d.plugin)));
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if d.status == "à associer" {
                    if ui.button("Associer").clicked() {
                        self.send(Req::LinkWled { mac: wled.clone().unwrap_or_default(), on: true });
                    }
                    return;
                }
                let mut on = self.st.cfg.devices.get(&d.uid).is_none_or(|c| c.enabled);
                if toggle(ui, &mut on).changed() {
                    self.st.cfg.devices.entry(d.uid.clone()).or_default().enabled = on;
                    self.send(Req::Enable { uid: d.uid.clone(), on });
                }
            });
        });
        if !d.error.is_empty() {
            ui.colored_label(BAD, d.error.lines().next().unwrap_or(""));
        }
        let props: Vec<Prop> = d.props.iter().filter_map(plugin_prop).collect();
        if !props.is_empty() {
            CollapsingHeader::new("Options").id_salt((&d.uid, "o")).show(ui, |ui| {
                for p in &props {
                    let cur = self.st.cfg.devices.get(&d.uid).and_then(|c| c.settings.get(&p.name)).cloned();
                    if let Some(v) = field(ui, p, cur.as_ref()) {
                        self.st.cfg.devices.entry(d.uid.clone()).or_default().settings.insert(p.name.clone(), v.clone());
                        self.send(Req::Setting { uid: d.uid.clone(), name: p.name.clone(), value: v });
                    }
                }
            });
        }
        for ch in d.channels.iter().filter(|_| d.status != "à associer") {
            let comps = self.st.cfg.devices.get(&d.uid).and_then(|c| c.channels.get(&ch.name)).cloned().unwrap_or_default();
            let n: usize = comps.iter().map(|c| c.leds.len()).sum();
            let lim = if ch.limit > 0 { format!(" / {}", ch.limit) } else { String::new() };
            CollapsingHeader::new(format!("{}  ·  {n}{lim} LED", ch.name)).id_salt((&d.uid, &ch.name)).show(ui, |ui| self.channel(ui, d, ch, comps, n));
        }
        if d.uid == "ram" && ui.small_button("Retirer l'assistant RAM").clicked() {
            self.send(Req::RamSetup { on: false });
        }
        if let Some(mac) = wled.filter(|_| d.status != "à associer") {
            if ui.small_button("Dissocier").clicked() {
                self.send(Req::LinkWled { mac, on: false });
            }
        }
    }

    fn channel(&mut self, ui: &mut Ui, d: &DevInfo, ch: &ChannelInfo, mut comps: Vec<Component>, n: usize) {
        let mut dirty = false;
        if ch.limit > 0 && n > ch.limit {
            ui.colored_label(WARN, format!("Ce canal accepte {} LED : les {} dernières restent éteintes.", ch.limit, n - ch.limit));
        }
        let mut act = None;
        for (i, c) in comps.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(dim(format!("{:>2}", i + 1)));
                ui.add_sized([300.0, 24.0], Label::new(format!("{} ({})", c.name, c.leds.len())).truncate().halign(Align::Min));
                if ui.add_enabled(i > 0, Button::new("Monter").small()).clicked() {
                    act = Some((i, 'u'));
                }
                if ui.small_button("Retirer").clicked() {
                    act = Some((i, 'd'));
                }
            });
        }
        match act {
            Some((i, 'u')) => comps.swap(i, i - 1),
            Some((i, _)) => drop(comps.remove(i)),
            None => {}
        }
        dirty |= act.is_some();
        ui.horizontal(|ui| {
            ui.menu_button("Ajouter un composant", |ui| {
                ui.set_min_width(320.0);
                ui.add(TextEdit::singleline(&mut self.lib_search).hint_text("Marque ou modèle").desired_width(f32::INFINITY));
                let q = self.lib_search.to_lowercase();
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for c in self.l.lib.lock().unwrap().iter().filter(|c| c.name.to_lowercase().contains(&q)).take(200) {
                        if ui.button(format!("{} ({} LED)", c.name, c.leds.len())).clicked() {
                            comps.push(c.clone());
                            dirty = true;
                        }
                    }
                });
            });
            ui.label(dim("ou une bande de"));
            ui.add(DragValue::new(&mut self.strip).range(1..=1024));
            if ui.button("LED").clicked() {
                comps.push(Component::strip(String::new(), self.strip));
                dirty = true;
            }
        });
        if dirty {
            self.st.cfg.devices.entry(d.uid.clone()).or_default().channels.insert(ch.name.clone(), comps.clone());
            self.send(Req::Channels { uid: d.uid.clone(), channel: ch.name.clone(), comps });
        }
    }

    fn update_banner(&mut self, ui: &mut Ui) {
        let u = self.st.update.clone();
        if u.version.is_empty() || u.version == self.later {
            return;
        }
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 330.0).max(200.0));
                    ui.label(semi(format!("Nouvelle version disponible : {}", u.version), 14.5));
                    match (u.step.as_str(), u.error.as_str()) {
                        ("", "") => ui.label(dim("Lueur se ferme puis se rouvre tout seul. Tes réglages sont gardés.")),
                        ("", e) => ui.colored_label(BAD, e),
                        ("relance", _) => ui.label(dim("Redémarrage…")),
                        _ => ui.label(dim("Téléchargement en cours…")),
                    };
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !u.step.is_empty() {
                        ui.spinner();
                        return;
                    }
                    if ui.add(Button::new(RichText::new("Mettre à jour").color(BG)).fill(ACC)).clicked() {
                        self.st.update.step = "telechargement".into();
                        self.send(Req::Update);
                    }
                    if ui.button("Plus tard").clicked() {
                        self.later = u.version.clone();
                    }
                    if ui.button("Nouveautés").on_hover_text("Ouvre la page de cette version sur GitHub").clicked() {
                        let _ = std::process::Command::new("explorer").arg(crate::update::page(&u.version)).spawn();
                    }
                });
            });
        });
        ui.add_space(10.0);
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.label(semi("Réglages", 22.0));
        let row = |ui: &mut Ui, t: &str, h: &str, f: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 260.0).max(200.0));
                    ui.label(t);
                    ui.label(dim(h));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| f(ui));
            });
        };
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            card(ui, |ui| {
                row(ui, "Démarrer avec Windows", "Le moteur se lance seul, sans ouvrir de fenêtre.", &mut |ui| {
                    let mut on = self.st.autostart;
                    if toggle(ui, &mut on).changed() {
                        self.st.autostart = on;
                        self.send(Req::Autostart { on });
                    }
                });
                ui.separator();
                row(ui, "Images par seconde de l'effet", "30 suffit pour la plupart des effets et consomme deux fois moins.", &mut |ui| {
                    let mut v = self.st.cfg.fps;
                    if ui.add(Slider::new(&mut v, 15..=90)).changed() {
                        self.st.cfg.fps = v;
                        self.send(Req::Fps { v });
                    }
                });
            });
            ui.add_space(8.0);
            card(ui, |ui| {
                row(ui, "J'ai des rubans WLED", "WLED est un petit boîtier Wi-Fi (ESP32) pour rubans LED. Laisse éteint si ça ne te dit rien.", &mut |ui| {
                    let mut on = self.st.cfg.wled_on;
                    if toggle(ui, &mut on).changed() {
                        self.st.cfg.wled_on = on;
                        self.send(Req::Wled { on });
                    }
                });
                if self.st.cfg.wled_on {
                    row(ui, "Ajouter un WLED par son adresse", "Utile si la recherche automatique ne le trouve pas.", &mut |ui| {
                        let go = ui.button("Ajouter").clicked();
                        let e = ui.add(TextEdit::singleline(&mut self.ip).hint_text("192.168.1.50").desired_width(130.0));
                        if (go || e.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))) && !self.ip.trim().is_empty() {
                            self.send(Req::AddWled { ip: self.ip.trim().into() });
                        }
                    });
                }
                if self.st.can_import {
                    ui.separator();
                    row(ui, "Reprendre les réglages de SignalRGB", "Plugins, effets et composants. SignalRGB n'est pas modifié.", &mut |ui| {
                        if ui.button("Importer").clicked() {
                            self.send(Req::Import);
                        }
                    });
                }
            });
            ui.add_space(8.0);
            card(ui, |ui| {
                row(ui, "Prévenir des nouvelles versions", "Une recherche sur GitHub au démarrage puis chaque jour. Rien ne s'installe sans ton accord.", &mut |ui| {
                    let mut on = self.st.cfg.updates;
                    if toggle(ui, &mut on).changed() {
                        self.st.cfg.updates = on;
                        self.send(Req::Updates { on });
                    }
                });
                ui.separator();
                row(ui, "Version", &format!("Tu as Lueur {}.", self.st.version), &mut |ui| {
                    if ui.button("Chercher maintenant").clicked() {
                        self.later.clear();
                        self.send(Req::UpdateCheck);
                    }
                });
            });
            ui.add_space(8.0);
            card(ui, |ui| {
                row(ui, "Moteur", &format!("Premières LED allumées {} ms après le lancement.", self.st.first_light_ms), &mut |ui| {
                    if ui.button("Arrêter le moteur").clicked() {
                        self.send(Req::Quit);
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                    if ui.button("Dossier").on_hover_text("Effets, plugins, configuration et journal").clicked() {
                        let _ = std::process::Command::new("explorer").arg(data_dir()).spawn();
                    }
                });
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let hidden = ctx.input(|i| i.viewport().minimized == Some(true));
        self.l.want_frame.store(!hidden && matches!(self.page, Page::Effects | Page::Layout), Relaxed);
        // Pendant un geste, l'état local fait foi : pas de retour en arrière visible.
        if self.l.pending.load(SeqCst) == 0 && !ctx.input(|i| i.pointer.any_down()) && !ctx.egui_wants_keyboard_input() {
            self.st = self.l.st.lock().unwrap().clone();
        }
        {
            let f = self.l.frame.lock().unwrap();
            if f.len() == PW * PH * 3 && *f != self.frame {
                self.frame.clone_from(&f);
                self.tex.set(ColorImage::from_rgb([PW, PH], &f), TextureOptions::LINEAR);
            }
        }
        Panel::left("nav").exact_size(196.0).resizable(false).show_separator_line(false).frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(14, 0))).show(ui, |ui| self.nav(ui));
        CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(20)).show(ui, |ui| {
            if self.st.paused && !self.st.user_paused && !self.st.conflicts.is_empty() {
                ui.colored_label(WARN, "SignalRGB est ouvert : Lueur s'est mis en pause et reprendra dès sa fermeture.");
            }
            self.update_banner(ui);
            match self.page {
                Page::Effects => self.effects(ui),
                Page::Layout => self.layout(ui),
                Page::Devices => self.devices(ui),
                Page::Settings => self.settings(ui),
            }
        });
        if self.st.update.step == "relance" {
            // Le moteur mis à jour rouvre une fenêtre à jour elle aussi.
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let t = self.l.toast.lock().unwrap().clone();
        if let Some((s, ok, _)) = t.filter(|t| t.2.elapsed() < Duration::from_secs(6)) {
            Area::new(Id::unique("toast")).anchor(Align2::RIGHT_BOTTOM, vec2(-20.0, -20.0)).show(&ctx, |ui| {
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, if ok { GOOD } else { BAD })).corner_radius(8).inner_margin(12).show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.label(s);
                });
            });
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if self.shot.is_some() {
            if self.born.elapsed() > Duration::from_secs(3) {
                let (p, c) = (self.shot.take().unwrap(), ctx.clone());
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(ScreenshotCallback::new(move |i| {
                    let b: Vec<u8> = i.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
                    let _ = image::save_buffer(p, &b, i.resolution()[0] as u32, i.resolution()[1] as u32, image::ColorType::Rgb8);
                    c.send_viewport_cmd(ViewportCommand::Close);
                })));
            }
            ctx.request_repaint();
        }
    }
}
