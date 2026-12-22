// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! Pure-Rust aperture bokeh blur rendering engine for `mos_散景` (`mos.bokeh`).
//!
//! This module is intentionally decoupled from protocol, JSON, I/O, and localization code so it
//! can be migrated directly into `storytold/craft-extensions` or a WebAssembly build.

use std::f32::consts::PI;

/// Maximum padding requested in layer pixels (scaled by `frame.scale` and capped by protocol limit).
pub const MAX_PADDING: f64 = 256.0;
const PROTOCOL_MAX_PADDING: f64 = 4096.0;

/// Quality presets matching the `quality` popup parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Fast = 0,
    Medium = 1,
    High = 2,
}

impl Quality {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::Fast,
            2 => Self::High,
            _ => Self::Medium,
        }
    }

    /// Target maximum effective geometric kernel radius (in downsampled pixels).
    fn target_kernel_radius(self) -> f32 {
        match self {
            Self::Fast => 7.0,
            Self::Medium => 12.0,
            Self::High => 18.0,
        }
    }

    /// Number of blurred radius levels used when a variable focus mask is active.
    fn mask_levels(self) -> usize {
        match self {
            Self::Fast => 3,
            Self::Medium => 4,
            Self::High => 5,
        }
    }
}

/// Typed effect parameters in layer units.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Blur radius in layer pixels (`0..=256`).
    pub radius: f32,
    /// Number of iris blades (`0..=12`; `< 3` renders a circular aperture).
    pub iris_blades: i32,
    /// Polygon edge curvature toward a circle (`0..=100` percent).
    pub iris_roundness: f32,
    /// Iris rotation in degrees.
    pub iris_rotation: f32,
    /// Anamorphic bokeh stretch (`0.25..=4.0`; `> 1` stretches horizontally).
    pub aspect_ratio: f32,
    /// Optical spherical-aberration bright rim intensity (`0..=100` percent).
    pub ring_edge: f32,
    /// Specular highlight boost luminance threshold (`0..=100` percent).
    pub highlight_threshold: f32,
    /// Specular highlight boost gain (`0..=500` percent).
    pub highlight_gain: f32,
    /// Adaptive sampling quality preset.
    pub quality: Quality,
    /// Optional focus mask layer id (`< 0` = unbound).
    pub mask_layer: i64,
    /// Invert focus mask luminance (`false`: bright = blur, dark = sharp).
    pub invert_mask: bool,
    /// Dry/wet mix (`0..=100` percent; `0` is bit-exact identity).
    pub mix: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            radius: 16.0,
            iris_blades: 6,
            iris_roundness: 15.0,
            iris_rotation: 0.0,
            aspect_ratio: 1.0,
            ring_edge: 0.0,
            highlight_threshold: 80.0,
            highlight_gain: 100.0,
            quality: Quality::Medium,
            mask_layer: -1,
            invert_mask: false,
            mix: 100.0,
        }
    }
}

/// Layer image returned by a host callback (premultiplied RGBA `f32`).
#[derive(Clone, Debug)]
pub struct LayerImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<f32>,
}

/// Computes required transparent buffer padding on each side for a given render scale.
pub fn padding(params: &Params, scale: f64) -> u32 {
    if !params.mix.is_finite() || params.mix <= 0.0 {
        return 0;
    }
    if !params.radius.is_finite() || params.radius <= 0.0 {
        return 0;
    }
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let aspect = finite_clamp(params.aspect_ratio, 1.0, 0.25, 4.0) as f64;
    let sx = aspect.sqrt();
    let sy = 1.0 / sx;
    let radius = finite_clamp(params.radius, 0.0, 0.0, MAX_PADDING as f32) as f64;
    let major = radius * sx.max(sy) + 2.0;
    let cap = (MAX_PADDING * s).ceil().min(PROTOCOL_MAX_PADDING);
    (major * s).ceil().clamp(0.0, cap) as u32
}

