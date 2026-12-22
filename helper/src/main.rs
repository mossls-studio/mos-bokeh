// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! effectcraft-helper-mos-bokeh: EffectCraft external effect helper providing
//! `mos_散景` / `mos_bokeh` (`mos.bokeh`).
//!
//! Protocol: External Helper Protocol v1 (`@ec-helper ` JSON lines, premultiplied RGBA f32 frame
//! exchange file). Uses a dedicated stdin reader thread so `layer_input` callbacks for the
//! optional focus `mask_layer` can serve nested `render` / `padding` / `ping` requests while
//! waiting with a timeout.

mod engine;
mod lang;
mod manifest;

use engine::LayerImage;
use manifest::EFFECT_ID;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAGIC: &str = "@ec-helper ";
const PROTOCOL_VERSION: u32 = 1;
const HELPER_VERSION: &str = "1.0.0";
const MAX_NESTING_DEPTH: u32 = 16;
const MAX_IMAGE_PIXELS: usize = 1 << 28;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct ImageRef {
    offset: u64,
    width: u32,
    height: u32,
    #[serde(default)]
    origin: [f64; 2],
    #[serde(default = "one")]
    scale: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(dead_code)]
enum Req {
    Hello {
        version: u32,
        frames: String,
    },
    Describe,
    Load {
        path: String,
    },
    Padding {
        effect: String,
        instance: u64,
        time: f64,
        scale: f64,
        layer_size: [f64; 2],
        flat: Vec<f64>,
        #[serde(default)]
        texts: Vec<String>,
    },
    Render {
        effect: String,
        instance: u64,
        time: f64,
        frame: ImageRef,
        layer_size: [f64; 2],
        flat: Vec<f64>,
        #[serde(default)]
        texts: Vec<String>,
        #[serde(default)]
        frame_rate: f64,
        #[serde(default)]
        frame_range: Option<(f64, f64)>,
    },
    Image {
        image: Option<ImageRef>,
    },
    Params {
        #[serde(default)]
        values: Option<(Vec<f64>, Vec<String>)>,
    },
    Destroy {
        instance: u64,
    },
    Ping,
    Shutdown,
}

struct LayerCache {
    instance: u64,
    param: String,
    time_bits: u64,
    width: u32,
    height: u32,
    origin_bits: [u64; 2],
    scale_bits: u64,
    at: Instant,
    image: LayerImage,
}

struct Host {
    out: Arc<Mutex<std::io::Stdout>>,
    rx: Receiver<Result<Req, String>>,
    frames: Option<File>,
    depth: u32,
    cache: Option<LayerCache>,
    layer_failure: Option<String>,
    should_shutdown: bool,
}

