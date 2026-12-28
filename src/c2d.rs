//! Canvas 2D logiciel (tiny-skia) exposé au moteur JS des effets.
use std::collections::HashMap;
use std::rc::Rc;
use tiny_skia::*;

#[derive(Clone)]
pub enum Style {
    Color(Color),
    Linear { p: [f32; 4], stops: Vec<GradientStop> },
    Radial { p: [f32; 6], stops: Vec<GradientStop> },
    Pattern { src: usize },
}

#[derive(Clone)]
struct St {
    t: Transform,
    fill: Style,
    stroke: Style,
    alpha: f32,
    lw: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    blend: BlendMode,
    clip: Option<Rc<Mask>>,
    font_px: f32,
    align: u8,
    base: u8,
}

impl Default for St {
    fn default() -> Self {
        St {
            t: Transform::identity(),
            fill: Style::Color(Color::BLACK),
            stroke: Style::Color(Color::BLACK),
            alpha: 1.0,
            lw: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            blend: BlendMode::SourceOver,
            clip: None,
            font_px: 10.0,
            align: 0,
            base: 0,
        }
    }
}

pub struct Canvas {
    pub pm: Pixmap,
    st: St,
    stack: Vec<St>,
    /// Chemin courant, déjà transformé en espace pixel (sémantique du canvas HTML).
    pb: PathBuilder,
    cur: Option<(f32, f32)>,
    start: (f32, f32),
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        Canvas {
            pm: Pixmap::new(w.clamp(1, 4096), h.clamp(1, 4096)).unwrap(),
            st: St::default(),
            stack: vec![],
            pb: PathBuilder::new(),
            cur: None,
            start: (0.0, 0.0),
        }
    }
    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let t = &self.st.t;
        (t.sx * x + t.kx * y + t.tx, t.ky * x + t.sy * y + t.ty)
    }
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.pb.move_to(p.0, p.1);
        self.cur = Some((x, y));
        self.start = (x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        if self.cur.is_none() {
            return self.move_to(x, y);
        }
        let p = self.map(x, y);
        self.pb.line_to(p.0, p.1);
        self.cur = Some((x, y));
    }
    fn cubic_to(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32)) {
        if self.cur.is_none() {
            self.move_to(a.0, a.1);
        }
        let (p, q, r) = (self.map(a.0, a.1), self.map(b.0, b.1), self.map(c.0, c.1));
        self.pb.cubic_to(p.0, p.1, q.0, q.1, r.0, r.1);
        self.cur = Some(c);
    }
    fn close(&mut self) {
        if self.cur.is_some() {
            self.pb.close();
            let s = self.start;
            let p = self.map(s.0, s.1);
            self.pb.move_to(p.0, p.1);
            self.cur = Some(s);
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, rot: f32, a0: f32, a1: f32, ccw: bool) {
        use std::f32::consts::{FRAC_PI_2, TAU};
        if rx < 0.0 || ry < 0.0 {
            return;
        }
        let raw = a1 - a0;
        // Tolérance : 2π en f64 devient légèrement supérieur ou inférieur à TAU en f32.
        let sweep = if !ccw {
            if raw >= TAU - 1e-4 { TAU } else { raw.rem_euclid(TAU) }
        } else if -raw >= TAU - 1e-4 {
            -TAU
        } else {
            -((-raw).rem_euclid(TAU))
        };
        let (sr, cr) = rot.sin_cos();
        // k : longueur de tangente (points de contrôle de la cubique).
        let pt = |a: f32, k: f32| {
            let (s, c) = a.sin_cos();
            let ex = rx * (c - k * s);
            let ey = ry * (s + k * c);
            (cx + ex * cr - ey * sr, cy + ex * sr + ey * cr)
        };
        let p0 = pt(a0, 0.0);
        self.line_to(p0.0, p0.1);
        if sweep.abs() < 1e-6 {
            return;
        }
        let n = (sweep.abs() / FRAC_PI_2).ceil().max(1.0) as i32;
        let d = sweep / n as f32;
        let k = 4.0 / 3.0 * (d / 4.0).tan();
        for i in 0..n {
            let s = a0 + d * i as f32;
            let e = s + d;
            self.cubic_to(pt(s, k), pt(e, -k), pt(e, 0.0));
        }
    }
    fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        let Some((x0, y0)) = self.cur else { return self.move_to(x1, y1) };
        let (ax, ay) = (x0 - x1, y0 - y1);
        let (bx, by) = (x2 - x1, y2 - y1);
        let (la, lb) = (ax.hypot(ay), bx.hypot(by));
        if la < 1e-4 || lb < 1e-4 || r <= 0.0 {
            return self.line_to(x1, y1);
        }
        let cos = ((ax * bx + ay * by) / (la * lb)).clamp(-1.0, 1.0);
        let half = cos.acos() / 2.0;
        if half < 1e-4 || half > 1.5705 {
            return self.line_to(x1, y1);
        }
        let d = r / half.tan();
        let (p1x, p1y) = (x1 + ax / la * d, y1 + ay / la * d);
        let (p2x, p2y) = (x1 + bx / lb * d, y1 + by / lb * d);
        let (mx, my) = (ax / la + bx / lb, ay / la + by / lb);
        let ml = mx.hypot(my).max(1e-6);
        let h = r / half.sin();
        let (cx, cy) = (x1 + mx / ml * h, y1 + my / ml * h);
        let a0 = (p1y - cy).atan2(p1x - cx);
        let a1 = (p2y - cy).atan2(p2x - cx);
        self.ellipse(cx, cy, r, r, 0.0, a0, a1, ax * by - ay * bx > 0.0);
    }
}