/// Renders aperture bokeh blur in place onto a premultiplied RGBA `f32` buffer.
///
/// `fetch_layer` is invoked only when `params.mask_layer >= 0`, `params.radius > 0`, and
/// `params.mix > 0`. Returning `None` cleanly falls back to uniform blur.
pub fn render<F>(
    px: &mut [f32],
    w: usize,
    h: usize,
    scale: f64,
    params: &Params,
    mut fetch_layer: F,
) -> Result<(), String>
where
    F: FnMut(&str) -> Option<LayerImage>,
{
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "frame dimensions overflow".to_string())?;
    if px.len() < expected {
        return Err(format!(
            "pixel buffer too small: got {}, expected {expected}",
            px.len()
        ));
    }
    if w == 0 || h == 0 {
        return Ok(());
    }

    let mix = finite_clamp(params.mix, 100.0, 0.0, 100.0) * 0.01;
    let radius_layer = finite_clamp(params.radius, 0.0, 0.0, MAX_PADDING as f32);
    if mix <= 0.0 || radius_layer <= 0.0 {
        return Ok(());
    }

    let s = if scale.is_finite() && scale > 0.0 {
        scale as f32
    } else {
        1.0
    };
    let aspect = finite_clamp(params.aspect_ratio, 1.0, 0.25, 4.0);
    let (rx_full, ry_full) = effective_radii(radius_layer * s, aspect, (MAX_PADDING as f32) * s);
    if rx_full < 0.2 && ry_full < 0.2 {
        return Ok(());
    }

    let blades = params.iris_blades.clamp(0, 12);
    let roundness = finite_clamp(params.iris_roundness, 0.0, 0.0, 100.0);
    let rotation_deg = if params.iris_rotation.is_finite() {
        params.iris_rotation
    } else {
        0.0
    };
    let ring_edge = finite_clamp(params.ring_edge, 0.0, 0.0, 100.0);
    let hi_thresh = finite_clamp(params.highlight_threshold, 80.0, 0.0, 100.0) * 0.01;
    let hi_gain = finite_clamp(params.highlight_gain, 100.0, 0.0, 500.0) * 0.01;

    // Fetch optional focus mask before allocating blur buffers.
    let mask_img = if params.mask_layer >= 0 {
        fetch_layer("mask_layer")
    } else {
        None
    };

    // Sanitize original frame and retain only when dry/wet mix or variable mask needs it.
    let orig = sanitize_frame(&px[..expected]);

    let mask_data = mask_img
        .as_ref()
        .filter(|m| m.width > 0 && m.height > 0 && m.pixels.len() >= m.width * m.height * 4)
        .map(|m| build_focus_mask(m, w, h, params.invert_mask));

    let shape = ApertureShape {
        blades,
        roundness,
        rotation_deg,
        ring_edge,
    };

    // Build pre-boosted working image once so specular highlights spread consistently.
    let work = build_boosted_source(&orig, hi_thresh, hi_gain);

    match mask_data {
        Some((mask, min_m, max_m)) if max_m - min_m > 1e-4 => {
            if max_m <= 1e-5 {
                write_mixed(px, &orig, &orig, mix);
                return Ok(());
            }
            if min_m >= 1.0 - 1e-5 {
                let level = render_level(&work, w, h, rx_full, ry_full, shape, params.quality);
                write_mixed_from_level(px, &orig, &level, w, h, mix);
                return Ok(());
            }
            let n_levels = params.quality.mask_levels();
            let mut levels = Vec::with_capacity(n_levels);
            for li in 1..=n_levels {
                let frac = li as f32 / n_levels as f32;
                levels.push(render_level(
                    &work,
                    w,
                    h,
                    rx_full * frac,
                    ry_full * frac,
                    shape,
                    params.quality,
                ));
            }
            write_masked_composite(px, &orig, &levels, &mask, w, h, mix);
        }
        Some((_, _, max_m)) if max_m <= 1e-5 => {
            // Entire mask is strictly 0 (all in-focus).
            write_mixed(px, &orig, &orig, mix);
        }
        _ => {
            let level = render_level(&work, w, h, rx_full, ry_full, shape, params.quality);
            write_mixed_from_level(px, &orig, &level, w, h, mix);
        }
    }

    Ok(())
}

#[derive(Clone, Copy)]
struct ApertureShape {
    blades: i32,
    roundness: f32,
    rotation_deg: f32,
    ring_edge: f32,
}

struct LevelBuffer {
    w: usize,
    h: usize,
    scale_div: usize,
    px: Vec<f32>,
}

struct KernelRow {
    dy: i32,
    dx_start: i32,
    weights: Vec<f32>,
}

struct Kernel {
    rows: Vec<KernelRow>,
}

#[inline]
fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[inline]
fn finite_clamp(v: f32, fallback: f32, lo: f32, hi: f32) -> f32 {
    let x = if v.is_finite() { v } else { fallback };
    x.clamp(lo, hi)
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn soft_excess(lum: f32, threshold: f32, knee: f32) -> f32 {
    let t = (lum - threshold + knee).clamp(0.0, 2.0 * knee);
    let soft = (t * t) / (4.0 * knee + 1e-6);
    (lum - threshold).max(soft).max(0.0)
}

/// Area-preserving anamorphic radii `(rx, ry)` clamped uniformly inside `max_axis`.
fn effective_radii(radius_px: f32, aspect: f32, max_axis: f32) -> (f32, f32) {
    let sx = aspect.sqrt();
    let sy = 1.0 / sx;
    let mut rx = radius_px * sx;
    let mut ry = radius_px * sy;
    let major = rx.max(ry);
    if max_axis > 0.0 && major > max_axis {
        let k = max_axis / major;
        rx *= k;
        ry *= k;
    }
    (rx.max(0.0), ry.max(0.0))
}

fn sanitize_frame(src: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0f32; src.len()];
    for (dst, s) in out.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let a = finite_or_zero(s[3]).clamp(0.0, 1.0);
        if a <= 1e-6 {
            dst[0] = 0.0;
            dst[1] = 0.0;
            dst[2] = 0.0;
            dst[3] = 0.0;
        } else {
            dst[0] = finite_or_zero(s[0]).max(0.0);
            dst[1] = finite_or_zero(s[1]).max(0.0);
            dst[2] = finite_or_zero(s[2]).max(0.0);
            dst[3] = a;
        }
    }
    out
}

