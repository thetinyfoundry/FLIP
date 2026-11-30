use crate::core::flip_settings::FlipSettings;
use crate::core::format_registry::FormatRegistry;
use crate::core::text_files::read_file_lossless;
use crate::engines::bridge;
use crate::engines::image::flatten_on_white;
use crate::routing::traits::{ConversionEngine, ConversionOutcome, ConversionRequest, EngineError};
use base64::Engine as _;
use flate2::read::ZlibDecoder;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, DynamicImage, Frame, ImageBuffer, ImageFormat, Rgba, RgbaImage};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const MAX_TRIANGLES: usize = 1_500_000;
const MAX_GLTF_BUFFER_BYTES: usize = 128 * 1024 * 1024;
const MESH_FORMATS: &[&str] = &["stl", "obj", "ply", "glb", "gltf", "3mf", "dae", "fbx"];
const VECTOR_FORMATS: &[&str] = &["svg", "dxf"];
const GEO_FORMATS: &[&str] = &["gpx", "kml", "geojson"];
const RASTER_OUTPUTS: &[&str] = &["png", "jpg", "webp", "bmp"];

pub struct Mesh3DVectorGeoEngine;

const ALL_INPUTS: &[&str] = &[
    "stl", "obj", "ply", "glb", "gltf", "3mf", "dae", "fbx", "svg", "dxf", "gpx", "kml", "geojson",
];
const ALL_OUTPUTS: &[&str] = &[
    "stl", "obj", "ply", "glb", "gltf", "3mf", "dae", "fbx", "svg", "dxf", "png", "jpg", "webp",
    "bmp", "gif", "pdf", "gpx", "kml", "geojson",
];