pub struct C2d {
    pub canv: Vec<Canvas>,
    colors: HashMap<String, Option<Color>>,
    font: Option<fontdue::Font>,
    font_tried: bool,
}

fn blend_from(i: usize) -> BlendMode {
    use BlendMode::*;
    [
        SourceOver, SourceIn, SourceOut, SourceAtop, DestinationOver, DestinationIn, DestinationOut,
        DestinationAtop, Plus, Source, Xor, Multiply, Screen, Overlay, Darken, Lighten, ColorDodge,
        ColorBurn, HardLight, SoftLight, Difference, Exclusion, Hue, Saturation, Color, Luminosity,
    ]
    .get(i)
    .copied()
    .unwrap_or(SourceOver)
}

impl C2d {
    pub fn new() -> Self {
        C2d { canv: vec![], colors: HashMap::new(), font: None, font_tried: false }
    }
    pub fn create(&mut self, w: f64, h: f64) -> usize {
        self.canv.push(Canvas::new(w.max(1.0) as u32, h.max(1.0) as u32));
        self.canv.len() - 1
    }
    pub fn color(&mut self, s: &str) -> Option<Color> {
        if let Some(c) = self.colors.get(s) {
            return *c;
        }
        if self.colors.len() > 4096 {
            self.colors.clear();
        }
        let c = csscolorparser::parse(s.trim()).ok().and_then(|c| {
            Color::from_rgba(
                c.r.clamp(0.0, 1.0),
                c.g.clamp(0.0, 1.0),
                c.b.clamp(0.0, 1.0),
                c.a.clamp(0.0, 1.0),
            )
        });
        self.colors.insert(s.to_string(), c);
        c
    }
    pub fn set_color(&mut self, id: usize, stroke: bool, s: &str) {
        if let Some(c) = self.color(s) {
            self.set_style(id, stroke, Style::Color(c));
        }
    }
    pub fn set_style(&mut self, id: usize, stroke: bool, s: Style) {
        if let Some(c) = self.canv.get_mut(id) {
            if stroke {
                c.st.stroke = s
            } else {
                c.st.fill = s
            }
        }
    }
    pub fn set_gradient(&mut self, id: usize, stroke: bool, p: &[f64], pos: &[f64], cols: &[String]) {
        let mut stops: Vec<(f32, Color)> = pos
            .iter()
            .zip(cols.iter())
            .filter_map(|(o, c)| Some(((*o as f32).clamp(0.0, 1.0), self.color(c)?)))
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let stops: Vec<_> = stops.into_iter().map(|(o, c)| GradientStop::new(o, c)).collect();
        let f: Vec<f32> = p.iter().map(|v| *v as f32).collect();
        let st = match f.as_slice() {
            _ if stops.is_empty() || f.iter().any(|v| !v.is_finite()) => Style::Color(Color::TRANSPARENT),
            &[a, b, c, d] => Style::Linear { p: [a, b, c, d], stops },
            &[a, b, c, d, e, g] => Style::Radial { p: [a, b, c, d, e, g], stops },
            _ => return,
        };
        self.set_style(id, stroke, st);
    }
    pub fn transform_of(&self, id: usize) -> Vec<f64> {
        let t = self.canv.get(id).map(|c| c.st.t).unwrap_or_default();
        [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].iter().map(|v| *v as f64).collect()
    }