fn build_boosted_source(orig: &[f32], threshold: f32, gain: f32) -> Vec<f32> {
    if gain <= 0.0 {
        return orig.to_vec();
    }
    let knee = 0.05_f32;
    let span = (1.0 - threshold).max(0.2);
    let mut out = vec![0.0f32; orig.len()];
    for (dst, s) in out.chunks_exact_mut(4).zip(orig.chunks_exact(4)) {
        let a = s[3];
        if a <= 1e-6 {
            continue;
        }
        let inv_a = 1.0 / a;
        let lum = 0.2126 * (s[0] * inv_a) + 0.7152 * (s[1] * inv_a) + 0.0722 * (s[2] * inv_a);
        let excess = soft_excess(lum, threshold, knee);
        let boost = if excess > 0.0 {
            let norm_ex = (excess / span).min(4.0);
            1.0 + gain * norm_ex
        } else {
            1.0
        };
        dst[0] = finite_or_zero(s[0] * boost);
        dst[1] = finite_or_zero(s[1] * boost);
        dst[2] = finite_or_zero(s[2] * boost);
        dst[3] = a;
    }
    out
}

/// Evaluates normalized aperture boundary radius at polar angle `angle` (circumradius = 1.0).
#[inline]
fn aperture_radius(angle: f32, blades: i32, roundness: f32) -> f32 {
    if blades < 3 {
        return 1.0;
    }
    let n = blades.clamp(3, 12) as f32;
    let sector = PI / n;
    let full = 2.0 * sector;
    let local = (angle + sector).rem_euclid(full) - sector;
    let r_poly = sector.cos() / local.cos().max(1e-5);
    let round = (roundness * 0.01).clamp(0.0, 1.0);
    r_poly + (1.0 - r_poly) * round
}

fn build_kernel(rx: f32, ry: f32, shape: ApertureShape) -> Kernel {
    if rx < 0.25 && ry < 0.25 {
        return Kernel {
            rows: vec![KernelRow {
                dy: 0,
                dx_start: 0,
                weights: vec![1.0],
            }],
        };
    }

    let hx = (rx + 1.0).ceil() as i32;
    let hy = (ry + 1.0).ceil() as i32;
    let sx = rx.max(0.25);
    let sy = ry.max(0.25);
    let inv_rot = -shape.rotation_deg.to_radians();
    let cos_r = inv_rot.cos();
    let sin_r = inv_rot.sin();
    let ring = (shape.ring_edge * 0.01).clamp(0.0, 1.0);

    // 3x3 supersampling on small kernels, 2x2 on larger ones for crisp anti-aliased polygon edges.
    let ss = if rx.min(ry) < 5.0 { 3 } else { 2 };
    let inv_ss = 1.0 / (ss * ss) as f32;
    let aa = (0.5 / rx.min(ry).max(1.5)).clamp(0.03, 0.22);

    let mut rows = Vec::with_capacity((2 * hy + 1) as usize);
    let mut sum_w = 0.0_f64;
    let mut max_w = 0.0_f32;
    let mut raw_rows: Vec<(i32, i32, Vec<f32>)> = Vec::with_capacity((2 * hy + 1) as usize);

    for dy in -hy..=hy {
        let mut line = Vec::with_capacity((2 * hx + 1) as usize);
        let mut first: Option<usize> = None;
        let mut last: usize = 0;

        for dx in -hx..=hx {
            let mut acc = 0.0_f32;
            for sy_i in 0..ss {
                let oy = dy as f32 + ((sy_i as f32 + 0.5) / ss as f32 - 0.5);
                let uy = oy / sy;
                for sx_i in 0..ss {
                    let ox = dx as f32 + ((sx_i as f32 + 0.5) / ss as f32 - 0.5);
                    let ux = ox / sx;
                    let bx = ux * cos_r - uy * sin_r;
                    let by = ux * sin_r + uy * cos_r;
                    let rho = (bx * bx + by * by).sqrt();
                    let r_edge = aperture_radius(by.atan2(bx), shape.blades, shape.roundness);
                    let u = rho / r_edge;
                    let cov = smoothstep(1.0 + aa * 0.5, 1.0 - aa * 0.5, u);
                    if cov > 0.0 {
                        let rim_pos = ((u - 0.52) / 0.45).clamp(0.0, 1.0);
                        let rim_profile = rim_pos * rim_pos * rim_pos;
                        acc += cov * ((1.0 - 0.72 * ring) + 2.8 * ring * rim_profile);
                    }
                }
            }
            let w = acc * inv_ss;
            let idx = (dx + hx) as usize;
            if w > 1e-5 {
                if first.is_none() {
                    first = Some(idx);
                }
                last = idx;
                if w > max_w {
                    max_w = w;
                }
            }
            line.push(w);
        }

        if let Some(f) = first {
            let slice = line[f..=last].to_vec();
            for &w in &slice {
                sum_w += w as f64;
            }
            raw_rows.push((dy, f as i32 - hx, slice));
        }
    }

    if sum_w <= 1e-12 || raw_rows.is_empty() {
        return Kernel {
            rows: vec![KernelRow {
                dy: 0,
                dx_start: 0,
                weights: vec![1.0],
            }],
        };
    }

    let thresh = max_w * 1e-4;
    let mut kept_sum = 0.0_f64;
    for (_, _, weights) in &mut raw_rows {
        for w in weights.iter_mut() {
            if *w < thresh {
                *w = 0.0;
            } else {
                kept_sum += *w as f64;
            }
        }
    }
    let inv_sum = if kept_sum > 1e-12 {
        (1.0 / kept_sum) as f32
    } else {
        (1.0 / sum_w) as f32
    };

    for (dy, dx_start, mut weights) in raw_rows {
        let first = weights.iter().position(|&w| w > 0.0);
        let last = weights.iter().rposition(|&w| w > 0.0);
        if let (Some(f), Some(l)) = (first, last) {
            weights = weights[f..=l].iter().map(|&w| w * inv_sum).collect();
            rows.push(KernelRow {
                dy,
                dx_start: dx_start + f as i32,
                weights,
            });
        }
    }

    Kernel { rows }
}

