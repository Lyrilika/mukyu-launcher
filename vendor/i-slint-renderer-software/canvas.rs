// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use super::draw_functions::{PremultipliedRgbaColor, TargetPixel};
use super::{PhysicalRegion, target_pixel_buffer};
use alloc::vec::Vec;
use i_slint_core::Color;
use i_slint_core::graphics::{GradientStop, ResolvedBrush, TexturePixelFormat};

const MASK: u32 = 0x00ff_00ff;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1))
    }
    fn width(&self) -> usize {
        (self.x1 - self.x0) as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl FRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x0: x, y0: y, x1: x + w, y1: y + h }
    }
    pub fn round_out(&self) -> IRect {
        const E: f32 = 1. / 256.;
        IRect::new(
            (self.x0 + E).floor() as i32,
            (self.y0 + E).floor() as i32,
            (self.x1 - E).ceil() as i32,
            (self.y1 - E).ceil() as i32,
        )
    }
    pub fn round(&self) -> IRect {
        let r = |v: f32| (v + 0.5).floor() as i32;
        IRect::new(r(self.x0), r(self.y0), r(self.x1), r(self.y1))
    }
    fn inset(&self, by: f32) -> Self {
        Self { x0: self.x0 + by, y0: self.y0 + by, x1: self.x1 - by, y1: self.y1 - by }
    }
    fn is_aligned(&self) -> bool {
        let near = |v: f32| (v - (v + 0.5).floor()).abs() < 1. / 128.;
        near(self.x0) && near(self.y0) && near(self.x1) && near(self.y1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Map {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Map {
    pub fn is_axis_aligned(&self) -> bool {
        self.b.abs() < 1e-5 && self.c.abs() < 1e-5 && self.a > 0. && self.d > 0.
    }
    pub fn is_translation(&self) -> bool {
        self.is_axis_aligned() && (self.a - 1.).abs() < 1e-5 && (self.d - 1.).abs() < 1e-5
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)
    }
    pub fn scale(&self) -> f32 {
        (self.a * self.d - self.b * self.c).abs().sqrt()
    }
    pub fn inverse(&self) -> Option<Map> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Map {
            a,
            b,
            c,
            d,
            tx: -(a * self.tx + c * self.ty),
            ty: -(b * self.tx + d * self.ty),
        })
    }
    pub fn rect(&self, r: &FRect) -> FRect {
        if self.is_axis_aligned() {
            return FRect {
                x0: r.x0 * self.a + self.tx,
                y0: r.y0 * self.d + self.ty,
                x1: r.x1 * self.a + self.tx,
                y1: r.y1 * self.d + self.ty,
            };
        }
        let p = [
            self.apply(r.x0, r.y0),
            self.apply(r.x1, r.y0),
            self.apply(r.x0, r.y1),
            self.apply(r.x1, r.y1),
        ];
        let mut out = FRect { x0: p[0].0, y0: p[0].1, x1: p[0].0, y1: p[0].1 };
        for (x, y) in p {
            out.x0 = out.x0.min(x);
            out.y0 = out.y0.min(y);
            out.x1 = out.x1.max(x);
            out.y1 = out.y1.max(y);
        }
        out
    }
}

#[inline(always)]
fn div255(v: u32) -> u32 {
    let v = v + 0x0080_0080;
    ((v + ((v >> 8) & MASK)) >> 8) & MASK
}

#[inline(always)]
pub fn scale(c: u32, a: u32) -> u32 {
    div255((c & MASK) * a) | (div255(((c >> 8) & MASK) * a) << 8)
}

#[inline(always)]
pub fn over(d: u32, s: u32) -> u32 {
    s + scale(d, 255 - (s >> 24))
}

#[inline(always)]
fn lerp(from: u32, to: u32, a: u32) -> u32 {
    let b = 255 - a;
    div255((to & MASK) * a + (from & MASK) * b)
        | (div255(((to >> 8) & MASK) * a + ((from >> 8) & MASK) * b) << 8)
}

#[inline(always)]
fn mix256(p: u32, q: u32, f: u32) -> u32 {
    let g = 256 - f;
    ((((p & MASK) * g + (q & MASK) * f) >> 8) & MASK)
        | ((((p >> 8) & MASK) * g + ((q >> 8) & MASK) * f) & !MASK)
}

pub fn premultiply(c: Color) -> u32 {
    let a = c.alpha() as u32;
    let rgb = 0xff00_0000 | (c.red() as u32) << 16 | (c.green() as u32) << 8 | c.blue() as u32;
    scale(rgb, a)
}

macro_rules! vectorized {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) $body:block)*) => {$(
        fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn body($($arg: $ty),*) $body
            #[cfg(all(target_arch = "x86_64", feature = "std"))]
            {
                #[target_feature(enable = "avx2")]
                fn avx2($($arg: $ty),*) {
                    body($($arg),*)
                }
                if std::is_x86_feature_detected!("avx2") {
                    return unsafe { avx2($($arg),*) };
                }
            }
            body($($arg),*)
        }
    )*};
}