impl ConversionEngine for Mesh3DVectorGeoEngine {
    fn name(&self) -> &'static str {
        "Mesh3DVectorGeoEngine"
    }

    fn priority(&self) -> i32 {
        20
    }

    fn supported_inputs(&self) -> &'static [&'static str] {
        ALL_INPUTS
    }

    fn supported_outputs(&self) -> &'static [&'static str] {
        ALL_OUTPUTS
    }

    fn is_available(&self, _settings: &FlipSettings) -> bool {
        true
    }

    fn can_convert(&self, from_ext: &str, to_ext: &str, _settings: &FlipSettings) -> bool {
        let from = FormatRegistry::canonical_extension(from_ext);
        let to = FormatRegistry::canonical_extension(to_ext);
        if from == to {
            return false;
        }
        if MESH_FORMATS.contains(&from.as_str()) {
            return MESH_FORMATS.contains(&to.as_str())
                || VECTOR_FORMATS.contains(&to.as_str())
                || RASTER_OUTPUTS.contains(&to.as_str())
                || to == "gif"
                || to == "pdf";
        }
        if from == "dxf" {
            return to == "svg" || RASTER_OUTPUTS.contains(&to.as_str()) || to == "pdf";
        }
        if from == "svg" {
            return to == "dxf";
        }
        if GEO_FORMATS.contains(&from.as_str()) {
            return GEO_FORMATS.contains(&to.as_str());
        }
        false
    }

    fn convert(&self, req: &ConversionRequest<'_>) -> Result<ConversionOutcome, EngineError> {
        let from = FormatRegistry::canonical_extension(&req.source_ext);
        let to = FormatRegistry::canonical_extension(&req.target_ext);

        if GEO_FORMATS.contains(&from.as_str()) && GEO_FORMATS.contains(&to.as_str()) {
            convert_geo(req.source_path, &from, req.staged_output, &to)?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        if from == "svg" && to == "dxf" {
            convert_svg_to_dxf(req.source_path, req.staged_output)?;
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        if from == "dxf" {
            if to == "svg" {
                let svg = dxf_to_svg_string(req.source_path)?;
                fs::write(req.staged_output, svg.as_bytes())?;
            } else {
                let svg = dxf_to_svg_string(req.source_path)?;
                let tmp_svg = req.staged_dir.join(format!("dxf-{}.svg", Uuid::new_v4().simple()));
                fs::write(&tmp_svg, svg.as_bytes())?;
                let res = crate::engines::image::convert_with_settings(
                    &tmp_svg,
                    &to,
                    req.staged_output,
                    req.staged_dir,
                    req.settings,
                    req.cancel,
                );
                let _ = fs::remove_file(&tmp_svg);
                res?;
            }
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        if MESH_FORMATS.contains(&from.as_str()) {
            let tris = load_mesh(req.source_path, &from)?;
            if tris.is_empty() {
                return Err(EngineError::ConversionFailed(
                    "3D model contains no valid triangles".to_string(),
                ));
            }
            let title = req
                .source_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("model");

            if MESH_FORMATS.contains(&to.as_str()) {
                write_mesh(&tris, req.staged_output, &to)?;
            } else if to == "svg" {
                let svg = mesh_to_isometric_svg(&tris, title);
                fs::write(req.staged_output, svg.as_bytes())?;
            } else if to == "dxf" {
                let dxf = mesh_to_dxf(&tris);
                fs::write(req.staged_output, dxf.as_bytes())?;
            } else if to == "gif" {
                render_turntable_gif(&tris, req.staged_output, 36, 480, 14, req.cancel)?;
            } else if RASTER_OUTPUTS.contains(&to.as_str()) {
                let img = render_blueprint_image(title, &tris);
                save_raster(&img, &to, req.staged_output)?;
            } else if to == "pdf" {
                let img = render_blueprint_image(title, &tris);
                let tmp_png = req.staged_dir.join(format!("bp-{}.png", Uuid::new_v4().simple()));
                img.save_with_format(&tmp_png, ImageFormat::Png)
                    .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
                let res = bridge::convert_pdf_from_images(
                    req.staged_output,
                    std::slice::from_ref(&tmp_png),
                    Some(req.cancel),
                );
                let _ = fs::remove_file(&tmp_png);
                res.map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
            } else {
                return Err(EngineError::Unsupported(format!(
                    "Unsupported mesh target format: .{to}"
                )));
            }
            return Ok(ConversionOutcome::single(
                req.staged_output.to_path_buf(),
                self.name(),
            ));
        }

        Err(EngineError::Unsupported(format!(
            "Unsupported 3D/Vector/Geo route: .{from} -> .{to}"
        )))
    }
}

// =============================================================================
// Public QuickLook Interactive 3D & Blueprint & Turntable API
// =============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractiveMeshData {
    pub positions: Vec<f32>,
    pub normals: Vec<f32>,
    pub indices: Vec<u32>,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub size_x: f32,
    pub size_y: f32,
    pub size_z: f32,
}

pub fn build_interactive_mesh_data(path: &Path) -> Result<InteractiveMeshData, EngineError> {
    let ext = FormatRegistry::canonical_extension(
        path.extension().and_then(|s| s.to_str()).unwrap_or(""),
    );
    let tris = load_mesh(path, &ext)?;
    if tris.is_empty() {
        return Err(EngineError::ConversionFailed("Mesh has no triangles".into()));
    }
    let (verts, faces) = build_indexed_mesh(&tris);

    let (mut min_x, mut min_y, mut min_z) = (f32::MAX, f32::MAX, f32::MAX);
    let (mut max_x, mut max_y, mut max_z) = (f32::MIN, f32::MIN, f32::MIN);
    for v in &verts {
        min_x = min_x.min(v.x);
        min_y = min_y.min(v.y);
        min_z = min_z.min(v.z);
        max_x = max_x.max(v.x);
        max_y = max_y.max(v.y);
        max_z = max_z.max(v.z);
    }
    let size_x = (max_x - min_x).max(0.0);
    let size_y = (max_y - min_y).max(0.0);
    let size_z = (max_z - min_z).max(0.0);
    let max_side = size_x.max(size_y).max(size_z);
    let scale = if max_side > 1e-12 && max_side.is_finite() {
        2.0 / max_side
    } else {
        1.0
    };
    let cx = (min_x + max_x) * 0.5;
    let cy = (min_y + max_y) * 0.5;
    let cz = (min_z + max_z) * 0.5;
    let z_up = matches!(ext.as_str(), "stl" | "3mf");

    let mut positions = vec![0.0f32; verts.len() * 3];
    for (i, v) in verts.iter().enumerate() {
        let x = (v.x - cx) * scale;
        let y = (v.y - cy) * scale;
        let z = (v.z - cz) * scale;
        let o = i * 3;
        positions[o] = x;
        if z_up {
            positions[o + 1] = z;
            positions[o + 2] = -y;
        } else {
            positions[o + 1] = y;
            positions[o + 2] = z;
        }
    }

    let mut indices = Vec::with_capacity(faces.len() * 3);
    let mut normals = vec![0.0f32; positions.len()];
    for (a, b, c) in &faces {
        indices.push(*a as u32);
        indices.push(*b as u32);
        indices.push(*c as u32);
        let (ia, ib, ic) = (a * 3, b * 3, c * 3);
        let ux = positions[ib] - positions[ia];
        let uy = positions[ib + 1] - positions[ia + 1];
        let uz = positions[ib + 2] - positions[ia + 2];
        let vx = positions[ic] - positions[ia];
        let vy = positions[ic + 1] - positions[ia + 1];
        let vz = positions[ic + 2] - positions[ia + 2];
        let nx = uy * vz - uz * vy;
        let ny = uz * vx - ux * vz;
        let nz = ux * vy - uy * vx;
        if nx.is_finite() && ny.is_finite() && nz.is_finite() {
            for idx in [ia, ib, ic] {
                normals[idx] += nx;
                normals[idx + 1] += ny;
                normals[idx + 2] += nz;
            }
        }
    }
    for chunk in normals.as_chunks_mut::<3>().0 {
        let len = (chunk[0] * chunk[0] + chunk[1] * chunk[1] + chunk[2] * chunk[2]).sqrt();
        if len > 1e-20 && len.is_finite() {
            chunk[0] /= len;
            chunk[1] /= len;
            chunk[2] /= len;
        } else {
            chunk[0] = 0.0;
            chunk[1] = 1.0;
            chunk[2] = 0.0;
        }
    }

    Ok(InteractiveMeshData {
        vertex_count: verts.len(),
        triangle_count: faces.len(),
        positions,
        normals,
        indices,
        size_x,
        size_y,
        size_z,
    })
}

pub fn render_turntable_gif_for_file(
    path: &Path,
    output_gif: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let ext = FormatRegistry::canonical_extension(
        path.extension().and_then(|s| s.to_str()).unwrap_or(""),
    );
    let tris = load_mesh(path, &ext)?;
    if tris.is_empty() {
        return Err(EngineError::ConversionFailed("Mesh has no triangles".into()));
    }
    render_turntable_gif(&tris, output_gif, 36, 480, 14, cancel)
}

// =============================================================================
// 3D Geometry Model & Loaders
// =============================================================================

#[derive(Debug, Clone, Copy)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    fn norm(self) -> Self {
        let len = (self.x * self.x + self.y * self.y + self.z * self.z).sqrt();
        if len > 1e-12 && len.is_finite() {
            Self::new(self.x / len, self.y / len, self.z / len)
        } else {
            Self::new(0.0, 1.0, 0.0)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Triangle {
    pub a: Vec3,
    pub b: Vec3,
    pub c: Vec3,
}

impl Triangle {
    fn new(a: Vec3, b: Vec3, c: Vec3) -> Self {
        Self { a, b, c }
    }
    fn normal(self) -> Vec3 {
        self.b.sub(self.a).cross(self.c.sub(self.a)).norm()
    }
}

fn push_tri(tris: &mut Vec<Triangle>, t: Triangle) -> Result<(), EngineError> {
    if tris.len() >= MAX_TRIANGLES {
        return Err(EngineError::ConversionFailed(format!(
            "3D mesh exceeds {MAX_TRIANGLES} triangle safety limit"
        )));
    }
    tris.push(t);
    Ok(())
}

pub fn load_mesh(path: &Path, ext: &str) -> Result<Vec<Triangle>, EngineError> {
    match ext {
        "stl" => load_stl(path),
        "obj" => load_obj(path),
        "ply" => load_ply(path),
        "glb" | "gltf" => load_glb_or_gltf(path, ext),
        "3mf" => load_3mf(path),
        "dae" => load_dae(path),
        "fbx" => load_fbx(path),
        other => Err(EngineError::Unsupported(format!(
            "Unsupported 3D mesh format: .{other}"
        ))),
    }
}

fn build_indexed_mesh(tris: &[Triangle]) -> (Vec<Vec3>, Vec<(usize, usize, usize)>) {
    let mut verts = Vec::new();
    let mut map: HashMap<(i64, i64, i64), usize> = HashMap::new();
    let mut faces = Vec::with_capacity(tris.len());
    let quantize = |v: Vec3| -> (i64, i64, i64) {
        (
            (v.x as f64 * 100_000.0).round() as i64,
            (v.y as f64 * 100_000.0).round() as i64,
            (v.z as f64 * 100_000.0).round() as i64,
        )
    };
    let mut intern = |v: Vec3| -> usize {
        let key = quantize(v);
        if let Some(&idx) = map.get(&key) {
            return idx;
        }
        let idx = verts.len();
        verts.push(v);
        map.insert(key, idx);
        idx
    };
    for t in tris {
        faces.push((intern(t.a), intern(t.b), intern(t.c)));
    }
    (verts, faces)
}

// --- STL ---
fn load_stl(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let bytes = fs::read(path)?;
    if bytes.len() >= 84 {
        let tri_count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        let expected_len = 84usize.saturating_add(tri_count.saturating_mul(50));
        if tri_count > 0 && expected_len == bytes.len() {
            return load_stl_binary(&bytes[84..], tri_count);
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.trim_start().to_ascii_lowercase().starts_with("solid") {
        let ascii = load_stl_ascii(&text)?;
        if !ascii.is_empty() {
            return Ok(ascii);
        }
    }
    if bytes.len() >= 84 {
        let tri_count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        return load_stl_binary(&bytes[84..], tri_count);
    }
    Ok(Vec::new())
}

fn load_stl_binary(data: &[u8], tri_count: usize) -> Result<Vec<Triangle>, EngineError> {
    let mut tris = Vec::with_capacity(tri_count.min(MAX_TRIANGLES));
    for i in 0..tri_count {
        let off = i * 50;
        if off + 50 > data.len() {
            break;
        }
        let f = |rel: usize| -> f32 {
            f32::from_le_bytes([
                data[off + rel],
                data[off + rel + 1],
                data[off + rel + 2],
                data[off + rel + 3],
            ])
        };
        let a = Vec3::new(f(12), f(16), f(20));
        let b = Vec3::new(f(24), f(28), f(32));
        let c = Vec3::new(f(36), f(40), f(44));
        push_tri(&mut tris, Triangle::new(a, b, c))?;
    }
    Ok(tris)
}

fn load_stl_ascii(text: &str) -> Result<Vec<Triangle>, EngineError> {
    let mut tris = Vec::new();
    let mut current = Vec::with_capacity(3);
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("vertex").or_else(|| t.strip_prefix("VERTEX")) {
            let nums: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|p| p.parse::<f32>().ok())
                .collect();
            if nums.len() >= 3 {
                current.push(Vec3::new(nums[0], nums[1], nums[2]));
                if current.len() == 3 {
                    push_tri(&mut tris, Triangle::new(current[0], current[1], current[2]))?;
                    current.clear();
                }
            }
        }
    }
    Ok(tris)
}

// --- OBJ ---
fn load_obj(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let text = read_file_lossless(path)?;
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        match parts.next() {
            Some("v") => {
                let coords: Vec<f32> = parts.filter_map(|p| p.parse::<f32>().ok()).collect();
                if coords.len() >= 3 {
                    verts.push(Vec3::new(coords[0], coords[1], coords[2]));
                }
            }
            Some("f") => {
                let mut indices = Vec::new();
                for tok in parts {
                    let v_tok = tok.split('/').next().unwrap_or("");
                    if let Ok(raw_idx) = v_tok.parse::<isize>() {
                        let resolved = if raw_idx < 0 {
                            verts.len() as isize + raw_idx
                        } else {
                            raw_idx - 1
                        };
                        if resolved >= 0 && (resolved as usize) < verts.len() {
                            indices.push(resolved as usize);
                        }
                    }
                }
                for i in 1..indices.len().saturating_sub(1) {
                    push_tri(
                        &mut tris,
                        Triangle::new(verts[indices[0]], verts[indices[i]], verts[indices[i + 1]]),
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(tris)
}

// --- PLY (ASCII + binary_little_endian) ---
fn load_ply(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let bytes = fs::read(path)?;
    let header_end = bytes
        .windows(10)
        .position(|w| w == b"end_header")
        .map(|pos| {
            let mut p = pos + 10;
            if p < bytes.len() && bytes[p] == b'\r' {
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'\n' {
                p += 1;
            }
            p
        })
        .ok_or_else(|| EngineError::ConversionFailed("Invalid PLY header".into()))?;

    let header = String::from_utf8_lossy(&bytes[..header_end]);
    let mut is_ascii = false;
    let mut is_little = false;
    let mut vertex_count = 0usize;
    let mut face_count = 0usize;
    let mut current_el = "";
    let mut vertex_props: Vec<String> = Vec::new();

    for line in header.lines() {
        let t = line.trim();
        let toks: Vec<&str> = t.split_whitespace().collect();
        if toks.is_empty() {
            continue;
        }
        match toks[0] {
            "format" if toks.len() >= 2 => {
                is_ascii = toks[1] == "ascii";
                is_little = toks[1] == "binary_little_endian";
            }
            "element" if toks.len() >= 3 => {
                current_el = match toks[1] {
                    "vertex" => {
                        vertex_count = toks[2].parse().unwrap_or(0);
                        "vertex"
                    }
                    "face" => {
                        face_count = toks[2].parse().unwrap_or(0);
                        "face"
                    }
                    _ => "",
                };
            }
            "property" if current_el == "vertex" && toks.len() >= 3 => {
                vertex_props.push(toks[1].to_string());
            }
            _ => {}
        }
    }

    let mut verts = Vec::with_capacity(vertex_count);
    let mut tris = Vec::new();

    if is_ascii {
        let body = String::from_utf8_lossy(&bytes[header_end..]);
        let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
        for _ in 0..vertex_count {
            let Some(line) = lines.next() else { break };
            let nums: Vec<f32> = line.split_whitespace().filter_map(|p| p.parse().ok()).collect();
            if nums.len() >= 3 {
                verts.push(Vec3::new(nums[0], nums[1], nums[2]));
            }
        }
        for _ in 0..face_count {
            let Some(line) = lines.next() else { break };
            let nums: Vec<usize> = line.split_whitespace().filter_map(|p| p.parse().ok()).collect();
            if nums.len() >= 4 {
                let n = nums[0].min(nums.len() - 1);
                for i in 1..n.saturating_sub(1) {
                    let (a, b, c) = (nums[1], nums[1 + i], nums[2 + i]);
                    if a < verts.len() && b < verts.len() && c < verts.len() {
                        push_tri(&mut tris, Triangle::new(verts[a], verts[b], verts[c]))?;
                    }
                }
            }
        }
        return Ok(tris);
    }

    if !is_little {
        return Err(EngineError::Unsupported("Unsupported PLY binary endianness".into()));
    }

    let body = &bytes[header_end..];
    let mut off = 0usize;
    let prop_size = |ty: &str| -> usize {
        match ty {
            "char" | "uchar" | "int8" | "uint8" => 1,
            "short" | "ushort" | "int16" | "uint16" => 2,
            "int" | "uint" | "int32" | "uint32" | "float" | "float32" => 4,
            "double" | "float64" => 8,
            _ => 4,
        }
    };
    let stride: usize = vertex_props.iter().map(|t| prop_size(t)).sum();
    let is_double_xyz = vertex_props.first().is_some_and(|t| t == "double" || t == "float64");

    for _ in 0..vertex_count {
        if off + stride > body.len() || stride < 12 {
            break;
        }
        let v = if is_double_xyz && stride >= 24 {
            let d = |rel: usize| -> f32 {
                f64::from_le_bytes(body[off + rel..off + rel + 8].try_into().unwrap()) as f32
            };
            Vec3::new(d(0), d(8), d(16))
        } else {
            let f = |rel: usize| -> f32 {
                f32::from_le_bytes(body[off + rel..off + rel + 4].try_into().unwrap())
            };
            Vec3::new(f(0), f(4), f(8))
        };
        verts.push(v);
        off += stride;
    }

    for _ in 0..face_count {
        if off >= body.len() {
            break;
        }
        let cnt = body[off] as usize;
        off += 1;
        let mut idxs = Vec::with_capacity(cnt);
        for _ in 0..cnt {
            if off + 4 > body.len() {
                break;
            }
            idxs.push(u32::from_le_bytes(body[off..off + 4].try_into().unwrap()) as usize);
            off += 4;
        }
        for i in 1..idxs.len().saturating_sub(1) {
            if idxs[0] < verts.len() && idxs[i] < verts.len() && idxs[i + 1] < verts.len() {
                push_tri(&mut tris, Triangle::new(verts[idxs[0]], verts[idxs[i]], verts[idxs[i + 1]]))?;
            }
        }
    }
    Ok(tris)
}

// --- GLB / GLTF ---
fn load_glb_or_gltf(path: &Path, ext: &str) -> Result<Vec<Triangle>, EngineError> {
    let bytes = fs::read(path)?;
    let (json_val, bin_chunk): (Value, Option<Vec<u8>>) = if ext == "glb" {
        if bytes.len() < 12 || &bytes[0..4] != b"glTF" {
            return Err(EngineError::ConversionFailed("Invalid GLB magic header".into()));
        }
        let mut pos = 12usize;
        let mut json_bytes = None;
        let mut bin_bytes = None;
        while pos + 8 <= bytes.len() {
            let chunk_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
            let chunk_type = &bytes[pos + 4..pos + 8];
            pos += 8;
            if pos + chunk_len > bytes.len() {
                break;
            }
            if chunk_type == b"JSON" {
                json_bytes = Some(bytes[pos..pos + chunk_len].to_vec());
            } else if chunk_type == b"BIN\0" {
                bin_bytes = Some(bytes[pos..pos + chunk_len].to_vec());
            }
            pos += chunk_len;
        }
        let jb = json_bytes.ok_or_else(|| EngineError::ConversionFailed("GLB missing JSON chunk".into()))?;
        let val: Value = serde_json::from_slice(&jb)
            .map_err(|e| EngineError::ConversionFailed(format!("Invalid GLB JSON: {e}")))?;
        (val, bin_bytes)
    } else {
        let val: Value = serde_json::from_slice(&bytes)
            .map_err(|e| EngineError::ConversionFailed(format!("Invalid glTF JSON: {e}")))?;
        (val, None)
    };

    let buffers_arr = json_val.get("buffers").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut loaded_buffers: Vec<Vec<u8>> = Vec::with_capacity(buffers_arr.len());
    for (idx, buf_obj) in buffers_arr.iter().enumerate() {
        if let Some(uri) = buf_obj.get("uri").and_then(Value::as_str) {
            loaded_buffers.push(read_safe_gltf_buffer_uri(path, uri)?);
        } else if idx == 0 {
            loaded_buffers.push(bin_chunk.clone().unwrap_or_default());
        } else {
            loaded_buffers.push(Vec::new());
        }
    }

    let buffer_views = json_val.get("bufferViews").and_then(Value::as_array).cloned().unwrap_or_default();
    let accessors = json_val.get("accessors").and_then(Value::as_array).cloned().unwrap_or_default();
    let meshes = json_val.get("meshes").and_then(Value::as_array).cloned().unwrap_or_default();

    let mut tris = Vec::new();
    for mesh in &meshes {
        let Some(prims) = mesh.get("primitives").and_then(Value::as_array) else {
            continue;
        };
        for prim in prims {
            let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
            if mode != 4 {
                continue;
            }
            let Some(pos_acc_idx) = prim
                .get("attributes")
                .and_then(|a| a.get("POSITION"))
                .and_then(Value::as_u64)
                .map(|x| x as usize)
            else {
                continue;
            };
            let positions = read_gltf_vec3_accessor(pos_acc_idx, &accessors, &buffer_views, &loaded_buffers)?;
            if let Some(idx_acc) = prim.get("indices").and_then(Value::as_u64).map(|x| x as usize) {
                let indices = read_gltf_index_accessor(idx_acc, &accessors, &buffer_views, &loaded_buffers)?;
                for tri in indices.as_chunks::<3>().0 {
                    if tri[0] < positions.len() && tri[1] < positions.len() && tri[2] < positions.len() {
                        push_tri(&mut tris, Triangle::new(positions[tri[0]], positions[tri[1]], positions[tri[2]]))?;
                    }
                }
            } else {
                for tri in positions.as_chunks::<3>().0 {
                    push_tri(&mut tris, Triangle::new(tri[0], tri[1], tri[2]))?;
                }
            }
        }
    }
    Ok(tris)
}

fn read_safe_gltf_buffer_uri(gltf_path: &Path, uri: &str) -> Result<Vec<u8>, EngineError> {
    if let Some(rest) = uri.strip_prefix("data:") {
        if let Some((_, b64)) = rest.split_once(";base64,") {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim().as_bytes())
                .map_err(|e| EngineError::ConversionFailed(format!("Invalid glTF base64 buffer: {e}")))?;
            if decoded.len() > MAX_GLTF_BUFFER_BYTES {
                return Err(EngineError::ConversionFailed("glTF buffer exceeds 128 MiB limit".into()));
            }
            return Ok(decoded);
        }
        return Err(EngineError::ConversionFailed("Unsupported glTF data URI".into()));
    }

    if uri.contains("://") || Path::new(uri).is_absolute() || uri.contains('\0') {
        return Err(EngineError::ConversionFailed(format!(
            "glTF external buffer URI blocked by offline sandbox policy: `{uri}`"
        )));
    }

    let base_dir = fs::canonicalize(
        gltf_path
            .parent()
            .ok_or_else(|| EngineError::ConversionFailed("Missing glTF parent directory".into()))?,
    )?;
    let rel = Path::new(uri);
    if rel.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(EngineError::ConversionFailed(
            "glTF buffer path traversal (`..`) rejected".into(),
        ));
    }
    let candidate = fs::canonicalize(base_dir.join(rel))
        .map_err(|e| EngineError::ConversionFailed(format!("Missing glTF external buffer `{uri}`: {e}")))?;
    if !candidate.starts_with(&base_dir) {
        return Err(EngineError::ConversionFailed(
            "glTF buffer escaped base directory".into(),
        ));
    }
    let meta = fs::metadata(&candidate)?;
    if meta.len() as usize > MAX_GLTF_BUFFER_BYTES {
        return Err(EngineError::ConversionFailed("glTF external buffer exceeds 128 MiB limit".into()));
    }
    Ok(fs::read(candidate)?)
}

fn gltf_accessor_slice<'a>(
    acc: &Value,
    views: &[Value],
    buffers: &'a [Vec<u8>],
) -> Option<(&'a [u8], usize, usize, usize)> {
    let view_idx = acc.get("bufferView")?.as_u64()? as usize;
    let view = views.get(view_idx)?;
    let buf_idx = view.get("buffer")?.as_u64()? as usize;
    let buf = buffers.get(buf_idx)?;
    let v_off = view.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let a_off = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let stride = view.get("byteStride").and_then(Value::as_u64).unwrap_or(0) as usize;
    let count = acc.get("count")?.as_u64()? as usize;
    let comp_type = acc.get("componentType")?.as_u64()? as usize;
    Some((buf, v_off + a_off, stride, count * 10_000 + comp_type))
}

fn read_gltf_vec3_accessor(
    idx: usize,
    accessors: &[Value],
    views: &[Value],
    buffers: &[Vec<u8>],
) -> Result<Vec<Vec3>, EngineError> {
    let acc = accessors
        .get(idx)
        .ok_or_else(|| EngineError::ConversionFailed("Invalid glTF POSITION accessor".into()))?;
    let (buf, start, stride, meta) = gltf_accessor_slice(acc, views, buffers)
        .ok_or_else(|| EngineError::ConversionFailed("Invalid glTF POSITION bufferView".into()))?;
    let count = meta / 10_000;
    let step = if stride >= 12 { stride } else { 12 };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = start + i * step;
        if off + 12 > buf.len() {
            break;
        }
        let f = |rel: usize| -> f32 {
            f32::from_le_bytes(buf[off + rel..off + rel + 4].try_into().unwrap())
        };
        out.push(Vec3::new(f(0), f(4), f(8)));
    }
    Ok(out)
}

fn read_gltf_index_accessor(
    idx: usize,
    accessors: &[Value],
    views: &[Value],
    buffers: &[Vec<u8>],
) -> Result<Vec<usize>, EngineError> {
    let acc = accessors
        .get(idx)
        .ok_or_else(|| EngineError::ConversionFailed("Invalid glTF indices accessor".into()))?;
    let (buf, start, stride, meta) = gltf_accessor_slice(acc, views, buffers)
        .ok_or_else(|| EngineError::ConversionFailed("Invalid glTF indices bufferView".into()))?;
    let count = meta / 10_000;
    let comp_type = meta % 10_000;
    let elem_sz = match comp_type {
        5121 => 1,
        5123 => 2,
        _ => 4,
    };
    let step = if stride >= elem_sz { stride } else { elem_sz };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = start + i * step;
        if off + elem_sz > buf.len() {
            break;
        }
        let val = match comp_type {
            5121 => buf[off] as usize,
            5123 => u16::from_le_bytes([buf[off], buf[off + 1]]) as usize,
            _ => u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize,
        };
        out.push(val);
    }
    Ok(out)
}

// --- 3MF ---
fn load_3mf(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid 3MF archive: {e}")))?;
    let model_name = (0..archive.len())
        .find_map(|i| {
            archive.by_index(i).ok().and_then(|e| {
                let n = e.name().to_string();
                n.to_ascii_lowercase().ends_with(".model").then_some(n)
            })
        })
        .ok_or_else(|| EngineError::ConversionFailed("3MF archive missing .model entry".into()))?;

    let mut xml = String::new();
    archive
        .by_name(&model_name)
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?
        .read_to_string(&mut xml)?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    let mut in_mesh = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if e.local_name().as_ref() == b"mesh" => {
                in_mesh = true;
                verts.clear();
            }
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if in_mesh => match e.local_name().as_ref() {
                b"vertex" => {
                    let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
                    for a in e.attributes().flatten() {
                        let k = a.key.local_name();
                        if let Ok(val) = a.unescape_value().map(|v| v.parse::<f32>().unwrap_or(0.0)) {
                            match k.as_ref() {
                                b"x" => x = val,
                                b"y" => y = val,
                                b"z" => z = val,
                                _ => {}
                            }
                        }
                    }
                    verts.push(Vec3::new(x, y, z));
                }
                b"triangle" => {
                    let (mut v1, mut v2, mut v3) = (usize::MAX, usize::MAX, usize::MAX);
                    for a in e.attributes().flatten() {
                        let k = a.key.local_name();
                        if let Ok(val) = a.unescape_value() {
                            if let Ok(idx) = val.parse::<usize>() {
                                match k.as_ref() {
                                    b"v1" => v1 = idx,
                                    b"v2" => v2 = idx,
                                    b"v3" => v3 = idx,
                                    _ => {}
                                }
                            }
                        }
                    }
                    if v1 < verts.len() && v2 < verts.len() && v3 < verts.len() {
                        push_tri(&mut tris, Triangle::new(verts[v1], verts[v2], verts[v3]))?;
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == b"mesh" => in_mesh = false,
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid 3MF XML: {e}"))),
        }
        buf.clear();
    }
    Ok(tris)
}

// --- Collada DAE ---
fn load_dae(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let xml = read_file_lossless(path)?;
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut float_arrays: HashMap<String, Vec<f32>> = HashMap::new();
    let mut cur_id = String::new();
    let mut text_buf = String::new();
    let mut in_float_arr = false;
    let mut in_p = false;
    let mut active_mesh_positions: Option<Vec<Vec3>> = None;
    let mut cur_stride = 1usize;
    let mut tris = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"geometry" => active_mesh_positions = None,
                b"float_array" => {
                    in_float_arr = true;
                    text_buf.clear();
                    cur_id = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == b"id")
                        .and_then(|a| a.unescape_value().ok())
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                }
                b"triangles" | b"polylist" => cur_stride = 0,
                b"p" => {
                    in_p = true;
                    text_buf.clear();
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if e.local_name().as_ref() == b"input" {
                    let mut semantic = String::new();
                    let mut source_id = String::new();
                    let mut offset = 0usize;
                    for a in e.attributes().flatten() {
                        match a.key.local_name().as_ref() {
                            b"semantic" => semantic = a.unescape_value().map(|v| v.into_owned()).unwrap_or_default(),
                            b"source" => source_id = a.unescape_value().map(|v| v.trim_start_matches('#').to_string()).unwrap_or_default(),
                            b"offset" => offset = a.unescape_value().ok().and_then(|v| v.parse().ok()).unwrap_or(0),
                            _ => {}
                        }
                    }
                    if cur_stride <= offset {
                        cur_stride = offset + 1;
                    }
                    if semantic == "POSITION" || semantic == "VERTEX" {
                        if let Some(floats) = float_arrays.get(&source_id) {
                            active_mesh_positions = Some(
                                floats
                                    .as_chunks::<3>()
                                    .0
                                    .iter()
                                    .map(|c| Vec3::new(c[0], c[1], c[2]))
                                    .collect(),
                            );
                        } else if let Some((_, first)) = float_arrays.iter().find(|(k, _)| k.contains("positions")) {
                            if active_mesh_positions.is_none() {
                                active_mesh_positions = Some(
                                    first
                                        .as_chunks::<3>()
                                        .0
                                        .iter()
                                        .map(|c| Vec3::new(c[0], c[1], c[2]))
                                        .collect(),
                                );
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(t)) if in_float_arr || in_p => {
                if let Ok(s) = t.unescape() {
                    text_buf.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"float_array" if in_float_arr => {
                    in_float_arr = false;
                    let vals: Vec<f32> = text_buf.split_whitespace().filter_map(|p| p.parse().ok()).collect();
                    if active_mesh_positions.is_none() && (cur_id.to_ascii_lowercase().contains("position") || vals.len() >= 9) {
                        active_mesh_positions = Some(
                            vals.as_chunks::<3>()
                                .0
                                .iter()
                                .map(|c| Vec3::new(c[0], c[1], c[2]))
                                .collect(),
                        );
                    }
                    float_arrays.insert(cur_id.clone(), vals);
                }
                b"p" if in_p => {
                    in_p = false;
                    if let Some(ref verts) = active_mesh_positions {
                        let stride = cur_stride.max(1);
                        let indices: Vec<usize> = text_buf
                            .split_whitespace()
                            .filter_map(|p| p.parse::<usize>().ok())
                            .collect();
                        let vert_idxs: Vec<usize> = indices.iter().step_by(stride).copied().collect();
                        for tri in vert_idxs.as_chunks::<3>().0 {
                            if tri[0] < verts.len() && tri[1] < verts.len() && tri[2] < verts.len() {
                                push_tri(&mut tris, Triangle::new(verts[tri[0]], verts[tri[1]], verts[tri[2]]))?;
                            }
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid DAE XML: {e}"))),
        }
        buf.clear();
    }
    Ok(tris)
}

// --- FBX (ASCII + Binary with Zlib vertex/index decompression) ---
fn load_fbx(path: &Path) -> Result<Vec<Triangle>, EngineError> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(b"Kaydara FBX Binary  \0") {
        return load_fbx_binary(&bytes);
    }
    let text = String::from_utf8_lossy(&bytes);
    load_fbx_ascii(&text)
}

fn load_fbx_ascii(text: &str) -> Result<Vec<Triangle>, EngineError> {
    let verts_re = Regex::new(r"(?s)Vertices:\s*\*?\d*\s*\{[^}]*?a:\s*([^}]+)\}").unwrap();
    let idx_re = Regex::new(r"(?s)PolygonVertexIndex:\s*\*?\d*\s*\{[^}]*?a:\s*([^}]+)\}").unwrap();

    let mut all_tris = Vec::new();
    let mut v_caps: Vec<Vec<Vec3>> = Vec::new();
    for cap in verts_re.captures_iter(text) {
        let floats: Vec<f32> = cap[1]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        v_caps.push(
            floats
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| Vec3::new(c[0], c[1], c[2]))
                .collect(),
        );
    }
    for (m_idx, cap) in idx_re.captures_iter(text).enumerate() {
        let Some(verts) = v_caps.get(m_idx) else { break };
        let indices: Vec<i32> = cap[1]
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        triangulate_fbx_indices(verts, &indices, &mut all_tris)?;
    }
    Ok(all_tris)
}

fn triangulate_fbx_indices(
    verts: &[Vec3],
    indices: &[i32],
    tris: &mut Vec<Triangle>,
) -> Result<(), EngineError> {
    let mut poly: Vec<usize> = Vec::new();
    for &raw in indices {
        let is_end = raw < 0;
        let idx = if is_end { (!raw) as usize } else { raw as usize };
        if idx < verts.len() {
            poly.push(idx);
        }
        if is_end {
            for i in 1..poly.len().saturating_sub(1) {
                push_tri(
                    tris,
                    Triangle::new(verts[poly[0]], verts[poly[i]], verts[poly[i + 1]]),
                )?;
            }
            poly.clear();
        }
    }
    Ok(())
}

fn load_fbx_binary(data: &[u8]) -> Result<Vec<Triangle>, EngineError> {
    if data.len() < 27 {
        return Err(EngineError::ConversionFailed("Truncated FBX binary".into()));
    }
    let version = u32::from_le_bytes(data[23..27].try_into().unwrap());
    let is_64 = version >= 7500;
    let mut pos = 27usize;
    let mut tris = Vec::new();
    let mut cur_verts: Option<Vec<Vec3>> = None;
    let mut cur_indices: Option<Vec<i32>> = None;

    fn read_node(
        data: &[u8],
        pos: &mut usize,
        is_64: bool,
        cur_verts: &mut Option<Vec<Vec3>>,
        cur_indices: &mut Option<Vec<i32>>,
        tris: &mut Vec<Triangle>,
    ) -> Result<bool, EngineError> {
        let hdr_len = if is_64 { 25 } else { 13 };
        if *pos + hdr_len > data.len() {
            return Ok(false);
        }
        let (end_offset, num_props, prop_len, name_len) = if is_64 {
            (
                u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize,
                u64::from_le_bytes(data[*pos + 8..*pos + 16].try_into().unwrap()) as usize,
                u64::from_le_bytes(data[*pos + 16..*pos + 24].try_into().unwrap()) as usize,
                data[*pos + 24] as usize,
            )
        } else {
            (
                u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize,
                u32::from_le_bytes(data[*pos + 4..*pos + 8].try_into().unwrap()) as usize,
                u32::from_le_bytes(data[*pos + 8..*pos + 12].try_into().unwrap()) as usize,
                data[*pos + 12] as usize,
            )
        };
        *pos += hdr_len;
        if end_offset == 0 {
            return Ok(false);
        }
        if *pos + name_len > data.len() || end_offset > data.len() {
            return Ok(false);
        }
        let name = String::from_utf8_lossy(&data[*pos..*pos + name_len]).into_owned();
        *pos += name_len;
        let props_start = *pos;
        let props_end = (props_start + prop_len).min(end_offset);

        if (name == "Vertices" || name == "PolygonVertexIndex") && num_props >= 1 && props_start + 13 <= props_end {
            let ty = data[props_start];
            let arr_len = u32::from_le_bytes(data[props_start + 1..props_start + 5].try_into().unwrap()) as usize;
            let encoding = u32::from_le_bytes(data[props_start + 5..props_start + 9].try_into().unwrap());
            let comp_len = u32::from_le_bytes(data[props_start + 9..props_start + 13].try_into().unwrap()) as usize;
            let raw_start = props_start + 13;
            let raw_end = (raw_start + comp_len).min(props_end);
            let raw_slice = &data[raw_start..raw_end];
            let decoded: Vec<u8> = if encoding == 1 {
                let mut z = ZlibDecoder::new(raw_slice);
                let mut out = Vec::new();
                let _ = z.read_to_end(&mut out);
                out
            } else {
                raw_slice.to_vec()
            };
            if name == "Vertices" && ty == b'd' {
                let floats: Vec<f32> = decoded
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .take(arr_len)
                    .map(|c| f64::from_le_bytes(*c) as f32)
                    .collect();
                *cur_verts = Some(floats.as_chunks::<3>().0.iter().map(|c| Vec3::new(c[0], c[1], c[2])).collect());
            } else if name == "PolygonVertexIndex" && ty == b'i' {
                let idxs: Vec<i32> = decoded
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .take(arr_len)
                    .map(|c| i32::from_le_bytes(*c))
                    .collect();
                *cur_indices = Some(idxs);
            }
        }

        *pos = props_end;
        while *pos < end_offset {
            if !read_node(data, pos, is_64, cur_verts, cur_indices, tris)? {
                break;
            }
        }
        if name == "Geometry" {
            if let (Some(v), Some(i)) = (cur_verts.take(), cur_indices.take()) {
                triangulate_fbx_indices(&v, &i, tris)?;
            }
            *cur_verts = None;
            *cur_indices = None;
        }
        *pos = end_offset;
        Ok(true)
    }

    while pos < data.len() {
        if !read_node(data, &mut pos, is_64, &mut cur_verts, &mut cur_indices, &mut tris)? {
            break;
        }
    }
    Ok(tris)
}

// =============================================================================
// 3D Writers
// =============================================================================

pub fn write_mesh(tris: &[Triangle], path: &Path, ext: &str) -> Result<(), EngineError> {
    match ext {
        "stl" => write_stl_ascii(tris, path),
        "obj" => write_obj(tris, path),
        "ply" => write_ply_ascii(tris, path),
        "glb" => write_glb(tris, path),
        "gltf" => write_gltf(tris, path),
        "3mf" => write_3mf(tris, path),
        "dae" => write_dae(tris, path),
        "fbx" => write_fbx_ascii(tris, path),
        other => Err(EngineError::Unsupported(format!(
            "Unsupported mesh write format: .{other}"
        ))),
    }
}

fn write_stl_ascii(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let mut out = String::from("solid flip_mesh\n");
    for t in tris {
        let n = t.normal();
        out.push_str(&format!(
            "  facet normal {} {} {}\n    outer loop\n      vertex {} {} {}\n      vertex {} {} {}\n      vertex {} {} {}\n    endloop\n  endfacet\n",
            n.x, n.y, n.z, t.a.x, t.a.y, t.a.z, t.b.x, t.b.y, t.b.z, t.c.x, t.c.y, t.c.z
        ));
    }
    out.push_str("endsolid flip_mesh\n");
    fs::write(path, out.as_bytes())?;
    Ok(())
}

fn write_obj(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (verts, faces) = build_indexed_mesh(tris);
    let mut out = String::from("# Generated by FLIP\n");
    for v in &verts {
        out.push_str(&format!("v {} {} {}\n", v.x, v.y, v.z));
    }
    for (a, b, c) in &faces {
        out.push_str(&format!("f {} {} {}\n", a + 1, b + 1, c + 1));
    }
    fs::write(path, out.as_bytes())?;
    Ok(())
}

fn write_ply_ascii(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (verts, faces) = build_indexed_mesh(tris);
    let mut out = format!(
        "ply\nformat ascii 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nelement face {}\nproperty list uchar int vertex_indices\nend_header\n",
        verts.len(),
        faces.len()
    );
    for v in &verts {
        out.push_str(&format!("{} {} {}\n", v.x, v.y, v.z));
    }
    for (a, b, c) in &faces {
        out.push_str(&format!("3 {a} {b} {c}\n"));
    }
    fs::write(path, out.as_bytes())?;
    Ok(())
}

fn build_gltf_payload(tris: &[Triangle], embed_base64: bool) -> (Vec<u8>, String) {
    let (verts, faces) = build_indexed_mesh(tris);
    let (mut min_x, mut min_y, mut min_z) = (f32::MAX, f32::MAX, f32::MAX);
    let (mut max_x, mut max_y, mut max_z) = (f32::MIN, f32::MIN, f32::MIN);

    let mut bin = Vec::with_capacity(verts.len() * 12 + faces.len() * 12);
    for v in &verts {
        min_x = min_x.min(v.x);
        min_y = min_y.min(v.y);
        min_z = min_z.min(v.z);
        max_x = max_x.max(v.x);
        max_y = max_y.max(v.y);
        max_z = max_z.max(v.z);
        bin.extend_from_slice(&v.x.to_le_bytes());
        bin.extend_from_slice(&v.y.to_le_bytes());
        bin.extend_from_slice(&v.z.to_le_bytes());
    }
    let pos_len = bin.len();
    for (a, b, c) in &faces {
        bin.extend_from_slice(&(*a as u32).to_le_bytes());
        bin.extend_from_slice(&(*b as u32).to_le_bytes());
        bin.extend_from_slice(&(*c as u32).to_le_bytes());
    }
    let idx_len = bin.len() - pos_len;
    let total_len = bin.len();

    let mut buffer_obj = json!({ "byteLength": total_len });
    if embed_base64 {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
        buffer_obj["uri"] = Value::String(format!("data:application/octet-stream;base64,{b64}"));
    }

    let doc = json!({
        "asset": { "version": "2.0", "generator": "FLIP" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "mode": 4 }] }],
        "buffers": [buffer_obj],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": pos_len, "byteLength": idx_len, "target": 34963 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": verts.len(), "type": "VEC3",
              "min": [min_x, min_y, min_z], "max": [max_x, max_y, max_z] },
            { "bufferView": 1, "componentType": 5125, "count": faces.len() * 3, "type": "SCALAR" }
        ]
    });
    (bin, doc.to_string())
}

fn write_glb(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (mut bin, json_str) = build_gltf_payload(tris, false);
    let mut json_bytes = json_str.into_bytes();
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut f = File::create(path)?;
    f.write_all(b"glTF")?;
    f.write_all(&2u32.to_le_bytes())?;
    f.write_all(&(total_len as u32).to_le_bytes())?;
    f.write_all(&(json_bytes.len() as u32).to_le_bytes())?;
    f.write_all(b"JSON")?;
    f.write_all(&json_bytes)?;
    f.write_all(&(bin.len() as u32).to_le_bytes())?;
    f.write_all(b"BIN\0")?;
    f.write_all(&bin)?;
    Ok(())
}

fn write_gltf(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (_, json_str) = build_gltf_payload(tris, true);
    fs::write(path, json_str.as_bytes())?;
    Ok(())
}

fn write_3mf(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (verts, faces) = build_indexed_mesh(tris);
    let mut model = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources><object id=\"1\" type=\"model\"><mesh><vertices>\n",
    );
    for v in &verts {
        model.push_str(&format!("<vertex x=\"{}\" y=\"{}\" z=\"{}\"/>\n", v.x, v.y, v.z));
    }
    model.push_str("</vertices><triangles>\n");
    for (a, b, c) in &faces {
        model.push_str(&format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>\n"));
    }
    model.push_str("</triangles></mesh></object></resources><build><item objectid=\"1\"/></build></model>");

    let ct = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>";

    let f = File::create(path)?;
    let mut zip = ZipWriter::new(f);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, body) in [
        ("[Content_Types].xml", ct.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ] {
        zip.start_file(name, opts)
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
        zip.write_all(body)?;
    }
    zip.finish()
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    Ok(())
}

fn write_dae(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (verts, faces) = build_indexed_mesh(tris);
    let floats: String = verts
        .iter()
        .map(|v| format!("{} {} {}", v.x, v.y, v.z))
        .collect::<Vec<_>>()
        .join(" ");
    let indices: String = faces
        .iter()
        .map(|(a, b, c)| format!("{a} {b} {c}"))
        .collect::<Vec<_>>()
        .join(" ");
    let dae = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
        <COLLADA xmlns=\"http://www.collada.org/2005/11/COLLADASchema\" version=\"1.4.1\">\n\
        <asset><unit name=\"meter\" meter=\"1\"/><up_axis>Y_UP</up_axis></asset>\n\
        <library_geometries><geometry id=\"mesh0\" name=\"mesh0\"><mesh>\n\
        <source id=\"mesh0-positions\"><float_array id=\"mesh0-positions-array\" count=\"{}\">{floats}</float_array>\n\
        <technique_common><accessor source=\"#mesh0-positions-array\" count=\"{}\" stride=\"3\"><param name=\"X\" type=\"float\"/><param name=\"Y\" type=\"float\"/><param name=\"Z\" type=\"float\"/></accessor></technique_common></source>\n\
        <vertices id=\"mesh0-vertices\"><input semantic=\"POSITION\" source=\"#mesh0-positions\"/></vertices>\n\
        <triangles count=\"{}\"><input semantic=\"VERTEX\" source=\"#mesh0-vertices\" offset=\"0\"/><p>{indices}</p></triangles>\n\
        </mesh></geometry></library_geometries>\n\
        <library_visual_scenes><visual_scene id=\"Scene\" name=\"Scene\"><node id=\"Node0\" name=\"Node0\"><instance_geometry url=\"#mesh0\"/></node></visual_scene></library_visual_scenes>\n\
        <scene><instance_visual_scene url=\"#Scene\"/></scene></COLLADA>\n",
        verts.len() * 3,
        verts.len(),
        faces.len()
    );
    fs::write(path, dae.as_bytes())?;
    Ok(())
}

fn write_fbx_ascii(tris: &[Triangle], path: &Path) -> Result<(), EngineError> {
    let (verts, faces) = build_indexed_mesh(tris);
    let v_str = verts
        .iter()
        .map(|v| format!("{},{},{}", v.x, v.y, v.z))
        .collect::<Vec<_>>()
        .join(",");
    let i_str = faces
        .iter()
        .map(|(a, b, c)| format!("{a},{b},{}", -((*c as i32) + 1)))
        .collect::<Vec<_>>()
        .join(",");
    let fbx = format!(
        "; FBX 7.4.0 project file\nFBXHeaderExtension:  {{\n  FBXHeaderVersion: 1003\n  FBXVersion: 7400\n}}\nObjects:  {{\n  Geometry: 1001, \"Geometry::Mesh\", \"Mesh\" {{\n    Vertices: *{} {{\n      a: {v_str}\n    }}\n    PolygonVertexIndex: *{} {{\n      a: {i_str}\n    }}\n    GeometryVersion: 124\n  }}\n  Model: 1002, \"Model::Mesh\", \"Mesh\" {{\n    Version: 232\n  }}\n}}\nConnections:  {{\n  C: \"OO\",1001,1002\n  C: \"OO\",1002,0\n}}\n",
        verts.len() * 3,
        faces.len() * 3
    );
    fs::write(path, fbx.as_bytes())?;
    Ok(())
}

// =============================================================================
// Software 3D Rasterizer: 4-View Blueprint & 360° Turntable GIF
// =============================================================================

fn compute_bounds(tris: &[Triangle]) -> (Vec3, f32) {
    let (mut min_x, mut min_y, mut min_z) = (f32::MAX, f32::MAX, f32::MAX);
    let (mut max_x, mut max_y, mut max_z) = (f32::MIN, f32::MIN, f32::MIN);
    for t in tris {
        for v in [t.a, t.b, t.c] {
            min_x = min_x.min(v.x);
            min_y = min_y.min(v.y);
            min_z = min_z.min(v.z);
            max_x = max_x.max(v.x);
            max_y = max_y.max(v.y);
            max_z = max_z.max(v.z);
        }
    }
    let center = Vec3::new(
        (min_x + max_x) * 0.5,
        (min_y + max_y) * 0.5,
        (min_z + max_z) * 0.5,
    );
    let span = (max_x - min_x).max(max_y - min_y).max(max_z - min_z).max(1e-4);
    (center, 1.0 / span)
}

fn rotate_vec(v: Vec3, yaw: f32, pitch: f32) -> Vec3 {
    let (sy, cy) = yaw.sin_cos();
    let x1 = v.x * cy + v.z * sy;
    let z1 = -v.x * sy + v.z * cy;
    let (sp, cp) = pitch.sin_cos();
    let y2 = v.y * cp - z1 * sp;
    let z2 = v.y * sp + z1 * cp;
    Vec3::new(x1, y2, z2)
}

#[allow(clippy::too_many_arguments)]
fn rasterize_shaded_view(
    img: &mut RgbaImage,
    x0: i32,
    y0: i32,
    vw: i32,
    vh: i32,
    tris: &[Triangle],
    center: Vec3,
    norm_scale: f32,
    yaw: f32,
    pitch: f32,
    base_rgb: [u8; 3],
) {
    let mut zbuf = vec![f32::NEG_INFINITY; (vw * vh) as usize];
    let scale = (vw.min(vh) as f32) * 0.78 * norm_scale;
    let cx = x0 as f32 + (vw as f32) * 0.5;
    let cy = y0 as f32 + (vh as f32) * 0.5;
    let light_dir = Vec3::new(0.45, 0.72, 0.55).norm();

    let project = |v: Vec3| -> Vec3 {
        let rv = rotate_vec(v.sub(center), yaw, pitch);
        Vec3::new(cx + rv.x * scale, cy - rv.y * scale, rv.z)
    };

    for t in tris {
        let pa = project(t.a);
        let pb = project(t.b);
        let pc = project(t.c);
        let area = (pb.x - pa.x) * (pc.y - pa.y) - (pb.y - pa.y) * (pc.x - pa.x);
        if area.abs() < 0.01 {
            continue;
        }
        let n = rotate_vec(t.normal(), yaw, pitch).norm();
        let diff = n.dot(light_dir).abs();
        let lum = (0.28 + 0.72 * diff).clamp(0.15, 1.0);
        let col = Rgba([
            (base_rgb[0] as f32 * lum) as u8,
            (base_rgb[1] as f32 * lum) as u8,
            (base_rgb[2] as f32 * lum) as u8,
            255,
        ]);

        let min_px = (pa.x.min(pb.x).min(pc.x).floor() as i32).max(x0);
        let max_px = (pa.x.max(pb.x).max(pc.x).ceil() as i32).min(x0 + vw - 1);
        let min_py = (pa.y.min(pb.y).min(pc.y).floor() as i32).max(y0);
        let max_py = (pa.y.max(pb.y).max(pc.y).ceil() as i32).min(y0 + vh - 1);

        let inv_area = 1.0 / area;
        for py in min_py..=max_py {
            for px in min_px..=max_px {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let w0 = ((pb.x - fx) * (pc.y - fy) - (pb.y - fy) * (pc.x - fx)) * inv_area;
                let w1 = ((pc.x - fx) * (pa.y - fy) - (pc.y - fy) * (pa.x - fx)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let z = w0 * pa.z + w1 * pb.z + w2 * pc.z;
                    let zi = ((py - y0) * vw + (px - x0)) as usize;
                    if z > zbuf[zi] {
                        zbuf[zi] = z;
                        img.put_pixel(px as u32, py as u32, col);
                    }
                }
            }
        }
    }
}

pub fn render_blueprint_image(_title: &str, tris: &[Triangle]) -> DynamicImage {
    const W: u32 = 1600;
    const H: u32 = 1200;
    let mut img: RgbaImage = ImageBuffer::from_pixel(W, H, Rgba([16, 22, 34, 255]));

    // Blueprint grid
    for y in (0..H).step_by(40) {
        for x in 0..W {
            img.put_pixel(x, y, Rgba([28, 42, 66, 255]));
        }
    }
    for x in (0..W).step_by(40) {
        for y in 0..H {
            img.put_pixel(x, y, Rgba([28, 42, 66, 255]));
        }
    }
    // Crosshair dividers
    for x in 0..W {
        img.put_pixel(x, H / 2, Rgba([64, 108, 168, 255]));
    }
    for y in 0..H {
        img.put_pixel(W / 2, y, Rgba([64, 108, 168, 255]));
    }

    let (center, scale) = compute_bounds(tris);
    let views = [
        (0, 0, 800, 600, 0.0f32, 0.0f32, [120, 198, 255]),         // Front
        (800, 0, 800, 600, 0.0f32, std::f32::consts::FRAC_PI_2, [120, 198, 255]), // Top
        (0, 600, 800, 600, std::f32::consts::FRAC_PI_2, 0.0f32, [120, 198, 255]), // Right
        (800, 600, 800, 600, 0.72f32, 0.48f32, [255, 138, 48]),    // Isometric Hero
    ];
    for (x0, y0, vw, vh, yaw, pitch, rgb) in views {
        rasterize_shaded_view(&mut img, x0, y0, vw, vh, tris, center, scale, yaw, pitch, rgb);
    }
    DynamicImage::ImageRgba8(img)
}

fn render_turntable_gif(
    tris: &[Triangle],
    output_gif: &Path,
    frames: usize,
    size: u32,
    fps: u32,
    cancel: &Arc<AtomicBool>,
) -> Result<(), EngineError> {
    let (center, scale) = compute_bounds(tris);
    let f = File::create(output_gif)?;
    let mut encoder = GifEncoder::new_with_speed(f, 10);
    encoder
        .set_repeat(Repeat::Infinite)
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    let delay = Delay::from_numer_denom_ms(1000 / fps.max(1), 1);

    for idx in 0..frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(EngineError::Cancelled);
        }
        let mut frame_img: RgbaImage = ImageBuffer::from_pixel(size, size, Rgba([20, 22, 27, 255]));
        for y in (0..size).step_by(32) {
            for x in 0..size {
                frame_img.put_pixel(x, y, Rgba([34, 38, 46, 255]));
            }
        }
        for x in (0..size).step_by(32) {
            for y in 0..size {
                frame_img.put_pixel(x, y, Rgba([34, 38, 46, 255]));
            }
        }
        let yaw = (idx as f32 / frames as f32) * std::f32::consts::TAU;
        rasterize_shaded_view(
            &mut frame_img,
            0,
            0,
            size as i32,
            size as i32,
            tris,
            center,
            scale,
            yaw,
            0.42,
            [255, 128, 36],
        );
        encoder
            .encode_frame(Frame::from_parts(frame_img, 0, 0, delay))
            .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    }
    Ok(())
}