fn main() {
    log_line(&format!(
        "start: pid {}, layer timeout {} s, layer cache {} s",
        std::process::id(),
        layer_timeout().as_secs(),
        layer_cache_ttl().as_secs()
    ));
    let mut host = Host {
        out: Arc::new(Mutex::new(std::io::stdout())),
        rx: spawn_reader(),
        frames: None,
        depth: 0,
        cache: None,
        layer_failure: None,
        should_shutdown: false,
    };

    loop {
        if host.should_shutdown {
            break;
        }
        let req = match host.next_req() {
            Some(Ok(r)) => r,
            Some(Err(e)) => {
                log_line(&format!("bad request: {e}"));
                continue;
            }
            None => break,
        };
        match req {
            Req::Hello { version, frames } => {
                if version != PROTOCOL_VERSION {
                    host.send(json!({
                        "op": "error",
                        "message": format!("this helper speaks protocol {PROTOCOL_VERSION}, not {version}")
                    }));
                    break;
                }
                match OpenOptions::new().read(true).write(true).open(&frames) {
                    Ok(f) => {
                        host.frames = Some(f);
                        log_line(&format!("hello: frames={frames}"));
                        host.send(json!({
                            "op": "hello",
                            "version": PROTOCOL_VERSION,
                            "name": lang::effect_name(),
                            "helper_version": HELPER_VERSION,
                            "loads": []
                        }));
                    }
                    Err(e) => {
                        host.send(json!({
                            "op": "error",
                            "message": format!("can't open the frame exchange file: {e}")
                        }));
                        break;
                    }
                }
            }
            Req::Describe => {
                let mut m = manifest::manifest();
                lang::localize_manifest(&mut m);
                host.send(json!({
                    "op": "effects",
                    "effects": [{"manifest": m, "padding": true}],
                    "errors": []
                }));
            }
            Req::Load { path } => {
                log_line(&format!("load (ignored): {path}"));
                host.send(json!({
                    "op": "effects",
                    "effects": [],
                    "errors": ["this helper does not load files"]
                }));
            }
            Req::Padding { flat, scale, .. } => host.answer_padding(&flat, scale),
            Req::Render {
                effect,
                instance,
                time,
                frame,
                layer_size,
                flat,
                texts,
                ..
            } => {
                if effect != EFFECT_ID {
                    host.send(json!({
                        "op": "error",
                        "message": format!("unknown effect `{effect}`")
                    }));
                    continue;
                }
                match host.render_frame(instance, &frame, time, layer_size, &flat, &texts) {
                    Ok(()) => host.send(json!({"op": "done"})),
                    Err(e) => {
                        log_line(&format!("render error: {e}"));
                        host.send(json!({"op": "error", "message": e}));
                    }
                }
            }
            Req::Image { .. } | Req::Params { .. } => {
                log_line("unexpected image/params reply");
            }
            Req::Destroy { instance } => {
                if host
                    .cache
                    .as_ref()
                    .is_some_and(|c| c.instance == instance)
                {
                    host.cache = None;
                }
            }
            Req::Ping => host.send(json!({"op": "pong"})),
            Req::Shutdown => break,
        }
    }
}

impl Host {
    fn send(&self, v: serde_json::Value) {
        if let Ok(mut out) = self.out.lock() {
            let _ = writeln!(out, "{MAGIC}{v}");
            let _ = out.flush();
        }
    }

    fn answer_padding(&self, flat: &[f64], scale: f64) {
        self.send(json!({
            "op": "padding",
            "pixels": manifest::padding_from_flat(flat, scale)
        }));
    }

    fn next_req(&mut self) -> Option<Result<Req, String>> {
        self.rx.recv().ok()
    }

    fn render_frame(
        &mut self,
        instance: u64,
        frame: &ImageRef,
        time: f64,
        layer_size: [f64; 2],
        flat: &[f64],
        texts: &[String],
    ) -> Result<(), String> {
        if self.depth >= MAX_NESTING_DEPTH {
            return Err(format!("nested render depth exceeded ({MAX_NESTING_DEPTH})"));
        }
        self.depth += 1;
        let saved_failure = self.layer_failure.take();
        let result = self.render_inner(instance, frame, time, layer_size, flat, texts);
        let cur_failure = self.layer_failure.take();
        self.layer_failure = saved_failure;
        self.depth -= 1;
        match (result, cur_failure) {
            (_, Some(msg)) => Err(msg),
            (res, None) => res,
        }
    }

    fn render_inner(
        &mut self,
        instance: u64,
        frame: &ImageRef,
        time: f64,
        layer_size: [f64; 2],
        flat: &[f64],
        texts: &[String],
    ) -> Result<(), String> {
        let started = Instant::now();
        let w = frame.width as usize;
        let h = frame.height as usize;
        let mut px = self.read_image(frame)?;
        log_line(&format!(
            "render depth={} inst={} {}x{} origin={:?} scale={} layer_size={:?} time={:.3} flat_len={}",
            self.depth,
            instance,
            w,
            h,
            frame.origin,
            frame.scale,
            layer_size,
            time,
            flat.len()
        ));
        let params = manifest::parse_params(flat, texts, frame.origin, layer_size, frame.scale);
        let frame_copy = *frame;
        engine::render(&mut px, w, h, frame.scale, &params, |param| {
            self.ask_layer(instance, param, time, &frame_copy)
        })?;
        if let Some(msg) = self.layer_failure.take() {
            log_line(&format!("render failed: {msg}"));
            return Err(msg);
        }
        self.write_image(frame, &px)?;
        log_line(&format!(
            "render depth={} {w}x{h} done in {} ms",
            self.depth,
            started.elapsed().as_millis()
        ));
        Ok(())
    }

