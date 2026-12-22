# mos_散景 / mos_bokeh

EffectCraft 外部效果辅助程序（`mos.bokeh`，分类 `MOS 模糊 / MOS Blur`）。

- 对应 AE 原插件：uni.Bokeh (`Universe_Blur_Box_Bokeh`)
- 状态：**v1.0.0 已实现（含纯 Rust 渲染引擎、API 2 清单、双语本地化、`layer_input` 嵌套回调、自测脚本与 E2E 验证）**
- 许可：Apache-2.0，见 `LICENSE`

## 核心功能

- **多边形 / 圆形光圈散景核**：支持纯圆（`0..2`）与 `3–12` 边形叶片光圈、叶片圆润度、光圈旋转。
- **变形宽银幕拉伸**：面积守恒的 `aspect_ratio`（`0.25..4.0`，大于 1 水平拉伸，小于 1 垂直拉伸）。
- **球差亮环（Ring Edge）**：模拟复古镜头/肥皂泡散景的边缘高光亮环，核权重归一化以保持平坦区域亮度一致。
- **高光溢出（Highlight Bloom）**：按 `highlight_threshold` 与 `highlight_gain` 软拐点提升高光点形成发光散景光斑，同时保护中间调能量准确且不倍增 Alpha。
- **三档性能质量**：`Fast` / `Medium` / `High` 自适应区域均值降采样 + 行连续 SIMD 友好卷积 + `std::thread::scope` 并行渲染；支持 `padding: true`（按 `scale` 缩放，1x 下上限 256 px）。
- **可选焦点遮罩图层**：通过 Helper Protocol v1 `layer_input` 回调读取 `mask_layer`，支持 `invert_mask` 反转与多层级平滑景深过渡；等待期间响应嵌套 `render`、`padding` 与 `ping`，未绑定或返回 `null` 时平滑回退为均匀散景。
- **安全性**：预乘 RGBA `f32` 处理，`NaN`/`Inf` 及透明脏 RGB 清洗，`mix = 0` 位精确直通。

## 参数概览（12 项）

| 分组 | ID | 中文名 | 英文名 | 类型与范围 |
|---|---|---|---|---|
| 散景核心 / Bokeh | `radius` | 模糊半径 px | Blur Radius px | slider `0..256`（默认 `16.0`） |
| 散景核心 / Bokeh | `quality` | 质量 | Quality | popup `快速/均衡/高质量`（默认 `1`） |
| 散景核心 / Bokeh | `aspect_ratio` | 变形宽高比 | Aspect Ratio | slider `0.25..4.0`（默认 `1.0`） |
| 光圈形状 / Aperture | `iris_blades` | 光圈叶片数 | Iris Blades | integer slider `0..12`（默认 `6`） |
| 光圈形状 / Aperture | `iris_roundness` | 叶片圆润度 % | Iris Roundness % | slider `0..100`（默认 `15.0`） |
| 光圈形状 / Aperture | `iris_rotation` | 光圈旋转 | Iris Rotation | angle（默认 `0.0°`） |
| 光圈形状 / Aperture | `ring_edge` | 边缘亮环 % | Ring Edge % | slider `0..100`（默认 `0.0`） |
| 高光溢出 / Highlights | `highlight_threshold` | 高光阈值 % | Highlight Threshold % | slider `0..100`（默认 `80.0`） |
| 高光溢出 / Highlights | `highlight_gain` | 高光增益 % | Highlight Gain % | slider `0..500`（默认 `100.0`） |
| 焦距遮罩 / Focus Mask | `mask_layer` | 遮罩图层 | Mask Layer | layer（可选，`-1` = 无） |
| 焦距遮罩 / Focus Mask | `invert_mask` | 反转遮罩 | Invert Mask | checkbox（默认 `false`） |
| 输出 / Output | `mix` | 混合 % | Mix % | slider `0..100`（默认 `100.0`） |

## 目录结构

```text
mos_散景/
  helper/
    Cargo.toml
    Cargo.lock
    src/
      engine.rs     纯 Rust 散景渲染核心（无协议/JSON/I/O/lang 依赖）
      manifest.rs   API 2 清单与扁平参数解析
      lang.rs       mos-suite.json 双语选择逻辑
      i18n.json     中英文文本表
      main.rs       Helper Protocol v1 壳（多线程 stdin + 嵌套回调）
  tools/
    test_helper.py  协议、渲染、回调、性能与 effectcraft-cli E2E 测试
  tests/            测试占位与 gitignored 输出目录 tests/out/
```

## 构建与测试

```bash
cargo test --manifest-path helper/Cargo.toml --offline
cargo build --release --manifest-path helper/Cargo.toml --offline
mkdir -p dist && cp helper/target/release/effectcraft-helper-mos-bokeh dist/
chmod +x dist/effectcraft-helper-mos-bokeh
python3 tools/test_helper.py dist/effectcraft-helper-mos-bokeh
```

环境变量：
- `MOS_LANG` / `MOS_NAMES_LANG` / `MOS_PARAMS_LANG`：覆盖 `mos-suite.json` 语言设置。
- `MOS_BOKEH_LAYER_TIMEOUT`：等待宿主 `layer_input` 响应的超时秒数（默认 `20`）。
- `MOS_BOKEH_LAYER_CACHE_SECS`：遮罩层缓存秒数（默认 `0`，禁用缓存以避免陈旧帧）。