vectorized! {
    fn blend_solid_row(dst: &mut [u32], color: u32) {
        let inv = 255 - (color >> 24);
        for d in dst {
            *d = color + scale(*d, inv);
        }
    }
    fn lerp_row(dst: &mut [u32], saved: &[u32], alpha: u32) {
        for (d, s) in dst.iter_mut().zip(saved) {
            *d = lerp(*s, *d, alpha);
        }
    }
    fn mix_row(out: &mut [u32], top: &[u32], bottom: &[u32], f: u32) {
        for ((o, p), q) in out.iter_mut().zip(top).zip(bottom) {
            *o = mix256(*p, *q, f);
        }
    }
    fn over_row(dst: &mut [u32], src: &[u32]) {
        for (d, s) in dst.iter_mut().zip(src) {
            *d = over(*d, *s);
        }
    }
    fn over_row_alpha(dst: &mut [u32], src: &[u32], alpha: u32) {
        for (d, s) in dst.iter_mut().zip(src) {
            *d = over(*d, scale(*s, alpha));
        }
    }
    fn tint_row(row: &mut [u32], color: u32) {
        for p in row {
            *p = scale(color, *p >> 24);
        }
    }
    fn gradient_row(dst: &mut [u32], lut: &[u32; 256], start: f32, step: f32) {
        let mut index = [0u8; 64];
        for (block, line) in dst.chunks_mut(64).enumerate() {
            for (i, n) in index.iter_mut().enumerate() {
                let t = start + (block * 64 + i) as i32 as f32 * step;
                *n = unsafe { (t.clamp(0., 1.) * 255. + 0.5).to_int_unchecked::<i32>() } as u8;
            }
            for (d, n) in line.iter_mut().zip(&index) {
                *d = over(*d, lut[*n as usize]);
            }
        }
    }
    fn mask_row(dst: &mut [u32], mask: &[u8], color: u32) {
        for (d, m) in dst.iter_mut().zip(mask) {
            *d = over(*d, scale(color, *m as u32));
        }
    }
}

pub fn blend_solid(dst: &mut [u32], color: u32) {
    match color >> 24 {
        0 => {}
        255 => dst.fill(color),
        _ => blend_solid_row(dst, color),
    }
}

#[derive(Copy, Clone)]
#[repr(transparent)]
pub struct Argb(pub u32);

impl TargetPixel for Argb {
    #[inline(always)]
    fn blend(&mut self, c: PremultipliedRgbaColor) {
        self.0 = over(self.0, pack(c));
    }
    fn blend_slice(slice: &mut [Self], c: PremultipliedRgbaColor) {
        let len = slice.len();
        blend_solid(unsafe { core::slice::from_raw_parts_mut(slice.as_mut_ptr().cast(), len) }, pack(c));
    }
    fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(0xff00_0000 | (r as u32) << 16 | (g as u32) << 8 | b as u32)
    }
    fn background() -> Self {
        Self(0)
    }
}

fn pack(c: PremultipliedRgbaColor) -> u32 {
    (c.alpha as u32) << 24 | (c.red as u32) << 16 | (c.green as u32) << 8 | c.blue as u32
}

pub struct ArgbBuffer<'a> {
    pub data: &'a mut [u32],
    pub stride: usize,
}

impl<'a> ArgbBuffer<'a> {
    pub fn from_pixels<T: TargetPixel>(pixels: &'a mut [T], stride: usize) -> Option<Self> {
        if size_of::<T>() != 4 || align_of::<T>() != 4 {
            return None;
        }
        let bits = |p: T| unsafe { core::mem::transmute_copy::<T, u32>(&p) };
        if bits(T::from_rgb(1, 2, 3)) != 0xff01_0203 || bits(T::background()) != 0 {
            return None;
        }
        let len = pixels.len();
        let data = unsafe { core::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast(), len) };
        Some(Self { data, stride })
    }
}

impl target_pixel_buffer::TargetPixelBuffer for ArgbBuffer<'_> {
    type TargetPixel = Argb;
    fn line_slice(&mut self, line: usize) -> &mut [Argb] {
        let line = &mut self.data[line * self.stride..][..self.stride];
        let len = line.len();
        unsafe { core::slice::from_raw_parts_mut(line.as_mut_ptr().cast(), len) }
    }
    fn num_lines(&self) -> usize {
        self.data.len() / self.stride
    }
    fn argb(&mut self) -> Option<(&mut [u32], usize)> {
        Some((&mut *self.data, self.stride))
    }
}

