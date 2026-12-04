use std::fs;
use std::io::Write;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::backend::{
    download_file_with_progress, extract_archive_raw, http_get_json_resilient, BackendCommand,
    BackendEvent,
};
use crate::config::RuntimeConfig;
use crate::types::{CompanionEmotion, LlmStatus};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct AudioEngine {
    mic_active: Arc<AtomicBool>,
    bot_is_talking: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    tts_tx: Sender<String>,
    event_tx: Sender<BackendEvent>,
}

impl AudioEngine {
    pub fn new(
        cfg: RuntimeConfig,
        cmd_tx: Sender<BackendCommand>,
        event_tx: Sender<BackendEvent>,
        voice_muted: Arc<AtomicBool>,
    ) -> Self {
        let mic_active = Arc::new(AtomicBool::new(false));
        let bot_is_talking = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (tts_tx, tts_rx) = channel::<String>();

        let _ = event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: false,
            bot_is_talking: false,
        });

        {
            let cfg_tts = cfg.clone();
            let talking_ref = bot_is_talking.clone();
            let mic_ref = mic_active.clone();
            let muted_ref = voice_muted;
            let stop_ref = stop_flag.clone();
            let ev_tx = event_tx.clone();
            thread::spawn(move || {
                run_tts_worker(cfg_tts, tts_rx, talking_ref, mic_ref, muted_ref, stop_ref, ev_tx);
            });
        }

        {
            let cfg_stt = cfg;
            let mic_ref = mic_active.clone();
            let talking_ref = bot_is_talking.clone();
            let stop_ref = stop_flag.clone();
            let cmd_tx_stt = cmd_tx;
            let ev_tx = event_tx.clone();
            thread::spawn(move || {
                run_stt_worker(cfg_stt, mic_ref, talking_ref, stop_ref, cmd_tx_stt, ev_tx);
            });
        }

        Self {
            mic_active,
            bot_is_talking,
            stop_flag,
            tts_tx,
            event_tx,
        }
    }

    pub fn toggle_mic(&self) -> bool {
        let next = !self.mic_active.load(Ordering::SeqCst);
        self.set_mic_active(next);
        next
    }

    pub fn set_mic_active(&self, active: bool) {
        self.mic_active.store(active, Ordering::SeqCst);
        let _ = self.event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: active,
            bot_is_talking: self.bot_is_talking.load(Ordering::Relaxed),
        });
    }

    pub fn speak(&self, raw_reply: String) {
        let _ = self.tts_tx.send(raw_reply);
    }

    pub fn shutdown(&self) {
        self.mic_active.store(false, Ordering::SeqCst);
        self.stop_flag.store(true, Ordering::SeqCst);
    }
}

fn strip_emotion_tags_for_speech(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_bracket = false;
    for ch in text.chars() {
        if ch == '[' {
            in_bracket = true;
            continue;
        }
        if ch == ']' && in_bracket {
            in_bracket = false;
            out.push(' ');
            continue;
        }
        if !in_bracket {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_file_recursive(dir: &Path, filename_lower: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename_lower) {
                return Some(found);
            }
        } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if name.to_ascii_lowercase() == filename_lower {
                return Some(p);
            }
        }
    }
    None
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let mut cmd = Command::new(if cfg!(windows) { "where" } else { "which" });
    cmd.arg(bin);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    if first.is_empty() {
        None
    } else {
        Some(PathBuf::from(first))
    }
}

struct KokoroPaths {
    tts_bin: PathBuf,
    model_onnx: PathBuf,
    voices_bin: PathBuf,
    tokens_txt: PathBuf,
    data_dir: PathBuf,
}

fn locate_kokoro_assets(cfg: &RuntimeConfig) -> Option<KokoroPaths> {
    let sherpa_dir = cfg.bin_dir.join("audio").join("sherpa");
    let exe_name = if cfg!(windows) {
        "sherpa-onnx-offline-tts.exe"
    } else {
        "sherpa-onnx-offline-tts"
    };
    let tts_bin = find_file_recursive(&sherpa_dir, exe_name).or_else(|| find_on_path(exe_name))?;

    let kokoro_root = cfg.models_dir.join("kokoro");
    let model_onnx = find_file_recursive(&kokoro_root, "model.onnx")?;
    let pack_dir = model_onnx.parent()?.to_path_buf();
    let voices_bin = pack_dir.join("voices.bin");
    let tokens_txt = pack_dir.join("tokens.txt");
    let data_dir = pack_dir.join("espeak-ng-data");

    if voices_bin.exists() && tokens_txt.exists() && data_dir.is_dir() {
        Some(KokoroPaths {
            tts_bin,
            model_onnx,
            voices_bin,
            tokens_txt,
            data_dir,
        })
    } else {
        None
    }
}