fn downsample_box(src: &[f32], w: usize, h: usize, d: usize) -> (usize, usize, Vec<f32>) {
    if d <= 1 {
        return (w, h, src.to_vec());
    }
    let sw = w.div_ceil(d);
    let sh = h.div_ceil(d);
    let mut out = vec![0.0f32; sw * sh * 4];
    for cy in 0..sh {
        let y0 = cy * d;
        let y1 = (y0 + d).min(h);
        for cx in 0..sw {
            let x0 = cx * d;
            let x1 = (x0 + d).min(w);
            let mut sum = [0.0f32; 4];
            let mut cnt = 0.0f32;
            for y in y0..y1 {
                let row = y * w * 4;
                for x in x0..x1 {
                    let i = row + x * 4;
                    sum[0] += src[i];
                    sum[1] += src[i + 1];
                    sum[2] += src[i + 2];
                    sum[3] += src[i + 3];
                    cnt += 1.0;
                }
            }
            let inv = if cnt > 0.0 { 1.0 / cnt } else { 0.0 };
            let di = (cy * sw + cx) * 4;
            out[di] = sum[0] * inv;
            out[di + 1] = sum[1] * inv;
            out[di + 2] = sum[2] * inv;
            out[di + 3] = sum[3] * inv;
        }
    }
    (sw, sh, out)
}

fn choose_thread_count(rows: usize, taps: usize) -> usize {
    let work = rows.saturating_mul(taps);
    if rows < 32 || work < 16_384 {
        return 1;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 16)
        .min(rows)
}

fn convolve_rows(src: &[f32], w: usize, h: usize, kernel: &Kernel) -> Vec<f32> {
    let mut out = vec![0.0f32; w * h * 4];
    let total_taps: usize = kernel.rows.iter().map(|r| r.weights.len()).sum();
    let threads = choose_thread_count(h, total_taps.saturating_mul(w));
    let row_stride = w * 4;

    if threads <= 1 {
        convolve_band(&mut out, 0, src, w, h, kernel);
    } else {
        let rows_per_thread = h.div_ceil(threads);
        let chunk_elems = rows_per_thread * row_stride;
        std::thread::scope(|scope| {
            for (ti, band) in out.chunks_mut(chunk_elems).enumerate() {
                let y_start = ti * rows_per_thread;
                scope.spawn(move || {
                    convolve_band(band, y_start, src, w, h, kernel);
                });
            }
        });
    }
    out
}

fn convolve_band(dst: &mut [f32], y_start: usize, src: &[f32], w: usize, h: usize, kernel: &Kernel) {
    let row_stride = w * 4;
    let band_rows = dst.len() / row_stride;
    let mut acc = vec![[0.0f32; 4]; w];
    let wi = w as i32;
    let hi = h as i32;

    for ly in 0..band_rows {
        let y = (y_start + ly) as i32;
        acc.fill([0.0; 4]);

        for kr in &kernel.rows {
            let sy = y + kr.dy;
            if sy < 0 || sy >= hi {
                continue;
            }
            let src_row_base = (sy as usize) * row_stride;
            for (idx, &wt) in kr.weights.iter().enumerate() {
                if wt == 0.0 {
                    continue;
                }
                let dx = kr.dx_start + idx as i32;
                let x_lo = (-dx).max(0) as usize;
                let x_hi = (wi - dx).min(wi).max(0) as usize;
                if x_lo >= x_hi {
                    continue;
                }
                let sx_lo = (x_lo as i32 + dx) as usize;
                let src_slice = &src[src_row_base + sx_lo * 4..];
                let dst_slice = &mut acc[x_lo..x_hi];
                for (d, s) in dst_slice.iter_mut().zip(src_slice.chunks_exact(4)) {
                    d[0] += s[0] * wt;
                    d[1] += s[1] * wt;
                    d[2] += s[2] * wt;
                    d[3] += s[3] * wt;
                }
            }
        }

        let dst_row = &mut dst[ly * row_stride..(ly + 1) * row_stride];
        for (d, a) in dst_row.chunks_exact_mut(4).zip(acc.iter()) {
            d[0] = finite_or_zero(a[0]).max(0.0);
            d[1] = finite_or_zero(a[1]).max(0.0);
            d[2] = finite_or_zero(a[2]).max(0.0);
            d[3] = finite_or_zero(a[3]).clamp(0.0, 1.0);
        }
    }
}