pub fn disjoint_rects(region: &PhysicalRegion) -> Vec<IRect> {
    let mut out = Vec::new();
    let mut ranges = Vec::new();
    let mut line = region.bounding_rect().origin.y;
    while let Some(next) = super::region_line_ranges(region, line, &mut ranges) {
        for r in &ranges {
            out.push(IRect::new(r.start as i32, line as i32, r.end as i32, next as i32));
        }
        line = next;
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub rect: FRect,
    pub radius: [f32; 4],
}

impl Shape {
    pub fn new(rect: FRect, radius: [f32; 4]) -> Self {
        let limit = ((rect.x1 - rect.x0).min(rect.y1 - rect.y0) / 2.).max(0.);
        Self { rect, radius: radius.map(|r| r.clamp(0., limit)) }
    }
    fn grow(&self, by: f32) -> Self {
        Self::new(self.rect.inset(-by), self.radius.map(|r| if r > 0. { r + by } else { 0. }))
    }
    #[inline(always)]
    fn distance(&self, x: f32, y: f32) -> f32 {
        let r = &self.rect;
        let (dx, dy) = (x - (r.x0 + r.x1) * 0.5, y - (r.y0 + r.y1) * 0.5);
        let radius = self.radius[match (dx < 0., dy < 0.) {
            (true, true) => 0,
            (false, true) => 1,
            (false, false) => 2,
            (true, false) => 3,
        }];
        let qx = dx.abs() - (r.x1 - r.x0) * 0.5 + radius;
        let qy = dy.abs() - (r.y1 - r.y0) * 0.5 + radius;
        let outside = if qx > 0. && qy > 0. { (qx * qx + qy * qy).sqrt() } else { qx.max(qy) };
        outside - radius
    }
    fn thinness(&self) -> f32 {
        (self.rect.x1 - self.rect.x0).min(self.rect.y1 - self.rect.y0).clamp(0., 1.)
    }
    fn edge(&self, y: f32) -> (f32, f32) {
        let [tl, tr, br, bl] = self.radius;
        if y < self.rect.y0 + tl.max(tr) + 1. {
            (tl, tr)
        } else if y > self.rect.y1 - bl.max(br) - 1. {
            (bl, br)
        } else {
            (0., 0.)
        }
    }
}

#[inline(always)]
fn coverage(distance: f32, thin: f32) -> u32 {
    ((0.5 - distance).clamp(0., 1.) * thin * 255. + 0.5) as u32
}

pub enum Paint {
    Solid(u32),
    Linear { lut: Vec<u32>, x: f32, y: f32, c: f32 },
    Radial { lut: Vec<u32>, inverse: Map, cx: f32, cy: f32, scale: f32 },
    Conic { lut: Vec<u32>, inverse: Map, cx: f32, cy: f32 },
}

fn lookup_table(stops: &[GradientStop], alpha: f32) -> Vec<u32> {
    let rgba = |s: &GradientStop| {
        [s.color.alpha() as f32 * alpha, s.color.red() as f32, s.color.green() as f32, s.color.blue() as f32]
    };
    (0..256)
        .map(|i| {
            let t = i as f32 / 255.;
            let next = stops.iter().position(|s| s.position >= t).unwrap_or(stops.len());
            let c = match (next.checked_sub(1).map(|p| &stops[p]), stops.get(next)) {
                (Some(p), Some(n)) => {
                    let f = (t - p.position) / (n.position - p.position).max(1e-6);
                    let (p, n) = (rgba(p), rgba(n));
                    let a = p[0] + (n[0] - p[0]) * f;
                    let mut out = [a; 4];
                    for k in 1..4 {
                        let (x, y) = (p[k] * p[0], n[k] * n[0]);
                        out[k] = if a > 0. { (x + (y - x) * f) / a } else { 0. };
                    }
                    out
                }
                (Some(s), None) | (None, Some(s)) => rgba(s),
                (None, None) => [0.; 4],
            };
            let [a, r, g, b] = c.map(|v| (v + 0.5).clamp(0., 255.) as u8);
            premultiply(Color::from_argb_u8(a, r, g, b))
        })
        .collect()
}

impl Paint {
    pub fn new(brush: Option<ResolvedBrush>, alpha: f32, map: &Map) -> Paint {
        let Some(brush) = brush else { return Paint::Solid(0) };
        if let ResolvedBrush::SolidColor(c) = &brush {
            let a = (c.alpha() as f32 * alpha + 0.5) as u8;
            return Paint::Solid(premultiply(Color::from_argb_u8(a, c.red(), c.green(), c.blue())));
        }
        let Some(inverse) = map.inverse() else { return Paint::Solid(0) };
        match brush {
            ResolvedBrush::LinearGradient(g) => {
                let (dx, dy) = (g.end.x - g.start.x, g.end.y - g.start.y);
                let len = (dx * dx + dy * dy).max(1e-6);
                let (dx, dy) = (dx / len, dy / len);
                Paint::Linear {
                    lut: lookup_table(&g.stops, alpha),
                    x: dx * inverse.a + dy * inverse.b,
                    y: dx * inverse.c + dy * inverse.d,
                    c: dx * (inverse.tx - g.start.x) + dy * (inverse.ty - g.start.y),
                }
            }
            ResolvedBrush::RadialGradient(g) => Paint::Radial {
                lut: lookup_table(&g.stops, alpha),
                inverse,
                cx: g.center.x,
                cy: g.center.y,
                scale: 1. / g.radius.get().max(1e-6),
            },
            ResolvedBrush::ConicGradient(g) => Paint::Conic {
                lut: lookup_table(&g.stops, alpha),
                inverse,
                cx: g.center.x,
                cy: g.center.y,
            },
            ResolvedBrush::SolidColor(_) => Paint::Solid(0),
        }
    }
    pub fn is_transparent(&self) -> bool {
        matches!(self, Paint::Solid(c) if c >> 24 == 0)
    }
    fn row_color(&self, y: f32) -> Option<u32> {
        match self {
            Paint::Solid(c) => Some(*c),
            Paint::Linear { x, .. } if x.abs() < 1e-7 => Some(self.at(0., y)),
            _ => None,
        }
    }
    #[inline(always)]
    fn at(&self, px: f32, py: f32) -> u32 {
        let index = |t: f32| (t.clamp(0., 1.) * 255. + 0.5) as usize & 255;
        match self {
            Paint::Solid(c) => *c,
            Paint::Linear { lut, x, y, c } => lut[index(px * x + py * y + c)],
            Paint::Radial { lut, inverse, cx, cy, scale } => {
                let (x, y) = inverse.apply(px, py);
                lut[index(((x - cx).powi(2) + (y - cy).powi(2)).sqrt() * scale)]
            }
            Paint::Conic { lut, inverse, cx, cy } => {
                let (x, y) = inverse.apply(px, py);
                let turn = (x - cx).atan2(cy - y) / core::f32::consts::TAU;
                lut[index(turn - turn.floor())]
            }
        }
    }
}

pub struct Texture<'a> {
    pub data: &'a [u8],
    pub format: TexturePixelFormat,
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

impl Texture<'_> {
    #[inline(always)]
    fn fetch(&self, x: usize, y: usize) -> u32 {
        let bpp = self.format.bpp();
        let p = &self.data[y * self.stride + x * bpp..][..bpp];
        let rgb = |p: &[u8]| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32;
        match self.format {
            TexturePixelFormat::Rgb => 0xff00_0000 | rgb(p),
            TexturePixelFormat::Rgba => match p[3] {
                255 => 0xff00_0000 | rgb(p),
                0 => 0,
                a => scale(0xff00_0000 | rgb(p), a as u32),
            },
            TexturePixelFormat::RgbaPremultiplied => (p[3] as u32) << 24 | rgb(p),
            _ => (p[0] as u32) * 0x0101_0101,
        }
    }
    fn sample_row(&self, y: usize, columns: &[(u32, u32)], out: &mut Vec<u32>) {
        out.clear();
        let last = self.width - 1;
        macro_rules! run {
            ($bpp:literal, $load:expr) => {{
                let row = &self.data[y * self.stride..][..self.width * $bpp];
                let load = $load;
                out.extend(columns.iter().map(|&(x, f)| {
                    let x = x as usize;
                    let p = load(&row[x * $bpp..x * $bpp + $bpp]);
                    if f == 0 {
                        return p;
                    }
                    let n = (x + 1).min(last);
                    mix256(p, load(&row[n * $bpp..n * $bpp + $bpp]), f)
                }));
            }};
        }
        match self.format {
            TexturePixelFormat::Rgb => run!(3, |p: &[u8]| 0xff00_0000
                | (p[0] as u32) << 16
                | (p[1] as u32) << 8
                | p[2] as u32),
            TexturePixelFormat::RgbaPremultiplied => run!(4, |p: &[u8]| (p[3] as u32) << 24
                | (p[0] as u32) << 16
                | (p[1] as u32) << 8
                | p[2] as u32),
            _ => out.extend(columns.iter().map(|&(x, f)| {
                let x = x as usize;
                let p = self.fetch(x, y);
                if f == 0 { p } else { mix256(p, self.fetch((x + 1).min(last), y), f) }
            })),
        }
    }
    #[inline(always)]
    fn sample(&self, u: f32, v: f32) -> u32 {
        let (u, v) = (u.clamp(0., (self.width - 1) as f32), v.clamp(0., (self.height - 1) as f32));
        let (x, y) = (u as usize, v as usize);
        let (fx, fy) = (((u - x as f32) * 256.) as u32, ((v - y as f32) * 256.) as u32);
        let (nx, ny) = ((x + 1).min(self.width - 1), (y + 1).min(self.height - 1));
        let top = mix256(self.fetch(x, y), self.fetch(nx, y), fx);
        let bottom = mix256(self.fetch(x, ny), self.fetch(nx, ny), fx);
        mix256(top, bottom, fy)
    }
}