fn ensure_kokoro_provisioned(cfg: &RuntimeConfig, event_tx: &Sender<BackendEvent>) -> Option<KokoroPaths> {
    if let Some(paths) = locate_kokoro_assets(cfg) {
        return Some(paths);
    }

    let dummy_status = Arc::new(std::sync::Mutex::new(LlmStatus::Ready));
    let sherpa_dir = cfg.bin_dir.join("audio").join("sherpa");
    let exe_name = if cfg!(windows) {
        "sherpa-onnx-offline-tts.exe"
    } else {
        "sherpa-onnx-offline-tts"
    };

    if find_file_recursive(&sherpa_dir, exe_name).is_none() && find_on_path(exe_name).is_none() {
        println!("[Audio][TTS] Provisioning native sherpa-onnx TTS runtime...");
        if let Ok(rel) = http_get_json_resilient(
            "https://api.github.com/repos/k2-fsa/sherpa-onnx/releases/latest",
            20,
        ) {
            if let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) {
                let wanted_tokens: &[&str] = match (std::env::consts::OS, std::env::consts::ARCH) {
                    ("windows", _) => &["win-x64", "shared"],
                    ("macos", _) => &["osx-universal2", "shared"],
                    ("linux", "aarch64") => &["linux-aarch64", "shared"],
                    _ => &["linux-x64", "shared"],
                };
                if let Some(asset) = assets.iter().find(|a| {
                    let n = a
                        .get("name")
                        .and_then(|s| s.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    (n.ends_with(".tar.bz2") || n.ends_with(".zip"))
                        && !n.contains("cuda")
                        && !n.contains("gpu")
                        && !n.contains("static")
                        && wanted_tokens.iter().all(|t| n.contains(t))
                }) {
                    if let (Some(name), Some(url)) = (
                        asset.get("name").and_then(|v| v.as_str()),
                        asset.get("browser_download_url").and_then(|v| v.as_str()),
                    ) {
                        let cache_zip = cfg.cache_dir.join(name);
                        if download_file_with_progress(
                            url,
                            &cache_zip,
                            name,
                            false,
                            &dummy_status,
                            event_tx,
                        )
                        .is_ok()
                        {
                            let _ = fs::create_dir_all(&sherpa_dir);
                            if let Err(e) = extract_archive_raw(&cache_zip, &sherpa_dir) {
                                println!("[Audio][TTS] Extract sherpa-onnx failed: {e}");
                            }
                        }
                    }
                }
            }
        }
    }

    let kokoro_root = cfg.models_dir.join("kokoro");
    if find_file_recursive(&kokoro_root, "model.onnx").is_none() {
        println!("[Audio][TTS] Downloading native Kokoro ONNX voice model...");
        let archive = cfg.cache_dir.join("kokoro-en-v0_19.tar.bz2");
        const URL: &str =
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-en-v0_19.tar.bz2";
        if download_file_with_progress(
            URL,
            &archive,
            "kokoro-en-v0_19.tar.bz2",
            false,
            &dummy_status,
            event_tx,
        )
        .is_ok()
        {
            let _ = fs::create_dir_all(&kokoro_root);
            if let Err(e) = extract_archive_raw(&archive, &kokoro_root) {
                println!("[Audio][TTS] Extract Kokoro model failed: {e}");
            }
        }
    }

    locate_kokoro_assets(cfg)
}