    fn shader<'a>(st: &St, style: &Style, pat: Option<&'a Pixmap>) -> Option<Shader<'a>> {
        let mut sh = match style {
            Style::Color(c) => {
                let mut c = *c;
                c.apply_opacity(st.alpha);
                return Some(Shader::SolidColor(c));
            }
            Style::Linear { p, stops } => LinearGradient::new(
                Point::from_xy(p[0], p[1]),
                Point::from_xy(p[2], p[3]),
                stops.clone(),
                SpreadMode::Pad,
                st.t,
            )?,
            Style::Radial { p, stops } => RadialGradient::new(
                Point::from_xy(p[0], p[1]),
                p[2].max(0.0),
                Point::from_xy(p[3], p[4]),
                p[5].max(0.0),
                stops.clone(),
                SpreadMode::Pad,
                st.t,
            )?,
            Style::Pattern { .. } => {
                Pattern::new(pat?.as_ref(), SpreadMode::Repeat, FilterQuality::Bilinear, 1.0, st.t)
            }
        };
        sh.apply_opacity(st.alpha);
        Some(sh)
    }

    fn paint_path(&mut self, id: usize, path: &Path, stroke: bool, rule: FillRule) {
        let c = &self.canv[id];
        let style = if stroke { c.st.stroke.clone() } else { c.st.fill.clone() };
        let pat = match &style {
            Style::Pattern { src } => self.canv.get(*src).map(|c| c.pm.clone()),
            _ => None,
        };
        let c = &mut self.canv[id];
        let Some(shader) = Self::shader(&c.st, &style, pat.as_ref()) else { return };
        let mut paint = Paint { shader, blend_mode: c.st.blend, anti_alias: true, ..Default::default() };
        let mask = c.st.clip.clone();
        if stroke {
            let t = c.st.t;
            let Some(inv) = t.invert() else { return };
            let Some(user) = path.clone().transform(inv) else { return };
            // stroke_path réapplique `t` au shader : on le ramène donc en espace utilisateur.
            paint.shader.transform(inv);
            let s = Stroke {
                width: c.st.lw,
                line_cap: c.st.cap,
                line_join: c.st.join,
                miter_limit: c.st.miter,
                dash: None,
            };
            c.pm.stroke_path(&user, &paint, &s, t, mask.as_deref());
        } else {
            c.pm.fill_path(path, &paint, rule, Transform::identity(), mask.as_deref());
        }
    }

    fn rect_path(&self, id: usize, x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
        let c = &self.canv[id];
        let mut pb = PathBuilder::new();
        let p = [c.map(x, y), c.map(x + w, y), c.map(x + w, y + h), c.map(x, y + h)];
        pb.move_to(p[0].0, p[0].1);
        for q in &p[1..] {
            pb.line_to(q.0, q.1);
        }
        pb.close();
        pb.finish()
    }

    pub fn op(&mut self, code: i32, id: usize, a: &[f64]) {
        if id >= self.canv.len() || a.iter().any(|v| !v.is_finite()) {
            return;
        }
        let g = |i: usize| a.get(i).copied().unwrap_or(0.0) as f32;
        let rule = || if g(0) != 0.0 { FillRule::EvenOdd } else { FillRule::Winding };
        let c = &mut self.canv[id];
        match code {
            0 => {
                if c.stack.len() < 512 {
                    c.stack.push(c.st.clone())
                }
            }
            1 => {
                if let Some(s) = c.stack.pop() {
                    c.st = s
                }
            }
            2 => c.st.t = Transform::from_row(g(0), g(1), g(2), g(3), g(4), g(5)),
            3 => c.st.t = c.st.t.pre_concat(Transform::from_row(g(0), g(1), g(2), g(3), g(4), g(5))),
            4 => c.st.t = c.st.t.pre_translate(g(0), g(1)),
            5 => {
                let (s, co) = a.first().copied().unwrap_or(0.0).sin_cos();
                let (s, co) = (s as f32, co as f32);
                c.st.t = c.st.t.pre_concat(Transform::from_row(co, s, -s, co, 0.0, 0.0));
            }
            6 => c.st.t = c.st.t.pre_scale(g(0), g(1)),
            7 => c.st.t = Transform::identity(),
            8 => {
                c.pb = PathBuilder::new();
                c.cur = None;
            }
            9 => c.move_to(g(0), g(1)),
            10 => c.line_to(g(0), g(1)),
            11 => c.cubic_to((g(0), g(1)), (g(2), g(3)), (g(4), g(5))),
            12 => {
                if c.cur.is_none() {
                    c.move_to(g(0), g(1));
                }
                let (p, q) = (c.map(g(0), g(1)), c.map(g(2), g(3)));
                c.pb.quad_to(p.0, p.1, q.0, q.1);
                c.cur = Some((g(2), g(3)));
            }
            13 => c.ellipse(g(0), g(1), g(2), g(2), 0.0, g(3), g(4), g(5) != 0.0),
            14 => c.ellipse(g(0), g(1), g(2), g(3), g(4), g(5), g(6), g(7) != 0.0),
            15 => {
                let (x, y, w, h) = (g(0), g(1), g(2), g(3));
                c.move_to(x, y);
                c.line_to(x + w, y);
                c.line_to(x + w, y + h);
                c.line_to(x, y + h);
                c.close();
            }
            16 => c.close(),
            17 | 18 => {
                if let Some(p) = c.pb.clone().finish() {
                    self.paint_path(id, &p, code == 18, rule());
                }
            }
            19 => {
                let path = c.pb.clone().finish();
                let mut m = match &c.st.clip {
                    Some(m) => (**m).clone(),
                    None => Mask::new(c.pm.width(), c.pm.height()).unwrap(),
                };
                match path {
                    Some(p) if c.st.clip.is_some() => m.intersect_path(&p, rule(), true, Transform::identity()),
                    Some(p) => m.fill_path(&p, rule(), true, Transform::identity()),
                    None => m.clear(),
                }
                c.st.clip = Some(Rc::new(m));
            }
            20 => {
                let (x, y, w, h) = (g(0), g(1), g(2), g(3));
                if w == 0.0 || h == 0.0 {
                    return;
                }
                // Chemin rapide : couleur unie, sans rotation (la très grande majorité des appels).
                if let (Style::Color(col), true) = (&c.st.fill, c.st.t.kx == 0.0 && c.st.t.ky == 0.0) {
                    let mut col = *col;
                    col.apply_opacity(c.st.alpha);
                    let paint = Paint {
                        shader: Shader::SolidColor(col),
                        blend_mode: c.st.blend,
                        anti_alias: true,
                        ..Default::default()
                    };
                    let (p0, p1) = (c.map(x, y), c.map(x + w, y + h));
                    let (pw, ph) = (c.pm.width() as f32, c.pm.height() as f32);
                    let l = p0.0.min(p1.0).max(-1.0);
                    let r = p0.0.max(p1.0).min(pw + 1.0);
                    let t = p0.1.min(p1.1).max(-1.0);
                    let b = p0.1.max(p1.1).min(ph + 1.0);
                    if let Some(rect) = Rect::from_ltrb(l, t, r, b) {
                        let mask = c.st.clip.clone();
                        c.pm.fill_rect(rect, &paint, Transform::identity(), mask.as_deref());
                    }
                    return;
                }
                if let Some(p) = self.rect_path(id, x, y, w, h) {
                    self.paint_path(id, &p, false, FillRule::Winding);
                }
            }
            21 => {
                if let Some(p) = self.rect_path(id, g(0), g(1), g(2), g(3)) {
                    self.paint_path(id, &p, true, FillRule::Winding);
                }
            }
            22 => {
                if let Some(p) = self.rect_path(id, g(0), g(1), g(2), g(3)) {
                    let c = &mut self.canv[id];
                    let paint = Paint { blend_mode: BlendMode::Clear, anti_alias: false, ..Default::default() };
                    let mask = c.st.clip.clone();
                    c.pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), mask.as_deref());
                }
            }
            23 => c.st.alpha = g(0).clamp(0.0, 1.0),
            24 => c.st.lw = g(0).max(0.01),
            25 => c.st.cap = [LineCap::Butt, LineCap::Round, LineCap::Square][(g(0) as usize).min(2)],
            26 => c.st.join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(g(0) as usize).min(2)],
            27 => c.st.miter = g(0).max(1.0),
            28 => c.st.blend = blend_from(g(0) as usize),
            29 => self.draw_image(id, a),
            30 => *c = Canvas::new(g(0).max(1.0) as u32, g(1).max(1.0) as u32),
            32 => c.arc_to(g(0), g(1), g(2), g(3), g(4)),
            33 => c.st.font_px = g(0).clamp(1.0, 400.0),
            34 => c.st.align = g(0) as u8,
            35 => c.st.base = g(0) as u8,
            _ => {}
        }
    }

    fn draw_image(&mut self, id: usize, a: &[f64]) {
        if a.len() < 9 {
            return;
        }
        let Some(src) = self.canv.get(a[0] as usize) else { return };
        let v: Vec<f32> = a[1..9].iter().map(|v| *v as f32).collect();
        let (sx, sy, sw, sh, dx, dy, dw, dh) = (v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]);
        if sw <= 0.0 || sh <= 0.0 || dw == 0.0 || dh == 0.0 {
            return;
        }
        let img = src.pm.clone();
        let Some(path) = self.rect_path(id, dx, dy, dw, dh) else { return };
        let c = &mut self.canv[id];
        let (kx, ky) = (dw / sw, dh / sh);
        let t = c.st.t.pre_concat(Transform::from_row(kx, 0.0, 0.0, ky, dx - sx * kx, dy - sy * ky));
        let paint = Paint {
            shader: Pattern::new(img.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, c.st.alpha, t),
            blend_mode: c.st.blend,
            anti_alias: true,
            ..Default::default()
        };
        let mask = c.st.clip.clone();
        c.pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), mask.as_deref());
    }

    pub fn get_image(&self, id: usize, x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
        let (w, h) = (w.clamp(0, 4096), h.clamp(0, 4096));
        let mut out = vec![0u8; (w * h * 4) as usize];
        let Some(c) = self.canv.get(id) else { return out };
        for j in 0..h {
            for i in 0..w {
                let (px, py) = (x + i, y + j);
                if px < 0 || py < 0 {
                    continue;
                }
                if let Some(p) = c.pm.pixel(px as u32, py as u32) {
                    let d = p.demultiply();
                    let o = ((j * w + i) * 4) as usize;
                    out[o..o + 4].copy_from_slice(&[d.red(), d.green(), d.blue(), d.alpha()]);
                }
            }
        }
        out
    }
    pub fn put_image(&mut self, id: usize, data: &[u8], w: i32, h: i32, x: i32, y: i32) {
        let Some(c) = self.canv.get_mut(id) else { return };
        let (cw, ch) = (c.pm.width() as i32, c.pm.height() as i32);
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 || data.len() < (w * h * 4) as usize {
            return;
        }
        let px = c.pm.pixels_mut();
        for j in 0..h {
            for i in 0..w {
                let (dx, dy) = (x + i, y + j);
                if dx < 0 || dy < 0 || dx >= cw || dy >= ch {
                    continue;
                }
                let o = ((j * w + i) * 4) as usize;
                px[(dy * cw + dx) as usize] =
                    ColorU8::from_rgba(data[o], data[o + 1], data[o + 2], data[o + 3]).premultiply();
            }
        }
    }
    /// Charge une image encodée dans un canvas hors écran.
    pub fn load_image(&mut self, bytes: &[u8]) -> Option<usize> {
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        if w > 4096 || h > 4096 {
            return None;
        }
        let id = self.create(w as f64, h as f64);
        self.put_image(id, img.as_raw(), w as i32, h as i32, 0, 0);
        Some(id)
    }

    fn font(&mut self) -> Option<&fontdue::Font> {
        if !self.font_tried {
            self.font_tried = true;
            self.font = ["arial.ttf", "segoeui.ttf"].iter().find_map(|f| {
                let b = std::fs::read(format!("C:/Windows/Fonts/{f}")).ok()?;
                fontdue::Font::from_bytes(b, Default::default()).ok()
            });
        }
        self.font.as_ref()
    }
    pub fn measure(&mut self, id: usize, s: &str) -> f64 {
        let px = self.canv.get(id).map(|c| c.st.font_px).unwrap_or(10.0);
        let Some(f) = self.font() else { return 0.0 };
        s.chars().map(|c| f.metrics(c, px).advance_width as f64).sum()
    }
    pub fn text(&mut self, id: usize, s: &str, x: f64, y: f64, stroke: bool) {
        let w = self.measure(id, s) as f32;
        let Some(c) = self.canv.get(id) else { return };
        let (px, st) = (c.st.font_px, c.st.clone());
        let col = match if stroke { &st.stroke } else { &st.fill } {
            Style::Color(c) => *c,
            _ => Color::WHITE,
        }
        .to_color_u8();
        let mut penx = x as f32
            - match st.align {
                1 => w / 2.0,
                2 => w,
                _ => 0.0,
            };
        let basey = y as f32
            + match st.base {
                1 => px * 0.35,
                2 => px * 0.8,
                3 => -px * 0.2,
                _ => 0.0,
            };
        let Some(f) = self.font() else { return };
        let mut glyphs = vec![];
        for ch in s.chars() {
            let (m, bm) = f.rasterize(ch, px);
            if m.width > 0 && m.height > 0 {
                let mut g = Pixmap::new(m.width as u32, m.height as u32).unwrap();
                for (d, a) in g.pixels_mut().iter_mut().zip(bm.iter()) {
                    let a = (*a as u16 * col.alpha() as u16 / 255) as u8;
                    *d = ColorU8::from_rgba(col.red(), col.green(), col.blue(), a).premultiply();
                }
                glyphs.push((g, penx + m.xmin as f32, basey - m.height as f32 - m.ymin as f32));
            }
            penx += m.advance_width;
        }
        let c = &mut self.canv[id];
        for (g, gx, gy) in glyphs {
            let p = PixmapPaint { opacity: st.alpha, blend_mode: st.blend, quality: FilterQuality::Bilinear };
            c.pm.draw_pixmap(0, 0, g.as_ref(), &p, st.t.pre_translate(gx, gy), st.clip.as_deref());
        }
    }
}