fn save_raster(img: &DynamicImage, ext: &str, out: &Path) -> Result<(), EngineError> {
    match ext {
        "png" => img.save_with_format(out, ImageFormat::Png),
        "jpg" => DynamicImage::ImageRgb8(flatten_on_white(img)).save_with_format(out, ImageFormat::Jpeg),
        "webp" => img.save_with_format(out, ImageFormat::WebP),
        "bmp" => DynamicImage::ImageRgb8(flatten_on_white(img)).save_with_format(out, ImageFormat::Bmp),
        _ => return Err(EngineError::Unsupported(format!("Unsupported raster format .{ext}"))),
    }
    .map_err(|e| EngineError::ConversionFailed(e.to_string()))
}

// =============================================================================
// Vector CAD: SVG <-> DXF and Mesh Wireframe -> SVG / DXF
// =============================================================================

fn dxf_line(sb: &mut String, x1: f32, y1: f32, x2: f32, y2: f32) {
    sb.push_str(&format!(
        "0\nLINE\n8\n0\n10\n{x1:.4}\n20\n{y1:.4}\n30\n0\n11\n{x2:.4}\n21\n{y2:.4}\n31\n0\n"
    ));
}

fn mesh_to_isometric_svg(tris: &[Triangle], title: &str) -> String {
    let (center, scale) = compute_bounds(tris);
    let mut lines = String::new();
    let mut seen_edges: HashSet<(i32, i32, i32, i32)> = HashSet::new();
    let project = |v: Vec3| -> (f32, f32) {
        let rv = rotate_vec(v.sub(center), 0.72, 0.48);
        (400.0 + rv.x * scale * 600.0, 300.0 - rv.y * scale * 600.0)
    };
    for t in tris.iter().take(40_000) {
        let pts = [project(t.a), project(t.b), project(t.c)];
        for (p0, p1) in [(pts[0], pts[1]), (pts[1], pts[2]), (pts[2], pts[0])] {
            let k = (
                (p0.0 * 10.0) as i32,
                (p0.1 * 10.0) as i32,
                (p1.0 * 10.0) as i32,
                (p1.1 * 10.0) as i32,
            );
            let k_rev = (k.2, k.3, k.0, k.1);
            if seen_edges.insert(k) && seen_edges.insert(k_rev) {
                lines.push_str(&format!(
                    "<line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\"/>\n",
                    p0.0, p0.1, p1.0, p1.1
                ));
            }
        }
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 800 600\" width=\"800\" height=\"600\">\n\
        <title>{}</title>\n<rect width=\"800\" height=\"600\" fill=\"#121318\"/>\n\
        <g stroke=\"#FF7A18\" stroke-width=\"1\" fill=\"none\" stroke-opacity=\"0.85\">\n{lines}</g>\n</svg>\n",
        title.replace('&', "&amp;").replace('<', "&lt;")
    )
}