enum LayerKind {
    Opacity(u32),
    Rounded(Shape),
}

struct Layer {
    kind: LayerKind,
    rects: Vec<IRect>,
    start: usize,
}

#[derive(Default)]
pub struct Scratch {
    pub rects: Vec<IRect>,
    layers: Vec<Layer>,
    saved: Vec<u32>,
    columns: Vec<(u32, u32)>,
    rows: [Vec<u32>; 2],
    row: Vec<u32>,
    layered: bool,
}

impl Scratch {
    pub fn finish_frame(&mut self) {
        self.layers.clear();
        self.saved.clear();
        if !core::mem::take(&mut self.layered) {
            self.saved = Vec::new();
        }
    }
}

pub struct Canvas<'a> {
    pub data: &'a mut [u32],
    pub stride: usize,
    pub scratch: &'a mut Scratch,
}

impl Canvas<'_> {
    #[inline(always)]
    fn line(data: &mut [u32], stride: usize, y: i32, r: &IRect) -> *mut [u32] {
        &mut data[y as usize * stride + r.x0 as usize..][..r.width()]
    }

    fn visible(&self, clip: &IRect) -> Vec<IRect> {
        self.scratch.rects.iter().map(|r| r.intersect(clip)).filter(|r| !r.is_empty()).collect()
    }

    fn each_line(&mut self, clip: &IRect, mut f: impl FnMut(i32, i32, &mut [u32])) {
        for i in 0..self.scratch.rects.len() {
            let r = self.scratch.rects[i].intersect(clip);
            if r.is_empty() {
                continue;
            }
            for y in r.y0..r.y1 {
                f(r.x0, y, unsafe { &mut *Self::line(self.data, self.stride, y, &r) });
            }
        }
    }

    pub fn fill_rect(&mut self, rect: &IRect, clip: &IRect, paint: &Paint) {
        self.each_line(&rect.intersect(clip), |x0, y, line| {
            let cy = y as f32 + 0.5;
            if let Some(c) = paint.row_color(cy) {
                return blend_solid(line, c);
            }
            if let Paint::Linear { lut, x, y, c } = paint
                && let Ok(lut) = lut[..].try_into()
            {
                return gradient_row(line, lut, (x0 as f32 + 0.5) * x + cy * y + c, *x);
            }
            for (i, d) in line.iter_mut().enumerate() {
                *d = over(*d, paint.at((x0 + i as i32) as f32 + 0.5, cy));
            }
        });
    }

    pub fn fill_shape(
        &mut self,
        map: &Map,
        clip: &IRect,
        fill: &Shape,
        fill_paint: &Paint,
        ring: Option<(&Shape, f32, &Paint)>,
    ) {
        if !map.is_axis_aligned() {
            return self.fill_shape_rotated(map, clip, fill, fill_paint, ring);
        }
        let k = map.scale();
        let place = |s: &Shape| Shape::new(map.rect(&s.rect), s.radius.map(|r| r * k));
        let fill = place(fill);
        let ring = ring.map(|(s, w, p)| (place(s), w * k * 0.5, p));
        if ring.is_none() && fill.radius == [0.; 4] && fill.rect.is_aligned() {
            return self.fill_rect(&fill.rect.round(), clip, fill_paint);
        }
        let outer = match &ring {
            Some((s, half, _)) => {
                let o = s.rect.inset(-half);
                FRect {
                    x0: o.x0.min(fill.rect.x0),
                    y0: o.y0.min(fill.rect.y0),
                    x1: o.x1.max(fill.rect.x1),
                    y1: o.y1.max(fill.rect.y1),
                }
            }
            None => fill.rect,
        };
        let thin = fill.thinness();
        let ring_edge = ring.as_ref().map_or(0., |(_, half, _)| 2. * half);
        let bounds = outer.round_out().intersect(clip);
        self.each_line(&bounds, |x0, y, line| {
            let cy = y as f32 + 0.5;
            let base = fill_paint.row_color(cy);
            let ring_base = ring.as_ref().and_then(|(_, _, p)| p.row_color(cy));
            let color = |cx: f32| {
                let c = base.unwrap_or_else(|| fill_paint.at(cx, cy));
                let mut s = scale(c, coverage(fill.distance(cx, cy), thin));
                if let Some((shape, half, paint)) = &ring {
                    let c = ring_base.unwrap_or_else(|| paint.at(cx, cy));
                    let near = shape.distance(cx, cy).abs() - half;
                    s = over(s, scale(c, coverage(near, (2. * half).min(1.))));
                }
                s
            };
            let (mut left, mut right) = fill.edge(cy);
            if let Some((shape, half, _)) = &ring {
                let (l, r) = shape.edge(cy);
                left = left.max(if l > 0. { l + half } else { 0. });
                right = right.max(if r > 0. { r + half } else { 0. });
            }
            let len = line.len() as i32;
            let a = ((outer.x0 + left.max(ring_edge) + 1.).ceil() as i32 - x0).clamp(0, len);
            let b = ((outer.x1 - right.max(ring_edge) - 1.).floor() as i32 - x0).clamp(a, len);
            let (a, b) = (a as usize, b as usize);
            let flat = base.is_some() && (ring.is_none() || ring_base.is_some());
            let mut edge = |from: usize, to: usize| {
                for i in from..to {
                    let s = color((x0 + i as i32) as f32 + 0.5);
                    if s != 0 {
                        line[i] = over(line[i], s);
                    }
                }
            };
            edge(0, a);
            edge(b, len as usize);
            if a < b {
                if flat {
                    blend_solid(&mut line[a..b], color((x0 + a as i32) as f32 + 0.5));
                } else {
                    edge(a, b);
                }
            }
        });
    }

    fn fill_shape_rotated(
        &mut self,
        map: &Map,
        clip: &IRect,
        fill: &Shape,
        fill_paint: &Paint,
        ring: Option<(&Shape, f32, &Paint)>,
    ) {
        let Some(inverse) = map.inverse() else { return };
        let k = map.scale();
        let outer = ring.as_ref().map_or(fill.rect, |(s, w, _)| s.grow(w * 0.5).rect);
        let bounds = map.rect(&outer).inset(-1.).round_out().intersect(clip);
        self.each_line(&bounds, |x0, y, line| {
            for (i, d) in line.iter_mut().enumerate() {
                let (cx, cy) = ((x0 + i as i32) as f32 + 0.5, y as f32 + 0.5);
                let (x, y) = inverse.apply(cx, cy);
                let mut s = scale(fill_paint.at(cx, cy), coverage(fill.distance(x, y) * k, 1.));
                if let Some((shape, w, paint)) = &ring {
                    let near = (shape.distance(x, y).abs() - w * 0.5) * k;
                    s = over(s, scale(paint.at(cx, cy), coverage(near, 1.)));
                }
                if s != 0 {
                    *d = over(*d, s);
                }
            }
        });
    }

    pub fn draw_mask(&mut self, x: i32, y: i32, mask: &[u8], stride: usize, size: (i32, i32), clip: &IRect, color: u32) {
        let bounds = IRect::new(x, y, x + size.0, y + size.1).intersect(clip);
        self.each_line(&bounds, |x0, ly, line| {
            let row = &mask[(ly - y) as usize * stride + (x0 - x) as usize..][..line.len()];
            if line.len() >= 24 {
                return mask_row(line, row, color);
            }
            for (d, m) in line.iter_mut().zip(row) {
                if *m != 0 {
                    *d = over(*d, scale(color, *m as u32));
                }
            }
        });
    }

    pub fn draw_texture(
        &mut self,
        map: &Map,
        clip: &IRect,
        dst: &FRect,
        tex: &Texture,
        alpha: u32,
        tint: Option<u32>,
    ) {
        if tex.width == 0 || tex.height == 0 || dst.x1 <= dst.x0 || dst.y1 <= dst.y0 || alpha == 0 {
            return;
        }
        if !map.is_axis_aligned() {
            return self.draw_texture_rotated(map, clip, dst, tex, alpha, tint);
        }
        let mut target = map.rect(dst);
        let bounds = target.round_out();
        let translation = map.is_translation();
        if translation {
            let (dx, dy) = (
                (target.x0 + 0.5).floor() - target.x0,
                (target.y0 + 0.5).floor() - target.y0,
            );
            target = FRect {
                x0: target.x0 + dx,
                y0: target.y0 + dy,
                x1: target.x1 + dx,
                y1: target.y1 + dy,
            };
        }
        let (tw, th) = (target.x1 - target.x0, target.y1 - target.y0);
        let exact = translation
            && (tw - tex.width as f32).abs() < 0.02
            && (th - tex.height as f32).abs() < 0.02;
        let opaque = tex.format == TexturePixelFormat::Rgb && tint.is_none();
        let (step_x, step_y) = (tex.width as f32 / tw, tex.height as f32 / th);
        let bounds = bounds.intersect(&target.round_out()).intersect(clip);
        let mut scratch_rows = core::mem::take(&mut self.scratch.rows);
        let mut row = core::mem::take(&mut self.scratch.row);
        let mut columns = core::mem::take(&mut self.scratch.columns);
        let edge = |lo: f32, hi: f32, p: i32| {
            ((hi.min((p + 1) as f32) - lo.max(p as f32)).clamp(0., 1.) * 255. + 0.5) as u32
        };
        for r in self.visible(&bounds) {
            columns.clear();
            columns.extend((r.x0..r.x1).map(|x| {
                if exact {
                    return (((x - target.x0 as i32).max(0) as u32).min(tex.width as u32 - 1), 0);
                }
                let u = ((x as f32 + 0.5 - target.x0) * step_x - 0.5).clamp(0., (tex.width - 1) as f32);
                (u as u32, ((u - u.floor()) * 256.) as u32)
            }));
            let left = edge(target.x0, target.x1, r.x0);
            let right = edge(target.x0, target.x1, r.x1 - 1);
            let mut tags = [usize::MAX; 2];
            for y in r.y0..r.y1 {
                let v = if exact {
                    ((y - target.y0 as i32).max(0) as f32).min((tex.height - 1) as f32)
                } else {
                    ((y as f32 + 0.5 - target.y0) * step_y - 0.5).clamp(0., (tex.height - 1) as f32)
                };
                let (top, f) = (v as usize, ((v - v.floor()) * 256.) as u32);
                let bottom = (top + 1).min(tex.height - 1);
                if tags[0] != top {
                    if tags[1] == top {
                        scratch_rows.swap(0, 1);
                        tags.swap(0, 1);
                    } else {
                        tex.sample_row(top, &columns, &mut scratch_rows[0]);
                        tags[0] = top;
                    }
                }
                let single = f == 0 || bottom == top;
                if !single {
                    if tags[1] != bottom {
                        tex.sample_row(bottom, &columns, &mut scratch_rows[1]);
                        tags[1] = bottom;
                    }
                    row.resize(columns.len(), 0);
                    mix_row(&mut row, &scratch_rows[0], &scratch_rows[1], f);
                }
                if let Some(color) = tint {
                    if single {
                        row.clear();
                        row.extend_from_slice(&scratch_rows[0]);
                    }
                    tint_row(&mut row, color);
                }
                let source: &[u32] = if single && tint.is_none() { &scratch_rows[0] } else { &row };
                let line = unsafe { &mut *Self::line(self.data, self.stride, y, &r) };
                let a = scale(edge(target.y0, target.y1, y), alpha);
                let last = line.len() - 1;
                let ends = (line[0], line[last]);
                if a == 255 && opaque {
                    line.copy_from_slice(source);
                } else if a == 255 {
                    over_row(line, source);
                } else {
                    over_row_alpha(line, source, a);
                }
                if left < 255 {
                    line[0] = lerp(ends.0, line[0], left);
                }
                if right < 255 && last > 0 {
                    line[last] = lerp(ends.1, line[last], right);
                }
            }
        }
        self.scratch.rows = scratch_rows;
        self.scratch.row = row;
        self.scratch.columns = columns;
    }

    fn draw_texture_rotated(&mut self, map: &Map, clip: &IRect, dst: &FRect, tex: &Texture, alpha: u32, tint: Option<u32>) {
        let Some(inverse) = map.inverse() else { return };
        let k = map.scale();
        let shape = Shape::new(*dst, [0.; 4]);
        let step_x = tex.width as f32 / (dst.x1 - dst.x0);
        let step_y = tex.height as f32 / (dst.y1 - dst.y0);
        let bounds = map.rect(dst).inset(-1.).round_out().intersect(clip);
        self.each_line(&bounds, |x0, y, line| {
            for (i, d) in line.iter_mut().enumerate() {
                let (x, y) = inverse.apply((x0 + i as i32) as f32 + 0.5, y as f32 + 0.5);
                let c = coverage(shape.distance(x, y) * k, 1.);
                if c == 0 {
                    continue;
                }
                let mut s = tex.sample((x - dst.x0) * step_x - 0.5, (y - dst.y0) * step_y - 0.5);
                if let Some(color) = tint {
                    s = scale(color, s >> 24);
                }
                *d = over(*d, scale(s, scale(c, alpha)));
            }
        });
    }

    fn push_layer(&mut self, kind: LayerKind, bounds: &[IRect]) {
        let mut rects = Vec::new();
        for b in bounds {
            rects.extend(self.visible(b));
        }
        let start = self.scratch.saved.len();
        for r in &rects {
            for y in r.y0..r.y1 {
                let from = y as usize * self.stride + r.x0 as usize;
                self.scratch.saved.extend_from_slice(&self.data[from..from + r.width()]);
            }
        }
        self.scratch.layered = true;
        self.scratch.layers.push(Layer { kind, rects, start });
    }

    pub fn begin_opacity(&mut self, bounds: &IRect, opacity: f32) {
        self.push_layer(LayerKind::Opacity((opacity * 255. + 0.5) as u32), &[*bounds]);
    }

    pub fn begin_rounded_clip(&mut self, shape: Shape, clip: &IRect) {
        let o = shape.rect.round_out();
        let [tl, tr, br, bl] = shape.radius.map(|r| r.ceil() as i32 + 1);
        let limit = |a: i32, b: i32, size: i32| if a + b > size { (size / 2, size - size / 2) } else { (a, b) };
        let (w, h) = (o.x1 - o.x0, o.y1 - o.y0);
        let (top, bottom) = limit(tl.max(tr), bl.max(br), h);
        let (left, right) = limit(tl.max(bl), tr.max(br), w);
        let mut rects = Vec::with_capacity(8);
        let (y1, y2, x1, x2) = (o.y0 + top, o.y1 - bottom, o.x0 + left, o.x1 - right);
        rects.push(IRect::new(o.x0, o.y0, x1, y1));
        rects.push(IRect::new(x2, o.y0, o.x1, y1));
        rects.push(IRect::new(o.x0, y2, x1, o.y1));
        rects.push(IRect::new(x2, y2, o.x1, o.y1));
        if !shape.rect.is_aligned() {
            rects.push(IRect::new(x1, o.y0, x2, (o.y0 + 1).min(y1)));
            rects.push(IRect::new(x1, (o.y1 - 1).max(y2), x2, o.y1));
            rects.push(IRect::new(o.x0, y1, (o.x0 + 1).min(x1), y2));
            rects.push(IRect::new((o.x1 - 1).max(x2), y1, o.x1, y2));
        }
        for r in &mut rects {
            *r = r.intersect(clip);
        }
        rects.retain(|r| !r.is_empty());
        self.push_layer(LayerKind::Rounded(shape), &rects);
    }

    pub fn end_layer(&mut self) {
        let Some(layer) = self.scratch.layers.pop() else { return };
        let mut at = layer.start;
        for r in &layer.rects {
            for y in r.y0..r.y1 {
                let saved = &self.scratch.saved[at..at + r.width()];
                at += r.width();
                let line = unsafe { &mut *Self::line(self.data, self.stride, y, r) };
                match &layer.kind {
                    LayerKind::Opacity(a) => lerp_row(line, saved, *a),
                    LayerKind::Rounded(shape) => {
                        for (i, (d, s)) in line.iter_mut().zip(saved).enumerate() {
                            let c = coverage(shape.distance((r.x0 + i as i32) as f32 + 0.5, y as f32 + 0.5), 1.);
                            if c < 255 {
                                *d = lerp(*s, *d, c);
                            }
                        }
                    }
                }
            }
        }
        self.scratch.saved.truncate(layer.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas_test(size: usize, back: u32, f: impl FnOnce(&mut Canvas)) -> Vec<u32> {
        let mut data = alloc::vec![back; size * size];
        let mut scratch = Scratch::default();
        scratch.rects = alloc::vec![IRect::new(0, 0, size as i32, size as i32)];
        f(&mut Canvas { data: &mut data, stride: size, scratch: &mut scratch });
        data
    }

    const ONE: Map = Map { a: 1., b: 0., c: 0., d: 1., tx: 0., ty: 0. };

    #[test]
    fn math_is_exact_at_the_ends() {
        for c in [0u32, 0xff12_3456, 0xffff_ffff, 0xff80_0001] {
            assert_eq!(scale(c, 255), c);
            assert_eq!(scale(c, 0), 0);
            assert_eq!(over(0xff65_4321, c), if c == 0 { 0xff65_4321 } else { c });
            for a in 0..=255 {
                assert_eq!(lerp(c, c, a), c);
            }
            for f in 0..=256 {
                assert_eq!(mix256(c, c, f), c);
            }
        }
        assert_eq!(mix256(0xff00_0000, 0xffff_ffff, 128), 0xff7f_7f7f);
    }

    #[test]
    fn fast_gradients_match_the_exact_ones() {
        let lut: Vec<u32> = (0..256u32).map(|i| premultiply(Color::from_argb_u8(255, i as u8, 255 - i as u8, 9))).collect();
        for (x, y, c) in [(0.004, 0.001, 0.), (-0.009, 0.002, 1.1), (0.0003, 0.007, -0.2)] {
            let paint = Paint::Linear { lut: lut.clone(), x, y, c };
            let data = canvas_test(200, 0xff00_0000, |canvas| {
                let all = IRect::new(0, 0, 200, 200);
                canvas.fill_rect(&all, &all, &paint);
            });
            for (i, p) in data.iter().enumerate() {
                let q = paint.at((i % 200) as f32 + 0.5, (i / 200) as f32 + 0.5);
                for k in [0, 8, 16, 24] {
                    assert!((p >> k & 255).abs_diff(q >> k & 255) <= 1);
                }
            }
        }
    }

    #[test]
    fn translucent_fill_keeps_the_target_opaque() {
        for a in 0..=255u8 {
            let c = premultiply(Color::from_argb_u8(a, 200, 100, 50));
            assert_eq!(over(0xff20_4060, c) >> 24, 255);
        }
    }

    #[test]
    fn rounded_shapes_are_symmetric_and_solid_inside() {
        let clip = IRect::new(0, 0, 40, 40);
        let shape = Shape::new(FRect::new(2., 2., 36., 36.), [10.; 4]);
        let out = canvas_test(40, 0xff00_0000, |c| {
            c.fill_shape(&ONE, &clip, &shape, &Paint::Solid(0xffff_ffff), None)
        });
        for y in 0..40 {
            for x in 0..40 {
                assert_eq!(out[y * 40 + x], out[y * 40 + 39 - x]);
                assert_eq!(out[y * 40 + x], out[(39 - y) * 40 + x]);
            }
        }
        assert_eq!(out[20 * 40 + 20], 0xffff_ffff);
        assert_eq!(out[2 * 40 + 2], 0xff00_0000);
        assert_eq!(out[2 * 40 + 20], 0xffff_ffff);
    }

    #[test]
    fn a_wide_border_is_drawn_at_its_real_width() {
        let clip = IRect::new(0, 0, 40, 40);
        let ring = Shape::new(FRect::new(2.75, 2.75, 34.5, 34.5), [9.; 4]);
        let out = canvas_test(40, 0xff00_0000, |c| {
            let fill = Shape::new(FRect::new(2., 2., 36., 36.), [10.; 4]);
            c.fill_shape(&ONE, &clip, &fill, &Paint::Solid(0), Some((&ring, 1.5, &Paint::Solid(0xffff_ffff))))
        });
        let row: u32 = (0..20).map(|x| out[20 * 40 + x] & 255).sum();
        assert!((row as f32 / 255. - 1.5).abs() < 0.02, "{row}");
    }

    #[test]
    fn textures_copy_exactly_at_their_own_size() {
        let data: Vec<u8> = (0..16 * 16 * 3).map(|v| (v * 7 % 251) as u8).collect();
        let tex = Texture { data: &data, format: TexturePixelFormat::Rgb, stride: 48, width: 16, height: 16 };
        let clip = IRect::new(0, 0, 20, 20);
        let out = canvas_test(20, 0, |c| {
            c.draw_texture(&Map { tx: 1.8, ty: 2.2, ..ONE }, &clip, &FRect::new(0., 0., 16., 16.), &tex, 255, None)
        });
        for y in 0..16 {
            for x in 0..16 {
                assert_eq!(out[(y + 2) * 20 + x + 2], tex.fetch(x, y));
            }
        }
        assert_eq!(out[2 * 20 + 1], 0);
    }

    #[test]
    fn scaled_textures_stay_flat_and_inside_their_edges() {
        let data = alloc::vec![200u8; 10 * 10 * 3];
        let tex = Texture { data: &data, format: TexturePixelFormat::Rgb, stride: 30, width: 10, height: 10 };
        for (k, angle) in [(0.5f32, 0f32), (1.37, 0.), (3., 0.), (1.37, 0.6)] {
            let (s, c) = angle.sin_cos();
            let map = Map { a: k * c, b: k * s, c: -k * s, d: k * c, tx: 20.3 - 5. * k * (c - s), ty: 20.6 - 5. * k * (s + c) };
            let out = canvas_test(40, 0xff00_0000, |cv| {
                cv.draw_texture(&map, &IRect::new(0, 0, 40, 40), &FRect::new(0., 0., 10., 10.), &tex, 255, None)
            });
            assert_eq!(out[20 * 40 + 20], 0xffc8_c8c8);
            let area: f32 = out.iter().map(|p| (p & 255) as f32 / 200.).sum();
            assert!((area - (10. * k) * (10. * k)).abs() < 0.03 * area + 1., "{k} {angle} {area}");
        }
    }

    #[test]
    fn layers_fade_a_group_as_one_picture() {
        let clip = IRect::new(0, 0, 8, 8);
        let out = canvas_test(8, 0xff00_0000, |c| {
            c.begin_opacity(&clip, 0.5);
            c.fill_rect(&clip, &clip, &Paint::Solid(0xff00_00ff));
            c.fill_rect(&clip, &clip, &Paint::Solid(0xffff_ffff));
            c.end_layer();
        });
        assert!(out.iter().all(|p| *p == 0xff80_8080));
    }

    #[test]
    fn rounded_clip_matches_a_rounded_fill() {
        let clip = IRect::new(0, 0, 40, 40);
        for off in [0., 0.4] {
            let shape = Shape::new(FRect::new(2. + off, 3., 33., 31.), [12., 4., 9., 0.]);
            let clipped = canvas_test(40, 0xff10_2030, |c| {
                c.begin_rounded_clip(shape, &clip);
                c.fill_rect(&shape.rect.round_out(), &clip, &Paint::Solid(0xffff_ffff));
                c.end_layer();
            });
            let filled = canvas_test(40, 0xff10_2030, |c| {
                c.fill_shape(&ONE, &clip, &shape, &Paint::Solid(0xffff_ffff), None)
            });
            for (a, b) in clipped.iter().zip(&filled) {
                assert!(((a & 255) as i32 - (b & 255) as i32).abs() <= 1);
            }
        }
    }
}