#[cfg(windows)]
mod win_audio {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[repr(C)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const WAVE_FORMAT_PCM: u16 = 1;
    const CALLBACK_NULL: u32 = 0;
    const WHDR_DONE: u32 = 0x0000_0001;
    const SND_FILENAME: u32 = 0x0002_0000;
    const SND_NODEFAULT: u32 = 0x0000_0002;
    const SND_SYNC: u32 = 0x0000_0000;

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(psz_sound: *const u16, hmod: *mut c_void, fdw_sound: u32) -> i32;
        fn waveInOpen(
            phwi: *mut *mut c_void,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveInPrepareHeader(hwi: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInUnprepareHeader(hwi: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInAddBuffer(hwi: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInStart(hwi: *mut c_void) -> u32;
        fn waveInReset(hwi: *mut c_void) -> u32;
        fn waveInClose(hwi: *mut c_void) -> u32;
    }

    pub fn play_wav_sync(path: &Path) -> bool {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        unsafe {
            PlaySoundW(
                wide.as_ptr(),
                ptr::null_mut(),
                SND_FILENAME | SND_NODEFAULT | SND_SYNC,
            ) != 0
        }
    }

    pub struct MicCapture {
        handle: *mut c_void,
        bufs: Vec<Vec<u8>>,
        hdrs: Vec<WaveHdr>,
        next_idx: usize,
    }

    impl MicCapture {
        pub fn open() -> Result<Self, String> {
            const NUM_BUFS: usize = 4;
            const CHUNK_BYTES: usize = 1600 * 2; // 100ms @ 16kHz 16-bit mono

            let fmt = WaveFormatEx {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: 16_000,
                n_avg_bytes_per_sec: 32_000,
                n_block_align: 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            };

            let mut handle: *mut c_void = ptr::null_mut();
            let rc = unsafe {
                waveInOpen(&mut handle, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL)
            };
            if rc != 0 || handle.is_null() {
                return Err(format!("waveInOpen failed (code {rc})"));
            }

            let mut bufs = vec![vec![0u8; CHUNK_BYTES]; NUM_BUFS];
            let mut hdrs = Vec::with_capacity(NUM_BUFS);
            for buf in &mut bufs {
                hdrs.push(WaveHdr {
                    lp_data: buf.as_mut_ptr(),
                    dw_buffer_length: CHUNK_BYTES as u32,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: 0,
                    dw_loops: 0,
                    lp_next: ptr::null_mut(),
                    reserved: 0,
                });
            }

            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            for hdr in &mut hdrs {
                let p_rc = unsafe { waveInPrepareHeader(handle, hdr, hdr_size) };
                if p_rc != 0 {
                    unsafe {
                        waveInClose(handle);
                    }
                    return Err(format!("waveInPrepareHeader failed ({p_rc})"));
                }
                let a_rc = unsafe { waveInAddBuffer(handle, hdr, hdr_size) };
                if a_rc != 0 {
                    unsafe {
                        waveInClose(handle);
                    }
                    return Err(format!("waveInAddBuffer failed ({a_rc})"));
                }
            }

            let s_rc = unsafe { waveInStart(handle) };
            if s_rc != 0 {
                unsafe {
                    waveInReset(handle);
                    waveInClose(handle);
                }
                return Err(format!("waveInStart failed ({s_rc})"));
            }

            Ok(Self {
                handle,
                bufs,
                hdrs,
                next_idx: 0,
            })
        }

        pub fn next_chunk(&mut self, mic_active: &AtomicBool, stop_flag: &AtomicBool) -> Option<Vec<i16>> {
            let idx = self.next_idx;
            let hdr_ptr: *mut WaveHdr = &mut self.hdrs[idx];

            loop {
                if !mic_active.load(Ordering::Relaxed) || stop_flag.load(Ordering::Relaxed) {
                    return None;
                }
                let flags = unsafe { ptr::read_volatile(&(*hdr_ptr).dw_flags) };
                if (flags & WHDR_DONE) != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(12));
            }

            let recorded_bytes =
                unsafe { ptr::read_volatile(&(*hdr_ptr).dw_bytes_recorded) } as usize;
            let valid_bytes = recorded_bytes.min(self.bufs[idx].len());
            let mut samples = Vec::with_capacity(valid_bytes / 2);
            for pair in self.bufs[idx][..valid_bytes].chunks_exact(2) {
                samples.push(i16::from_le_bytes([pair[0], pair[1]]));
            }

            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            unsafe {
                let _ = waveInUnprepareHeader(self.handle, hdr_ptr, hdr_size);
                (*hdr_ptr).dw_flags = 0;
                (*hdr_ptr).dw_bytes_recorded = 0;
                let _ = waveInPrepareHeader(self.handle, hdr_ptr, hdr_size);
                let _ = waveInAddBuffer(self.handle, hdr_ptr, hdr_size);
            }

            self.next_idx = (idx + 1) % self.hdrs.len();
            Some(samples)
        }
    }

    impl Drop for MicCapture {
        fn drop(&mut self) {
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            unsafe {
                let _ = waveInReset(self.handle);
                for hdr in &mut self.hdrs {
                    let _ = waveInUnprepareHeader(self.handle, hdr, hdr_size);
                }
                let _ = waveInClose(self.handle);
            }
        }
    }
}

fn play_wav_file(path: &Path) -> bool {
    #[cfg(windows)]
    {
        return win_audio::play_wav_sync(path);
    }

    #[cfg(target_os = "macos")]
    {
        return Command::new("afplay")
            .arg(path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Command::new("aplay")
            .arg(path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

fn speak_with_os_native(text: &str) {
    #[cfg(windows)]
    {
        let escaped = text.replace('\'', "''");
        let ps = format!(
            "Add-Type -AssemblyName System.Speech; \
             $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
             $s.Speak('{escaped}')"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-Command", &ps]);
        cmd.creation_flags(CREATE_NO_WINDOW);
        let _ = cmd.status();
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("/usr/bin/say").arg(text).status();
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = Command::new("espeak-ng").arg(text).status();
    }
}

fn run_tts_worker(
    cfg: RuntimeConfig,
    tts_rx: Receiver<String>,
    bot_is_talking: Arc<AtomicBool>,
    mic_active: Arc<AtomicBool>,
    voice_muted: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    event_tx: Sender<BackendEvent>,
) {
    let mut kokoro = locate_kokoro_assets(&cfg);
    let mut kokoro_attempted = false;

    while let Ok(raw_reply) = tts_rx.recv() {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if voice_muted.load(Ordering::Relaxed) {
            continue;
        }

        let emotion = CompanionEmotion::from_tag(&raw_reply);
        let spoken = strip_emotion_tags_for_speech(&raw_reply);
        if spoken.is_empty() {
            continue;
        }

        if kokoro.is_none() && !kokoro_attempted {
            kokoro_attempted = true;
            kokoro = ensure_kokoro_provisioned(&cfg, &event_tx);
        }

        bot_is_talking.store(true, Ordering::SeqCst);
        let _ = event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: mic_active.load(Ordering::Relaxed),
            bot_is_talking: true,
        });
        let _ = event_tx.send(BackendEvent::AssistantState {
            phase: "speaking".to_string(),
            emotion,
        });

        let mut synthesized = false;
        if let Some(ref k) = kokoro {
            let _ = fs::create_dir_all(&cfg.cache_dir);
            let out_wav = cfg.cache_dir.join("tts_out.wav");
            let mut cmd = Command::new(&k.tts_bin);
            cmd.arg(format!("--kokoro-model={}", k.model_onnx.display()))
                .arg(format!("--kokoro-voices={}", k.voices_bin.display()))
                .arg(format!("--kokoro-tokens={}", k.tokens_txt.display()))
                .arg(format!("--kokoro-data-dir={}", k.data_dir.display()))
                .arg(format!("--output-filename={}", out_wav.display()))
                .arg(&spoken);
            if let Some(parent) = k.tts_bin.parent() {
                cmd.current_dir(parent);
                if let Ok(cur_path) = std::env::var("PATH") {
                    let sep = if cfg!(windows) { ";" } else { ":" };
                    cmd.env("PATH", format!("{}{}{}", parent.display(), sep, cur_path));
                }
            }
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            if cmd.status().map(|s| s.success()).unwrap_or(false) && out_wav.exists() {
                synthesized = play_wav_file(&out_wav);
            }
        }

        if !synthesized {
            speak_with_os_native(&spoken);
        }

        bot_is_talking.store(false, Ordering::SeqCst);
        let _ = event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: mic_active.load(Ordering::Relaxed),
            bot_is_talking: false,
        });
        let _ = event_tx.send(BackendEvent::AssistantState {
            phase: "idle".to_string(),
            emotion,
        });
    }
}

fn locate_whisper_assets(cfg: &RuntimeConfig) -> Option<(PathBuf, PathBuf)> {
    let audio_dir = cfg.bin_dir.join("audio").join("whisper");
    let exe_name = if cfg!(windows) {
        "whisper-cli.exe"
    } else {
        "whisper-cli"
    };
    let bin = find_file_recursive(&audio_dir, exe_name)
        .or_else(|| find_on_path(exe_name))
        .or_else(|| find_on_path("whisper-cpp"))?;

    let model = cfg.models_dir.join("whisper").join("ggml-base.en.bin");
    if model.exists() && fs::metadata(&model).map(|m| m.len() > 1_048_576).unwrap_or(false) {
        Some((bin, model))
    } else {
        None
    }
}

fn select_whisper_release_asset(
    releases: &[serde_json::Value],
    os: &str,
    arch: &str,
) -> Option<(String, String)> {
    let pick_for_assets = |assets: &[serde_json::Value]| -> Option<(String, String)> {
        let extract = |a: &serde_json::Value| -> Option<(String, String)> {
            let name = a.get("name")?.as_str()?;
            let url = a.get("browser_download_url")?.as_str()?;
            if url.is_empty() {
                return None;
            }
            Some((name.to_string(), url.to_string()))
        };

        let find_matching = |pred: &dyn Fn(&str) -> bool| -> Option<(String, String)> {
            for a in assets {
                if let Some((name, url)) = extract(a) {
                    if pred(&name.to_ascii_lowercase()) {
                        return Some((name, url));
                    }
                }
            }
            None
        };

        match os {
            "windows" => {
                if arch == "aarch64" {
                    find_matching(&|n| n.contains("win") && n.contains("arm64") && n.contains("cpu") && n.ends_with(".zip"))
                        .or_else(|| find_matching(&|n| n.contains("win") && n.contains("arm64") && !n.contains("cuda") && n.ends_with(".zip")))
                        .or_else(|| find_matching(&|n| n.contains("win") && n.contains("arm64") && n.ends_with(".zip")))
                } else {
                    find_matching(&|n| n == "whisper-bin-x64.zip")
                        .or_else(|| find_matching(&|n| n == "whisper-blas-bin-x64.zip"))
                        .or_else(|| {
                            find_matching(&|n| {
                                n.contains("win")
                                    && n.contains("x64")
                                    && !n.contains("cuda")
                                    && !n.contains("cublas")
                                    && n.ends_with(".zip")
                            })
                        })
                        .or_else(|| {
                            find_matching(&|n| n.contains("win") && n.contains("x64") && n.ends_with(".zip"))
                        })
                }
            }
            "linux" => {
                let arch_tok = if arch == "aarch64" { "arm64" } else { "x64" };
                find_matching(&|n| {
                    (n.contains("ubuntu") || n.contains("linux"))
                        && n.contains(arch_tok)
                        && (n.ends_with(".tar.gz") || n.ends_with(".zip"))
                })
            }
            other => find_matching(&|n| {
                n.contains(other) && (n.ends_with(".zip") || n.ends_with(".tar.gz"))
            }),
        }
    };

    for rel in releases {
        let Some(assets) = rel.get("assets").and_then(|v| v.as_array()) else {
            continue;
        };
        if assets.is_empty() {
            continue;
        }
        if let Some(found) = pick_for_assets(assets) {
            return Some(found);
        }
    }
    None
}

fn ensure_whisper_provisioned(
    cfg: &RuntimeConfig,
    event_tx: &Sender<BackendEvent>,
) -> Result<(PathBuf, PathBuf), String> {
    if let Some(pair) = locate_whisper_assets(cfg) {
        return Ok(pair);
    }

    let dummy_status = Arc::new(std::sync::Mutex::new(LlmStatus::Ready));
    let whisper_dir = cfg.bin_dir.join("audio").join("whisper");
    let exe_name = if cfg!(windows) {
        "whisper-cli.exe"
    } else {
        "whisper-cli"
    };

    if find_file_recursive(&whisper_dir, exe_name).is_none()
        && find_on_path(exe_name).is_none()
        && find_on_path("whisper-cpp").is_none()
    {
        let releases_vec = http_get_json_resilient(
            "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=15",
            20,
        )
        .ok()
        .and_then(|v| v.as_array().cloned())
        .filter(|arr| !arr.is_empty());

        let releases = match releases_vec {
            Some(arr) => arr,
            None => {
                let latest = http_get_json_resilient(
                    "https://api.github.com/repos/ggml-org/whisper.cpp/releases/latest",
                    20,
                )?;
                vec![latest]
            }
        };

        let (name, url) = select_whisper_release_asset(
            &releases,
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
        .ok_or_else(|| {
            "No matching prebuilt whisper-cli binary found; install whisper-cpp or place whisper-cli in runtime/bin/audio/whisper/."
                .to_string()
        })?;

        println!("[Audio][STT] Downloading Whisper binary: {name}");
        let archive = cfg.cache_dir.join(&name);
        download_file_with_progress(&url, &archive, &name, false, &dummy_status, event_tx)?;
        fs::create_dir_all(&whisper_dir)
            .map_err(|e| format!("Failed creating {:?}: {e}", whisper_dir))?;
        extract_archive_raw(&archive, &whisper_dir)?;
    }

    let model_dest = cfg.models_dir.join("whisper").join("ggml-base.en.bin");
    if let Some(parent) = model_dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    const MODEL_URL: &str =
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin";
    download_file_with_progress(
        MODEL_URL,
        &model_dest,
        "ggml-base.en.bin",
        true,
        &dummy_status,
        event_tx,
    )?;

    locate_whisper_assets(cfg)
        .ok_or_else(|| "Whisper STT binary or ggml-base.en.bin missing after provisioning.".to_string())
}

fn write_wav_pcm16_mono(path: &Path, samples: &[i16], sample_rate: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;

    let mut f = fs::File::create(path).map_err(|e| format!("Create wav failed: {e}"))?;
    f.write_all(b"RIFF")
        .and_then(|_| f.write_all(&riff_size.to_le_bytes()))
        .and_then(|_| f.write_all(b"WAVEfmt "))
        .and_then(|_| f.write_all(&16u32.to_le_bytes()))
        .and_then(|_| f.write_all(&1u16.to_le_bytes())) // PCM
        .and_then(|_| f.write_all(&1u16.to_le_bytes())) // mono
        .and_then(|_| f.write_all(&sample_rate.to_le_bytes()))
        .and_then(|_| f.write_all(&byte_rate.to_le_bytes()))
        .and_then(|_| f.write_all(&2u16.to_le_bytes())) // block align
        .and_then(|_| f.write_all(&16u16.to_le_bytes())) // bits/sample
        .and_then(|_| f.write_all(b"data"))
        .and_then(|_| f.write_all(&data_bytes.to_le_bytes()))
        .map_err(|e| format!("Write wav header failed: {e}"))?;

    let mut pcm_bytes = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        pcm_bytes.extend_from_slice(&s.to_le_bytes());
    }
    f.write_all(&pcm_bytes)
        .map_err(|e| format!("Write wav samples failed: {e}"))
}

fn clean_whisper_transcript(raw: &str) -> String {
    let mut cleaned = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || (trimmed.starts_with('[') && trimmed.ends_with(']'))
            || (trimmed.starts_with('(') && trimmed.ends_with(')'))
        {
            continue;
        }
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        cleaned.push_str(trimmed);
    }
    cleaned.trim().to_string()
}

fn transcribe_wav(whisper_bin: &Path, model_path: &Path, wav_path: &Path) -> Option<String> {
    let mut cmd = Command::new(whisper_bin);
    cmd.arg("-m")
        .arg(model_path)
        .arg("-f")
        .arg(wav_path)
        .args(["--no-timestamps", "-nt", "-l", "en"]);
    if let Some(parent) = whisper_bin.parent() {
        cmd.current_dir(parent);
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = clean_whisper_transcript(&String::from_utf8_lossy(&out.stdout));
    if txt.is_empty() {
        None
    } else {
        Some(txt)
    }
}

#[cfg(windows)]
fn capture_utterances_loop(
    cfg: &RuntimeConfig,
    whisper_bin: &Path,
    whisper_model: &Path,
    mic_active: &Arc<AtomicBool>,
    bot_is_talking: &Arc<AtomicBool>,
    stop_flag: &Arc<AtomicBool>,
    cmd_tx: &Sender<BackendCommand>,
    event_tx: &Sender<BackendEvent>,
) {
    let mut cap = match win_audio::MicCapture::open() {
        Ok(c) => c,
        Err(e) => {
            let _ = event_tx.send(BackendEvent::Error(format!("Microphone open failed: {e}")));
            mic_active.store(false, Ordering::SeqCst);
            let _ = event_tx.send(BackendEvent::ServerStatus {
                connected: true,
                mic_active: false,
                bot_is_talking: bot_is_talking.load(Ordering::Relaxed),
            });
            return;
        }
    };

    const VAD_RMS_THRESHOLD: f32 = 0.015;
    const SILENCE_CHUNKS_END: usize = 8; // ~0.8s silence
    const MIN_SPEECH_SAMPLES: usize = 16_000 * 2 / 5; // 0.4s

    let mut speech_buf: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut silent_chunks = 0usize;
    let wav_path = cfg.cache_dir.join("stt_utterance.wav");

    while mic_active.load(Ordering::Relaxed) && !stop_flag.load(Ordering::Relaxed) {
        let Some(chunk) = cap.next_chunk(mic_active, stop_flag) else {
            break;
        };

        if bot_is_talking.load(Ordering::Relaxed) {
            speech_buf.clear();
            in_speech = false;
            silent_chunks = 0;
            continue;
        }

        if chunk.is_empty() {
            continue;
        }

        let sum_sq: f64 = chunk
            .iter()
            .map(|&s| {
                let norm = s as f64 / 32768.0;
                norm * norm
            })
            .sum();
        let rms = (sum_sq / chunk.len() as f64).sqrt() as f32;

        if rms >= VAD_RMS_THRESHOLD {
            in_speech = true;
            silent_chunks = 0;
            speech_buf.extend_from_slice(&chunk);
        } else if in_speech {
            speech_buf.extend_from_slice(&chunk);
            silent_chunks += 1;
            if silent_chunks >= SILENCE_CHUNKS_END {
                if speech_buf.len() >= MIN_SPEECH_SAMPLES {
                    if write_wav_pcm16_mono(&wav_path, &speech_buf, 16_000).is_ok() {
                        if let Some(transcript) =
                            transcribe_wav(whisper_bin, whisper_model, &wav_path)
                        {
                            println!("[STT] User: {transcript}");
                            let _ = event_tx.send(BackendEvent::UserVoiceMessage(transcript.clone()));
                            let _ = cmd_tx.send(BackendCommand::SendMessage {
                                text: transcript,
                                force_screenshot: false,
                            });
                        }
                    }
                }
                speech_buf.clear();
                in_speech = false;
                silent_chunks = 0;
            }
        }
    }
}

#[cfg(not(windows))]
fn capture_utterances_loop(
    cfg: &RuntimeConfig,
    whisper_bin: &Path,
    whisper_model: &Path,
    mic_active: &Arc<AtomicBool>,
    bot_is_talking: &Arc<AtomicBool>,
    stop_flag: &Arc<AtomicBool>,
    cmd_tx: &Sender<BackendCommand>,
    event_tx: &Sender<BackendEvent>,
) {
    let wav_path = cfg.cache_dir.join("stt_utterance.wav");
    while mic_active.load(Ordering::Relaxed) && !stop_flag.load(Ordering::Relaxed) {
        if bot_is_talking.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        let rec_ok = if let Some(sox_rec) = find_on_path("rec") {
            Command::new(sox_rec)
                .args([
                    "-q",
                    "-r",
                    "16000",
                    "-c",
                    "1",
                    "-b",
                    "16",
                    wav_path.to_string_lossy().as_ref(),
                    "silence",
                    "1",
                    "0.15",
                    "1.5%",
                    "1",
                    "0.8",
                    "1.5%",
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else if let Some(arecord) = find_on_path("arecord") {
            Command::new(arecord)
                .args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-d", "4"])
                .arg(&wav_path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        } else {
            let _ = event_tx.send(BackendEvent::Error(
                "Microphone capture on Unix requires `rec` (sox) or `arecord` in PATH."
                    .to_string(),
            ));
            mic_active.store(false, Ordering::SeqCst);
            let _ = event_tx.send(BackendEvent::ServerStatus {
                connected: true,
                mic_active: false,
                bot_is_talking: bot_is_talking.load(Ordering::Relaxed),
            });
            return;
        };

        if rec_ok && mic_active.load(Ordering::Relaxed) {
            if let Some(transcript) = transcribe_wav(whisper_bin, whisper_model, &wav_path) {
                println!("[STT] User: {transcript}");
                let _ = event_tx.send(BackendEvent::UserVoiceMessage(transcript.clone()));
                let _ = cmd_tx.send(BackendCommand::SendMessage {
                    text: transcript,
                    force_screenshot: false,
                });
            }
        }
    }
}

fn run_stt_worker(
    cfg: RuntimeConfig,
    mic_active: Arc<AtomicBool>,
    bot_is_talking: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    cmd_tx: Sender<BackendCommand>,
    event_tx: Sender<BackendEvent>,
) {
    let mut whisper_assets: Option<(PathBuf, PathBuf)> = locate_whisper_assets(&cfg);

    while !stop_flag.load(Ordering::Relaxed) {
        if !mic_active.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(120));
            continue;
        }

        if whisper_assets.is_none() {
            match ensure_whisper_provisioned(&cfg, &event_tx) {
                Ok(pair) => whisper_assets = Some(pair),
                Err(e) => {
                    let _ = event_tx.send(BackendEvent::Error(format!("Whisper STT setup failed: {e}")));
                    mic_active.store(false, Ordering::SeqCst);
                    let _ = event_tx.send(BackendEvent::ServerStatus {
                        connected: true,
                        mic_active: false,
                        bot_is_talking: bot_is_talking.load(Ordering::Relaxed),
                    });
                    continue;
                }
            }
        }

        if let Some((ref w_bin, ref w_model)) = whisper_assets {
            capture_utterances_loop(
                &cfg,
                w_bin,
                w_model,
                &mic_active,
                &bot_is_talking,
                &stop_flag,
                &cmd_tx,
                &event_tx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_whisper_release_asset_skips_empty_latest_and_picks_prebuilt_win_x64() {
        let releases = vec![
            serde_json::json!({
                "tag_name": "v1.9.6",
                "assets": []
            }),
            serde_json::json!({
                "tag_name": "b5907",
                "assets": [
                    {
                        "name": "whisper-bin-ubuntu-x64.tar.gz",
                        "browser_download_url": "https://example.com/ubuntu-x64.tar.gz"
                    },
                    {
                        "name": "whisper-bin-win-cpu-arm64.zip",
                        "browser_download_url": "https://example.com/win-cpu-arm64.zip"
                    },
                    {
                        "name": "whisper-bin-win-cuda-12.4.0-x64.zip",
                        "browser_download_url": "https://example.com/win-cuda-x64.zip"
                    },
                    {
                        "name": "whisper-bin-x64.zip",
                        "browser_download_url": "https://example.com/whisper-bin-x64.zip"
                    }
                ]
            }),
        ];

        assert_eq!(
            select_whisper_release_asset(&releases, "windows", "x86_64"),
            Some((
                "whisper-bin-x64.zip".to_string(),
                "https://example.com/whisper-bin-x64.zip".to_string()
            ))
        );
        assert_eq!(
            select_whisper_release_asset(&releases, "windows", "aarch64"),
            Some((
                "whisper-bin-win-cpu-arm64.zip".to_string(),
                "https://example.com/win-cpu-arm64.zip".to_string()
            ))
        );
        assert_eq!(
            select_whisper_release_asset(&releases, "linux", "x86_64"),
            Some((
                "whisper-bin-ubuntu-x64.tar.gz".to_string(),
                "https://example.com/ubuntu-x64.tar.gz".to_string()
            ))
        );
    }

    #[test]
    #[ignore]
    fn provision_whisper_stt_live() {
        let cfg = RuntimeConfig::load();
        let (tx, _rx) = std::sync::mpsc::channel();
        let (bin, model) = ensure_whisper_provisioned(&cfg, &tx)
            .expect("Expected Whisper STT binary and model provisioning to succeed");
        println!("[LIVE WHISPER] bin={bin:?}, model={model:?}");
        assert!(bin.is_file(), "Missing whisper binary at {bin:?}");
        assert!(model.is_file(), "Missing whisper model at {model:?}");
        let mut cmd = Command::new(&bin);
        cmd.arg("--help");
        if let Some(parent) = bin.parent() {
            cmd.current_dir(parent);
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let out = cmd.output().expect("Failed running whisper-cli --help");
        assert!(out.status.success(), "whisper-cli --help failed: {out:?}");
    }
}