fn mesh_to_dxf(tris: &[Triangle]) -> String {
    let (center, scale) = compute_bounds(tris);
    let mut dxf = String::from("0\nSECTION\n2\nENTITIES\n");
    for t in tris.iter().take(40_000) {
        let p = [t.a, t.b, t.c].map(|v| {
            let rv = rotate_vec(v.sub(center), 0.72, 0.48);
            (rv.x * scale * 100.0, rv.y * scale * 100.0)
        });
        dxf_line(&mut dxf, p[0].0, p[0].1, p[1].0, p[1].1);
        dxf_line(&mut dxf, p[1].0, p[1].1, p[2].0, p[2].1);
        dxf_line(&mut dxf, p[2].0, p[2].1, p[0].0, p[0].1);
    }
    dxf.push_str("0\nENDSEC\n0\nEOF\n");
    dxf
}

fn convert_svg_to_dxf(src: &Path, dst: &Path) -> Result<(), EngineError> {
    let xml = read_file_lossless(src)?;
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut dxf = String::from("0\nSECTION\n2\nENTITIES\n");
    let mut entity_count = 0usize;

    let parse_attr_f32 = |e: &quick_xml::events::BytesStart<'_>, name: &[u8]| -> Option<f32> {
        e.attributes()
            .flatten()
            .find(|a| a.key.local_name().as_ref() == name)
            .and_then(|a| a.unescape_value().ok())
            .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"line" => {
                    let x1 = parse_attr_f32(&e, b"x1").unwrap_or(0.0);
                    let y1 = -parse_attr_f32(&e, b"y1").unwrap_or(0.0);
                    let x2 = parse_attr_f32(&e, b"x2").unwrap_or(0.0);
                    let y2 = -parse_attr_f32(&e, b"y2").unwrap_or(0.0);
                    dxf_line(&mut dxf, x1, y1, x2, y2);
                    entity_count += 1;
                }
                b"rect" => {
                    let x = parse_attr_f32(&e, b"x").unwrap_or(0.0);
                    let y = -parse_attr_f32(&e, b"y").unwrap_or(0.0);
                    let w = parse_attr_f32(&e, b"width").unwrap_or(0.0);
                    let h = parse_attr_f32(&e, b"height").unwrap_or(0.0);
                    dxf_line(&mut dxf, x, y, x + w, y);
                    dxf_line(&mut dxf, x + w, y, x + w, y - h);
                    dxf_line(&mut dxf, x + w, y - h, x, y - h);
                    dxf_line(&mut dxf, x, y - h, x, y);
                    entity_count += 4;
                }
                b"circle" => {
                    let cx = parse_attr_f32(&e, b"cx").unwrap_or(0.0);
                    let cy = -parse_attr_f32(&e, b"cy").unwrap_or(0.0);
                    let r = parse_attr_f32(&e, b"r").unwrap_or(1.0);
                    dxf.push_str(&format!(
                        "0\nCIRCLE\n8\n0\n10\n{cx:.4}\n20\n{cy:.4}\n30\n0\n40\n{r:.4}\n"
                    ));
                    entity_count += 1;
                }
                b"polyline" | b"polygon" => {
                    let pts_str = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == b"points")
                        .and_then(|a| a.unescape_value().ok())
                        .map(|v| v.into_owned())
                        .unwrap_or_default();
                    let nums: Vec<f32> = pts_str
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter_map(|p| p.parse().ok())
                        .collect();
                    let pairs: Vec<(f32, f32)> = nums.as_chunks::<2>().0.iter().map(|c| (c[0], -c[1])).collect();
                    for w in pairs.windows(2) {
                        dxf_line(&mut dxf, w[0].0, w[0].1, w[1].0, w[1].1);
                        entity_count += 1;
                    }
                    if e.local_name().as_ref() == b"polygon" && pairs.len() >= 2 {
                        let last = pairs[pairs.len() - 1];
                        dxf_line(&mut dxf, last.0, last.1, pairs[0].0, pairs[0].1);
                        entity_count += 1;
                    }
                }
                b"path" => {
                    if let Some(d_str) = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == b"d")
                        .and_then(|a| a.unescape_value().ok())
                    {
                        for (x1, y1, x2, y2) in svg_path_to_segments(&d_str) {
                            dxf_line(&mut dxf, x1, -y1, x2, -y2);
                            entity_count += 1;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid SVG XML: {e}"))),
        }
        buf.clear();
    }

    if entity_count == 0 {
        return Err(EngineError::ConversionFailed(
            "SVG contains no convertible vector paths or primitives for DXF".to_string(),
        ));
    }
    dxf.push_str("0\nENDSEC\n0\nEOF\n");
    fs::write(dst, dxf.as_bytes())?;
    Ok(())
}

