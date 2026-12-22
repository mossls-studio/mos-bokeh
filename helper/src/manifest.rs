// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! EffectCraft API 2 manifest and flat parameter parsing for `mos_散景` (`mos.bokeh`).

use crate::engine::{self, Params, Quality};
use serde_json::{json, Value};

pub const EFFECT_ID: &str = "mos.bokeh";

/// Flattened parameter indices matching declaration order in [`manifest`].
/// Every parameter here occupies exactly 1 slot in `flat` (`texts` is unused).
pub const I_RADIUS: usize = 0;
pub const I_QUALITY: usize = 1;
pub const I_ASPECT_RATIO: usize = 2;
pub const I_IRIS_BLADES: usize = 3;
pub const I_IRIS_ROUNDNESS: usize = 4;
pub const I_IRIS_ROTATION: usize = 5;
pub const I_RING_EDGE: usize = 6;
pub const I_HIGHLIGHT_THRESHOLD: usize = 7;
pub const I_HIGHLIGHT_GAIN: usize = 8;
pub const I_MASK_LAYER: usize = 9;
pub const I_INVERT_MASK: usize = 10;
pub const I_MIX: usize = 11;

pub fn manifest() -> Value {
    json!({
        "api": 2,
        "id": EFFECT_ID,
        "name": "mos_散景",
        "category": "MOS 模糊",
        "version": "1.0.0",
        "author": "MOSSLS",
        "description": "真实光学光圈散景模糊：支持圆形与 3–12 边形光圈叶片、圆润度、旋转、变形宽银幕拉伸、球差亮环、高光溢出阈值与增益、三档性能质量以及可选焦点遮罩图层。",
        "params": [
            {
                "id": "radius",
                "name": "模糊半径 px",
                "group": "散景核心",
                "type": "slider",
                "default": 16.0,
                "min": 0.0,
                "max": 256.0,
                "sliderMin": 0.0,
                "sliderMax": 80.0,
                "decimals": 1
            },
            {
                "id": "quality",
                "name": "质量",
                "group": "散景核心",
                "type": "popup",
                "options": ["快速", "均衡", "高质量"],
                "default": 1
            },
            {
                "id": "aspect_ratio",
                "name": "变形宽高比",
                "group": "散景核心",
                "type": "slider",
                "default": 1.0,
                "min": 0.25,
                "max": 4.0,
                "sliderMin": 0.5,
                "sliderMax": 2.5,
                "decimals": 2
            },
            {
                "id": "iris_blades",
                "name": "光圈叶片数",
                "group": "光圈形状",
                "type": "slider",
                "integer": true,
                "default": 6,
                "min": 0,
                "max": 12,
                "sliderMin": 0,
                "sliderMax": 12,
                "decimals": 0
            },
            {
                "id": "iris_roundness",
                "name": "叶片圆润度 %",
                "group": "光圈形状",
                "type": "slider",
                "default": 15.0,
                "min": 0.0,
                "max": 100.0,
                "sliderMin": 0.0,
                "sliderMax": 100.0,
                "decimals": 1
            },
            {
                "id": "iris_rotation",
                "name": "光圈旋转",
                "group": "光圈形状",
                "type": "angle",
                "default": 0.0
            },
            {
                "id": "ring_edge",
                "name": "边缘亮环 %",
                "group": "光圈形状",
                "type": "slider",
                "default": 0.0,
                "min": 0.0,
                "max": 100.0,
                "sliderMin": 0.0,
                "sliderMax": 100.0,
                "decimals": 1
            },
            {
                "id": "highlight_threshold",
                "name": "高光阈值 %",
                "group": "高光溢出",
                "type": "slider",
                "default": 80.0,
                "min": 0.0,
                "max": 100.0,
                "sliderMin": 0.0,
                "sliderMax": 100.0,
                "decimals": 1
            },
            {
                "id": "highlight_gain",
                "name": "高光增益 %",
                "group": "高光溢出",
                "type": "slider",
                "default": 100.0,
                "min": 0.0,
                "max": 500.0,
                "sliderMin": 0.0,
                "sliderMax": 400.0,
                "decimals": 1
            },
            {
                "id": "mask_layer",
                "name": "遮罩图层",
                "group": "焦距遮罩",
                "type": "layer"
            },
            {
                "id": "invert_mask",
                "name": "反转遮罩",
                "group": "焦距遮罩",
                "type": "checkbox",
                "default": false
            },
            {
                "id": "mix",
                "name": "混合 %",
                "group": "输出",
                "type": "slider",
                "default": 100.0,
                "min": 0.0,
                "max": 100.0,
                "sliderMin": 0.0,
                "sliderMax": 100.0,
                "decimals": 1
            }
        ]
    })
}