fn render_level(
    work: &[f32],
    w: usize,
    h: usize,
    rx: f32,
    ry: f32,
    shape: ApertureShape,
    quality: Quality,
) -> LevelBuffer {
    if rx < 0.25 && ry < 0.25 {
        return LevelBuffer {
            w,
            h,
            scale_div: 1,
            px: work.to_vec(),
        };
    }

    let target_r = quality.target_kernel_radius();
    let geo_r = (rx * ry).sqrt();
    let d = if geo_r <= target_r {
        1
    } else {
        (geo_r / target_r).ceil() as usize
    };
    let d = d.max(1);

    let (sw, sh, small_src) = downsample_box(work, w, h, d);
    let kernel = build_kernel(rx / d as f32, ry / d as f32, shape);
    let px = convolve_rows(&small_src, sw, sh, &kernel);
    LevelBuffer {
        w: sw,
        h: sh,
        scale_div: d,
        px,
    }
}

#[inline]
fn sample_level_bilinear(level: &LevelBuffer, x: usize, y: usize) -> [f32; 4] {
    if level.scale_div <= 1 {
        let i = (y * level.w + x) * 4;
        return [
            level.px[i],
            level.px[i + 1],
            level.px[i + 2],
            level.px[i + 3],
        ];
    }
    let d = level.scale_div as f32;
    let ux = ((x as f32 + 0.5) / d - 0.5).clamp(0.0, (level.w - 1) as f32);
    let uy = ((y as f32 + 0.5) / d - 0.5).clamp(0.0, (level.h - 1) as f32);
    let x0 = ux.floor() as usize;
    let y0 = uy.floor() as usize;
    let x1 = (x0 + 1).min(level.w - 1);
    let y1 = (y0 + 1).min(level.h - 1);
    let fx = ux - x0 as f32;
    let fy = uy - y0 as f32;

    let i00 = (y0 * level.w + x0) * 4;
    let i10 = (y0 * level.w + x1) * 4;
    let i01 = (y1 * level.w + x0) * 4;
    let i11 = (y1 * level.w + x1) * 4;

    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = level.px[i00 + c] + (level.px[i10 + c] - level.px[i00 + c]) * fx;
        let bot = level.px[i01 + c] + (level.px[i11 + c] - level.px[i01 + c]) * fx;
        out[c] = top + (bot - top) * fy;
    }
    out
}