fn next_f_tok<'a, I>(it: &mut std::iter::Peekable<I>) -> Option<f32>
where
    I: Iterator<Item = &'a str>,
{
    let p = it.peek().copied()?;
    if let Ok(v) = p.parse::<f32>() {
        it.next();
        Some(v)
    } else {
        None
    }
}

fn svg_path_to_segments(d: &str) -> Vec<(f32, f32, f32, f32)> {
    let tok_re = Regex::new(r"[MmLlHhVvZzCcSsQqTt]|[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?").unwrap();
    let mut tokens = tok_re.find_iter(d).map(|m| m.as_str()).peekable();
    let mut segs = Vec::new();
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let mut cmd = 'M';

    while let Some(tok) = tokens.peek().copied() {
        if tok.len() == 1 && tok.chars().next().unwrap().is_ascii_alphabetic() {
            cmd = tok.chars().next().unwrap();
            tokens.next();
            if cmd == 'Z' || cmd == 'z' {
                if (cx - sx).abs() > 1e-4 || (cy - sy).abs() > 1e-4 {
                    segs.push((cx, cy, sx, sy));
                }
                cx = sx;
                cy = sy;
            }
            continue;
        }
        let next_f = next_f_tok;
        match cmd {
            'M' | 'L' => {
                let (Some(nx), Some(ny)) = (next_f(&mut tokens), next_f(&mut tokens)) else { break };
                if cmd == 'M' {
                    cx = nx;
                    cy = ny;
                    sx = nx;
                    sy = ny;
                    cmd = 'L';
                } else {
                    segs.push((cx, cy, nx, ny));
                    cx = nx;
                    cy = ny;
                }
            }
            'm' | 'l' => {
                let (Some(dx), Some(dy)) = (next_f(&mut tokens), next_f(&mut tokens)) else { break };
                let (nx, ny) = (cx + dx, cy + dy);
                if cmd == 'm' {
                    cx = nx;
                    cy = ny;
                    sx = nx;
                    sy = ny;
                    cmd = 'l';
                } else {
                    segs.push((cx, cy, nx, ny));
                    cx = nx;
                    cy = ny;
                }
            }
            'H' => {
                let Some(nx) = next_f(&mut tokens) else { break };
                segs.push((cx, cy, nx, cy));
                cx = nx;
            }
            'h' => {
                let Some(dx) = next_f(&mut tokens) else { break };
                let nx = cx + dx;
                segs.push((cx, cy, nx, cy));
                cx = nx;
            }
            'V' => {
                let Some(ny) = next_f(&mut tokens) else { break };
                segs.push((cx, cy, cx, ny));
                cy = ny;
            }
            'v' => {
                let Some(dy) = next_f(&mut tokens) else { break };
                let ny = cy + dy;
                segs.push((cx, cy, cx, ny));
                cy = ny;
            }
            _ => {
                tokens.next();
            }
        }
    }
    segs
}