/// Filtres CSS appliqués à l'image finale (`canvas.style.filter`).
pub fn css_filter(rgb: &mut [u8], w: usize, h: usize, f: &str) {
    for part in f.split(')') {
        let Some((name, arg)) = part.trim().split_once('(') else { continue };
        let arg = arg.trim();
        let num: f32 = arg
            .trim_end_matches(|c: char| c.is_alphabetic() || c == '%')
            .trim()
            .parse()
            .unwrap_or(0.0);
        let v = if arg.ends_with('%') { num / 100.0 } else { num };
        match name.trim() {
            "brightness" if v != 1.0 => {
                rgb.iter_mut().for_each(|p| *p = (*p as f32 * v).clamp(0.0, 255.0) as u8)
            }
            "contrast" if v != 1.0 => rgb
                .iter_mut()
                .for_each(|p| *p = ((*p as f32 - 127.5) * v + 127.5).clamp(0.0, 255.0) as u8),
            "saturate" if v != 1.0 => matrix(
                rgb,
                [
                    0.213 + 0.787 * v, 0.715 - 0.715 * v, 0.072 - 0.072 * v,
                    0.213 - 0.213 * v, 0.715 + 0.285 * v, 0.072 - 0.072 * v,
                    0.213 - 0.213 * v, 0.715 - 0.715 * v, 0.072 + 0.928 * v,
                ],
            ),
            "hue-rotate" if v != 0.0 => {
                let (s, c) = v.to_radians().sin_cos();
                matrix(
                    rgb,
                    [
                        0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928,
                        0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283,
                        0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072,
                    ],
                )
            }
            "blur" if v >= 0.5 => {
                let r = (v * 0.9).round().clamp(1.0, 64.0) as usize;
                box_blur(rgb, w, h, r);
                box_blur(rgb, w, h, r);
            }
            _ => {}
        }
    }
}

