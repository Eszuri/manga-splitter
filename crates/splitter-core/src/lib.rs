use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ColorType, DynamicImage, ImageEncoder, ImageReader, Limits};
use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitMethod {
    Auto,
    Whitespace,
    Fixed,
}

impl Default for SplitMethod {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Jpg,
    Png,
    Webp,
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self::Jpg
    }
}

impl OutputFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CutKind {
    Boundary,
    Valley,
    Lowest,
    Whitespace,
    Fixed,
    Manual,
    End,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitConfig {
    pub method: SplitMethod,
    pub min_height: u32,
    pub max_height: u32,
    pub tolerance: u8,
    pub factor: f32,
    pub solid_threshold: f32,
    pub valley_window: usize,
    pub valley_ratio: f32,
    pub min_valley_depth: f32,
    pub format: OutputFormat,
    pub quality: u8,
}

impl Default for SplitConfig {
    fn default() -> Self {
        Self {
            method: SplitMethod::Auto,
            min_height: 200,
            max_height: 2000,
            tolerance: 15,
            factor: 1.4,
            solid_threshold: 200.0,
            valley_window: 50,
            valley_ratio: 0.5,
            min_valley_depth: 500.0,
            format: OutputFormat::Jpg,
            quality: 92,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CutSlice {
    pub index: usize,
    pub y0: u32,
    pub y1: u32,
    pub height: u32,
    pub kind: CutKind,
    pub variance: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisResult {
    pub width: u32,
    pub height: u32,
    pub solid_rows: usize,
    pub solid_ratio: f32,
    pub boundary_cuts: usize,
    pub valley_cuts: usize,
    pub lowest_cuts: usize,
    pub slices: Vec<CutSlice>,
}

#[derive(Debug, Clone)]
pub struct EncodedSlice {
    pub index: usize,
    pub filename: String,
    pub y0: u32,
    pub y1: u32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Decoded RGB image with precomputed per-row variance and max diff for instant re-analysis.
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub variances: Vec<f32>,
    pub max_diffs: Vec<u8>,
    prefix_var: Vec<f64>,
}

impl DecodedImage {
    fn decode_to_rgb_raw(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| format!("Gagal mendeteksi format gambar: {e}"))?;
        reader.limits(Limits::no_limits());
        let dyn_img = reader
            .decode()
            .map_err(|e| format!("Gagal men-decode gambar: {e}"))?;
        Ok(Self::dynamic_to_rgb_raw(dyn_img))
    }

    fn dynamic_to_rgb_raw(dyn_img: DynamicImage) -> (u32, u32, Vec<u8>) {
        let width = dyn_img.width();
        let height = dyn_img.height();

        let rgb = match dyn_img {
            DynamicImage::ImageRgb8(buf) => buf.into_raw(),
            DynamicImage::ImageRgba8(buf) => {
                let raw = buf.into_raw();
                let mut out = Vec::with_capacity((width as usize) * (height as usize) * 3);
                for px in raw.chunks_exact(4) {
                    let a = px[3] as u32;
                    if a == 255 {
                        out.extend_from_slice(&px[0..3]);
                    } else if a == 0 {
                        out.extend_from_slice(&[255, 255, 255]);
                    } else {
                        let inv = 255 - a;
                        let r = ((px[0] as u32 * a + 255 * inv + 127) / 255) as u8;
                        let g = ((px[1] as u32 * a + 255 * inv + 127) / 255) as u8;
                        let b = ((px[2] as u32 * a + 255 * inv + 127) / 255) as u8;
                        out.extend_from_slice(&[r, g, b]);
                    }
                }
                out
            }
            other => other.into_rgb8().into_raw(),
        };

        (width, height, rgb)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let (width, height, rgb) = Self::decode_to_rgb_raw(bytes)?;
        Ok(Self::from_raw_rgb(width, height, rgb))
    }

    pub fn from_dynamic(dyn_img: DynamicImage) -> Self {
        let (width, height, rgb) = Self::dynamic_to_rgb_raw(dyn_img);
        Self::from_raw_rgb(width, height, rgb)
    }

    pub fn from_raw_rgb(width: u32, height: u32, rgb: Vec<u8>) -> Self {

        let w = width as usize;
        let h = height as usize;
        let row_bytes = w * 3;

        let compute_row = |row: &[u8]| -> (f32, u8) {
            if w == 0 {
                return (0.0, 0);
            }
            let r0 = row[0] as i32;
            let g0 = row[1] as i32;
            let b0 = row[2] as i32;
            let mut max_diff: i32 = 0;

            let mut sr: u64 = 0;
            let mut sg: u64 = 0;
            let mut sb: u64 = 0;

            for px in row.chunks_exact(3) {
                let r = px[0];
                let g = px[1];
                let b = px[2];
                sr += r as u64;
                sg += g as u64;
                sb += b as u64;

                let dr = (r as i32 - r0).abs();
                let dg = (g as i32 - g0).abs();
                let db = (b as i32 - b0).abs();
                let m = dr.max(dg).max(db);
                if m > max_diff {
                    max_diff = m;
                }
            }

            let wf = w as f64;
            let ar = sr as f64 / wf;
            let ag = sg as f64 / wf;
            let ab = sb as f64 / wf;

            let mut vr: f64 = 0.0;
            let mut vg: f64 = 0.0;
            let mut vb: f64 = 0.0;

            for px in row.chunks_exact(3) {
                let dr = px[0] as f64 - ar;
                let dg = px[1] as f64 - ag;
                let db = px[2] as f64 - ab;
                vr += dr * dr;
                vg += dg * dg;
                vb += db * db;
            }

            let variance = ((vr + vg + vb) / (wf * 3.0)) as f32;
            (variance, max_diff.min(255) as u8)
        };

        #[cfg(not(target_arch = "wasm32"))]
        let stats: Vec<(f32, u8)> = if row_bytes > 0 {
            rgb.par_chunks_exact(row_bytes).map(compute_row).collect()
        } else {
            vec![(0.0, 0); h]
        };

        #[cfg(target_arch = "wasm32")]
        let stats: Vec<(f32, u8)> = if row_bytes > 0 {
            rgb.chunks_exact(row_bytes).map(compute_row).collect()
        } else {
            vec![(0.0, 0); h]
        };

        let mut variances = Vec::with_capacity(h);
        let mut max_diffs = Vec::with_capacity(h);
        let mut prefix_var = Vec::with_capacity(h + 1);
        prefix_var.push(0.0);
        let mut acc = 0.0_f64;

        for (v, md) in stats {
            variances.push(v);
            max_diffs.push(md);
            acc += v as f64;
            prefix_var.push(acc);
        }

        Self {
            width,
            height,
            rgb,
            variances,
            max_diffs,
            prefix_var,
        }
    }

    #[inline]
    fn avg_range(&self, start: usize, end_inclusive: usize) -> f32 {
        if self.variances.is_empty() {
            return 0.0;
        }
        let s = start.min(self.variances.len() - 1);
        let e = end_inclusive.min(self.variances.len() - 1);
        if s > e {
            return 0.0;
        }
        let sum = self.prefix_var[e + 1] - self.prefix_var[s];
        (sum / ((e - s + 1) as f64)) as f32
    }

    pub fn analyze(&self, cfg: &SplitConfig) -> AnalysisResult {
        let h = self.height as usize;
        if h == 0 || self.width == 0 {
            return AnalysisResult {
                width: self.width,
                height: self.height,
                solid_rows: 0,
                solid_ratio: 0.0,
                boundary_cuts: 0,
                valley_cuts: 0,
                lowest_cuts: 0,
                slices: Vec::new(),
            };
        }

        let min_h = (cfg.min_height.max(1) as usize).min(h);
        let max_h = (cfg.max_height as usize).max(min_h + 1);

        let solid_rows = self
            .variances
            .iter()
            .filter(|&&v| v < cfg.solid_threshold)
            .count();
        let solid_ratio = (solid_rows as f32) / (h as f32);

        let raw_slices = match cfg.method {
            SplitMethod::Auto => self.find_cuts_auto(min_h, max_h, cfg),
            SplitMethod::Whitespace => self.find_cuts_whitespace(min_h, max_h, cfg.tolerance),
            SplitMethod::Fixed => self.find_cuts_fixed(cfg.factor),
        };

        let mut boundary_cuts = 0;
        let mut valley_cuts = 0;
        let mut lowest_cuts = 0;

        let slices = raw_slices
            .into_iter()
            .enumerate()
            .map(|(idx, (y0, y1, kind))| {
                match kind {
                    CutKind::Boundary => boundary_cuts += 1,
                    CutKind::Valley => valley_cuts += 1,
                    CutKind::Lowest => lowest_cuts += 1,
                    _ => {}
                }
                let var = if y1 < h { self.variances[y1] } else { 0.0 };
                CutSlice {
                    index: idx + 1,
                    y0: y0 as u32,
                    y1: y1 as u32,
                    height: (y1 - y0) as u32,
                    kind,
                    variance: var,
                }
            })
            .collect();

        AnalysisResult {
            width: self.width,
            height: self.height,
            solid_rows,
            solid_ratio,
            boundary_cuts,
            valley_cuts,
            lowest_cuts,
            slices,
        }
    }

    fn find_best_cut_point(
        &self,
        from_y: usize,
        to_y: usize,
        target_y: usize,
        cfg: &SplitConfig,
    ) -> (usize, CutKind) {
        let h = self.height as usize;
        let from_y = from_y.min(h.saturating_sub(1));
        let to_y = to_y.min(h.saturating_sub(1));
        if from_y >= to_y {
            let kind = if self.variances[from_y] < cfg.solid_threshold {
                CutKind::Boundary
            } else {
                CutKind::Lowest
            };
            return (from_y.max(1), kind);
        }

        let mut best_boundary: Option<usize> = None;
        let mut best_valley: Option<(usize, f32)> = None; // (y, composite_cost: lower is better)

        let window = cfg.valley_window.max(1);
        let mut y = from_y;

        while y <= to_y {
            let v = self.variances[y];

            // Tier 1: Panel boundary (variance < solid_threshold)
            if v < cfg.solid_threshold {
                let mut seg_start = y;
                while seg_start > from_y && self.variances[seg_start - 1] < cfg.solid_threshold {
                    seg_start -= 1;
                }
                let mut seg_end = y;
                while seg_end < to_y && self.variances[seg_end + 1] < cfg.solid_threshold {
                    seg_end += 1;
                }
                let mid = (seg_start + seg_end) / 2;
                if let Some(prev) = best_boundary {
                    if mid.abs_diff(target_y) < prev.abs_diff(target_y) {
                        best_boundary = Some(mid);
                    }
                } else {
                    best_boundary = Some(mid);
                }
                y = seg_end + 1;
                continue;
            }

            // Tier 2: Valley (local minimum variance dibanding area sekitar)
            if best_boundary.is_none() && y > window && y + window < h {
                let left_avg = self.avg_range(y - window, y - 1);
                let right_avg = self.avg_range(y + 1, y + window);
                let surrounding_avg = 0.5 * (left_avg + right_avg);

                if v < surrounding_avg * cfg.valley_ratio
                    && (surrounding_avg - v) > cfg.min_valley_depth
                {
                    let mut v_start = y;
                    while v_start > from_y
                        && self.variances[v_start - 1] < surrounding_avg * cfg.valley_ratio
                    {
                        v_start -= 1;
                    }
                    let mut v_end = y;
                    while v_end < to_y
                        && self.variances[v_end + 1] < surrounding_avg * cfg.valley_ratio
                    {
                        v_end += 1;
                    }

                    // Pilih baris dengan variance paling rendah (argmin) di dalam valley,
                    // dengan tie-breaker ke tengah segmen valley.
                    let seg_mid = (v_start + v_end) / 2;
                    let mut min_y = seg_mid;
                    let mut min_v = self.variances[seg_mid];
                    for ky in v_start..=v_end {
                        let kv = self.variances[ky];
                        if kv < min_v
                            || ((kv - min_v).abs() < f32::EPSILON
                                && ky.abs_diff(seg_mid) < min_y.abs_diff(seg_mid))
                        {
                            min_v = kv;
                            min_y = ky;
                        }
                    }

                    let depth = (surrounding_avg - min_v).max(0.0);
                    // Seimbangkan kedekatan ke target_y dan kedalaman valley
                    let depth_bonus = (depth / 20.0).min(180.0);
                    let cost = (min_y.abs_diff(target_y) as f32) - depth_bonus;

                    if let Some((_, prev_cost)) = best_valley {
                        if cost < prev_cost {
                            best_valley = Some((min_y, cost));
                        }
                    } else {
                        best_valley = Some((min_y, cost));
                    }

                    y = v_end + 1;
                    continue;
                }
            }

            y += 1;
        }

        if let Some(by) = best_boundary {
            return (by, CutKind::Boundary);
        }
        if let Some((vy, _)) = best_valley {
            return (vy, CutKind::Valley);
        }

        // Tier 3: Row dengan variance terendah (argmin)
        let mut min_y = to_y;
        let mut min_v = f32::INFINITY;
        for ky in from_y..=to_y {
            if self.variances[ky] < min_v {
                min_v = self.variances[ky];
                min_y = ky;
            }
        }
        (min_y, CutKind::Lowest)
    }

    fn find_cuts_auto(
        &self,
        min_h: usize,
        max_h: usize,
        cfg: &SplitConfig,
    ) -> Vec<(usize, usize, CutKind)> {
        let h = self.height as usize;
        if h <= max_h {
            return vec![(0, h, CutKind::End)];
        }

        let mut cuts: Vec<(usize, usize, CutKind)> = Vec::new();
        let mut current_y = 0usize;

        while current_y < h {
            let remaining = h - current_y;

            if remaining <= max_h {
                if remaining < min_h && !cuts.is_empty() {
                    let (prev_y0, _, _) = cuts.pop().unwrap();
                    let combined = h - prev_y0;
                    if combined <= max_h {
                        cuts.push((prev_y0, h, CutKind::End));
                    } else {
                        // Jaga agar kedua potongan terakhir tetap <= max_h dan sedekat mungkin >= min_h
                        let rebalance_from = h.saturating_sub(max_h).max(prev_y0 + 1);
                        let rebalance_to = h
                            .saturating_sub(min_h)
                            .min(prev_y0 + max_h)
                            .max(rebalance_from);
                        let target = (prev_y0 + h) / 2;
                        let (split_y, kind) =
                            self.find_best_cut_point(rebalance_from, rebalance_to, target, cfg);
                        let safe_y = split_y.clamp(prev_y0 + 1, h - 1);
                        cuts.push((prev_y0, safe_y, kind));
                        cuts.push((safe_y, h, CutKind::End));
                    }
                } else {
                    cuts.push((current_y, h, CutKind::End));
                }
                break;
            }

            let target = (current_y + max_h).min(h - 1);
            let search_from = (current_y + min_h).min(target);
            let search_to = target;

            let (best_y, kind) = self.find_best_cut_point(search_from, search_to, target, cfg);
            let next_y = best_y.max(current_y + 1);
            cuts.push((current_y, next_y, kind));
            current_y = next_y;
        }

        cuts
    }

    fn find_cuts_whitespace(
        &self,
        min_h: usize,
        max_h: usize,
        tolerance: u8,
    ) -> Vec<(usize, usize, CutKind)> {
        let h = self.height as usize;
        let mut cuts: Vec<(usize, usize, CutKind)> = Vec::new();
        let mut start = 0usize;
        let mut y = 0usize;

        while y < h {
            if self.max_diffs[y] <= tolerance {
                let s = y;
                let mut e = y;
                while e + 1 < h && self.max_diffs[e + 1] <= tolerance {
                    e += 1;
                }
                let cut_y = (s + e) / 2;
                if cut_y >= start + min_h {
                    cuts.push((start, cut_y, CutKind::Whitespace));
                    start = (e + 1).min(h);
                }
                y = e + 1;
            } else {
                y += 1;
            }
        }

        // Pastikan sisa bawah gambar tidak pernah hilang
        if start < h {
            if h - start >= min_h || cuts.is_empty() {
                cuts.push((start, h, CutKind::End));
            } else if let Some(last) = cuts.last_mut() {
                if h - last.0 <= max_h {
                    last.1 = h;
                    last.2 = CutKind::End;
                } else {
                    cuts.push((start, h, CutKind::End));
                }
            }
        }

        if cuts.is_empty() {
            cuts.push((0, h, CutKind::End));
        }

        cuts
    }

    fn find_cuts_fixed(&self, factor: f32) -> Vec<(usize, usize, CutKind)> {
        let h = self.height as usize;
        let safe_factor = if factor.is_finite() && factor > 0.05 {
            factor
        } else {
            1.4
        };
        let slice_h = ((self.width as f32 * safe_factor) as usize).max(1);
        let mut cuts = Vec::new();
        let mut y = 0usize;
        while y < h {
            let y1 = (y + slice_h).min(h);
            let kind = if y1 == h { CutKind::End } else { CutKind::Fixed };
            cuts.push((y, y1, kind));
            y = y1;
        }
        cuts
    }

    /// Encode satu potongan [y0, y1) langsung dari buffer RGB di memori tanpa copy ulang piksel.
    pub fn encode_slice(
        &self,
        y0: u32,
        y1: u32,
        format: OutputFormat,
        quality: u8,
    ) -> Result<Vec<u8>, String> {
        let safe_y0 = y0.min(self.height);
        let safe_y1 = y1.min(self.height);
        if safe_y1 <= safe_y0 {
            return Err(format!("Rentang potongan tidak valid: y={safe_y0}..{safe_y1}"));
        }

        let slice_h = safe_y1 - safe_y0;
        let row_bytes = (self.width as usize) * 3;
        let byte_start = (safe_y0 as usize) * row_bytes;
        let byte_end = (safe_y1 as usize) * row_bytes;
        let raw_slice = &self.rgb[byte_start..byte_end];

        let mut out = Vec::new();
        let q = quality.clamp(1, 100);

        match format {
            OutputFormat::Jpg => {
                let encoder = JpegEncoder::new_with_quality(&mut out, q);
                encoder
                    .write_image(raw_slice, self.width, slice_h, ColorType::Rgb8.into())
                    .map_err(|e| format!("Gagal encode JPEG: {e}"))?;
            }
            OutputFormat::Png => {
                let encoder = PngEncoder::new(&mut out);
                encoder
                    .write_image(raw_slice, self.width, slice_h, ColorType::Rgb8.into())
                    .map_err(|e| format!("Gagal encode PNG: {e}"))?;
            }
            OutputFormat::Webp => {
                let encoder = WebPEncoder::new_lossless(&mut out);
                encoder
                    .write_image(raw_slice, self.width, slice_h, ColorType::Rgb8.into())
                    .map_err(|e| format!("Gagal encode WebP: {e}"))?;
            }
        }

        Ok(out)
    }

    /// Encode banyak potongan sekaligus (paralel dengan Rayon di Server Native).
    pub fn encode_slices(
        &self,
        ranges: &[(u32, u32)],
        format: OutputFormat,
        quality: u8,
    ) -> Result<Vec<EncodedSlice>, String> {
        let ext = format.extension();

        let encode_one = |(idx, &(y0, y1)): (usize, &(u32, u32))| -> Result<EncodedSlice, String> {
            let safe_y0 = y0.min(self.height);
            let safe_y1 = y1.min(self.height);
            if safe_y1 <= safe_y0 {
                return Err(format!("Potongan #{} kosong ({y0}..{y1})", idx + 1));
            }
            let data = self.encode_slice(safe_y0, safe_y1, format, quality)?;
            Ok(EncodedSlice {
                index: idx + 1,
                filename: format!("halaman_{:03}.{ext}", idx + 1),
                y0: safe_y0,
                y1: safe_y1,
                width: self.width,
                height: safe_y1 - safe_y0,
                data,
            })
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            ranges
                .par_iter()
                .enumerate()
                .map(encode_one)
                .collect::<Result<Vec<_>, _>>()
        }

        #[cfg(target_arch = "wasm32")]
        {
            ranges
                .iter()
                .enumerate()
                .map(encode_one)
                .collect::<Result<Vec<_>, _>>()
        }
    }
}

/// Builder arsip ZIP metode STORE (tanpa kompresi ulang untuk file gambar JPG/PNG/WebP).
/// Bebas dependency OS/waktu sehingga berjalan identik di Native dan wasm32-unknown-unknown.
pub struct ZipBuilder {
    buf: Vec<u8>,
    entries: Vec<ZipCentralEntry>,
}

struct ZipCentralEntry {
    name: Vec<u8>,
    crc32: u32,
    size: u32,
    offset: u32,
}

impl Default for ZipBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ZipBuilder {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            entries: Vec::new(),
        }
    }

    pub fn add_file(&mut self, path_in_zip: &str, data: &[u8]) {
        let name = path_in_zip.replace('\\', "/").into_bytes();
        let crc32 = crc32fast::hash(data);
        let size = data.len() as u32;
        let offset = self.buf.len() as u32;
        let name_len = name.len() as u16;

        // Local File Header (PK\x03\x04)
        self.buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        self.buf.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // method 0 = STORE
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        self.buf.extend_from_slice(&0x0021u16.to_le_bytes()); // mod date: 1980-01-01
        self.buf.extend_from_slice(&crc32.to_le_bytes());
        self.buf.extend_from_slice(&size.to_le_bytes());
        self.buf.extend_from_slice(&size.to_le_bytes());
        self.buf.extend_from_slice(&name_len.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        self.buf.extend_from_slice(&name);
        self.buf.extend_from_slice(data);

        self.entries.push(ZipCentralEntry {
            name,
            crc32,
            size,
            offset,
        });
    }

    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.buf.len() as u32;

        for entry in &self.entries {
            let name_len = entry.name.len() as u16;
            // Central Directory Header (PK\x01\x02)
            self.buf.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version made by
            self.buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
            self.buf.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // STORE
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
            self.buf.extend_from_slice(&0x0021u16.to_le_bytes()); // mod date
            self.buf.extend_from_slice(&entry.crc32.to_le_bytes());
            self.buf.extend_from_slice(&entry.size.to_le_bytes());
            self.buf.extend_from_slice(&entry.size.to_le_bytes());
            self.buf.extend_from_slice(&name_len.to_le_bytes());
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk start
            self.buf.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            self.buf.extend_from_slice(&0u32.to_le_bytes()); // external attr
            self.buf.extend_from_slice(&entry.offset.to_le_bytes());
            self.buf.extend_from_slice(&entry.name);
        }

        let cd_size = (self.buf.len() as u32) - cd_offset;
        let count = self.entries.len() as u16;

        // End of Central Directory (PK\x05\x06)
        self.buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // disk num
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
        self.buf.extend_from_slice(&count.to_le_bytes());
        self.buf.extend_from_slice(&count.to_le_bytes());
        self.buf.extend_from_slice(&cd_size.to_le_bytes());
        self.buf.extend_from_slice(&cd_offset.to_le_bytes());
        self.buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

        self.buf
    }
}