fn dxf_to_svg_string(src: &Path) -> Result<String, EngineError> {
    let raw = read_file_lossless(src)?;
    let lines: Vec<&str> = raw.lines().map(str::trim).collect();
    let mut elements = Vec::new();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut record_pt = |x: f32, y: f32| {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };

    let mut i = 0usize;
    while i + 1 < lines.len() {
        let code = lines[i];
        let val = lines[i + 1];
        if code == "0" && val == "LINE" {
            let (mut x1, mut y1, mut x2, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            i += 2;
            while i + 1 < lines.len() && lines[i] != "0" {
                match lines[i] {
                    "10" => x1 = lines[i + 1].parse().unwrap_or(0.0),
                    "20" => y1 = -lines[i + 1].parse::<f32>().unwrap_or(0.0),
                    "11" => x2 = lines[i + 1].parse().unwrap_or(0.0),
                    "21" => y2 = -lines[i + 1].parse::<f32>().unwrap_or(0.0),
                    _ => {}
                }
                i += 2;
            }
            record_pt(x1, y1);
            record_pt(x2, y2);
            elements.push(format!("<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\"/>"));
            continue;
        }
        if code == "0" && val == "CIRCLE" {
            let (mut cx, mut cy, mut r) = (0.0f32, 0.0f32, 1.0f32);
            i += 2;
            while i + 1 < lines.len() && lines[i] != "0" {
                match lines[i] {
                    "10" => cx = lines[i + 1].parse().unwrap_or(0.0),
                    "20" => cy = -lines[i + 1].parse::<f32>().unwrap_or(0.0),
                    "40" => r = lines[i + 1].parse().unwrap_or(1.0),
                    _ => {}
                }
                i += 2;
            }
            record_pt(cx - r, cy - r);
            record_pt(cx + r, cy + r);
            elements.push(format!("<circle cx=\"{cx}\" cy=\"{cy}\" r=\"{r}\"/>"));
            continue;
        }
        i += 2;
    }

    if elements.is_empty() {
        return Err(EngineError::ConversionFailed("DXF contains no geometric entities".into()));
    }
    let w = (max_x - min_x).max(10.0);
    let h = (max_y - min_y).max(10.0);
    let pad = w.max(h) * 0.08;
    let vb = format!(
        "{:.2} {:.2} {:.2} {:.2}",
        min_x - pad,
        min_y - pad,
        w + pad * 2.0,
        h + pad * 2.0
    );
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vb}\" width=\"1000\" height=\"800\">\n\
        <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"#FFFFFF\"/>\n\
        <g stroke=\"#111827\" stroke-width=\"{:.3}\" fill=\"none\">\n{}\n</g></svg>\n",
        min_x - pad,
        min_y - pad,
        w + pad * 2.0,
        h + pad * 2.0,
        (w.max(h) / 400.0).max(0.25),
        elements.join("\n")
    ))
}