    fn read_image(&mut self, r: &ImageRef) -> Result<Vec<f32>, String> {
        let pixels = (r.width as usize)
            .checked_mul(r.height as usize)
            .ok_or("image dimensions overflow")?;
        if pixels > MAX_IMAGE_PIXELS {
            return Err("image exceeds protocol pixel limit".to_string());
        }
        let n = pixels.checked_mul(4).ok_or("image element count overflow")?;
        let byte_len = n.checked_mul(4).ok_or("image byte length overflow")?;
        let file = self.frames.as_mut().ok_or("no frame exchange file")?;
        file.seek(SeekFrom::Start(r.offset))
            .map_err(|e| e.to_string())?;
        let mut out = vec![0.0f32; n];
        #[cfg(target_endian = "little")]
        {
            let byte_slice = unsafe {
                std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u8, byte_len)
            };
            file.read_exact(byte_slice).map_err(|e| e.to_string())?;
        }
        #[cfg(not(target_endian = "little"))]
        {
            let mut tmp = vec![0u8; byte_len];
            file.read_exact(&mut tmp).map_err(|e| e.to_string())?;
            for (dst, chunk) in out.iter_mut().zip(tmp.chunks_exact(4)) {
                *dst = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            }
        }
        Ok(out)
    }

    fn write_image(&mut self, r: &ImageRef, px: &[f32]) -> Result<(), String> {
        let n = (r.width as usize)
            .checked_mul(r.height as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or("image element count overflow")?;
        if px.len() < n {
            return Err("output buffer smaller than frame".to_string());
        }
        let byte_len = n.checked_mul(4).ok_or("image byte length overflow")?;
        let file = self.frames.as_mut().ok_or("no frame exchange file")?;
        file.seek(SeekFrom::Start(r.offset))
            .map_err(|e| e.to_string())?;
        #[cfg(target_endian = "little")]
        {
            let byte_slice =
                unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, byte_len) };
            file.write_all(byte_slice).map_err(|e| e.to_string())?;
        }
        #[cfg(not(target_endian = "little"))]
        {
            let mut tmp = vec![0u8; byte_len];
            for (dst, &v) in tmp.chunks_exact_mut(4).zip(px[..n].iter()) {
                dst.copy_from_slice(&v.to_le_bytes());
            }
            file.write_all(&tmp).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn layer_timeout_failed(&mut self, param: &str, limit: Duration) {
        log_line(&format!(
            "layer `{param}`: no answer within {} s",
            limit.as_secs()
        ));
        self.layer_failure = Some(lang::layer_timeout(param, limit.as_secs()));
    }

    fn ask_layer(
        &mut self,
        instance: u64,
        param: &str,
        time: f64,
        frame: &ImageRef,
    ) -> Option<LayerImage> {
        let ttl = layer_cache_ttl();
        let origin_bits = [frame.origin[0].to_bits(), frame.origin[1].to_bits()];
        let scale_bits = frame.scale.to_bits();
        let time_bits = time.to_bits();
        if !ttl.is_zero() {
            let hit = self.cache.as_ref().filter(|c| {
                c.instance == instance
                    && c.param == param
                    && c.time_bits == time_bits
                    && c.width == frame.width
                    && c.height == frame.height
                    && c.origin_bits == origin_bits
                    && c.scale_bits == scale_bits
                    && c.at.elapsed() < ttl
            });
            if let Some(c) = hit {
                log_line(&format!(
                    "layer `{param}` cached {}x{}",
                    c.image.width, c.image.height
                ));
                return Some(c.image.clone());
            }
        }

        let started = Instant::now();
        let limit = layer_timeout();
        self.send(json!({"op": "layer_input", "param": param, "time": time}));

        loop {
            let left = match limit.checked_sub(started.elapsed()) {
                Some(left) if !left.is_zero() => left,
                _ => {
                    self.layer_timeout_failed(param, limit);
                    return None;
                }
            };
            let req = match self.rx.recv_timeout(left) {
                Ok(r) => r,
                Err(RecvTimeoutError::Timeout) => {
                    self.layer_timeout_failed(param, limit);
                    return None;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.layer_failure = Some(lang::layer_closed(param));
                    return None;
                }
            };
            let req = match req {
                Ok(r) => r,
                Err(e) => {
                    log_line(&format!("bad request while waiting: {e}"));
                    continue;
                }
            };
            match req {
                Req::Image { image } => {
                    let r = image?;
                    let px = match self.read_image(&r) {
                        Ok(p) => p,
                        Err(e) => {
                            log_line(&format!("layer image read failed: {e}"));
                            return None;
                        }
                    };
                    let img = LayerImage {
                        width: r.width as usize,
                        height: r.height as usize,
                        pixels: px,
                    };
                    log_line(&format!(
                        "layer `{param}` {}x{} origin={:?} scale={} after {} ms",
                        img.width,
                        img.height,
                        r.origin,
                        r.scale,
                        started.elapsed().as_millis()
                    ));
                    if !ttl.is_zero() {
                        self.cache = Some(LayerCache {
                            instance,
                            param: param.to_string(),
                            time_bits,
                            width: frame.width,
                            height: frame.height,
                            origin_bits,
                            scale_bits,
                            at: Instant::now(),
                            image: img.clone(),
                        });
                    }
                    return Some(img);
                }
                Req::Render {
                    effect,
                    instance: nested_inst,
                    time: nested_time,
                    frame: nested_frame,
                    layer_size,
                    flat,
                    texts,
                    ..
                } => {
                    let out = if effect == EFFECT_ID {
                        self.render_frame(
                            nested_inst,
                            &nested_frame,
                            nested_time,
                            layer_size,
                            &flat,
                            &texts,
                        )
                    } else {
                        Err(format!("unknown effect `{effect}`"))
                    };
                    match out {
                        Ok(()) => self.send(json!({"op": "done"})),
                        Err(e) => self.send(json!({"op": "error", "message": e})),
                    }
                }
                Req::Padding { flat, scale, .. } => self.answer_padding(&flat, scale),
                Req::Ping => self.send(json!({"op": "pong"})),
                Req::Shutdown => {
                    self.should_shutdown = true;
                    return None;
                }
                Req::Destroy { instance: dead } => {
                    if self.cache.as_ref().is_some_and(|c| c.instance == dead) {
                        self.cache = None;
                    }
                }
                other => log_line(&format!("ignored while waiting: {other:?}")),
            }
        }
    }
}

fn spawn_reader() -> Receiver<Result<Req, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    break;
                }
            }
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if tx
                .send(serde_json::from_str::<Req>(t).map_err(|e| format!("{e} in {t}")))
                .is_err()
            {
                break;
            }
        }
    });
    rx
}

fn env_secs(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map_or(default, |v| v as u64)
}

fn layer_timeout() -> Duration {
    Duration::from_secs(env_secs("MOS_BOKEH_LAYER_TIMEOUT", 20).max(1))
}

fn layer_cache_ttl() -> Duration {
    Duration::from_secs(env_secs("MOS_BOKEH_LAYER_CACHE_SECS", 0))
}

fn log_line(msg: &str) {
    if !debug_on() {
        return;
    }
    let path = std::env::temp_dir().join("effectcraft-mos-bokeh.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

fn debug_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::temp_dir().join("mos_bokeh_dump").exists())
}