#[inline]
fn val(flat: &[f64], idx: usize, default: f64) -> f64 {
    match flat.get(idx).copied() {
        Some(v) if v.is_finite() => v,
        _ => default,
    }
}

pub fn parse_params(
    flat: &[f64],
    _texts: &[String],
    _origin: [f64; 2],
    _layer_size: [f64; 2],
    _scale: f64,
) -> Params {
    Params {
        radius: val(flat, I_RADIUS, 16.0).clamp(0.0, 256.0) as f32,
        quality: Quality::from_index(val(flat, I_QUALITY, 1.0).round() as i32),
        aspect_ratio: val(flat, I_ASPECT_RATIO, 1.0).clamp(0.25, 4.0) as f32,
        iris_blades: (val(flat, I_IRIS_BLADES, 6.0).round() as i32).clamp(0, 12),
        iris_roundness: val(flat, I_IRIS_ROUNDNESS, 15.0).clamp(0.0, 100.0) as f32,
        iris_rotation: val(flat, I_IRIS_ROTATION, 0.0) as f32,
        ring_edge: val(flat, I_RING_EDGE, 0.0).clamp(0.0, 100.0) as f32,
        highlight_threshold: val(flat, I_HIGHLIGHT_THRESHOLD, 80.0).clamp(0.0, 100.0) as f32,
        highlight_gain: val(flat, I_HIGHLIGHT_GAIN, 100.0).clamp(0.0, 500.0) as f32,
        mask_layer: val(flat, I_MASK_LAYER, -1.0).round() as i64,
        invert_mask: val(flat, I_INVERT_MASK, 0.0) != 0.0,
        mix: val(flat, I_MIX, 100.0).clamp(0.0, 100.0) as f32,
    }
}

pub fn padding_from_flat(flat: &[f64], scale: f64) -> u32 {
    let p = parse_params(flat, &[], [0.0, 0.0], [0.0, 0.0], scale);
    engine::padding(&p, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_indices_and_constraints_are_valid() {
        let m = manifest();
        assert_eq!(m["api"], 2);
        assert_eq!(m["id"], EFFECT_ID);

        let params = m["params"].as_array().unwrap();
        let expected = [
            (I_RADIUS, "radius"),
            (I_QUALITY, "quality"),
            (I_ASPECT_RATIO, "aspect_ratio"),
            (I_IRIS_BLADES, "iris_blades"),
            (I_IRIS_ROUNDNESS, "iris_roundness"),
            (I_IRIS_ROTATION, "iris_rotation"),
            (I_RING_EDGE, "ring_edge"),
            (I_HIGHLIGHT_THRESHOLD, "highlight_threshold"),
            (I_HIGHLIGHT_GAIN, "highlight_gain"),
            (I_MASK_LAYER, "mask_layer"),
            (I_INVERT_MASK, "invert_mask"),
            (I_MIX, "mix"),
        ];
        assert_eq!(params.len(), expected.len());
        for (idx, id) in expected {
            assert_eq!(params[idx]["id"].as_str(), Some(id));
        }

        for p in params {
            match p["type"].as_str().unwrap() {
                "slider" => {
                    let lo = p["min"].as_f64().unwrap();
                    let hi = p["max"].as_f64().unwrap();
                    let def = p["default"].as_f64().unwrap();
                    assert!(lo <= def && def <= hi, "bad default for {}", p["id"]);
                    if let (Some(s_lo), Some(s_hi)) = (
                        p.get("sliderMin").and_then(|v| v.as_f64()),
                        p.get("sliderMax").and_then(|v| v.as_f64()),
                    ) {
                        assert!(s_lo <= s_hi, "bad slider range for {}", p["id"]);
                    }
                }
                "popup" => {
                    let opts = p["options"].as_array().unwrap();
                    let def = p["default"].as_u64().unwrap() as usize;
                    assert!(def < opts.len(), "bad popup default for {}", p["id"]);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn parse_params_handles_non_finite_and_missing() {
        let p = parse_params(&[f64::NAN, 99.0, -5.0], &[], [0.0, 0.0], [100.0, 100.0], 1.0);
        assert_eq!(p.radius, 16.0);
        assert_eq!(p.quality, Quality::Medium);
        assert_eq!(p.aspect_ratio, 0.25);
        assert_eq!(p.mask_layer, -1);
        assert_eq!(p.mix, 100.0);
    }
}