fn build_focus_mask(img: &LayerImage, dw: usize, dh: usize, invert: bool) -> (Vec<f32>, f32, f32) {
    let mut mask = vec![0.0f32; dw * dh];
    let mut min_v = 1.0_f32;
    let mut max_v = 0.0_f32;
    let sw = img.width;
    let sh = img.height;

    for y in 0..dh {
        let sy = if sh == dh {
            y as f32
        } else {
            ((y as f32 + 0.5) * sh as f32 / dh as f32 - 0.5).clamp(0.0, (sh - 1) as f32)
        };
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = sy - y0 as f32;

        for x in 0..dw {
            let sx = if sw == dw {
                x as f32
            } else {
                ((x as f32 + 0.5) * sw as f32 / dw as f32 - 0.5).clamp(0.0, (sw - 1) as f32)
            };
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = sx - x0 as f32;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;

            let mut p = [0.0f32; 4];
            for c in 0..4 {
                let top = finite_or_zero(img.pixels[i00 + c])
                    + (finite_or_zero(img.pixels[i10 + c]) - finite_or_zero(img.pixels[i00 + c]))
                        * fx;
                let bot = finite_or_zero(img.pixels[i01 + c])
                    + (finite_or_zero(img.pixels[i11 + c]) - finite_or_zero(img.pixels[i01 + c]))
                        * fx;
                p[c] = top + (bot - top) * fy;
            }
            let a = p[3].clamp(0.0, 1.0);
            let mut l = if a > 1e-6 {
                (0.2126 * p[0].max(0.0) + 0.7152 * p[1].max(0.0) + 0.0722 * p[2].max(0.0))
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            if invert {
                l = 1.0 - l;
            }
            mask[y * dw + x] = l;
            if l < min_v {
                min_v = l;
            }
            if l > max_v {
                max_v = l;
            }
        }
    }

    (mask, min_v, max_v)
}

fn write_mixed(dst: &mut [f32], orig: &[f32], wet: &[f32], mix: f32) {
    if mix >= 1.0 - 1e-6 {
        dst[..wet.len()].copy_from_slice(wet);
        return;
    }
    let inv = 1.0 - mix;
    for ((d, o), w) in dst
        .chunks_exact_mut(4)
        .zip(orig.chunks_exact(4))
        .zip(wet.chunks_exact(4))
    {
        for c in 0..4 {
            d[c] = finite_or_zero(o[c] * inv + w[c] * mix);
        }
        d[3] = d[3].clamp(0.0, 1.0);
    }
}

fn write_mixed_from_level(
    dst: &mut [f32],
    orig: &[f32],
    level: &LevelBuffer,
    w: usize,
    h: usize,
    mix: f32,
) {
    let row_stride = w * 4;
    let threads = choose_thread_count(h, w * 4);
    let inv = 1.0 - mix;
    let full_wet = mix >= 1.0 - 1e-6;

    let work_band = |dst_band: &mut [f32], orig_band: &[f32], y_start: usize| {
        let rows = dst_band.len() / row_stride;
        for ly in 0..rows {
            let y = y_start + ly;
            let row_off = ly * row_stride;
            for x in 0..w {
                let wet = sample_level_bilinear(level, x, y);
                let i = row_off + x * 4;
                if full_wet {
                    dst_band[i] = finite_or_zero(wet[0]).max(0.0);
                    dst_band[i + 1] = finite_or_zero(wet[1]).max(0.0);
                    dst_band[i + 2] = finite_or_zero(wet[2]).max(0.0);
                    dst_band[i + 3] = finite_or_zero(wet[3]).clamp(0.0, 1.0);
                } else {
                    dst_band[i] = finite_or_zero(orig_band[i] * inv + wet[0] * mix).max(0.0);
                    dst_band[i + 1] =
                        finite_or_zero(orig_band[i + 1] * inv + wet[1] * mix).max(0.0);
                    dst_band[i + 2] =
                        finite_or_zero(orig_band[i + 2] * inv + wet[2] * mix).max(0.0);
                    dst_band[i + 3] =
                        finite_or_zero(orig_band[i + 3] * inv + wet[3] * mix).clamp(0.0, 1.0);
                }
            }
        }
    };

    if threads <= 1 {
        work_band(&mut dst[..h * row_stride], orig, 0);
    } else {
        let rows_per_thread = h.div_ceil(threads);
        let chunk_elems = rows_per_thread * row_stride;
        std::thread::scope(|scope| {
            for (ti, (db, ob)) in dst[..h * row_stride]
                .chunks_mut(chunk_elems)
                .zip(orig.chunks(chunk_elems))
                .enumerate()
            {
                let y_start = ti * rows_per_thread;
                scope.spawn(move || work_band(db, ob, y_start));
            }
        });
    }
}

fn write_masked_composite(
    dst: &mut [f32],
    orig: &[f32],
    levels: &[LevelBuffer],
    mask: &[f32],
    w: usize,
    h: usize,
    mix: f32,
) {
    let n = levels.len();
    let nf = n as f32;
    let inv_mix = 1.0 - mix;
    let full_wet = mix >= 1.0 - 1e-6;
    let row_stride = w * 4;
    let threads = choose_thread_count(h, w * 8);

    let work_band = |dst_band: &mut [f32], orig_band: &[f32], mask_band: &[f32], y_start: usize| {
        let rows = dst_band.len() / row_stride;
        for ly in 0..rows {
            let y = y_start + ly;
            let row_off = ly * row_stride;
            let mask_off = ly * w;
            for x in 0..w {
                let m = mask_band[mask_off + x].clamp(0.0, 1.0);
                let i = row_off + x * 4;
                let o = [
                    orig_band[i],
                    orig_band[i + 1],
                    orig_band[i + 2],
                    orig_band[i + 3],
                ];
                let wet = if m <= 1e-6 {
                    o
                } else {
                    let pos = m * nf;
                    let k = pos.floor() as usize;
                    let t = pos - k as f32;
                    if k >= n {
                        sample_level_bilinear(&levels[n - 1], x, y)
                    } else {
                        let a = if k == 0 {
                            o
                        } else {
                            sample_level_bilinear(&levels[k - 1], x, y)
                        };
                        let b = sample_level_bilinear(&levels[k], x, y);
                        [
                            a[0] + (b[0] - a[0]) * t,
                            a[1] + (b[1] - a[1]) * t,
                            a[2] + (b[2] - a[2]) * t,
                            a[3] + (b[3] - a[3]) * t,
                        ]
                    }
                };
                if full_wet {
                    dst_band[i] = finite_or_zero(wet[0]).max(0.0);
                    dst_band[i + 1] = finite_or_zero(wet[1]).max(0.0);
                    dst_band[i + 2] = finite_or_zero(wet[2]).max(0.0);
                    dst_band[i + 3] = finite_or_zero(wet[3]).clamp(0.0, 1.0);
                } else {
                    dst_band[i] = finite_or_zero(o[0] * inv_mix + wet[0] * mix).max(0.0);
                    dst_band[i + 1] = finite_or_zero(o[1] * inv_mix + wet[1] * mix).max(0.0);
                    dst_band[i + 2] = finite_or_zero(o[2] * inv_mix + wet[2] * mix).max(0.0);
                    dst_band[i + 3] = finite_or_zero(o[3] * inv_mix + wet[3] * mix).clamp(0.0, 1.0);
                }
            }
        }
    };

    if threads <= 1 {
        work_band(&mut dst[..h * row_stride], orig, mask, 0);
    } else {
        let rows_per_thread = h.div_ceil(threads);
        let chunk_px = rows_per_thread * row_stride;
        let chunk_m = rows_per_thread * w;
        std::thread::scope(|scope| {
            for (ti, ((db, ob), mb)) in dst[..h * row_stride]
                .chunks_mut(chunk_px)
                .zip(orig.chunks(chunk_px))
                .zip(mask.chunks(chunk_m))
                .enumerate()
            {
                let y_start = ti * rows_per_thread;
                scope.spawn(move || work_band(db, ob, mb, y_start));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impulse_frame(w: usize, h: usize, cx: usize, cy: usize, val: [f32; 4]) -> Vec<f32> {
        let mut px = vec![0.0f32; w * h * 4];
        let i = (cy * w + cx) * 4;
        px[i..i + 4].copy_from_slice(&val);
        px
    }

    fn solid_frame(w: usize, h: usize, val: [f32; 4]) -> Vec<f32> {
        let mut px = vec![0.0f32; w * h * 4];
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&val);
        }
        px
    }

    #[test]
    fn padding_scales_and_caps() {
        let mut p = Params::default();
        p.radius = 20.0;
        p.aspect_ratio = 1.0;
        assert_eq!(padding(&p, 1.0), 22);
        assert_eq!(padding(&p, 0.5), 11);
        assert_eq!(padding(&p, 2.0), 44);

        p.aspect_ratio = 4.0;
        assert_eq!(padding(&p, 1.0), 42);

        p.radius = 256.0;
        p.aspect_ratio = 4.0;
        assert_eq!(padding(&p, 1.0), 256);
        assert_eq!(padding(&p, 0.5), 128);

        p.mix = 0.0;
        assert_eq!(padding(&p, 1.0), 0);

        p.mix = 100.0;
        p.radius = 0.0;
        assert_eq!(padding(&p, 1.0), 0);
    }

    #[test]
    fn mix_zero_is_bit_exact_identity_and_skips_mask() {
        let orig = impulse_frame(32, 32, 16, 16, [0.9, 0.5, 0.2, 1.0]);
        let mut px = orig.clone();
        let mut called = false;
        let p = Params {
            radius: 12.0,
            mix: 0.0,
            mask_layer: 1,
            ..Params::default()
        };
        render(&mut px, 32, 32, 1.0, &p, |_| {
            called = true;
            None
        })
        .unwrap();
        assert!(!called);
        for (a, b) in px.iter().zip(orig.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn flat_midtones_stay_energy_accurate() {
        let w = 80;
        let h = 80;
        let mid = [0.45f32, 0.32, 0.20, 1.0];
        let mut px = solid_frame(w, h, mid);
        let p = Params {
            radius: 10.0,
            iris_blades: 6,
            iris_roundness: 0.0,
            ring_edge: 80.0,
            highlight_threshold: 75.0,
            highlight_gain: 250.0,
            quality: Quality::High,
            ..Params::default()
        };
        render(&mut px, w, h, 1.0, &p, |_| None).unwrap();
        let c = (40 * w + 40) * 4;
        for ch in 0..4 {
            assert!(
                (px[c + ch] - mid[ch]).abs() < 1e-4,
                "channel {ch}: got {}, expected {}",
                px[c + ch],
                mid[ch]
            );
        }
    }

    #[test]
    fn circle_vs_hexagon_differ() {
        let w = 65;
        let h = 65;
        let mut circ = impulse_frame(w, h, 32, 32, [1.0, 1.0, 1.0, 1.0]);
        let mut hex = circ.clone();
        let p_circ = Params {
            radius: 14.0,
            iris_blades: 0,
            iris_roundness: 0.0,
            highlight_gain: 0.0,
            quality: Quality::High,
            ..Params::default()
        };
        let p_hex = Params {
            iris_blades: 6,
            ..p_circ
        };
        render(&mut circ, w, h, 1.0, &p_circ, |_| None).unwrap();
        render(&mut hex, w, h, 1.0, &p_hex, |_| None).unwrap();

        let mut max_diff = 0.0f32;
        for (a, b) in circ.iter().zip(hex.iter()) {
            max_diff = max_diff.max((a - b).abs());
        }
        assert!(max_diff > 1e-4, "expected distinct circle vs hexagon disc");

        // At rotation 0 deg, aperture_radius places the flat edge midpoint along +X
        // (apothem = 14 * cos(30°) ≈ 12.12) and a vertex at 30° (radius = 14.0).
        let flat_mid_out = (32 * w + (32 + 13)) * 4 + 3; // (+13, 0), outside flat edge
        let vertex_in = ((32 + 6) * w + (32 + 11)) * 4 + 3; // r ≈ 12.53 at 28.6°, inside vertex
        assert!(
            hex[vertex_in] > hex[flat_mid_out],
            "vertex {} should exceed flat midpoint {}",
            hex[vertex_in],
            hex[flat_mid_out]
        );
        assert!(circ[flat_mid_out] > hex[flat_mid_out]);

        // Rotating by 30° moves a vertex onto +X, illuminating (+13, 0).
        let mut hex_rot = impulse_frame(w, h, 32, 32, [1.0, 1.0, 1.0, 1.0]);
        let p_hex_rot = Params {
            iris_rotation: 30.0,
            ..p_hex
        };
        render(&mut hex_rot, w, h, 1.0, &p_hex_rot, |_| None).unwrap();
        assert!(hex_rot[flat_mid_out] > hex[flat_mid_out]);
    }

    #[test]
    fn ring_edge_brightens_rim_relative_to_center() {
        let w = 65;
        let h = 65;
        let mut flat = impulse_frame(w, h, 32, 32, [1.0, 1.0, 1.0, 1.0]);
        let mut ring = flat.clone();
        let p_flat = Params {
            radius: 14.0,
            iris_blades: 0,
            ring_edge: 0.0,
            highlight_gain: 0.0,
            quality: Quality::High,
            ..Params::default()
        };
        let p_ring = Params {
            ring_edge: 100.0,
            ..p_flat
        };
        render(&mut flat, w, h, 1.0, &p_flat, |_| None).unwrap();
        render(&mut ring, w, h, 1.0, &p_ring, |_| None).unwrap();

        let center = (32 * w + 32) * 4;
        let rim = (32 * w + 45) * 4; // dx = 13 on r = 14
        let ratio_flat = flat[rim] / flat[center].max(1e-8);
        let ratio_ring = ring[rim] / ring[center].max(1e-8);
        assert!(
            ratio_ring > ratio_flat * 3.0,
            "ring ratio {ratio_ring} should greatly exceed flat ratio {ratio_flat}"
        );
    }

    #[test]
    fn highlight_gain_boosts_specular_orb() {
        let w = 49;
        let h = 49;
        let mut base = impulse_frame(w, h, 24, 24, [1.0, 0.95, 0.9, 1.0]);
        let mut boosted = base.clone();
        let p_base = Params {
            radius: 10.0,
            highlight_threshold: 70.0,
            highlight_gain: 0.0,
            quality: Quality::High,
            ..Params::default()
        };
        let p_boost = Params {
            highlight_gain: 300.0,
            ..p_base
        };
        render(&mut base, w, h, 1.0, &p_base, |_| None).unwrap();
        render(&mut boosted, w, h, 1.0, &p_boost, |_| None).unwrap();

        let c = (24 * w + 24) * 4;
        assert!(
            boosted[c] > base[c] * 3.0,
            "boosted {} should exceed base {} by >3x",
            boosted[c],
            base[c]
        );
        // Alpha must remain identical (not multiplied by highlight gain).
        assert!((boosted[c + 3] - base[c + 3]).abs() < 1e-6);
    }

    #[test]
    fn anamorphic_aspect_stretches_expected_axis() {
        let w = 81;
        let h = 81;
        let mut px = impulse_frame(w, h, 40, 40, [1.0, 1.0, 1.0, 1.0]);
        let p = Params {
            radius: 12.0,
            iris_blades: 0,
            aspect_ratio: 4.0, // rx = 24, ry = 6
            highlight_gain: 0.0,
            quality: Quality::High,
            ..Params::default()
        };
        render(&mut px, w, h, 1.0, &p, |_| None).unwrap();

        let horiz_far = (40 * w + 60) * 4 + 3; // dx = 20
        let vert_far = (60 * w + 40) * 4 + 3; // dy = 20
        assert!(px[horiz_far] > 1e-4);
        assert_eq!(px[vert_far], 0.0);
    }

    #[test]
    fn focus_mask_and_invert_control_blur_per_pixel() {
        let w = 64;
        let h = 32;
        let mut orig = vec![0.0f32; w * h * 4];
        // Two identical white impulses: left at x=16, right at x=48.
        let i_l = (16 * w + 16) * 4;
        let i_r = (16 * w + 48) * 4;
        orig[i_l..i_l + 4].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
        orig[i_r..i_r + 4].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);

        // Mask: black on left half (sharp), white on right half (blurred).
        let mut mask_px = vec![0.0f32; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                let v = if x >= 32 { 1.0 } else { 0.0 };
                mask_px[i..i + 4].copy_from_slice(&[v, v, v, 1.0]);
            }
        }
        let mask_img = LayerImage {
            width: w,
            height: h,
            pixels: mask_px,
        };

        let mut normal = orig.clone();
        let p = Params {
            radius: 8.0,
            iris_blades: 0,
            highlight_gain: 0.0,
            mask_layer: 2,
            invert_mask: false,
            quality: Quality::High,
            ..Params::default()
        };
        render(&mut normal, w, h, 1.0, &p, |_| Some(mask_img.clone())).unwrap();
        assert!((normal[i_l] - 1.0).abs() < 1e-6); // sharp left
        assert!(normal[i_r] < 0.2); // blurred right

        let mut inverted = orig.clone();
        let p_inv = Params {
            invert_mask: true,
            ..p
        };
        render(&mut inverted, w, h, 1.0, &p_inv, |_| Some(mask_img.clone())).unwrap();
        assert!(inverted[i_l] < 0.2); // blurred left
        assert!((inverted[i_r] - 1.0).abs() < 1e-6); // sharp right
    }

    #[test]
    fn sanitizes_nan_and_inf_and_transparent_garbage() {
        let w = 24;
        let h = 24;
        let mut px = vec![0.0f32; w * h * 4];
        px[0..4].copy_from_slice(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0]);
        px[4..8].copy_from_slice(&[1000.0, 1000.0, 1000.0, 0.0]);
        px[(12 * w + 12) * 4..(12 * w + 12) * 4 + 4].copy_from_slice(&[2.0, f32::NAN, 1.0, 0.5]);

        let p = Params {
            radius: 6.0,
            highlight_threshold: 50.0,
            highlight_gain: 200.0,
            ..Params::default()
        };
        render(&mut px, w, h, 1.0, &p, |_| None).unwrap();
        for (idx, &v) in px.iter().enumerate() {
            assert!(v.is_finite(), "non-finite output at {idx}: {v}");
        }
    }

    #[test]
    fn transparent_alpha_expands_into_padding() {
        let w = 64;
        let h = 64;
        let mut px = impulse_frame(w, h, 32, 32, [1.0, 0.5, 0.2, 1.0]);
        let p = Params {
            radius: 12.0,
            iris_blades: 0,
            highlight_gain: 0.0,
            ..Params::default()
        };
        render(&mut px, w, h, 1.0, &p, |_| None).unwrap();
        let outside = (32 * w + 42) * 4;
        assert!(px[outside + 3] > 0.0, "alpha must spread to bokeh disc");
        assert!(px[outside] > 0.0, "RGB must spread with alpha");
    }
}
