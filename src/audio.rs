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
                run_tts_worker(
                    cfg_tts,
                    tts_rx,
                    talking_ref,
                    mic_ref,
                    muted_ref,
                    stop_ref,
                    ev_tx,
                );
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
        self.mic_active.store(next, Ordering::SeqCst);
        let _ = self.event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: next,
            bot_is_talking: self.bot_is_talking.load(Ordering::Relaxed),
        });
        next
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

fn ensure_kokoro_provisioned(
    cfg: &RuntimeConfig,
    event_tx: &Sender<BackendEvent>,
) -> Option<KokoroPaths> {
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
            let rc = unsafe { waveInOpen(&mut handle, WAVE_MAPPER, &fmt, 0, 0, CALLBACK_NULL) };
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

        pub fn next_chunk(
            &mut self,
            mic_active: &AtomicBool,
            stop_flag: &AtomicBool,
        ) -> Option<Vec<i16>> {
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

fn is_primarily_vietnamese(text: &str) -> bool {
    const VI_CHARS: &[char] = &[
        'ă', 'â', 'đ', 'ê', 'ô', 'ơ', 'ư', 'ạ', 'ả', 'ấ', 'ầ', 'ẩ', 'ẫ', 'ậ', 'ắ', 'ằ', 'ẳ', 'ẵ',
        'ặ', 'ẹ', 'ẻ', 'ẽ', 'ế', 'ề', 'ể', 'ễ', 'ệ', 'ỉ', 'ị', 'ọ', 'ỏ', 'ố', 'ồ', 'ổ', 'ỗ', 'ộ',
        'ớ', 'ờ', 'ở', 'ỡ', 'ợ', 'ụ', 'ủ', 'ứ', 'ừ', 'ử', 'ữ', 'ự', 'ỳ', 'ỷ', 'ỹ', 'ỵ',
    ];
    let mut total_words = 0usize;
    let mut vi_words = 0usize;
    for token in text.split_whitespace() {
        if !token.chars().any(|c| c.is_alphabetic()) {
            continue;
        }
        total_words += 1;
        if token
            .chars()
            .flat_map(|c| c.to_lowercase())
            .any(|c| VI_CHARS.contains(&c))
        {
            vi_words += 1;
        }
    }
    (total_words > 0 && total_words <= 4 && vi_words >= 1)
        || (vi_words >= 2 && vi_words * 5 >= total_words)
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
        let voice = if is_primarily_vietnamese(text) {
            "Linh"
        } else {
            "Samantha"
        };
        let ok = Command::new("/usr/bin/say")
            .args(["-v", voice, text])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = Command::new("/usr/bin/say").arg(text).status();
        }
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

        let is_vi = is_primarily_vietnamese(&spoken);
        if !is_vi && kokoro.is_none() && !kokoro_attempted {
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
        if !is_vi {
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

fn find_whisper_binary(audio_dir: &Path) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "whisper-cli.exe"
    } else {
        "whisper-cli"
    };
    if let Some(p) = find_file_recursive(audio_dir, exe_name)
        .or_else(|| find_on_path(exe_name))
        .or_else(|| find_on_path("whisper-cpp"))
    {
        return Some(p);
    }

    #[cfg(target_os = "macos")]
    {
        for cand in [
            "/opt/homebrew/bin/whisper-cli",
            "/usr/local/bin/whisper-cli",
            "/opt/homebrew/bin/whisper-cpp",
            "/usr/local/bin/whisper-cpp",
        ] {
            let p = PathBuf::from(cand);
            if p.exists() {
                return Some(p);
            }
        }
    }

    None
}

fn locate_whisper_assets(cfg: &RuntimeConfig) -> Option<(PathBuf, PathBuf)> {
    let audio_dir = cfg.bin_dir.join("audio").join("whisper");
    let bin = find_whisper_binary(&audio_dir)?;

    let model = cfg.models_dir.join("whisper").join("ggml-base.en.bin");
    if model.exists()
        && fs::metadata(&model)
            .map(|m| m.len() > 1_048_576)
            .unwrap_or(false)
    {
        Some((bin, model))
    } else {
        None
    }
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

    if find_whisper_binary(&whisper_dir).is_none() {
        let rel = http_get_json_resilient(
            "https://api.github.com/repos/ggml-org/whisper.cpp/releases/latest",
            20,
        )?;
        let assets = rel
            .get("assets")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Missing assets in whisper.cpp release".to_string())?;

        let target_asset = if cfg!(windows) {
            assets
                .iter()
                .find(|a| {
                    a.get("name")
                        .and_then(|s| s.as_str())
                        .map(|n| n.eq_ignore_ascii_case("whisper-bin-x64.zip"))
                        .unwrap_or(false)
                })
                .or_else(|| {
                    assets.iter().find(|a| {
                        let n = a
                            .get("name")
                            .and_then(|s| s.as_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        n.contains("win") && n.contains("x64") && n.ends_with(".zip")
                    })
                })
        } else {
            assets.iter().find(|a| {
                let n = a
                    .get("name")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                n.contains(std::env::consts::OS) && (n.ends_with(".zip") || n.ends_with(".tar.gz"))
            })
        }
        .ok_or_else(|| {
            "No matching prebuilt whisper-cli binary found; install whisper-cpp or place whisper-cli in runtime/bin/audio/whisper/."
                .to_string()
        })?;

        let name = target_asset
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing whisper asset name".to_string())?;
        let url = target_asset
            .get("browser_download_url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "Missing whisper asset url".to_string())?;

        let archive = cfg.cache_dir.join(name);
        download_file_with_progress(url, &archive, name, false, &dummy_status, event_tx)?;
        fs::create_dir_all(&whisper_dir)
            .map_err(|e| format!("Failed creating {:?}: {e}", whisper_dir))?;
        extract_archive_raw(&archive, &whisper_dir)?;
    }

    let model_dest = cfg.models_dir.join("whisper").join("ggml-base.en.bin");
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

    locate_whisper_assets(cfg).ok_or_else(|| {
        "Whisper STT binary or ggml-base.en.bin missing after provisioning.".to_string()
    })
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
    cmd.arg("-m").arg(model_path).arg("-f").arg(wav_path).args([
        "--no-timestamps",
        "-nt",
        "-l",
        "en",
    ]);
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
                            let _ =
                                event_tx.send(BackendEvent::UserVoiceMessage(transcript.clone()));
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

#[cfg(any(not(windows), test))]
fn resample_mono_to_16k_i16(mono: &[f32], src_rate: u32) -> Vec<i16> {
    const TARGET_RATE: u32 = 16_000;
    if mono.is_empty() || src_rate == 0 {
        return Vec::new();
    }
    if src_rate == TARGET_RATE {
        return mono
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
    }
    let out_len = ((mono.len() as f64 * TARGET_RATE as f64) / src_rate as f64).round() as usize;
    if out_len == 0 {
        return Vec::new();
    }
    let step = src_rate as f64 / TARGET_RATE as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * step;
        let idx = (pos as usize).min(mono.len() - 1);
        let next = (idx + 1).min(mono.len() - 1);
        let frac = (pos - idx as f64) as f32;
        let sample = mono[idx] + (mono[next] - mono[idx]) * frac;
        out.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
    }
    out
}

#[cfg(not(windows))]
fn downmix_to_mono<T>(data: &[T], channels: usize, to_f32: impl Fn(T) -> f32) -> Vec<f32>
where
    T: Copy,
{
    let ch = channels.max(1);
    let mut mono = Vec::with_capacity(data.len() / ch);
    for frame in data.chunks(ch) {
        let sum: f32 = frame.iter().map(|&s| to_f32(s)).sum();
        mono.push(sum / frame.len() as f32);
    }
    mono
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
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::time::Instant;

    let fail_mic = |msg: String| {
        let _ = event_tx.send(BackendEvent::Error(msg));
        mic_active.store(false, Ordering::SeqCst);
        let _ = event_tx.send(BackendEvent::ServerStatus {
            connected: true,
            mic_active: false,
            bot_is_talking: bot_is_talking.load(Ordering::Relaxed),
        });
    };

    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        fail_mic("No default input microphone device found.".to_string());
        return;
    };
    let config = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            fail_mic(format!("Failed reading microphone config: {e}"));
            return;
        }
    };

    let sample_rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let sample_format = config.sample_format();
    let stream_cfg: cpal::StreamConfig = config.into();
    let (chunk_tx, chunk_rx) = channel::<Vec<f32>>();

    let err_fn = |err| eprintln!("[Audio][STT] Input stream error: {err}");
    let stream = match sample_format {
        cpal::SampleFormat::F32 => {
            let tx = chunk_tx.clone();
            device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    let _ = tx.send(downmix_to_mono(data, channels, |s| s));
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::I16 => {
            let tx = chunk_tx.clone();
            device.build_input_stream(
                &stream_cfg,
                move |data: &[i16], _| {
                    let _ = tx.send(downmix_to_mono(data, channels, |s| s as f32 / 32768.0));
                },
                err_fn,
                None,
            )
        }
        cpal::SampleFormat::U16 => {
            let tx = chunk_tx.clone();
            device.build_input_stream(
                &stream_cfg,
                move |data: &[u16], _| {
                    let _ = tx.send(downmix_to_mono(data, channels, |s| {
                        (s as f32 - 32768.0) / 32768.0
                    }));
                },
                err_fn,
                None,
            )
        }
        other => {
            fail_mic(format!("Unsupported microphone sample format: {other:?}"));
            return;
        }
    };

    let stream = match stream {
        Ok(s) => s,
        Err(e) => {
            fail_mic(format!("Failed opening microphone stream: {e}"));
            return;
        }
    };

    if let Err(e) = stream.play() {
        fail_mic(format!("Failed starting microphone stream: {e}"));
        return;
    }

    const VAD_RMS_THRESHOLD: f32 = 0.02;
    const SILENCE_TIMEOUT: Duration = Duration::from_millis(900);
    const MIN_SPEECH_DURATION: Duration = Duration::from_millis(400);
    const MAX_SPEECH_DURATION: Duration = Duration::from_secs(15);

    let mut speech_buf: Vec<f32> = Vec::new();
    let mut in_speech = false;
    let mut speech_start: Option<Instant> = None;
    let mut last_voice_at: Option<Instant> = None;
    let wav_path = cfg.cache_dir.join("stt_utterance.wav");

    let flush_utterance = |buf: &mut Vec<f32>| {
        let pcm16 = resample_mono_to_16k_i16(buf, sample_rate);
        buf.clear();
        if pcm16.len() >= (16_000 * 2 / 5)
            && write_wav_pcm16_mono(&wav_path, &pcm16, 16_000).is_ok()
        {
            if let Some(transcript) = transcribe_wav(whisper_bin, whisper_model, &wav_path) {
                println!("[STT] User: {transcript}");
                let _ = event_tx.send(BackendEvent::UserVoiceMessage(transcript.clone()));
                let _ = cmd_tx.send(BackendCommand::SendMessage {
                    text: transcript,
                    force_screenshot: false,
                });
            }
        }
    };

    while mic_active.load(Ordering::Relaxed) && !stop_flag.load(Ordering::Relaxed) {
        if bot_is_talking.load(Ordering::Relaxed) {
            speech_buf.clear();
            in_speech = false;
            speech_start = None;
            last_voice_at = None;
            while chunk_rx.try_recv().is_ok() {}
            thread::sleep(Duration::from_millis(80));
            continue;
        }

        match chunk_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                if chunk.is_empty() {
                    continue;
                }
                let sum_sq: f64 = chunk.iter().map(|&s| (s as f64) * (s as f64)).sum();
                let rms = (sum_sq / chunk.len() as f64).sqrt() as f32;
                let now = Instant::now();

                if rms >= VAD_RMS_THRESHOLD {
                    if !in_speech {
                        in_speech = true;
                        speech_start = Some(now);
                        speech_buf.clear();
                    }
                    last_voice_at = Some(now);
                    speech_buf.extend_from_slice(&chunk);
                    if speech_start
                        .map(|t| now.duration_since(t) >= MAX_SPEECH_DURATION)
                        .unwrap_or(false)
                    {
                        flush_utterance(&mut speech_buf);
                        in_speech = false;
                        speech_start = None;
                        last_voice_at = None;
                    }
                } else if in_speech {
                    speech_buf.extend_from_slice(&chunk);
                    let silence_elapsed = last_voice_at
                        .map(|t| now.duration_since(t) >= SILENCE_TIMEOUT)
                        .unwrap_or(false);
                    let max_elapsed = speech_start
                        .map(|t| now.duration_since(t) >= MAX_SPEECH_DURATION)
                        .unwrap_or(false);
                    if silence_elapsed || max_elapsed {
                        let long_enough = speech_start
                            .map(|t| now.duration_since(t) >= MIN_SPEECH_DURATION)
                            .unwrap_or(false);
                        if long_enough {
                            flush_utterance(&mut speech_buf);
                        } else {
                            speech_buf.clear();
                        }
                        in_speech = false;
                        speech_start = None;
                        last_voice_at = None;
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if in_speech {
                    let now = Instant::now();
                    if last_voice_at
                        .map(|t| now.duration_since(t) >= SILENCE_TIMEOUT)
                        .unwrap_or(false)
                    {
                        let long_enough = speech_start
                            .map(|t| now.duration_since(t) >= MIN_SPEECH_DURATION)
                            .unwrap_or(false);
                        if long_enough {
                            flush_utterance(&mut speech_buf);
                        } else {
                            speech_buf.clear();
                        }
                        in_speech = false;
                        speech_start = None;
                        last_voice_at = None;
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stream);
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
                    let _ = event_tx.send(BackendEvent::Error(format!(
                        "Whisper STT setup failed: {e}"
                    )));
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
    fn detects_vietnamese_diacritics_accurately() {
        assert!(is_primarily_vietnamese("Xin chào, bạn khỏe không?"));
        assert!(is_primarily_vietnamese("ĐÂY LÀ TIẾNG VIỆT"));
        assert!(!is_primarily_vietnamese("Hello! How is your day going?"));
        assert!(!is_primarily_vietnamese("def spinning_donut(): return 42"));
        assert!(!is_primarily_vietnamese(
            "On the left you have the Antigravity panel, and on the right is a Vietnamese panel titled \"Tải Về Toàn Bộ Source Code\" with a terminal running cargo."
        ));
    }

    #[test]
    fn resamples_48khz_mono_to_16khz_i16() {
        let src: Vec<f32> = vec![0.5; 4800];
        let out = resample_mono_to_16k_i16(&src, 48_000);
        assert_eq!(out.len(), 1600);
        assert!((out[0] - 16383).abs() <= 2);
        assert!((out[out.len() - 1] - 16383).abs() <= 2);
    }
}
