//! Pure-Rust PP-OCRv5 stroke rasterization, preprocessing, CTC decode and ONNX execution.
use crate::domain::stroke_samples;
use anyhow::{Context, Result, anyhow};
use ort::{ep, session::Session, value::Tensor};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

static ORT_INIT: OnceLock<std::result::Result<(), String>> = OnceLock::new();

#[derive(Clone, Debug)]
struct Polyline {
    points: Vec<(f32, f32)>,
    stroke_width: f32,
}

#[derive(Clone, Debug)]
struct InkItem {
    polylines: Vec<Polyline>,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

/// Rendered white-background / black-ink line image in packed RGB (`width * height * 3`).
#[derive(Clone, Debug, PartialEq)]
pub struct LineBitmap {
    pub id: String,
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

/// Extracted output block text for one recognized line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecognizedLine {
    pub id: String,
    pub text: String,
}

struct ScriptModel {
    session: Mutex<Session>,
    chars: Vec<String>,
}

/// Loaded Latin + Thai PP-OCRv5 ONNX sessions from one release directory.
pub struct PaddleRecognizer {
    latin: ScriptModel,
    thai: ScriptModel,
}

fn init_ort(dylib_path: &Path) -> Result<()> {
    let res = ORT_INIT.get_or_init(|| {
        ort::init_from(dylib_path)
            .map(|builder| {
                builder.commit();
            })
            .map_err(|e| format!("Failed loading ONNX Runtime dynamic library: {e}"))
    });
    res.clone().map_err(|e| anyhow!(e))
}

fn ort_err<R>(err: ort::Error<R>) -> anyhow::Error {
    anyhow!("{err}")
}

fn load_chars(config_path: &Path) -> Result<Vec<String>> {
    let raw = fs::read_to_string(config_path)
        .with_context(|| format!("Missing config {}", config_path.display()))?;
    let val: Value = serde_json::from_str(&raw)?;
    let arr = val["PostProcess"]["character_dict"]
        .as_array()
        .ok_or_else(|| anyhow!("Missing PostProcess.character_dict"))?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        out.push(
            entry
                .as_str()
                .ok_or_else(|| anyhow!("Non-string entry in character_dict"))?
                .to_string(),
        );
    }
    Ok(out)
}

fn load_script(script_dir: &Path) -> Result<ScriptModel> {
    let chars = load_chars(&script_dir.join("config.json"))?;
    let onnx_path = script_dir.join("recognizer.onnx");
    let session = Session::builder()
        .map_err(ort_err)?
        .with_execution_providers([ep::CPU::default().build()])
        .map_err(ort_err)?
        .with_intra_threads(4)
        .map_err(ort_err)?
        .commit_from_file(&onnx_path)
        .map_err(ort_err)
        .with_context(|| format!("Failed loading ONNX model {}", onnx_path.display()))?;
    Ok(ScriptModel {
        session: Mutex::new(session),
        chars,
    })
}

impl PaddleRecognizer {
    pub fn load(dylib_path: &Path, model_root: &Path) -> Result<Self> {
        init_ort(dylib_path)?;
        Ok(Self {
            latin: load_script(&model_root.join("latin"))?,
            thai: load_script(&model_root.join("thai"))?,
        })
    }

    pub fn recognize_lines(
        &self,
        language: &str,
        lines: &[LineBitmap],
        cancelled: &AtomicBool,
    ) -> Result<Vec<RecognizedLine>> {
        let model = if language == "th" {
            &self.thai
        } else {
            &self.latin
        };
        let mut guard = model
            .session
            .lock()
            .map_err(|_| anyhow!("Model lock poisoned"))?;
        let input_name = guard
            .inputs()
            .first()
            .map(|i| i.name().to_string())
            .ok_or_else(|| anyhow!("ONNX model missing input"))?;
        let mut results = Vec::new();
        for line in lines {
            if cancelled.load(Ordering::Relaxed) {
                return Err(anyhow!("Cancelled"));
            }
            let (tensor_width, tensor_data) = preprocess_bgr_nchw(line);
            let input_tensor = Tensor::from_array(([1usize, 3, 48, tensor_width], tensor_data))
                .map_err(ort_err)?;
            let outputs = guard
                .run(ort::inputs![input_name.as_str() => input_tensor])
                .map_err(ort_err)?;
            let (_, first) = outputs
                .iter()
                .next()
                .ok_or_else(|| anyhow!("ONNX model produced no outputs"))?;
            let (shape, probs) = first.try_extract_tensor::<f32>().map_err(ort_err)?;
            if shape.len() != 3 || shape[0] != 1 {
                return Err(anyhow!("Unexpected ONNX output shape"));
            }
            let time_steps = usize::try_from(shape[1])?;
            let vocab = usize::try_from(shape[2])?;
            let text = decode_ctc(probs, time_steps, vocab, &model.chars)?;
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                results.push(RecognizedLine {
                    id: line.id.clone(),
                    text: trimmed.to_string(),
                });
            }
        }
        Ok(results)
    }
}

