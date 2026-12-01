use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::hardware::{AcceleratorBackend, HardwareProfile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFormat {
    Gguf,
    Strata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InferenceEngine {
    PrismLlamaCpp,
    StrataInkling,
}

impl InferenceEngine {
    pub fn display_name(&self, profile: &HardwareProfile) -> String {
        match self {
            InferenceEngine::PrismLlamaCpp => {
                format!("PrismML llama.cpp · {}", profile.backend.display_name())
            }
            InferenceEngine::StrataInkling => {
                format!("Strata Inkling · {}", profile.backend.display_name())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstalledModel {
    pub id: String,
    pub display_name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub format: ModelFormat,
    pub quant_tag: String,
    pub mmproj_path: Option<PathBuf>,
    pub vision_supported: bool,
}

#[derive(Debug, Clone)]
pub struct DownloadableModel {
    pub id: String,
    pub display_name: String,
    pub repo_id: String,
    pub filename: String,
    pub companion_files: Vec<String>,
    pub size_label: String,
    pub vram_hint: String,
    pub format: ModelFormat,
    pub quant_tag: String,
    pub vision_supported: bool,
}

pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GIB {
        format!("{:.2} GB", bytes as f64 / GIB)
    } else {
        format!("{:.0} MB", (bytes as f64 / MIB).max(1.0))
    }
}

pub fn extract_quant_tag(filename: &str) -> String {
    let upper = filename.to_ascii_uppercase();
    const KNOWN_QUANTS: &[&str] = &[
        "PTQ1_0", "PQ2_0", "IQ2_XXS", "IQ2_XS", "IQ3_XS", "IQ4_XS", "Q1_0", "Q2_0", "Q2_K",
        "Q3_K_M", "Q3_K_S", "Q3_K_L", "Q4_K_M", "Q4_K_S", "Q4_0", "Q5_K_M", "Q5_K_S", "Q6_K",
        "Q8_0", "BF16", "F16", "SQ-10", "SQ-15", "SQ-20",
    ];
    for q in KNOWN_QUANTS {
        if upper.contains(q) {
            return (*q).to_string();
        }
    }
    if upper.ends_with(".STRATA") {
        "STRATA".to_string()
    } else {
        "GGUF".to_string()
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    if path.is_file() {
        return fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total = total.saturating_add(dir_size_bytes(&p));
            } else if let Ok(m) = fs::metadata(&p) {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

fn family_tokens(name: &str) -> Vec<&'static str> {
    let low = name.to_ascii_lowercase();
    let mut tokens = Vec::new();
    for tok in ["bonsai", "inkling", "qwen", "llama", "mistral", "gemma"] {
        if low.contains(tok) {
            tokens.push(tok);
        }
    }
    tokens
}

fn extract_size_tag(name: &str) -> Option<&'static str> {
    let low = name.to_ascii_lowercase();
    for tag in ["27b", "8b", "9b", "4b", "14b", "32b", "70b"] {
        if low.contains(tag) {
            return Some(tag);
        }
    }
    None
}

fn pick_matching_mmproj(model_name: &str, mmprojs: &[PathBuf]) -> Option<PathBuf> {
    if mmprojs.is_empty() {
        return None;
    }
    let model_families = family_tokens(model_name);
    let model_size = extract_size_tag(model_name);

    let compatible: Vec<&PathBuf> = mmprojs
        .iter()
        .filter(|mm| {
            let mm_size = mm
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(extract_size_tag);
            match (model_size, mm_size) {
                (Some(ms), Some(mms)) => ms == mms,
                (Some(_), None) | (None, Some(_)) => false,
                (None, None) => true,
            }
        })
        .collect();

    if compatible.is_empty() {
        return None;
    }

    if !model_families.is_empty() {
        for mm in &compatible {
            if let Some(mm_name) = mm.file_name().and_then(|n| n.to_str()) {
                let mm_low = mm_name.to_ascii_lowercase();
                if model_families.iter().any(|fam| mm_low.contains(fam)) {
                    return Some((*mm).clone());
                }
            }
        }
    }

    let low = model_name.to_ascii_lowercase();
    if low.contains("bonsai") || low.contains("inkling") || compatible.len() == 1 {
        return Some(compatible[0].clone());
    }
    None
}

fn clean_display_name(raw: &str) -> String {
    raw.strip_suffix(".gguf")
        .or_else(|| raw.strip_suffix(".GGUF"))
        .or_else(|| raw.strip_suffix(".strata"))
        .or_else(|| raw.strip_suffix(".STRATA"))
        .unwrap_or(raw)
        .to_string()
}

fn scan_directory_level(
    dir: &Path,
    out: &mut Vec<InstalledModel>,
    subdirs_to_scan: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    let mut gguf_files: Vec<PathBuf> = Vec::new();
    let mut mmproj_files: Vec<PathBuf> = Vec::new();
    let mut strata_packs: Vec<PathBuf> = Vec::new();
    let mut strata_vision: Option<PathBuf> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let low = name.to_ascii_lowercase();

        if path.is_dir() {
            if low.ends_with(".strata") {
                if low.contains("vision") {
                    strata_vision = Some(path);
                } else {
                    strata_packs.push(path);
                }
            } else {
                subdirs_to_scan.push(path);
            }
            continue;
        }

        if low.ends_with(".gguf") {
            if low.contains("mmproj") {
                mmproj_files.push(path);
            } else if fs::metadata(&path)
                .map(|m| m.len() > 1_048_576)
                .unwrap_or(false)
            {
                gguf_files.push(path);
            }
        } else if low.ends_with(".strata") {
            if low.contains("vision") {
                strata_vision = Some(path);
            } else if fs::metadata(&path)
                .map(|m| m.len() > 1_048_576)
                .unwrap_or(false)
            {
                strata_packs.push(path);
            }
        }
    }

    for path in gguf_files {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("model.gguf");
        let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mmproj_path = pick_matching_mmproj(fname, &mmproj_files);
        let vision_supported = mmproj_path.is_some();
        out.push(InstalledModel {
            id: path.to_string_lossy().to_string(),
            display_name: clean_display_name(fname),
            quant_tag: extract_quant_tag(fname),
            mmproj_path,
            vision_supported,
            format: ModelFormat::Gguf,
            size_bytes,
            path,
        });
    }

    for path in strata_packs {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("model.strata");
        let size_bytes = dir_size_bytes(&path);
        let vision_supported =
            strata_vision.is_some() || fname.to_ascii_lowercase().contains("inkling");
        out.push(InstalledModel {
            id: path.to_string_lossy().to_string(),
            display_name: clean_display_name(fname),
            quant_tag: extract_quant_tag(fname),
            mmproj_path: strata_vision.clone(),
            vision_supported,
            format: ModelFormat::Strata,
            size_bytes,
            path,
        });
    }
}

pub fn scan_local_models(models_dir: &Path) -> Vec<InstalledModel> {
    let mut installed = Vec::new();
    if !models_dir.exists() {
        return installed;
    }

    let mut subdirs = Vec::new();
    scan_directory_level(models_dir, &mut installed, &mut subdirs);

    // Scan 1 level of subdirectories cleanly (ignoring nested recursion deeper than 1 level)
    let mut unused_subsubdirs = Vec::new();
    for subdir in subdirs {
        scan_directory_level(&subdir, &mut installed, &mut unused_subsubdirs);
    }

    installed.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });
    installed
}

pub fn resolve_optimal_engine(
    model: &InstalledModel,
    profile: &HardwareProfile,
) -> Result<InferenceEngine, String> {
    match model.format {
        ModelFormat::Strata => {
            if matches!(profile.backend, AcceleratorBackend::Cuda { .. }) {
                Ok(InferenceEngine::StrataInkling)
            } else {
                Err(
                    "Strata Inkling requires an NVIDIA CUDA GPU. Select a .gguf model on this machine."
                        .to_string(),
                )
            }
        }
        ModelFormat::Gguf => {
            if model.display_name.to_ascii_lowercase().contains("inkling") {
                Err(
                    "Inkling 2 Mini runs exclusively via Strata (.strata pack). Download Inkling-2-Mini-SQ-10.strata or select a Ternary Bonsai .gguf model."
                        .to_string(),
                )
            } else {
                Ok(InferenceEngine::PrismLlamaCpp)
            }
        }
    }
}

fn inkling_strata_presets() -> Vec<DownloadableModel> {
    let companions = vec![
        "Inkling-2-Mini-Vision.strata".to_string(),
        "chat_template.jinja".to_string(),
        "config.json".to_string(),
        "special_tokens_map.json".to_string(),
        "tokenizer.json".to_string(),
        "tokenizer_config.json".to_string(),
    ];

    vec![
        DownloadableModel {
            id: "strata-engine/Inkling-2-Mini-Strata/SQ-10".to_string(),
            display_name: "Inkling-2-Mini-SQ-10 (Recommended)".to_string(),
            repo_id: "strata-engine/Inkling-2-Mini-Strata".to_string(),
            filename: "Inkling-2-Mini-SQ-10.strata".to_string(),
            companion_files: companions.clone(),
            size_label: "9.75 GiB".to_string(),
            vram_hint: "4+ GB VRAM · 24 GB RAM".to_string(),
            format: ModelFormat::Strata,
            quant_tag: "SQ-10".to_string(),
            vision_supported: true,
        },
        DownloadableModel {
            id: "strata-engine/Inkling-2-Mini-Strata/SQ-15".to_string(),
            display_name: "Inkling-2-Mini-SQ-15 (Strata)".to_string(),
            repo_id: "strata-engine/Inkling-2-Mini-Strata".to_string(),
            filename: "Inkling-2-Mini-SQ-15.strata".to_string(),
            companion_files: companions,
            size_label: "13.36 GiB".to_string(),
            vram_hint: "16+ GB VRAM (CUDA)".to_string(),
            format: ModelFormat::Strata,
            quant_tag: "SQ-15".to_string(),
            vision_supported: true,
        },
    ]
}

fn bonsai_8b_q2_preset() -> DownloadableModel {
    DownloadableModel {
        id: "prism-ml/Ternary-Bonsai-8B-gguf/Ternary-Bonsai-8B-PQ2_0.gguf".to_string(),
        display_name: "Ternary-Bonsai-8B-PQ2_0 (Compact ~3GB VRAM)".to_string(),
        repo_id: "prism-ml/Ternary-Bonsai-8B-gguf".to_string(),
        filename: "Ternary-Bonsai-8B-PQ2_0.gguf".to_string(),
        companion_files: Vec::new(),
        size_label: "2.03 GiB".to_string(),
        vram_hint: "~3 GB VRAM · OCR".to_string(),
        format: ModelFormat::Gguf,
        quant_tag: "PQ2_0".to_string(),
        vision_supported: false,
    }
}

fn fetch_bonsai_8b_from_hf() -> DownloadableModel {
    const REPO: &str = "prism-ml/Ternary-Bonsai-8B-gguf";
    let api_url = format!("https://huggingface.co/api/models/{REPO}?blobs=true");

    if let Ok(meta) = crate::backend::http_get_json_resilient(&api_url, 10) {
        if let Some(siblings) = meta.get("siblings").and_then(|s| s.as_array()) {
            let mut pq2_candidate: Option<(String, Option<u64>)> = None;
            let mut q2_fallback: Option<(String, Option<u64>)> = None;

            for s in siblings {
                let Some(fname) = s.get("rfilename").and_then(|v| v.as_str()) else {
                    continue;
                };
                let low = fname.to_ascii_lowercase();
                if !low.ends_with(".gguf") || low.contains("mmproj") {
                    continue;
                }
                let size = s.get("size").and_then(|v| v.as_u64()).or_else(|| {
                    s.get("lfs")
                        .and_then(|l| l.get("size"))
                        .and_then(|v| v.as_u64())
                });

                if low.contains("pq2_0") {
                    pq2_candidate = Some((fname.to_string(), size));
                    if fname == "Ternary-Bonsai-8B-PQ2_0.gguf" {
                        break;
                    }
                } else if low.contains("q2_0") && q2_fallback.is_none() {
                    q2_fallback = Some((fname.to_string(), size));
                }
            }

            if let Some((fname, size_opt)) = pq2_candidate.or(q2_fallback) {
                let quant = extract_quant_tag(&fname);
                return DownloadableModel {
                    id: format!("{REPO}/{fname}"),
                    display_name: format!("Ternary-Bonsai-8B-{quant} (Compact ~3GB VRAM)"),
                    repo_id: REPO.to_string(),
                    filename: fname,
                    companion_files: Vec::new(),
                    size_label: size_opt
                        .map(format_bytes)
                        .unwrap_or_else(|| "2.03 GiB".to_string()),
                    vram_hint: "~3 GB VRAM · OCR".to_string(),
                    format: ModelFormat::Gguf,
                    quant_tag: quant,
                    vision_supported: false,
                };
            }
        }
    }

    bonsai_8b_q2_preset()
}

pub fn curated_download_catalog() -> Vec<DownloadableModel> {
    let mut list = vec![
        bonsai_8b_q2_preset(),
        DownloadableModel {
            id: "prism-ml/Ternary-Bonsai-2.5-27B-GGUF/Ternary-Bonsai-2.5-27B-Q2_0.gguf".to_string(),
            display_name: "Ternary-Bonsai-2.5-27B-Q2_0".to_string(),
            repo_id: "prism-ml/Ternary-Bonsai-2.5-27B-GGUF".to_string(),
            filename: "Ternary-Bonsai-2.5-27B-Q2_0.gguf".to_string(),
            companion_files: vec!["Ternary-Bonsai-2.5-27B-mmproj-BF16.gguf".to_string()],
            size_label: "~7.25 GB".to_string(),
            vram_hint: "12+ GB VRAM".to_string(),
            format: ModelFormat::Gguf,
            quant_tag: "Q2_0".to_string(),
            vision_supported: true,
        },
    ];
    list.extend(inkling_strata_presets());
    list
}

fn vram_hint_for_quant(quant: &str) -> String {
    match quant {
        "PTQ1_0" | "Q1_0" => "6-8 GB VRAM".to_string(),
        "PQ2_0" | "Q2_0" => "10-12+ GB VRAM".to_string(),
        _ => "GGUF".to_string(),
    }
}

pub fn fetch_remote_catalog() -> Vec<DownloadableModel> {
    const HF_BONSAI_REPO: &str = "prism-ml/Ternary-Bonsai-2.5-27B-GGUF";
    let api_url = format!("https://huggingface.co/api/models/{HF_BONSAI_REPO}?blobs=true");

    let mut catalog: Vec<DownloadableModel> = Vec::new();

    if let Ok(meta) = crate::backend::http_get_json_resilient(&api_url, 10) {
        if let Some(siblings) = meta.get("siblings").and_then(|s| s.as_array()) {
            let mut mmproj_file: Option<String> = None;
            let mut model_files: Vec<(String, Option<u64>)> = Vec::new();

            for s in siblings {
                let Some(fname) = s.get("rfilename").and_then(|v| v.as_str()) else {
                    continue;
                };
                let low = fname.to_ascii_lowercase();
                if !low.ends_with(".gguf") {
                    continue;
                }
                if low.contains("mmproj") {
                    mmproj_file = Some(fname.to_string());
                } else {
                    let size = s.get("size").and_then(|v| v.as_u64()).or_else(|| {
                        s.get("lfs")
                            .and_then(|l| l.get("size"))
                            .and_then(|v| v.as_u64())
                    });
                    model_files.push((fname.to_string(), size));
                }
            }

            for (fname, size_opt) in model_files {
                let quant = extract_quant_tag(&fname);
                let size_label = size_opt
                    .map(format_bytes)
                    .unwrap_or_else(|| "~7 GB".to_string());
                let companions = mmproj_file.iter().cloned().collect::<Vec<_>>();
                let vision_supported = !companions.is_empty();
                let leaf_display = Path::new(&fname)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(clean_display_name)
                    .unwrap_or_else(|| fname.clone());

                catalog.push(DownloadableModel {
                    id: format!("{HF_BONSAI_REPO}/{fname}"),
                    display_name: leaf_display,
                    repo_id: HF_BONSAI_REPO.to_string(),
                    filename: fname,
                    companion_files: companions,
                    size_label,
                    vram_hint: vram_hint_for_quant(&quant),
                    format: ModelFormat::Gguf,
                    quant_tag: quant,
                    vision_supported,
                });
            }
        }
    }

    if catalog.is_empty() {
        return curated_download_catalog();
    }

    catalog.insert(0, fetch_bonsai_8b_from_hf());
    catalog.extend(inkling_strata_presets());
    catalog
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)
        .map_err(|e| format!("GGUF read u32 failed: {e}"))?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)
        .map_err(|e| format!("GGUF read u64 failed: {e}"))?;
    Ok(u64::from_le_bytes(buf))
}

fn seek_skip_u64<R: Read + Seek>(r: &mut R, bytes: u64) -> Result<(), String> {
    let delta = i64::try_from(bytes).map_err(|_| format!("GGUF skip offset overflow: {bytes}"))?;
    r.seek(SeekFrom::Current(delta))
        .map_err(|e| format!("GGUF seek failed: {e}"))?;
    Ok(())
}

fn read_gguf_string<R: Read>(r: &mut R) -> Result<String, String> {
    let len = read_u64_le(r)?;
    let len_usize = usize::try_from(len)
        .ok()
        .filter(|&n| n <= 16 * 1024 * 1024)
        .ok_or_else(|| format!("GGUF string length out of bounds: {len}"))?;
    let mut buf = vec![0u8; len_usize];
    r.read_exact(&mut buf)
        .map_err(|e| format!("GGUF read string failed: {e}"))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn skip_gguf_string<R: Read + Seek>(r: &mut R) -> Result<(), String> {
    let len = read_u64_le(r)?;
    if len > 256 * 1024 * 1024 {
        return Err(format!("GGUF string length out of bounds: {len}"));
    }
    seek_skip_u64(r, len)
}

fn scalar_type_size(vtype: u32) -> Option<u64> {
    match vtype {
        0 | 1 | 7 => Some(1),    // UINT8, INT8, BOOL
        2 | 3 => Some(2),        // UINT16, INT16
        4 | 5 | 6 => Some(4),    // UINT32, INT32, FLOAT32
        10 | 11 | 12 => Some(8), // UINT64, INT64, FLOAT64
        _ => None,
    }
}

fn skip_gguf_value<R: Read + Seek>(r: &mut R, vtype: u32) -> Result<(), String> {
    if let Some(sz) = scalar_type_size(vtype) {
        return seek_skip_u64(r, sz);
    }
    match vtype {
        8 => skip_gguf_string(r),
        9 => {
            let elem_type = read_u32_le(r)?;
            let count = read_u64_le(r)?;
            if let Some(elem_sz) = scalar_type_size(elem_type) {
                let total = count
                    .checked_mul(elem_sz)
                    .ok_or_else(|| "GGUF array byte size overflow".to_string())?;
                seek_skip_u64(r, total)
            } else {
                if count > 10_000_000 {
                    return Err(format!("GGUF array count out of bounds: {count}"));
                }
                for _ in 0..count {
                    skip_gguf_value(r, elem_type)?;
                }
                Ok(())
            }
        }
        other => Err(format!("Unknown GGUF metadata value type: {other}")),
    }
}

#[derive(Debug, Clone, Copy)]
struct GgufTensorHeader {
    ne: u64,
    ggml_type: u32,
    data_offset: u64,
}

fn align_up_u64(val: u64, alignment: u64) -> u64 {
    if alignment <= 1 {
        return val;
    }
    let rem = val % alignment;
    if rem == 0 {
        val
    } else {
        val.saturating_add(alignment - rem)
    }
}

/// Detects legacy PrismML Q2_0 GGUF files (group size 128 stored as ggml type id 42)
/// and upgrades their tensor type metadata in-place to PQ2_0 (ggml type id 142).
/// Strictly verifies the tensor data offset delta matches g128 (34B/128 weights)
/// and does NOT match official g64 Q2_0 (18B/64 weights) before patching.
pub fn repair_legacy_prism_q2_0_gguf(path: &Path) -> Result<usize, String> {
    const GGML_TYPE_Q2_0_OR_LEGACY: u32 = 42;
    const GGML_TYPE_PQ2_0: u32 = 142;

    let type_offsets_to_patch: Vec<u64> = {
        let file = File::open(path).map_err(|e| format!("Failed opening GGUF {:?}: {e}", path))?;
        let mut reader = BufReader::new(file);

        let mut magic = [0u8; 4];
        if reader.read_exact(&mut magic).is_err() || &magic != b"GGUF" {
            return Ok(0);
        }

        let version = read_u32_le(&mut reader)?;
        if !(2..=3).contains(&version) {
            return Ok(0);
        }

        let n_tensors = read_u64_le(&mut reader)?;
        let n_kv = read_u64_le(&mut reader)?;
        if n_tensors > 200_000 || n_kv > 200_000 {
            return Err(format!(
                "GGUF counts out of bounds: tensors={n_tensors}, kv={n_kv}"
            ));
        }

        let mut alignment: u64 = 32;
        for _ in 0..n_kv {
            let key = read_gguf_string(&mut reader)?;
            let vtype = read_u32_le(&mut reader)?;
            if key == "general.alignment" && vtype == 4 {
                let val = read_u32_le(&mut reader)?;
                if val > 0 {
                    alignment = u64::from(val);
                }
            } else {
                skip_gguf_value(&mut reader, vtype)?;
            }
        }

        let mut tensors = Vec::with_capacity(n_tensors as usize);
        let mut q2_offsets = Vec::new();
        for _ in 0..n_tensors {
            skip_gguf_string(&mut reader)?;
            let n_dims = read_u32_le(&mut reader)?;
            if n_dims > 8 {
                return Err(format!("GGUF tensor n_dims out of bounds: {n_dims}"));
            }
            let mut ne: u64 = 1;
            for _ in 0..n_dims {
                let dim = read_u64_le(&mut reader)?;
                ne = ne
                    .checked_mul(dim)
                    .ok_or_else(|| "GGUF tensor element count overflow".to_string())?;
            }
            let type_offset = reader
                .stream_position()
                .map_err(|e| format!("GGUF stream_position failed: {e}"))?;
            let ggml_type = read_u32_le(&mut reader)?;
            let data_offset = read_u64_le(&mut reader)?;

            if ggml_type == GGML_TYPE_Q2_0_OR_LEGACY {
                q2_offsets.push(type_offset);
            }
            tensors.push(GgufTensorHeader {
                ne,
                ggml_type,
                data_offset,
            });
        }

        if q2_offsets.is_empty() {
            return Ok(0);
        }

        // Confirm layout via the first type-42 tensor that has a following tensor
        let mut verified_legacy_g128 = false;
        for i in 0..tensors.len().saturating_sub(1) {
            let cur = tensors[i];
            let next = tensors[i + 1];
            if cur.ggml_type != GGML_TYPE_Q2_0_OR_LEGACY
                || cur.ne == 0
                || cur.ne % 128 != 0
                || next.data_offset <= cur.data_offset
            {
                continue;
            }
            let actual_delta = next.data_offset - cur.data_offset;
            let g128_size = align_up_u64((cur.ne / 128).saturating_mul(34), alignment);
            let g64_size = align_up_u64((cur.ne / 64).saturating_mul(18), alignment);

            if actual_delta == g128_size && actual_delta != g64_size {
                verified_legacy_g128 = true;
            }
            break;
        }

        if !verified_legacy_g128 {
            return Ok(0);
        }
        q2_offsets
    };

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("Failed opening GGUF {:?} for header upgrade: {e}", path))?;

    let patched_bytes = GGML_TYPE_PQ2_0.to_le_bytes();
    for offset in &type_offsets_to_patch {
        file.seek(SeekFrom::Start(*offset))
            .map_err(|e| format!("GGUF seek to type offset {offset} failed: {e}"))?;
        file.write_all(&patched_bytes)
            .map_err(|e| format!("GGUF write type id failed at {offset}: {e}"))?;
    }
    file.flush()
        .map_err(|e| format!("GGUF flush after header upgrade failed: {e}"))?;

    Ok(type_offsets_to_patch.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_gguf(tensor_type: u32, ne: u64, delta: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes()); // version 3
        out.extend_from_slice(&2u64.to_le_bytes()); // n_tensors = 2
        out.extend_from_slice(&1u64.to_le_bytes()); // n_kv = 1

        // KV: general.alignment = 32
        let key = b"general.alignment";
        out.extend_from_slice(&(key.len() as u64).to_le_bytes());
        out.extend_from_slice(key);
        out.extend_from_slice(&4u32.to_le_bytes()); // UINT32
        out.extend_from_slice(&32u32.to_le_bytes());

        // Tensor 0
        let t0 = b"blk.0.attn_q.weight";
        out.extend_from_slice(&(t0.len() as u64).to_le_bytes());
        out.extend_from_slice(t0);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&ne.to_le_bytes());
        out.extend_from_slice(&tensor_type.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());

        // Tensor 1
        let t1 = b"output_norm.weight";
        out.extend_from_slice(&(t1.len() as u64).to_le_bytes());
        out.extend_from_slice(t1);
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&128u64.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // F32
        out.extend_from_slice(&delta.to_le_bytes());

        out
    }

    #[test]
    fn repairs_legacy_prism_g128_q2_0_to_pq2_0() {
        let dir = std::env::temp_dir();
        let path = dir.join("test_legacy_prism_g128.gguf");
        // ne = 4096 -> g128 = (4096/128)*34 = 1088, align 32 = 1088; g64 = (4096/64)*18 = 1152
        let bytes = build_synthetic_gguf(42, 4096, 1088);
        std::fs::write(&path, &bytes).unwrap();

        let patched = repair_legacy_prism_q2_0_gguf(&path).unwrap();
        assert_eq!(patched, 1);

        // Second pass should be a no-op because it's now type 142
        let second = repair_legacy_prism_q2_0_gguf(&path).unwrap();
        assert_eq!(second, 0);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn leaves_official_g64_q2_0_untouched() {
        let dir = std::env::temp_dir();
        let path = dir.join("test_official_g64.gguf");
        // ne = 4096 -> g64 = (4096/64)*18 = 1152, align 32 = 1152
        let bytes = build_synthetic_gguf(42, 4096, 1152);
        std::fs::write(&path, &bytes).unwrap();

        let patched = repair_legacy_prism_q2_0_gguf(&path).unwrap();
        assert_eq!(patched, 0);

        let after = std::fs::read(&path).unwrap();
        assert_eq!(after, bytes);

        let _ = std::fs::remove_file(&path);
    }
}