fn matrix(rgb: &mut [u8], m: [f32; 9]) {
    for p in rgb.chunks_exact_mut(3) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        for i in 0..3 {
            p[i] = (m[i * 3] * r + m[i * 3 + 1] * g + m[i * 3 + 2] * b).clamp(0.0, 255.0) as u8;
        }
    }
}

fn box_blur(rgb: &mut [u8], w: usize, h: usize, r: usize) {
    let mut line = vec![0u8; w.max(h) * 3];
    let mut pass = |n: usize, off: usize, step: usize| {
        for i in 0..n {
            line[i * 3..i * 3 + 3].copy_from_slice(&rgb[off + i * step..off + i * step + 3]);
        }
        let (n, r) = (n as isize, r as isize);
        for k in 0..3 {
            let at = |i: isize| line[i.clamp(0, n - 1) as usize * 3 + k] as u32;
            let mut sum: u32 = (-r..=r).map(at).sum();
            for i in 0..n {
                rgb[off + i as usize * step + k] = (sum / (2 * r + 1) as u32) as u8;
                sum = sum + at(i + r + 1) - at(i - r);
            }
        }
    };
    for y in 0..h {
        pass(w, y * w * 3, 3);
    }
    for x in 0..w {
        pass(h, x * 3, w * 3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(c: &C2d, id: usize, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let p = c.canv[id].pm.pixel(x, y).unwrap();
        (p.red(), p.green(), p.blue(), p.alpha())
    }

    #[test]
    fn full_circle_is_filled() {
        let mut c = C2d::new();
        let id = c.create(100.0, 100.0);
        c.set_color(id, false, "#ff0000");
        c.op(8, id, &[]);
        c.op(13, id, &[50.0, 50.0, 30.0, 0.0, std::f64::consts::TAU, 0.0]);
        c.op(17, id, &[0.0]);
        for (x, y) in [(50, 50), (50, 25), (25, 50), (75, 50), (50, 75)] {
            assert_eq!(px(&c, id, x, y), (255, 0, 0, 255), "{x},{y}");
        }
        assert_eq!(px(&c, id, 5, 5).3, 0);
    }

    #[test]
    fn mirrored_fill_rect_and_restore() {
        let mut c = C2d::new();
        let id = c.create(100.0, 10.0);
        c.set_color(id, false, "hsl(120, 100%, 50%)");
        c.op(0, id, &[]);
        c.op(4, id, &[100.0, 0.0]);
        c.op(6, id, &[-1.0, 1.0]);
        c.op(20, id, &[0.0, 0.0, 20.0, 10.0]);
        assert_eq!(px(&c, id, 90, 5), (0, 255, 0, 255));
        assert_eq!(px(&c, id, 10, 5).3, 0);
        c.op(1, id, &[]);
        c.op(20, id, &[0.0, 0.0, 20.0, 10.0]);
        assert_eq!(px(&c, id, 10, 5), (0, 255, 0, 255));
    }

    #[test]
    fn blur_keeps_flat_color() {
        let mut v = vec![77u8; 40 * 20 * 3];
        css_filter(&mut v, 40, 20, "hue-rotate(0deg) brightness(100%) blur(4px)");
        assert!(v.iter().all(|p| *p == 77));
    }
}