// =============================================================================
// Geo / GIS: GPX <-> KML <-> GeoJSON
// =============================================================================

#[derive(Debug, Clone)]
struct GeoPoint {
    lat: f64,
    lon: f64,
    ele: Option<f64>,
    name: Option<String>,
}

#[derive(Debug, Clone)]
struct GeoData {
    waypoints: Vec<GeoPoint>,
    tracks: Vec<(String, Vec<GeoPoint>)>,
}

fn convert_geo(src: &Path, from: &str, dst: &Path, to: &str) -> Result<(), EngineError> {
    let data = match from {
        "gpx" => load_gpx(src)?,
        "kml" => load_kml(src)?,
        "geojson" => load_geojson(src)?,
        _ => return Err(EngineError::Unsupported(format!("Unsupported geo source .{from}"))),
    };
    match to {
        "gpx" => write_gpx(&data, dst),
        "kml" => write_kml(&data, dst),
        "geojson" => write_geojson(&data, dst),
        _ => Err(EngineError::Unsupported(format!("Unsupported geo target .{to}"))),
    }
}

fn load_gpx(path: &Path) -> Result<GeoData, EngineError> {
    let xml = read_file_lossless(path)?;
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut waypoints = Vec::new();
    let mut tracks = Vec::new();
    let mut cur_trk_name = String::from("Track");
    let mut cur_trk_pts = Vec::new();
    let mut cur_pt: Option<GeoPoint> = None;
    let mut in_name = false;
    let mut in_ele = false;
    let mut text = String::new();
    let mut in_trk = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"trk" | b"rte" => {
                    in_trk = true;
                    cur_trk_pts.clear();
                    cur_trk_name = String::from("Track");
                }
                b"wpt" | b"trkpt" | b"rtept" => {
                    let (mut lat, mut lon) = (0.0, 0.0);
                    for a in e.attributes().flatten() {
                        if let Ok(v) = a.unescape_value().map(|s| s.parse::<f64>().unwrap_or(0.0)) {
                            if a.key.local_name().as_ref() == b"lat" {
                                lat = v;
                            } else if a.key.local_name().as_ref() == b"lon" {
                                lon = v;
                            }
                        }
                    }
                    let pt = GeoPoint { lat, lon, ele: None, name: None };
                    cur_pt = Some(pt);
                }
                b"name" => {
                    in_name = true;
                    text.clear();
                }
                b"ele" => {
                    in_ele = true;
                    text.clear();
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_name || in_ele => {
                if let Ok(s) = t.unescape() {
                    text.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"name" => {
                    in_name = false;
                    let val = text.trim().to_string();
                    if let Some(ref mut pt) = cur_pt {
                        pt.name = Some(val);
                    } else if in_trk {
                        cur_trk_name = val;
                    }
                }
                b"ele" => {
                    in_ele = false;
                    if let Some(ref mut pt) = cur_pt {
                        pt.ele = text.trim().parse::<f64>().ok();
                    }
                }
                b"wpt" => {
                    if let Some(pt) = cur_pt.take() {
                        waypoints.push(pt);
                    }
                }
                b"trkpt" | b"rtept" => {
                    if let Some(pt) = cur_pt.take() {
                        cur_trk_pts.push(pt);
                    }
                }
                b"trk" | b"rte" => {
                    in_trk = false;
                    if !cur_trk_pts.is_empty() {
                        tracks.push((cur_trk_name.clone(), std::mem::take(&mut cur_trk_pts)));
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid GPX XML: {e}"))),
        }
        buf.clear();
    }
    Ok(GeoData { waypoints, tracks })
}

fn load_kml(path: &Path) -> Result<GeoData, EngineError> {
    let xml = read_file_lossless(path)?;
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut waypoints = Vec::new();
    let mut tracks = Vec::new();
    let mut cur_name = String::new();
    let mut in_name = false;
    let mut in_coords = false;
    let mut in_point = false;
    let mut in_line = false;
    let mut text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"Placemark" => cur_name.clear(),
                b"name" => {
                    in_name = true;
                    text.clear();
                }
                b"Point" => in_point = true,
                b"LineString" | b"LinearRing" => in_line = true,
                b"coordinates" => {
                    in_coords = true;
                    text.clear();
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_name || in_coords => {
                if let Ok(s) = t.unescape() {
                    text.push_str(&s);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"name" => {
                    in_name = false;
                    cur_name = text.trim().to_string();
                }
                b"coordinates" => {
                    in_coords = false;
                    let pts: Vec<GeoPoint> = text
                        .split_whitespace()
                        .filter_map(|tok| {
                            let c: Vec<&str> = tok.split(',').collect();
                            if c.len() >= 2 {
                                let lon = c[0].parse::<f64>().ok()?;
                                let lat = c[1].parse::<f64>().ok()?;
                                let ele = c.get(2).and_then(|s| s.parse::<f64>().ok());
                                Some(GeoPoint {
                                    lat,
                                    lon,
                                    ele,
                                    name: if cur_name.is_empty() { None } else { Some(cur_name.clone()) },
                                })
                            } else {
                                None
                            }
                        })
                        .collect();
                    if in_point {
                        waypoints.extend(pts);
                    } else if in_line && !pts.is_empty() {
                        let name = if cur_name.is_empty() { "Track".into() } else { cur_name.clone() };
                        tracks.push((name, pts));
                    }
                }
                b"Point" => in_point = false,
                b"LineString" | b"LinearRing" => in_line = false,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(EngineError::ConversionFailed(format!("Invalid KML XML: {e}"))),
        }
        buf.clear();
    }
    Ok(GeoData { waypoints, tracks })
}

fn load_geojson(path: &Path) -> Result<GeoData, EngineError> {
    let raw = read_file_lossless(path)?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| EngineError::ConversionFailed(format!("Invalid GeoJSON: {e}")))?;
    let mut data = GeoData {
        waypoints: Vec::new(),
        tracks: Vec::new(),
    };

    let features: Vec<Value> = if let Some(arr) = val.get("features").and_then(Value::as_array) {
        arr.clone()
    } else if val.get("type").and_then(Value::as_str) == Some("Feature") {
        vec![val]
    } else {
        vec![json!({ "type": "Feature", "properties": {}, "geometry": val })]
    };

    for f in features {
        let name = f
            .get("properties")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .map(String::from);
        let Some(geom) = f.get("geometry") else { continue };
        let gtype = geom.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(coords) = geom.get("coordinates") else { continue };
        let parse_pt = |c: &Value, nm: Option<String>| -> Option<GeoPoint> {
            let a = c.as_array()?;
            Some(GeoPoint {
                lon: a.first()?.as_f64()?,
                lat: a.get(1)?.as_f64()?,
                ele: a.get(2).and_then(Value::as_f64),
                name: nm,
            })
        };
        match gtype {
            "Point" => {
                if let Some(pt) = parse_pt(coords, name) {
                    data.waypoints.push(pt);
                }
            }
            "LineString" => {
                if let Some(arr) = coords.as_array() {
                    let pts: Vec<GeoPoint> = arr.iter().filter_map(|c| parse_pt(c, None)).collect();
                    if !pts.is_empty() {
                        data.tracks.push((name.unwrap_or_else(|| "Track".into()), pts));
                    }
                }
            }
            "Polygon" => {
                if let Some(ring) = coords.as_array().and_then(|a| a.first()).and_then(Value::as_array) {
                    let pts: Vec<GeoPoint> = ring.iter().filter_map(|c| parse_pt(c, None)).collect();
                    if !pts.is_empty() {
                        data.tracks.push((name.unwrap_or_else(|| "Area".into()), pts));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(data)
}

fn write_gpx(data: &GeoData, path: &Path) -> Result<(), EngineError> {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"FLIP\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n",
    );
    for pt in &data.waypoints {
        xml.push_str(&format!("  <wpt lat=\"{}\" lon=\"{}\">\n", pt.lat, pt.lon));
        if let Some(e) = pt.ele {
            xml.push_str(&format!("    <ele>{e}</ele>\n"));
        }
        if let Some(ref n) = pt.name {
            xml.push_str(&format!("    <name>{}</name>\n", crate::engines::ebook_markup::xml_escape(n)));
        }
        xml.push_str("  </wpt>\n");
    }
    for (name, pts) in &data.tracks {
        xml.push_str(&format!(
            "  <trk><name>{}</name><trkseg>\n",
            crate::engines::ebook_markup::xml_escape(name)
        ));
        for pt in pts {
            if let Some(e) = pt.ele {
                xml.push_str(&format!("    <trkpt lat=\"{}\" lon=\"{}\"><ele>{e}</ele></trkpt>\n", pt.lat, pt.lon));
            } else {
                xml.push_str(&format!("    <trkpt lat=\"{}\" lon=\"{}\"/>\n", pt.lat, pt.lon));
            }
        }
        xml.push_str("  </trkseg></trk>\n");
    }
    xml.push_str("</gpx>\n");
    fs::write(path, xml.as_bytes())?;
    Ok(())
}

fn write_kml(data: &GeoData, path: &Path) -> Result<(), EngineError> {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\">\n<Document>\n",
    );
    for pt in &data.waypoints {
        let nm = pt.name.as_deref().unwrap_or("Waypoint");
        let coord = match pt.ele {
            Some(e) => format!("{},{},{e}", pt.lon, pt.lat),
            None => format!("{},{}", pt.lon, pt.lat),
        };
        xml.push_str(&format!(
            "  <Placemark><name>{}</name><Point><coordinates>{coord}</coordinates></Point></Placemark>\n",
            crate::engines::ebook_markup::xml_escape(nm)
        ));
    }
    for (name, pts) in &data.tracks {
        let coords = pts
            .iter()
            .map(|pt| match pt.ele {
                Some(e) => format!("{},{},{e}", pt.lon, pt.lat),
                None => format!("{},{}", pt.lon, pt.lat),
            })
            .collect::<Vec<_>>()
            .join(" ");
        xml.push_str(&format!(
            "  <Placemark><name>{}</name><LineString><coordinates>{coords}</coordinates></LineString></Placemark>\n",
            crate::engines::ebook_markup::xml_escape(name)
        ));
    }
    xml.push_str("</Document>\n</kml>\n");
    fs::write(path, xml.as_bytes())?;
    Ok(())
}

fn write_geojson(data: &GeoData, path: &Path) -> Result<(), EngineError> {
    let mut features = Vec::new();
    let pt_arr = |pt: &GeoPoint| -> Value {
        match pt.ele {
            Some(e) => json!([pt.lon, pt.lat, e]),
            None => json!([pt.lon, pt.lat]),
        }
    };
    for pt in &data.waypoints {
        features.push(json!({
            "type": "Feature",
            "properties": { "name": pt.name },
            "geometry": { "type": "Point", "coordinates": pt_arr(pt) }
        }));
    }
    for (name, pts) in &data.tracks {
        let coords: Vec<Value> = pts.iter().map(pt_arr).collect();
        features.push(json!({
            "type": "Feature",
            "properties": { "name": name },
            "geometry": { "type": "LineString", "coordinates": coords }
        }));
    }
    let fc = json!({ "type": "FeatureCollection", "features": features });
    let s = serde_json::to_string_pretty(&fc)
        .map_err(|e| EngineError::ConversionFailed(e.to_string()))?;
    fs::write(path, s.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn converts_3d_stl_to_obj_glb_3mf_dae_blueprint_and_turntable_gif() {
        let dir = tempdir().unwrap();
        let stl = dir.path().join("tetra.stl");
        fs::write(
            &stl,
            "solid tetra\n\
            facet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\n\
            facet normal 0 1 0\nouter loop\nvertex 0 0 0\nvertex 0 1 0\nvertex 0 0 1\nendloop\nendfacet\n\
            facet normal 1 0 0\nouter loop\nvertex 1 0 0\nvertex 0 1 0\nvertex 0 0 1\nendloop\nendfacet\n\
            endsolid tetra\n",
        )
        .unwrap();

        let engine = Mesh3DVectorGeoEngine;
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = FlipSettings::default();

        for target in ["obj", "ply", "glb", "gltf", "3mf", "dae", "fbx", "png", "svg", "dxf", "gif"] {
            let out = dir.path().join(format!("tetra.{target}"));
            engine
                .convert(&ConversionRequest {
                    source_path: &stl,
                    source_ext: "stl".into(),
                    target_ext: target.into(),
                    staged_output: &out,
                    staged_dir: dir.path(),
                    settings: &settings,
                    cancel: &cancel,
                    is_intermediate_hop: false,
                })
                .unwrap();
            assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 0);
        }

        let interactive = build_interactive_mesh_data(&dir.path().join("tetra.glb")).unwrap();
        assert_eq!(interactive.triangle_count, 3);
    }

    #[test]
    fn converts_svg_dxf_and_gpx_kml_geojson() {
        let dir = tempdir().unwrap();
        let svg = dir.path().join("shape.svg");
        fs::write(&svg, "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect x=\"10\" y=\"10\" width=\"50\" height=\"30\"/></svg>").unwrap();

        let engine = Mesh3DVectorGeoEngine;
        let cancel = Arc::new(AtomicBool::new(false));
        let settings = FlipSettings::default();

        let dxf = dir.path().join("shape.dxf");
        engine
            .convert(&ConversionRequest {
                source_path: &svg,
                source_ext: "svg".into(),
                target_ext: "dxf".into(),
                staged_output: &dxf,
                staged_dir: dir.path(),
                settings: &settings,
                cancel: &cancel,
                is_intermediate_hop: false,
            })
            .unwrap();
        assert!(fs::read_to_string(&dxf).unwrap().contains("ENTITIES"));

        let gpx = dir.path().join("route.gpx");
        fs::write(&gpx, "<gpx version=\"1.1\"><wpt lat=\"45.4\" lon=\"9.1\"><name>Milan</name></wpt></gpx>").unwrap();
        let geojson = dir.path().join("route.geojson");
        engine
            .convert(&ConversionRequest {
                source_path: &gpx,
                source_ext: "gpx".into(),
                target_ext: "geojson".into(),
                staged_output: &geojson,
                staged_dir: dir.path(),
                settings: &settings,
                cancel: &cancel,
                is_intermediate_hop: false,
            })
            .unwrap();
        assert!(fs::read_to_string(&geojson).unwrap().contains("Milan"));
    }
}