/// Greedy CTC decoder matching PaddleOCR/PP-OCRv5 (`[blank] + dict + [" "]`).
pub fn decode_ctc(
    probs: &[f32],
    time_steps: usize,
    vocab: usize,
    chars: &[String],
) -> Result<String> {
    let expected_vocab = chars.len() + 2;
    if vocab != expected_vocab || probs.len() < time_steps * vocab {
        return Err(anyhow!(
            "Paddle output alphabet does not match pinned metadata"
        ));
    }
    let mut prev: Option<usize> = None;
    let mut out = String::new();
    for t in 0..time_steps {
        let row = &probs[t * vocab..(t + 1) * vocab];
        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &val) in row.iter().enumerate() {
            if val > best_val {
                best_val = val;
                best_idx = i;
            }
        }
        if best_idx != 0 && prev != Some(best_idx) {
            if best_idx == chars.len() + 1 {
                out.push(' ');
            } else {
                out.push_str(&chars[best_idx - 1]);
            }
        }
        prev = Some(best_idx);
    }
    Ok(out)
}

/// Resize line bitmap to height 48, pad width to [320, 3200], BGR planar normalized to [-1, 1].
pub fn preprocess_bgr_nchw(line: &LineBitmap) -> (usize, Vec<f32>) {
    let img_w = line.width.max(1) as f32;
    let img_h = line.height.max(1) as f32;
    let width = ((48.0 * img_w / img_h) as usize).clamp(320, 3200);
    let resized_width = ((48.0 * img_w / img_h).ceil() as usize).min(width).max(1);
    let plane_size = 48 * width;
    let mut out = vec![0.0f32; 3 * plane_size];

    let x_scale =
        (line.width.saturating_sub(1)) as f32 / (resized_width.saturating_sub(1).max(1)) as f32;
    let y_scale = (line.height.saturating_sub(1)) as f32 / 47.0;

    for dy in 0..48 {
        let sy = (dy as f32 * y_scale).clamp(0.0, (line.height - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(line.height - 1);
        let wy = sy - y0 as f32;
        for dx in 0..resized_width {
            let sx = (dx as f32 * x_scale).clamp(0.0, (line.width - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(line.width - 1);
            let wx = sx - x0 as f32;

            let idx00 = (y0 * line.width + x0) * 3;
            let idx10 = (y0 * line.width + x1) * 3;
            let idx01 = (y1 * line.width + x0) * 3;
            let idx11 = (y1 * line.width + x1) * 3;

            // Output channels in BGR order matching OpenCV's cvtColor default.
            for (dst_c, src_c) in [(0usize, 2usize), (1usize, 1usize), (2usize, 0usize)] {
                let p00 = line.rgb[idx00 + src_c] as f32;
                let p10 = line.rgb[idx10 + src_c] as f32;
                let p01 = line.rgb[idx01 + src_c] as f32;
                let p11 = line.rgb[idx11 + src_c] as f32;
                let top = p00 + (p10 - p00) * wx;
                let bot = p01 + (p11 - p01) * wx;
                let val = top + (bot - top) * wy;
                out[dst_c * plane_size + dy * width + dx] = ((val / 255.0) - 0.5) / 0.5;
            }
        }
    }
    (width, out)
}

fn extract_node_points(item: &Value) -> Vec<(f32, f32)> {
    item.get("nodes")
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    let x = n.get("x").and_then(Value::as_f64)? as f32 / 100.0;
                    let y = n.get("y").and_then(Value::as_f64)? as f32 / 100.0;
                    Some((x, y))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn extract_item(item: &Value) -> Option<InkItem> {
    let kind = item.get("kind").and_then(Value::as_str)?;
    let width = item.get("width").and_then(Value::as_f64).unwrap_or(2.0) as f32;
    let mut polylines = Vec::new();
    match kind {
        "stroke" => {
            let mut pts = Vec::new();
            if let Some(samples) = item.get("samples")
                && let (Some(count), Some(data)) = (
                    samples.get("count").and_then(Value::as_u64),
                    samples.get("data").and_then(Value::as_str),
                )
                && let Ok(cols) = stroke_samples::decode(count as usize, data)
            {
                for (x, y) in cols.x.iter().zip(cols.y.iter()) {
                    pts.push((*x as f32 / 100.0, *y as f32 / 100.0));
                }
            }
            if pts.is_empty() {
                pts = extract_node_points(item);
            }
            if pts.is_empty() {
                return None;
            }
            polylines.push(Polyline {
                points: pts,
                stroke_width: width.max(1.5),
            });
        }
        "shape" => {
            let shape = item.get("shape").and_then(Value::as_str).unwrap_or("");
            let pts = match shape {
                "rectangle" => {
                    let x = item.get("x").and_then(Value::as_f64)? as f32;
                    let y = item.get("y").and_then(Value::as_f64)? as f32;
                    let w = item.get("width").and_then(Value::as_f64)? as f32;
                    let h = item.get("height").and_then(Value::as_f64)? as f32;
                    vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)]
                }
                "circle" => {
                    let cx = item["center"].get("x").and_then(Value::as_f64)? as f32;
                    let cy = item["center"].get("y").and_then(Value::as_f64)? as f32;
                    let r = item.get("radius").and_then(Value::as_f64)? as f32;
                    (0..=24)
                        .map(|i| {
                            let angle = (i as f32 / 24.0) * std::f32::consts::TAU;
                            (cx + r * angle.cos(), cy + r * angle.sin())
                        })
                        .collect()
                }
                "triangle" => {
                    let mut p: Vec<(f32, f32)> = item
                        .get("points")
                        .and_then(Value::as_array)?
                        .iter()
                        .filter_map(|pt| {
                            Some((
                                pt.get("x").and_then(Value::as_f64)? as f32,
                                pt.get("y").and_then(Value::as_f64)? as f32,
                            ))
                        })
                        .collect();
                    if let Some(&first) = p.first() {
                        p.push(first);
                    }
                    p
                }
                _ => {
                    let mut p = extract_node_points(item);
                    if item.get("closed").and_then(Value::as_bool) == Some(true)
                        && let Some(&first) = p.first()
                    {
                        p.push(first);
                    }
                    p
                }
            };
            if pts.is_empty() {
                return None;
            }
            polylines.push(Polyline {
                points: pts,
                stroke_width: 2.0,
            });
        }
        _ => return None,
    }

    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for pl in &polylines {
        for &(x, y) in &pl.points {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !min_x.is_finite() {
        return None;
    }
    Some(InkItem {
        polylines,
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

fn draw_disc(rgb: &mut [u8], w: usize, h: usize, cx: f32, cy: f32, radius: f32) {
    let r_ceil = radius.ceil() as i32;
    let r2 = radius * radius;
    let x0 = (cx.floor() as i32 - r_ceil).max(0);
    let x1 = (cx.ceil() as i32 + r_ceil).min(w as i32 - 1);
    let y0 = (cy.floor() as i32 - r_ceil).max(0);
    let y1 = (cy.ceil() as i32 + r_ceil).min(h as i32 - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            if dx * dx + dy * dy <= r2 {
                let idx = ((y as usize) * w + (x as usize)) * 3;
                rgb[idx] = 0;
                rgb[idx + 1] = 0;
                rgb[idx + 2] = 0;
            }
        }
    }
}

fn render_group(id: String, group: &[InkItem]) -> LineBitmap {
    let min_x = group.iter().map(|i| i.min_x).fold(f32::INFINITY, f32::min);
    let min_y = group.iter().map(|i| i.min_y).fold(f32::INFINITY, f32::min);
    let max_x = group
        .iter()
        .map(|i| i.max_x)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = group
        .iter()
        .map(|i| i.max_y)
        .fold(f32::NEG_INFINITY, f32::max);

    let span_x = (max_x - min_x).max(4.0);
    let span_y = (max_y - min_y).max(4.0);
    // Target ~36px ink height inside a 48px canvas with 6px padding top/bottom.
    let scale = (36.0 / span_y).clamp(0.5, 4.0);
    let pad = 8.0f32;
    let width = ((span_x * scale + 2.0 * pad).ceil() as usize).clamp(48, 2800);
    let height = ((span_y * scale + 2.0 * pad).ceil() as usize).clamp(48, 256);
    let mut rgb = vec![255u8; width * height * 3];

    for item in group {
        for pl in &item.polylines {
            let radius = ((pl.stroke_width * scale) * 0.5).clamp(1.2, 4.5);
            if pl.points.len() == 1 {
                let (x, y) = pl.points[0];
                draw_disc(
                    &mut rgb,
                    width,
                    height,
                    (x - min_x) * scale + pad,
                    (y - min_y) * scale + pad,
                    radius,
                );
                continue;
            }
            for win in pl.points.windows(2) {
                let x0 = (win[0].0 - min_x) * scale + pad;
                let y0 = (win[0].1 - min_y) * scale + pad;
                let x1 = (win[1].0 - min_x) * scale + pad;
                let y1 = (win[1].1 - min_y) * scale + pad;
                let dist = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
                let steps = (dist / 0.75).ceil().max(1.0) as usize;
                for s in 0..=steps {
                    let t = s as f32 / steps as f32;
                    draw_disc(
                        &mut rgb,
                        width,
                        height,
                        x0 + (x1 - x0) * t,
                        y0 + (y1 - y0) * t,
                        radius,
                    );
                }
            }
        }
    }

    LineBitmap {
        id,
        width,
        height,
        rgb,
    }
}

/// Parse a `note-original` document into ordered, cropped line bitmaps for OCR.
pub fn parse_ink_lines(doc: &Value) -> Vec<LineBitmap> {
    let mut items: Vec<InkItem> = doc
        .get("items")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(extract_item).collect())
        .unwrap_or_default();
    if items.is_empty() {
        return Vec::new();
    }

    items.sort_by(|a, b| {
        let ay = 0.5 * (a.min_y + a.max_y);
        let by = 0.5 * (b.min_y + b.max_y);
        ay.total_cmp(&by).then_with(|| a.min_x.total_cmp(&b.min_x))
    });

    let mut heights: Vec<f32> = items.iter().map(|i| (i.max_y - i.min_y).max(4.0)).collect();
    heights.sort_by(f32::total_cmp);
    let median_h = heights[heights.len() / 2].max(10.0);

    let mut lines: Vec<Vec<InkItem>> = Vec::new();
    let mut line_y_range: Vec<(f32, f32)> = Vec::new();

    for item in items {
        let mut matched = None;
        for (idx, &(ly_min, ly_max)) in line_y_range.iter().enumerate() {
            let overlaps =
                item.min_y <= ly_max + median_h * 0.35 && item.max_y >= ly_min - median_h * 0.35;
            if overlaps {
                matched = Some(idx);
                break;
            }
        }
        if let Some(idx) = matched {
            line_y_range[idx].0 = line_y_range[idx].0.min(item.min_y);
            line_y_range[idx].1 = line_y_range[idx].1.max(item.max_y);
            lines[idx].push(item);
        } else {
            line_y_range.push((item.min_y, item.max_y));
            lines.push(vec![item]);
        }
    }

    lines
        .into_iter()
        .enumerate()
        .map(|(i, mut group)| {
            group.sort_by(|a, b| a.min_x.total_cmp(&b.min_x));
            render_group(format!("line-{}", i + 1), &group)
        })
        .collect()
}
