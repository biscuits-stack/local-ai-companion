use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::AudioEngine;
use crate::config::RuntimeConfig;
use crate::hardware::{self, HardwareProfile, ReleaseAsset, SelectedAssets, TargetArch, TargetOs};
use crate::models::{self, DownloadableModel, InferenceEngine, InstalledModel, ModelFormat};
use crate::screen::{capture_screen_base64, capture_screen_ocr_text};
use crate::types::{CompanionEmotion, LlmStatus};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SYSTEM_PROMPT: &str = "You are Shrimp, an intelligent, charming, and lively desktop AI companion. \
You have three core capabilities: you can HEAR the user through their microphone, \
you can TALK back naturally with expressive emotion and neural voice, and you can SEE the user's screen \
whenever they ask or send a screenshot.\n\n\
CRITICAL RULES:\n\
1. Every sentence you speak MUST begin with an emotion bracket reflecting your tone, \
such as [happy], [attentive], [curious], [vibing], [surprise], [surprisepout], [guilty], or [sad].\n\
2. Keep your responses natural, concise, engaging, and conversational.\n\
3. When [LIVE SCREEN DATA] (text currently visible on the user's screen) or a screenshot image is attached to the latest user message, \
answer immediately, concisely, and strictly from that latest capture. Ignore older screen topics from previous turns.\n\
4. If the user asks about their screen, window, or visual content and NO [LIVE SCREEN DATA] or screenshot is attached yet, \
reply with ONLY the exact token [CAPTURE_SCREEN] and nothing else so the system captures it for you. \
NEVER pretend to be looking, analyzing, or ask the user to wait (never say \"let me take a look\", \"give me a moment\", or \"still analyzing\").";

const SCREENSHOT_TRIGGERS: &[&str] = &[
    "screen",
    "screenshot",
    "monitor",
    "desktop",
    "display",
    "looking at",
    "look at this",
    "look at that",
    "see this",
    "see that",
    "can you see",
    "do you see",
    "what's open",
    "what is open",
    "this window",
    "my window",
    "this page",
    "this tab",
    "this website",
    "this site",
    "this app",
    "this error",
    "this code",
    "read this",
    "read that",
    "in front of me",
    "what's shown",
    "what is shown",
    "what does it say",
    "what is written",
    "what's written",
    "observing",
    "done looking",
];

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum BackendCommand {
    SendMessage { text: String, force_screenshot: bool },
    ToggleMic,
    CaptureScreen { prompt: Option<String> },
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum BackendEvent {
    ServerStatus {
        connected: bool,
        mic_active: bool,
        bot_is_talking: bool,
    },
    LlmStatusChanged(LlmStatus),
    ModelsUpdated {
        installed: Vec<InstalledModel>,
        catalog: Vec<DownloadableModel>,
        active_model_path: Option<PathBuf>,
        active_model_name: String,
        active_engine_label: String,
    },
    AssistantMessage {
        text: String,
        emotion: CompanionEmotion,
        tokens_per_sec: Option<f32>,
    },
    AssistantState {
        phase: String, // "thinking", "speaking", "idle"
        emotion: CompanionEmotion,
    },
    UserVoiceMessage(String),
    Error(String),
}

enum LlmControl {
    SwitchModel(PathBuf),
    DownloadAndSwitch(DownloadableModel),
    RefreshCatalog,
    CatalogFetched(Vec<DownloadableModel>),
}

pub struct BackendHandle {
    pub cmd_sender: Sender<BackendCommand>,
    llm_ctrl_sender: Sender<LlmControl>,
    pub event_receiver: Receiver<BackendEvent>,
    #[allow(dead_code)]
    pub is_connected: Arc<AtomicBool>,
    #[allow(dead_code)]
    pub llm_status: Arc<Mutex<LlmStatus>>,
    voice_muted: Arc<AtomicBool>,
    audio: Arc<AudioEngine>,
    llama_child: Arc<Mutex<Option<Child>>>,
    we_spawned_llama: Arc<AtomicBool>,
}

impl BackendHandle {
    pub fn new() -> Self {
        let cfg = RuntimeConfig::load();
        let (cmd_tx, cmd_rx) = channel::<BackendCommand>();
        let (llm_ctrl_tx, llm_ctrl_rx) = channel::<LlmControl>();
        let (event_tx, event_rx) = channel::<BackendEvent>();
        let is_connected = Arc::new(AtomicBool::new(true));
        let llm_status = Arc::new(Mutex::new(LlmStatus::DetectingHardware));
        let active_ctx_size = Arc::new(AtomicU32::new(cfg.ctx_size.max(2048)));
        let active_is_strata = Arc::new(AtomicBool::new(false));
        let active_has_vision = Arc::new(AtomicBool::new(cfg.mmproj_path.is_some()));
        let active_model_label = Arc::new(Mutex::new("Ternary-Bonsai-2.5-27B-Q2_0".to_string()));
        let voice_muted = Arc::new(AtomicBool::new(false));
        let llama_child = Arc::new(Mutex::new(None));
        let we_spawned_llama = Arc::new(AtomicBool::new(false));

        let audio = Arc::new(AudioEngine::new(
            cfg.clone(),
            cmd_tx.clone(),
            event_tx.clone(),
            voice_muted.clone(),
        ));

        // 1. Multi-Engine LLM Supervisor & Hot-Swap thread (127.0.0.1:8080)
        {
            let cfg_llama = cfg.clone();
            let event_tx_llama = event_tx.clone();
            let llama_child_ref = llama_child.clone();
            let we_spawned_llama_ref = we_spawned_llama.clone();
            let llm_status_ref = llm_status.clone();
            let active_ctx_ref = active_ctx_size.clone();
            let active_strata_ref = active_is_strata.clone();
            let active_vision_ref = active_has_vision.clone();
            let active_label_ref = active_model_label.clone();
            let ctrl_tx_clone = llm_ctrl_tx.clone();
            thread::spawn(move || {
                run_llama_supervisor(
                    cfg_llama,
                    llm_ctrl_rx,
                    ctrl_tx_clone,
                    event_tx_llama,
                    llama_child_ref,
                    we_spawned_llama_ref,
                    llm_status_ref,
                    active_ctx_ref,
                    active_strata_ref,
                    active_vision_ref,
                    active_label_ref,
                );
            });
        }

        // 2. Chat / Vision / Native Audio Command Worker thread
        {
            let cfg_worker = cfg.clone();
            let event_tx_worker = event_tx.clone();
            let active_ctx_ref = active_ctx_size.clone();
            let active_strata_ref = active_is_strata.clone();
            let active_vision_ref = active_has_vision.clone();
            let active_label_ref = active_model_label.clone();
            let audio_ref = audio.clone();
            thread::spawn(move || {
                run_backend_worker(
                    cfg_worker,
                    cmd_rx,
                    event_tx_worker,
                    active_ctx_ref,
                    active_strata_ref,
                    active_vision_ref,
                    active_label_ref,
                    audio_ref,
                );
            });
        }

        Self {
            cmd_sender: cmd_tx,
            llm_ctrl_sender: llm_ctrl_tx,
            event_receiver: event_rx,
            is_connected,
            llm_status,
            voice_muted,
            audio,
            llama_child,
            we_spawned_llama,
        }
    }

    pub fn set_voice_muted(&self, muted: bool) {
        self.voice_muted.store(muted, Ordering::Relaxed);
    }

    /// Cleanly kills ONLY the child process trees spawned by this app and stops native audio.
    pub fn shutdown(&self) {
        self.audio.shutdown();
        terminate_owned_child(
            &self.llama_child,
            &self.we_spawned_llama,
            "Inference server",
        );
    }

    pub fn send_message(&self, text: String, force_screenshot: bool) {
        let _ = self.cmd_sender.send(BackendCommand::SendMessage {
            text,
            force_screenshot,
        });
    }

    pub fn toggle_mic(&self) {
        let _ = self.cmd_sender.send(BackendCommand::ToggleMic);
    }

    #[allow(dead_code)]
    pub fn capture_screen(&self, prompt: Option<String>) {
        let _ = self.cmd_sender.send(BackendCommand::CaptureScreen { prompt });
    }

    pub fn switch_model(&self, model_path: PathBuf) {
        let _ = self.llm_ctrl_sender.send(LlmControl::SwitchModel(model_path));
    }

    pub fn download_and_switch_model(&self, model: DownloadableModel) {
        let _ = self
            .llm_ctrl_sender
            .send(LlmControl::DownloadAndSwitch(model));
    }

    pub fn refresh_model_catalog(&self) {
        let _ = self.llm_ctrl_sender.send(LlmControl::RefreshCatalog);
    }
}

impl Drop for BackendHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn terminate_owned_child(
    child_holder: &Arc<Mutex<Option<Child>>>,
    we_spawned: &Arc<AtomicBool>,
    label: &str,
) {
    if we_spawned.swap(false, Ordering::SeqCst) {
        if let Ok(mut lock) = child_holder.lock() {
            if let Some(mut child) = lock.take() {
                let pid = child.id();
                println!("[Supervisor] Shutting down spawned {label} process tree (PID {pid})...");

                #[cfg(windows)]
                {
                    let mut tk = Command::new("taskkill");
                    tk.args(["/F", "/T", "/PID", &pid.to_string()]);
                    tk.creation_flags(CREATE_NO_WINDOW);
                    let _ = tk.output();
                }

                let _ = child.kill();
                let _ = child.wait();
                println!("[Supervisor] {label} process tree terminated.");
            }
        }
    } else {
        println!("[Supervisor] Preserving external {label} on exit (not spawned by companion).");
    }
}

/// Fast TCP probe to check whether an address (e.g. `127.0.0.1:8080`) is currently accepting connections.
fn is_tcp_listening(addr_str: &str) -> bool {
    if let Ok(socket_addrs) = addr_str.to_socket_addrs() {
        for addr in socket_addrs {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
                return true;
            }
        }
    }
    false
}

fn update_llm_status(
    status_ref: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
    new_status: LlmStatus,
) {
    let changed = if let Ok(mut guard) = status_ref.lock() {
        if *guard != new_status {
            *guard = new_status.clone();
            true
        } else {
            false
        }
    } else {
        true
    };

    if changed {
        println!("[LLM Supervisor] Status -> {}", new_status.label());
        let _ = event_tx.send(BackendEvent::LlmStatusChanged(new_status));
    }
}

pub fn http_get_json_resilient(url: &str, timeout_secs: u64) -> Result<serde_json::Value, String> {
    if let Ok(resp) = ureq::get(url)
        .set("User-Agent", "LocalAI-Companion")
        .timeout(Duration::from_secs(timeout_secs))
        .call()
    {
        if let Ok(json) = resp.into_json::<serde_json::Value>() {
            return Ok(json);
        }
    }

    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-fsSL",
        "--retry",
        "2",
        "--max-time",
        &timeout_secs.to_string(),
        "-A",
        "LocalAI-Companion",
        url,
    ]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd
        .output()
        .map_err(|e| format!("GET {url} failed (ureq + curl): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!(
            "GET {url} failed ({}): {}",
            out.status,
            if stderr.is_empty() { "curl error" } else { &stderr }
        ));
    }

    serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .map_err(|e| format!("Invalid JSON from {url}: {e}"))
}

fn emit_download_progress(
    label: &str,
    suffix: &str,
    is_model: bool,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) {
    let msg = format!("{label} ({suffix})");
    let status = if is_model {
        LlmStatus::DownloadingModel(msg)
    } else {
        LlmStatus::DownloadingRuntime(msg)
    };
    update_llm_status(llm_status, event_tx, status);
}

fn download_via_ureq(
    url: &str,
    part_path: &Path,
    label: &str,
    is_model: bool,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    let resp = ureq::get(url)
        .set("User-Agent", "LocalAI-Companion")
        .timeout(Duration::from_secs(3600))
        .call()
        .map_err(|e| format!("GET {label} failed: {e}"))?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());

    let mut reader = resp.into_reader();
    let mut file = fs::File::create(part_path)
        .map_err(|e| format!("Failed creating {:?}: {e}", part_path))?;

    let mut buf = [0u8; 65_536];
    let mut downloaded: u64 = 0;
    let mut last_pct: u64 = 101;
    let mut last_emit = Instant::now();

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Stream read error on {label}: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Disk write error on {label}: {e}"))?;
        downloaded += n as u64;

        if let Some(total) = total_bytes.filter(|t| *t > 0) {
            let pct = (downloaded * 100) / total;
            if pct != last_pct && (pct % 5 == 0 || last_emit.elapsed() >= Duration::from_secs(2)) {
                last_pct = pct;
                last_emit = Instant::now();
                emit_download_progress(label, &format!("{pct}%"), is_model, llm_status, event_tx);
            }
        } else if last_emit.elapsed() >= Duration::from_secs(2) {
            last_emit = Instant::now();
            let mb = downloaded / (1024 * 1024);
            emit_download_progress(label, &format!("{mb} MB"), is_model, llm_status, event_tx);
        }
    }

    file.flush().map_err(|e| format!("Flush failed: {e}"))?;
    Ok(())
}

fn download_via_os_curl(
    url: &str,
    part_path: &Path,
    label: &str,
    is_model: bool,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    if part_path.exists() && fs::metadata(part_path).map(|m| m.len() == 0).unwrap_or(false) {
        let _ = fs::remove_file(part_path);
    }

    emit_download_progress(label, "OS TLS", is_model, llm_status, event_tx);

    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-fSL",
        "--retry",
        "3",
        "--retry-delay",
        "2",
        "-C",
        "-",
        "-A",
        "LocalAI-Companion",
        "-o",
    ])
    .arg(part_path)
    .arg(url)
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed launching {curl_bin} for {label}: {e}"))?;

    let mut last_emit = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                let mut err_buf = String::new();
                if let Some(mut se) = child.stderr.take() {
                    let _ = se.read_to_string(&mut err_buf);
                }
                let detail = err_buf.trim();
                return Err(format!(
                    "Download {label} failed ({status}): {}",
                    if detail.is_empty() { "curl error" } else { detail }
                ));
            }
            Ok(None) => {
                if last_emit.elapsed() >= Duration::from_secs(2) {
                    last_emit = Instant::now();
                    let mb = fs::metadata(part_path)
                        .map(|m| m.len() / (1024 * 1024))
                        .unwrap_or(0);
                    emit_download_progress(
                        label,
                        &format!("{mb} MB"),
                        is_model,
                        llm_status,
                        event_tx,
                    );
                }
                thread::sleep(Duration::from_millis(400));
            }
            Err(e) => return Err(format!("Failed waiting for {curl_bin} on {label}: {e}")),
        }
    }
}

pub(crate) fn download_file_with_progress(
    url: &str,
    dest: &Path,
    label: &str,
    is_model: bool,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    if dest.exists() {
        if let Ok(meta) = fs::metadata(dest) {
            let min_bytes = if is_model && !label.ends_with(".json") && !label.ends_with(".jinja") {
                1_048_576
            } else {
                16
            };
            if meta.len() > min_bytes {
                return Ok(());
            }
        }
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }

    let part_path = PathBuf::from(format!("{}.part", dest.display()));
    if let Err(ureq_err) = download_via_ureq(url, &part_path, label, is_model, llm_status, event_tx)
    {
        println!("[Downloader] ureq failed for {label} ({ureq_err}); retrying with OS curl...");
        download_via_os_curl(url, &part_path, label, is_model, llm_status, event_tx)
            .map_err(|curl_err| format!("{ureq_err} | Fallback {curl_err}"))?;
    }

    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&part_path, dest).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(())
}

fn collect_runtime_files_recursive(dir: &Path, out_bin_dir: &Path) -> Result<usize, String> {
    let mut count = 0;
    let entries = fs::read_dir(dir).map_err(|e| format!("read_dir {:?} failed: {e}", dir))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            count += collect_runtime_files_recursive(&path, out_bin_dir)?;
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        let is_target_bin = if cfg!(windows) {
            low == "llama-server.exe" || low == "strata-inkling.exe" || low.ends_with(".dll")
        } else {
            low == "llama-server"
                || low == "strata-inkling"
                || low.contains(".so")
                || low.ends_with(".dylib")
        };

        if is_target_bin {
            let dest = out_bin_dir.join(name);
            fs::copy(&path, &dest)
                .map_err(|e| format!("Copy {:?} -> {:?} failed: {e}", path, dest))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = fs::metadata(&dest) {
                    let mut perms = meta.permissions();
                    perms.set_mode(0o755);
                    let _ = fs::set_permissions(&dest, perms);
                }
            }
            count += 1;
        }
    }
    Ok(count)
}

pub(crate) fn extract_archive_raw(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let low = archive_path.to_string_lossy().to_ascii_lowercase();

    let extracted = if cfg!(windows) {
        let mut tar_cmd = Command::new("tar.exe");
        tar_cmd.arg("-xf").arg(archive_path).arg("-C").arg(dest_dir);
        #[cfg(windows)]
        tar_cmd.creation_flags(CREATE_NO_WINDOW);

        if tar_cmd.status().map(|s| s.success()).unwrap_or(false) {
            true
        } else {
            let script = format!(
                "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                archive_path.display().to_string().replace('\'', "''"),
                dest_dir.display().to_string().replace('\'', "''")
            );
            let mut ps_cmd = Command::new("powershell");
            ps_cmd.args(["-NoProfile", "-Command", &script]);
            #[cfg(windows)]
            ps_cmd.creation_flags(CREATE_NO_WINDOW);
            ps_cmd.status().map(|s| s.success()).unwrap_or(false)
        }
    } else if low.ends_with(".zip") {
        Command::new("unzip")
            .arg("-o")
            .arg(archive_path)
            .arg("-d")
            .arg(dest_dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        Command::new("tar")
            .arg("-xzf")
            .arg(archive_path)
            .arg("-C")
            .arg(dest_dir)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if !extracted {
        return Err(format!("Failed extracting {:?}", archive_path));
    }
    Ok(())
}

fn extract_archive_to_bin(
    archive_path: &Path,
    cache_dir: &Path,
    bin_dir: &Path,
) -> Result<(), String> {
    fs::create_dir_all(bin_dir).map_err(|e| format!("Failed creating bin_dir: {e}"))?;
    let tmp_dir = cache_dir.join("extract_tmp");
    if tmp_dir.exists() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Failed creating extract_tmp: {e}"))?;

    if let Err(err) = extract_archive_raw(archive_path, &tmp_dir) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(err);
    }

    let copied = collect_runtime_files_recursive(&tmp_dir, bin_dir)?;
    let _ = fs::remove_dir_all(&tmp_dir);
    if copied == 0 {
        return Err(format!("No binaries found in {:?}", archive_path));
    }

    #[cfg(target_os = "macos")]
    {
        // Strip macOS Gatekeeper quarantine flag so downloaded Metal runtime & dylibs execute cleanly
        let _ = Command::new("xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(bin_dir)
            .status();
    }

    println!("[Provisioner] Extracted {copied} binary/library file(s) to {:?}", bin_dir);
    Ok(())
}

fn extract_archive_full_tree(archive_path: &Path, dest_dir: &Path) -> Result<(), String> {
    if dest_dir.exists() {
        let _ = fs::remove_dir_all(dest_dir);
    }
    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Failed creating {:?}: {e}", dest_dir))?;

    extract_archive_raw(archive_path, dest_dir)?;

    // Handle archives wrapped in a single top-level directory if serve/server.py is nested one level down
    if !dest_dir.join("serve").join("server.py").exists() {
        if let Ok(mut entries) = fs::read_dir(dest_dir) {
            if let (Some(Ok(first)), None) = (entries.next(), entries.next()) {
                let nested = first.path();
                if nested.is_dir() && nested.join("serve").join("server.py").exists() {
                    if let Ok(inner_entries) = fs::read_dir(&nested) {
                        for item in inner_entries.flatten() {
                            let target = dest_dir.join(item.file_name());
                            let _ = fs::rename(item.path(), target);
                        }
                    }
                    let _ = fs::remove_dir_all(&nested);
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(dest_dir)
            .status();
    }

    println!("[Provisioner] Extracted full control bundle to {:?}", dest_dir);
    Ok(())
}

fn parse_release_assets(rel: &serde_json::Value) -> Option<(String, Vec<ReleaseAsset>)> {
    let tag = rel.get("tag_name")?.as_str()?.to_string();
    let arr = rel.get("assets")?.as_array()?;
    let mut assets = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(url) = item.get("browser_download_url").and_then(|v| v.as_str()) else {
            continue;
        };
        let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        assets.push(ReleaseAsset {
            name: name.to_string(),
            download_url: url.to_string(),
            size,
        });
    }
    Some((tag, assets))
}

fn fetch_matching_prism_assets(profile: &HardwareProfile) -> Result<SelectedAssets, String> {
    // 1. Try /releases/latest first
    if let Ok(rel) = http_get_json_resilient(
        "https://api.github.com/repos/PrismML-Eng/llama.cpp/releases/latest",
        15,
    ) {
        if let Some((tag, assets)) = parse_release_assets(&rel) {
            if let Some(sel) = hardware::select_release_assets(&tag, &assets, profile) {
                return Ok(sel);
            }
        }
    }

    // 2. Fallback to recent releases list in case latest tag hasn't finished uploading platform assets
    let list = http_get_json_resilient(
        "https://api.github.com/repos/PrismML-Eng/llama.cpp/releases?per_page=6",
        20,
    )
    .map_err(|e| format!("GitHub releases query failed: {e}"))?;

    if let Some(arr) = list.as_array() {
        for rel in arr {
            if let Some((tag, assets)) = parse_release_assets(rel) {
                if let Some(sel) = hardware::select_release_assets(&tag, &assets, profile) {
                    return Ok(sel);
                }
            }
        }
    }

    Err(format!(
        "No matching PrismML release asset for {}",
        profile.backend.display_name()
    ))
}

fn ensure_runtime_provisioned(
    cfg: &RuntimeConfig,
    profile: &HardwareProfile,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    if cfg.llama_server_bin.exists() {
        return Ok(());
    }

    update_llm_status(
        llm_status,
        event_tx,
        LlmStatus::DownloadingRuntime(format!(
            "Finding {} release...",
            profile.backend.display_name()
        )),
    );

    let selected = fetch_matching_prism_assets(profile)?;
    println!(
        "[Provisioner] Selected PrismML release {} -> {}",
        selected.tag, selected.main.name
    );

    let prism_bin_dir = cfg.prism_bin_dir();
    let main_dest = cfg.cache_dir.join(&selected.main.name);
    download_file_with_progress(
        &selected.main.download_url,
        &main_dest,
        &selected.main.name,
        false,
        llm_status,
        event_tx,
    )?;
    extract_archive_to_bin(&main_dest, &cfg.cache_dir, &prism_bin_dir)?;

    if let Some(ref cudart) = selected.companion_cudart {
        println!("[Provisioner] Downloading CUDA runtime DLLs: {}", cudart.name);
        let cudart_dest = cfg.cache_dir.join(&cudart.name);
        download_file_with_progress(
            &cudart.download_url,
            &cudart_dest,
            &cudart.name,
            false,
            llm_status,
            event_tx,
        )?;
        extract_archive_to_bin(&cudart_dest, &cfg.cache_dir, &prism_bin_dir)?;
    }

    if !cfg.llama_server_bin.exists() {
        return Err(format!(
            "Provisioning finished but {:?} was not found.",
            cfg.llama_server_bin
        ));
    }
    Ok(())
}

fn find_strata_asset<'a>(assets: &'a [ReleaseAsset], patterns: &[&str]) -> Option<&'a ReleaseAsset> {
    assets.iter().find(|a| {
        let low = a.name.to_ascii_lowercase();
        (low.ends_with(".zip") || low.ends_with(".tar.gz"))
            && patterns.iter().all(|p| low.contains(p))
    })
}

fn ensure_strata_provisioned(
    cfg: &RuntimeConfig,
    profile: &HardwareProfile,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    let strata_py = cfg.strata_python_bin();
    let strata_srv = cfg.strata_server_script();
    let strata_inkling = cfg.strata_inkling_bin();
    if strata_py.exists() && strata_srv.exists() && strata_inkling.exists() {
        return Ok(());
    }

    let cuda_major = match profile.backend {
        hardware::AcceleratorBackend::Cuda { major, .. } => major,
        _ => {
            return Err(
                "Strata Inkling runtime requires NVIDIA CUDA. Please select a .gguf model."
                    .to_string(),
            )
        }
    };

    update_llm_status(
        llm_status,
        event_tx,
        LlmStatus::DownloadingRuntime("Querying Strata releases...".to_string()),
    );

    let list = http_get_json_resilient(
        "https://api.github.com/repos/Niko1221/Strata/releases?per_page=4",
        20,
    )
    .map_err(|e| format!("Strata release query failed: {e}"))?;

    let mut chosen_ctrl: Option<ReleaseAsset> = None;
    let mut chosen_inkling: Option<ReleaseAsset> = None;
    let mut chosen_tag = String::new();

    if let Some(releases) = list.as_array() {
        for rel in releases {
            let Some((tag, assets)) = parse_release_assets(rel) else {
                continue;
            };

            let ctrl_pat: &[&str] = match (profile.os, profile.arch) {
                (TargetOs::Windows, TargetArch::X64) => &["strata-control-", "windows-x86_64"],
                (TargetOs::Linux, TargetArch::X64) => &["strata-control-", "linux-x86_64"],
                (TargetOs::Linux, TargetArch::Arm64) => &["strata-control-", "linux-aarch64"],
                (TargetOs::MacOs, TargetArch::Arm64) => &["strata-control-", "macos-arm64"],
                _ => &[],
            };

            let inkling_primary: &[&str] = match (profile.os, profile.arch, cuda_major >= 13) {
                (TargetOs::Windows, TargetArch::X64, true) => {
                    &["strata-inkling-", "windows-x86_64-cuda-cuda13"]
                }
                (TargetOs::Windows, TargetArch::X64, false) => {
                    &["strata-inkling-", "windows-x86_64-cuda-cuda12"]
                }
                (TargetOs::Linux, TargetArch::X64, true) => {
                    &["strata-inkling-", "linux-x86_64-cuda-cuda13"]
                }
                (TargetOs::Linux, TargetArch::X64, false) => {
                    &["strata-inkling-", "linux-x86_64-cuda-cuda12"]
                }
                (TargetOs::Linux, TargetArch::Arm64, _) => {
                    &["strata-inkling-", "linux-aarch64-cuda-cuda13"]
                }
                _ => &[],
            };

            let inkling_fallback: &[&str] = match (profile.os, profile.arch) {
                (TargetOs::Windows, TargetArch::X64) => {
                    &["strata-inkling-", "windows-x86_64-cuda-cuda12"]
                }
                (TargetOs::Linux, TargetArch::X64) => {
                    &["strata-inkling-", "linux-x86_64-cuda-cuda12"]
                }
                _ => &[],
            };

            if !ctrl_pat.is_empty() && !inkling_primary.is_empty() {
                let ctrl = find_strata_asset(&assets, ctrl_pat);
                let ink = find_strata_asset(&assets, inkling_primary)
                    .or_else(|| find_strata_asset(&assets, inkling_fallback));

                if let (Some(c), Some(i)) = (ctrl, ink) {
                    chosen_tag = tag;
                    chosen_ctrl = Some(c.clone());
                    chosen_inkling = Some(i.clone());
                    break;
                }
            }
        }
    }

    let ctrl_asset = chosen_ctrl.ok_or_else(|| {
        "No matching strata-control release asset found for this platform.".to_string()
    })?;
    let inkling_asset = chosen_inkling.ok_or_else(|| {
        "No matching strata-inkling CUDA release asset found for this platform.".to_string()
    })?;

    println!(
        "[Provisioner] Selected Strata release {} -> {}, {}",
        chosen_tag, ctrl_asset.name, inkling_asset.name
    );

    let strata_bin_dir = cfg.strata_bin_dir();
    let strata_ctrl_dir = cfg.strata_control_dir();

    if !strata_py.exists() || !strata_srv.exists() {
        let dest = cfg.cache_dir.join(&ctrl_asset.name);
        download_file_with_progress(
            &ctrl_asset.download_url,
            &dest,
            &ctrl_asset.name,
            false,
            llm_status,
            event_tx,
        )?;
        extract_archive_full_tree(&dest, &strata_ctrl_dir)?;
    }

    if !strata_inkling.exists() {
        let dest = cfg.cache_dir.join(&inkling_asset.name);
        download_file_with_progress(
            &inkling_asset.download_url,
            &dest,
            &inkling_asset.name,
            false,
            llm_status,
            event_tx,
        )?;
        extract_archive_to_bin(&dest, &cfg.cache_dir, &strata_bin_dir)?;
    }

    if !strata_py.exists() || !strata_srv.exists() || !strata_inkling.exists() {
        return Err(
            "Strata runtime files did not extract cleanly into runtime/bin/strata/.".to_string(),
        );
    }
    Ok(())
}

fn ensure_models_provisioned(
    cfg: &mut RuntimeConfig,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    let model_ok = cfg.model_path.exists()
        && fs::metadata(&cfg.model_path)
            .map(|m| m.len() > 1_048_576)
            .unwrap_or(false);
    let mmproj_ok = cfg
        .mmproj_path
        .as_ref()
        .map(|p| {
            p.exists()
                && fs::metadata(p)
                    .map(|m| m.len() > 1_048_576)
                    .unwrap_or(false)
        })
        .unwrap_or(false);

    if model_ok && mmproj_ok {
        return Ok(());
    }

    const HF_REPO: &str = "prism-ml/Ternary-Bonsai-2.5-27B-GGUF";
    update_llm_status(
        llm_status,
        event_tx,
        LlmStatus::DownloadingModel("Querying Hugging Face...".to_string()),
    );

    let api_url = format!("https://huggingface.co/api/models/{HF_REPO}");
    let meta = http_get_json_resilient(&api_url, 20)
        .map_err(|e| format!("Hugging Face query failed: {e}"))?;

    let siblings = meta
        .get("siblings")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "Missing siblings list in Hugging Face metadata".to_string())?;

    let mut q2_name: Option<String> = None;
    let mut mmproj_name: Option<String> = None;

    for s in siblings {
        let Some(fname) = s.get("rfilename").and_then(|v| v.as_str()) else {
            continue;
        };
        let low = fname.to_ascii_lowercase();
        if fname == "Ternary-Bonsai-2.5-27B-Q2_0.gguf"
            || (q2_name.is_none() && low.contains("q2_0") && low.ends_with(".gguf"))
        {
            q2_name = Some(fname.to_string());
        }
        if low.contains("mmproj") && low.ends_with(".gguf") {
            mmproj_name = Some(fname.to_string());
        }
    }

    if !model_ok {
        let model_file = q2_name.ok_or_else(|| "Q2_0 GGUF file not found on Hugging Face".to_string())?;
        let leaf = Path::new(&model_file)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Ternary-Bonsai-2.5-27B-Q2_0.gguf");
        let dest = cfg.models_dir.join(leaf);
        let url = format!("https://huggingface.co/{HF_REPO}/resolve/main/{model_file}");
        download_file_with_progress(&url, &dest, leaf, true, llm_status, event_tx)?;
        cfg.model_path = dest;
    }

    if !mmproj_ok {
        if let Some(mm_file) = mmproj_name {
            let leaf = Path::new(&mm_file)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("mmproj.gguf");
            let dest = cfg.models_dir.join(leaf);
            let url = format!("https://huggingface.co/{HF_REPO}/resolve/main/{mm_file}");
            download_file_with_progress(&url, &dest, leaf, true, llm_status, event_tx)?;
            cfg.mmproj_path = Some(dest);
        }
    }

    cfg.resolve_mmproj();
    Ok(())
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a
            .file_name()
            .and_then(|n| n.to_str())
            .zip(b.file_name().and_then(|n| n.to_str()))
            .map(|(na, nb)| na.eq_ignore_ascii_case(nb))
            .unwrap_or(false),
    }
}

fn find_selected_installed_model<'a>(
    cfg: &RuntimeConfig,
    installed: &'a [InstalledModel],
) -> Option<&'a InstalledModel> {
    if installed.is_empty() {
        return None;
    }
    if let Some(m) = installed.iter().find(|m| paths_match(&m.path, &cfg.model_path)) {
        return Some(m);
    }
    installed
        .iter()
        .find(|m| m.format == ModelFormat::Gguf)
        .or_else(|| installed.first())
}

fn emit_models_snapshot(
    cfg: &RuntimeConfig,
    profile: &HardwareProfile,
    installed: &[InstalledModel],
    catalog: &[DownloadableModel],
    active_model_label: &Arc<Mutex<String>>,
    event_tx: &Sender<BackendEvent>,
) {
    let selected = find_selected_installed_model(cfg, installed);
    let (active_path, active_name, active_engine_label) = if let Some(m) = selected {
        let engine_label = match models::resolve_optimal_engine(m, profile) {
            Ok(eng) => eng.display_name(profile),
            Err(_) => format!("Unsupported · {}", profile.backend.display_name()),
        };
        (Some(m.path.clone()), m.display_name.clone(), engine_label)
    } else {
        let fallback_name = cfg
            .model_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Ternary-Bonsai-2.5-27B-Q2_0")
            .to_string();
        (
            Some(cfg.model_path.clone()),
            fallback_name,
            format!("PrismML llama.cpp · {}", profile.backend.display_name()),
        )
    };

    if let Ok(mut guard) = active_model_label.lock() {
        *guard = active_name.clone();
    }

    let _ = event_tx.send(BackendEvent::ModelsUpdated {
        installed: installed.to_vec(),
        catalog: catalog.to_vec(),
        active_model_path: active_path,
        active_model_name: active_name,
        active_engine_label,
    });
}

fn probe_llm_health(
    base_url: &str,
    llama_child: &Arc<Mutex<Option<Child>>>,
    llm_status: &Arc<Mutex<LlmStatus>>,
) -> LlmStatus {
    let health_url = format!("{base_url}/health");
    match ureq::get(&health_url)
        .timeout(Duration::from_millis(800))
        .call()
    {
        Ok(_) => LlmStatus::Ready,
        Err(ureq::Error::Status(503, _)) => LlmStatus::LoadingModel,
        Err(ureq::Error::Status(404, _)) => {
            let models_url = format!("{base_url}/v1/models");
            match ureq::get(&models_url)
                .timeout(Duration::from_millis(800))
                .call()
            {
                Ok(_) => LlmStatus::Ready,
                Err(ureq::Error::Status(503, _)) => LlmStatus::LoadingModel,
                Err(ureq::Error::Status(code, _)) => {
                    LlmStatus::Error(format!("Unexpected health status HTTP {code}"))
                }
                Err(_) => LlmStatus::Starting,
            }
        }
        Err(ureq::Error::Status(code, _)) => {
            LlmStatus::Error(format!("Unexpected health status HTTP {code}"))
        }
        Err(_) => {
            let has_child = llama_child.lock().map(|l| l.is_some()).unwrap_or(false);
            if has_child {
                LlmStatus::Starting
            } else if let Ok(guard) = llm_status.lock() {
                if matches!(*guard, LlmStatus::Error(_)) {
                    guard.clone()
                } else {
                    LlmStatus::Starting
                }
            } else {
                LlmStatus::Starting
            }
        }
    }
}

fn ensure_strata_companions(
    model_path: &Path,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    let fname_low = model_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !fname_low.contains("inkling") {
        return Ok(());
    }

    let Some(pack_dir) = model_path.parent() else {
        return Ok(());
    };
    const REPO: &str = "strata-engine/Inkling-2-Mini-Strata";
    const COMPANIONS: &[&str] = &[
        "Inkling-2-Mini-Vision.strata",
        "chat_template.jinja",
        "config.json",
        "special_tokens_map.json",
        "tokenizer.json",
        "tokenizer_config.json",
    ];

    for comp in COMPANIONS {
        let dest = pack_dir.join(comp);
        let url = format!("https://huggingface.co/{REPO}/resolve/main/{comp}");
        download_file_with_progress(&url, &dest, comp, true, llm_status, event_tx)?;
    }
    Ok(())
}

fn prepare_strata_tokenizer(cfg: &RuntimeConfig, model_path: &Path) -> Result<PathBuf, String> {
    let pack_dir = model_path
        .parent()
        .ok_or_else(|| "Invalid Strata model path".to_string())?;
    let tok_dir = pack_dir.join("strata_tokenizer");
    if tok_dir.join("vocab.json").exists() {
        return Ok(tok_dir);
    }

    let control_dir = cfg.strata_control_dir();
    let py_bin = cfg.strata_python_bin();
    let script = control_dir.join("tools").join("inkling_tokenizer.py");
    let hf_json = pack_dir.join("tokenizer.json");
    let template = pack_dir.join("chat_template.jinja");

    let mut cmd = Command::new(&py_bin);
    cmd.arg(&script);
    if hf_json.exists() && template.exists() {
        cmd.arg("--hf-json")
            .arg(&hf_json)
            .arg("--template")
            .arg(&template);
    } else {
        cmd.arg("--strata").arg(model_path);
    }
    cmd.arg("--out")
        .arg(&tok_dir)
        .current_dir(&control_dir)
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONPATH", &control_dir)
        .env_remove("PYTHONHOME");

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed launching Strata tokenizer converter: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(format!(
            "Strata tokenizer prep failed ({}): {} {}",
            out.status, stderr, stdout
        ));
    }

    if !tok_dir.join("vocab.json").exists() {
        return Err(format!("Strata tokenizer files missing in {:?}", tok_dir));
    }
    Ok(tok_dir)
}

fn spawn_stderr_drain(
    stderr: Option<std::process::ChildStderr>,
    last_server_stderr: &Arc<Mutex<Vec<String>>>,
) {
    let Some(stderr) = stderr else {
        return;
    };
    let buf_arc = Arc::clone(last_server_stderr);
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let low = trimmed.to_ascii_lowercase();
            if trimmed.starts_with("E ")
                || low.contains("error")
                || low.contains("failed")
                || low.contains("cuda")
                || low.contains("oom")
                || low.contains("out of memory")
            {
                println!("[Inference stderr] {trimmed}");
            }
            if let Ok(mut guard) = buf_arc.lock() {
                guard.push(trimmed.to_string());
                if guard.len() > 20 {
                    let excess = guard.len() - 20;
                    guard.drain(..excess);
                }
            }
        }
    });
}

fn summarize_stderr_tail(last_server_stderr: &Arc<Mutex<Vec<String>>>) -> Option<String> {
    let guard = last_server_stderr.lock().ok()?;
    let chosen = guard
        .iter()
        .rev()
        .find(|line| {
            let low = line.to_ascii_lowercase();
            line.starts_with("E ")
                || low.contains("error")
                || low.contains("failed")
                || low.contains("out of memory")
        })
        .or_else(|| guard.last())?;

    let mut s = chosen.clone();
    if s.chars().count() > 180 {
        s = s.chars().take(177).collect::<String>() + "...";
    }
    Some(s)
}

#[allow(clippy::too_many_arguments)]
fn launch_selected_model(
    cfg: &mut RuntimeConfig,
    profile: &HardwareProfile,
    installed: &mut Vec<InstalledModel>,
    effective_ngl: u32,
    effective_ctx: u32,
    kv_cache_type: &str,
    active_ctx_size: &Arc<AtomicU32>,
    active_is_strata: &Arc<AtomicBool>,
    active_has_vision: &Arc<AtomicBool>,
    llama_child: &Arc<Mutex<Option<Child>>>,
    we_spawned_llama: &Arc<AtomicBool>,
    llm_status: &Arc<Mutex<LlmStatus>>,
    last_server_stderr: &Arc<Mutex<Vec<String>>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<(), String> {
    if installed.is_empty() {
        ensure_models_provisioned(cfg, llm_status, event_tx)?;
        *installed = models::scan_local_models(&cfg.models_dir);
    }

    let selected = find_selected_installed_model(cfg, installed).cloned();
    if let Some(ref m) = selected {
        cfg.model_path = m.path.clone();
        cfg.mmproj_path = m.mmproj_path.clone();
    }

    let engine = if let Some(ref m) = selected {
        match models::resolve_optimal_engine(m, profile) {
            Ok(eng) => eng,
            Err(warn_msg) => {
                println!("[LLM Supervisor][Warning] {warn_msg}");
                let _ = event_tx.send(BackendEvent::Error(warn_msg.clone()));
                if let Some(gguf) = installed.iter().find(|cand| {
                    cand.format == ModelFormat::Gguf
                        && !cand.display_name.to_ascii_lowercase().contains("inkling")
                }) {
                    println!(
                        "[LLM Supervisor] Falling back to installed .gguf model: {}",
                        gguf.display_name
                    );
                    cfg.model_path = gguf.path.clone();
                    cfg.mmproj_path = gguf.mmproj_path.clone();
                    InferenceEngine::PrismLlamaCpp
                } else {
                    return Err(warn_msg);
                }
            }
        }
    } else {
        InferenceEngine::PrismLlamaCpp
    };

    match engine {
        InferenceEngine::PrismLlamaCpp => {
            ensure_runtime_provisioned(cfg, profile, llm_status, event_tx)?;
            if !cfg.model_path.exists() {
                ensure_models_provisioned(cfg, llm_status, event_tx)?;
            }

            let is_compact_8b = cfg
                .model_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_ascii_lowercase().contains("8b"))
                .unwrap_or(false);

            let (llama_ngl, llama_ctx, llama_kv) = if is_compact_8b {
                let ngl = if !matches!(profile.backend, hardware::AcceleratorBackend::Cpu)
                    && profile.vram_mb.map(|mb| mb >= 2_500).unwrap_or(effective_ngl > 0)
                {
                    99
                } else {
                    effective_ngl
                };
                let ctx = if profile.vram_mb.map(|mb| mb <= 4_096).unwrap_or(false) {
                    4096
                } else {
                    effective_ctx.min(8192)
                };
                (ngl, ctx, "q8_0")
            } else {
                (effective_ngl, effective_ctx, kv_cache_type)
            };

            let has_mmproj = cfg
                .mmproj_path
                .as_ref()
                .map(|p| p.exists())
                .unwrap_or(false);
            active_ctx_size.store(llama_ctx, Ordering::Relaxed);
            active_is_strata.store(false, Ordering::Relaxed);
            active_has_vision.store(has_mmproj, Ordering::Relaxed);

            println!(
                "[LLM Supervisor] Spawning PrismML llama-server on {} (model: {:?}, ngl={}, ctx={}, kv={}, vision={})",
                cfg.llm_addr(),
                cfg.model_path,
                llama_ngl,
                llama_ctx,
                llama_kv,
                if has_mmproj { "mmproj" } else { "OCR" }
            );

            let mut cmd = Command::new(&cfg.llama_server_bin);
            match models::repair_legacy_prism_q2_0_gguf(&cfg.model_path) {
                Ok(n) if n > 0 => {
                    println!(
                        "[LLM Supervisor] Upgraded legacy Prism Q2_0 GGUF header (type 42 -> PQ2_0 type 142, {n} tensors): {:?}",
                        cfg.model_path
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    println!("[LLM Supervisor] Warning inspecting GGUF header: {e}");
                }
            }

            cmd.arg("-m").arg(&cfg.model_path);

            if has_mmproj {
                if let Some(ref mmproj) = cfg.mmproj_path {
                    println!("[LLM Supervisor] Attaching vision projector: {:?}", mmproj);
                    cmd.arg("--mmproj").arg(mmproj);
                }
            }

            cmd.args([
                "--host",
                &cfg.host,
                "--port",
                &cfg.port.to_string(),
                "-ngl",
                &llama_ngl.to_string(),
                "-fa",
                "on",
                "-ctk",
                llama_kv,
                "-ctv",
                llama_kv,
                "-c",
                &llama_ctx.to_string(),
                "-b",
                &cfg.batch_size.to_string(),
                "-ub",
                &cfg.ubatch_size.to_string(),
                "--parallel",
                &cfg.parallel.to_string(),
            ]);

            if let Some(bin_dir) = cfg.llama_server_bin.parent() {
                cmd.current_dir(bin_dir);
            }

            if let Ok(mut guard) = last_server_stderr.lock() {
                guard.clear();
            }
            cmd.stderr(Stdio::piped());

            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Failed to launch llama-server: {e}"))?;
            spawn_stderr_drain(child.stderr.take(), last_server_stderr);
            let pid = child.id();
            println!("[LLM Supervisor] llama-server spawned (PID {pid}).");
            we_spawned_llama.store(true, Ordering::SeqCst);
            if let Ok(mut lock) = llama_child.lock() {
                *lock = Some(child);
            }
            update_llm_status(llm_status, event_tx, LlmStatus::Starting);
            Ok(())
        }
        InferenceEngine::StrataInkling => {
            ensure_strata_provisioned(cfg, profile, llm_status, event_tx)?;
            ensure_strata_companions(&cfg.model_path, llm_status, event_tx)?;
            let tok_dir = prepare_strata_tokenizer(cfg, &cfg.model_path)?;

            let strata_ctx: u32 = if profile.vram_mb.map(|mb| mb >= 12_288).unwrap_or(false) {
                8192
            } else {
                4096
            };
            active_ctx_size.store(strata_ctx, Ordering::Relaxed);
            active_is_strata.store(true, Ordering::Relaxed);

            let pack_dir = cfg
                .model_path
                .parent()
                .ok_or_else(|| "Invalid Strata model directory".to_string())?;
            let vision_path = pack_dir.join("Inkling-2-Mini-Vision.strata");
            active_has_vision.store(vision_path.exists(), Ordering::Relaxed);
            let mut engine_args: Vec<String> = vec![
                "--native".to_string(),
                cfg.model_path.to_string_lossy().to_string(),
            ];
            if vision_path.exists() {
                engine_args.push("--vision".to_string());
                engine_args.push(vision_path.to_string_lossy().to_string());
            }
            engine_args.extend([
                "--max-context".to_string(),
                strata_ctx.to_string(),
                "--parallel".to_string(),
                "1".to_string(),
            ]);

            let model_name = cfg
                .model_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("inkling-2-mini")
                .to_string();
            let strata_inkling = cfg.strata_inkling_bin();
            let run_cfg_path = pack_dir.join("strata_run.json");
            let run_cfg_json = serde_json::json!({
                "exe": strata_inkling.to_string_lossy().to_string(),
                "arch": "inkling2_loop",
                "tokenizer": tok_dir.to_string_lossy().to_string(),
                "model_name": model_name,
                "args": engine_args,
                "host": cfg.host,
                "port": cfg.port,
                "open_browser": false,
                "reasoning_budget_tokens": 512,
                "fit_max_tokens": true,
            });
            let run_cfg_str = serde_json::to_string_pretty(&run_cfg_json)
                .map_err(|e| format!("Failed serializing strata_run.json: {e}"))?;
            fs::write(&run_cfg_path, run_cfg_str)
                .map_err(|e| format!("Failed writing {:?}: {e}", run_cfg_path))?;

            let py_bin = cfg.strata_python_bin();
            let server_script = cfg.strata_server_script();
            let control_dir = cfg.strata_control_dir();
            let strata_dir = cfg.strata_bin_dir();
            let strata_data_dir = cfg.cache_dir.join("strata_data");
            let _ = fs::create_dir_all(&strata_data_dir);

            println!(
                "[LLM Supervisor] Spawning Strata Inkling HTTP server on {} (model: {:?}, ctx={})",
                cfg.llm_addr(),
                cfg.model_path,
                strata_ctx
            );

            let mut cmd = Command::new(&py_bin);
            cmd.arg(&server_script)
                .args(["--engine", "strata", "--config"])
                .arg(&run_cfg_path)
                .args([
                    "--host",
                    &cfg.host,
                    "--port",
                    &cfg.port.to_string(),
                    "--no-api-key",
                ])
                .current_dir(&control_dir)
                .env("PYTHONNOUSERSITE", "1")
                .env("PYTHONUTF8", "1")
                .env("PYTHONPATH", &control_dir)
                .env("STRATA_DATA_DIR", &strata_data_dir)
                .env_remove("PYTHONHOME");

            if let Ok(cur_path) = std::env::var("PATH") {
                let sep = if cfg!(windows) { ";" } else { ":" };
                cmd.env("PATH", format!("{}{}{}", strata_dir.display(), sep, cur_path));
            }

            if let Ok(mut guard) = last_server_stderr.lock() {
                guard.clear();
            }
            cmd.stderr(Stdio::piped());

            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("Failed to launch Strata server ({:?}): {e}", py_bin))?;
            spawn_stderr_drain(child.stderr.take(), last_server_stderr);
            let pid = child.id();
            println!("[LLM Supervisor] Strata Inkling spawned (PID {pid}).");
            we_spawned_llama.store(true, Ordering::SeqCst);
            if let Ok(mut lock) = llama_child.lock() {
                *lock = Some(child);
            }
            update_llm_status(llm_status, event_tx, LlmStatus::Starting);
            Ok(())
        }
    }
}

fn download_catalog_entry(
    cfg: &RuntimeConfig,
    dl: &DownloadableModel,
    llm_status: &Arc<Mutex<LlmStatus>>,
    event_tx: &Sender<BackendEvent>,
) -> Result<PathBuf, String> {
    let target_dir = match dl.format {
        ModelFormat::Gguf => cfg.models_dir.clone(),
        ModelFormat::Strata => {
            let repo_leaf = dl.repo_id.rsplit('/').next().unwrap_or("StrataModel");
            cfg.models_dir.join(repo_leaf)
        }
    };
    fs::create_dir_all(&target_dir).map_err(|e| format!("Failed creating {:?}: {e}", target_dir))?;

    let main_leaf = Path::new(&dl.filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&dl.filename);
    let main_dest = target_dir.join(main_leaf);
    let main_url = format!("https://huggingface.co/{}/resolve/main/{}", dl.repo_id, dl.filename);

    download_file_with_progress(&main_url, &main_dest, main_leaf, true, llm_status, event_tx)?;

    for comp in &dl.companion_files {
        let comp_leaf = Path::new(comp)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(comp);
        let comp_dest = target_dir.join(comp_leaf);
        let comp_url = format!("https://huggingface.co/{}/resolve/main/{}", dl.repo_id, comp);
        download_file_with_progress(&comp_url, &comp_dest, comp_leaf, true, llm_status, event_tx)?;
    }

    Ok(main_dest)
}

#[allow(clippy::too_many_arguments)]
fn switch_active_model(
    cfg: &mut RuntimeConfig,
    new_path: PathBuf,
    profile: &HardwareProfile,
    installed: &mut Vec<InstalledModel>,
    effective_ngl: u32,
    effective_ctx: u32,
    kv_cache_type: &str,
    active_ctx_size: &Arc<AtomicU32>,
    active_is_strata: &Arc<AtomicBool>,
    active_has_vision: &Arc<AtomicBool>,
    llama_child: &Arc<Mutex<Option<Child>>>,
    we_spawned_llama: &Arc<AtomicBool>,
    llm_status: &Arc<Mutex<LlmStatus>>,
    last_server_stderr: &Arc<Mutex<Vec<String>>>,
    event_tx: &Sender<BackendEvent>,
) {
    let llm_addr = cfg.llm_addr();
    if let Err(e) = cfg.save_active_model(&new_path) {
        println!("[Config] Warning: could not persist active_model: {e}");
    }
    cfg.model_path = new_path;
    cfg.mmproj_path = None;
    *installed = models::scan_local_models(&cfg.models_dir);

    terminate_owned_child(llama_child, we_spawned_llama, "Inference server");

    // Wait briefly for port 8080 to release
    for _ in 0..25 {
        if !is_tcp_listening(&llm_addr) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    if is_tcp_listening(&llm_addr) {
        update_llm_status(
            llm_status,
            event_tx,
            LlmStatus::Error(format!(
                "Port {} is still occupied by an external process.",
                cfg.port
            )),
        );
    } else if let Err(err) = launch_selected_model(
        cfg,
        profile,
        installed,
        effective_ngl,
        effective_ctx,
        kv_cache_type,
        active_ctx_size,
        active_is_strata,
        active_has_vision,
        llama_child,
        we_spawned_llama,
        llm_status,
        last_server_stderr,
        event_tx,
    ) {
        update_llm_status(llm_status, event_tx, LlmStatus::Error(err));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_llama_supervisor(
    mut cfg: RuntimeConfig,
    llm_ctrl_rx: Receiver<LlmControl>,
    llm_ctrl_tx: Sender<LlmControl>,
    event_tx: Sender<BackendEvent>,
    llama_child: Arc<Mutex<Option<Child>>>,
    we_spawned_llama: Arc<AtomicBool>,
    llm_status: Arc<Mutex<LlmStatus>>,
    active_ctx_size: Arc<AtomicU32>,
    active_is_strata: Arc<AtomicBool>,
    active_has_vision: Arc<AtomicBool>,
    active_model_label: Arc<Mutex<String>>,
) {
    let llm_addr = cfg.llm_addr();
    let llm_base_url = cfg.llm_base_url();
    let last_server_stderr: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    // 1. Detect hardware & compute VRAM-aware defaults
    update_llm_status(&llm_status, &event_tx, LlmStatus::DetectingHardware);
    let profile = hardware::detect_hardware(cfg.backend_override.as_deref());
    let (effective_ngl, effective_ctx) = if cfg.auto_vram_sizing {
        (profile.recommended_ngl, profile.recommended_ctx)
    } else {
        (cfg.n_gpu_layers, cfg.ctx_size)
    };
    active_ctx_size.store(effective_ctx, Ordering::Relaxed);
    let kv_cache_type = if profile.vram_mb.map(|m| m < 12_288).unwrap_or(false) {
        "q8_0"
    } else {
        "f16"
    };
    println!(
        "[Hardware] OS={:?} Arch={:?} Backend={} GPU={:?} VRAM={:?}MiB -> ngl={}, ctx={}, kv={}",
        profile.os,
        profile.arch,
        profile.backend.display_name(),
        profile.gpu_name,
        profile.vram_mb,
        effective_ngl,
        effective_ctx,
        kv_cache_type
    );

    // 2. Scan local models & load initial catalog
    let mut installed = models::scan_local_models(&cfg.models_dir);
    let mut catalog = models::curated_download_catalog();
    emit_models_snapshot(
        &cfg,
        &profile,
        &installed,
        &catalog,
        &active_model_label,
        &event_tx,
    );

    // Non-blocking remote catalog refresh
    {
        let tx = llm_ctrl_tx.clone();
        thread::spawn(move || {
            let remote = models::fetch_remote_catalog();
            let _ = tx.send(LlmControl::CatalogFetched(remote));
        });
    }

    // 3. Reuse existing instance if port is already open, else provision + spawn
    if is_tcp_listening(&llm_addr) {
        println!(
            "[LLM Supervisor] Existing LLM server detected on {}. Reusing active instance.",
            llm_addr
        );
        we_spawned_llama.store(false, Ordering::SeqCst);
    } else {
        if let Err(err) = launch_selected_model(
            &mut cfg,
            &profile,
            &mut installed,
            effective_ngl,
            effective_ctx,
            kv_cache_type,
            &active_ctx_size,
            &active_is_strata,
            &active_has_vision,
            &llama_child,
            &we_spawned_llama,
            &llm_status,
            &last_server_stderr,
            &event_tx,
        ) {
            update_llm_status(&llm_status, &event_tx, LlmStatus::Error(err));
        }
        emit_models_snapshot(
            &cfg,
            &profile,
            &installed,
            &catalog,
            &active_model_label,
            &event_tx,
        );
    }

    let mut catalog_fetch_in_flight = true;

    // 4. Interactive health polling + hot-swap supervisor loop
    loop {
        let child_exited = if let Ok(mut lock) = llama_child.lock() {
            if let Some(ref mut child) = *lock {
                match child.try_wait() {
                    Ok(Some(code)) => {
                        *lock = None;
                        we_spawned_llama.store(false, Ordering::SeqCst);
                        let detail = summarize_stderr_tail(&last_server_stderr);
                        Some(match detail {
                            Some(d) => format!("Inference server exited early ({code}): {d}"),
                            None => format!("Inference server exited early ({code})"),
                        })
                    }
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };

        let next_status = if let Some(err_msg) = child_exited {
            LlmStatus::Error(err_msg)
        } else {
            probe_llm_health(&llm_base_url, &llama_child, &llm_status)
        };

        let is_ready = matches!(next_status, LlmStatus::Ready);
        let has_error = matches!(next_status, LlmStatus::Error(_));
        update_llm_status(&llm_status, &event_tx, next_status);

        let wait_dur = if is_ready || has_error {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(1)
        };

        match llm_ctrl_rx.recv_timeout(wait_dur) {
            Ok(ctrl) => {
                // Coalesce rapid repeated clicks / catalog refreshes cleanly
                let mut pending = vec![ctrl];
                while let Ok(more) = llm_ctrl_rx.try_recv() {
                    pending.push(more);
                }

                for item in pending {
                    match item {
                        LlmControl::CatalogFetched(remote) => {
                            catalog_fetch_in_flight = false;
                            catalog = remote;
                            installed = models::scan_local_models(&cfg.models_dir);
                            emit_models_snapshot(
                                &cfg,
                                &profile,
                                &installed,
                                &catalog,
                                &active_model_label,
                                &event_tx,
                            );
                        }
                        LlmControl::RefreshCatalog => {
                            installed = models::scan_local_models(&cfg.models_dir);
                            emit_models_snapshot(
                                &cfg,
                                &profile,
                                &installed,
                                &catalog,
                                &active_model_label,
                                &event_tx,
                            );
                            if !catalog_fetch_in_flight {
                                catalog_fetch_in_flight = true;
                                let tx = llm_ctrl_tx.clone();
                                thread::spawn(move || {
                                    let remote = models::fetch_remote_catalog();
                                    let _ = tx.send(LlmControl::CatalogFetched(remote));
                                });
                            }
                        }
                        LlmControl::SwitchModel(new_path) => {
                            switch_active_model(
                                &mut cfg,
                                new_path,
                                &profile,
                                &mut installed,
                                effective_ngl,
                                effective_ctx,
                                kv_cache_type,
                                &active_ctx_size,
                                &active_is_strata,
                                &active_has_vision,
                                &llama_child,
                                &we_spawned_llama,
                                &llm_status,
                                &last_server_stderr,
                                &event_tx,
                            );
                            emit_models_snapshot(
                                &cfg,
                                &profile,
                                &installed,
                                &catalog,
                                &active_model_label,
                                &event_tx,
                            );
                        }
                        LlmControl::DownloadAndSwitch(dl) => {
                            update_llm_status(
                                &llm_status,
                                &event_tx,
                                LlmStatus::DownloadingModel(format!("{}...", dl.display_name)),
                            );

                            match download_catalog_entry(&cfg, &dl, &llm_status, &event_tx) {
                                Ok(new_path) => {
                                    switch_active_model(
                                        &mut cfg,
                                        new_path,
                                        &profile,
                                        &mut installed,
                                        effective_ngl,
                                        effective_ctx,
                                        kv_cache_type,
                                        &active_ctx_size,
                                        &active_is_strata,
                                        &active_has_vision,
                                        &llama_child,
                                        &we_spawned_llama,
                                        &llm_status,
                                        &last_server_stderr,
                                        &event_tx,
                                    );
                                }
                                Err(err) => {
                                    installed = models::scan_local_models(&cfg.models_dir);
                                    let _ = event_tx.send(BackendEvent::Error(format!(
                                        "Download failed: {err}"
                                    )));
                                    update_llm_status(
                                        &llm_status,
                                        &event_tx,
                                        LlmStatus::Error(err),
                                    );
                                }
                            }

                            emit_models_snapshot(
                                &cfg,
                                &profile,
                                &installed,
                                &catalog,
                                &active_model_label,
                                &event_tx,
                            );
                        }
                    }
                }
            }
            Err(_) => {}
        }
    }
}

fn should_take_screenshot(user_text: &str) -> bool {
    let low = user_text.to_ascii_lowercase();
    SCREENSHOT_TRIGGERS.iter().any(|t| low.contains(t))
}

fn needs_screen_capture_retry(reply: &str) -> bool {
    let low = reply.to_ascii_lowercase();
    if low.contains("[capture_screen]")
        || low.contains("capture_screen")
        || low.contains("inspect_screen")
    {
        return true;
    }

    const STALL_PHRASES: &[&str] = &[
        "let me take a look",
        "give me a moment",
        "moment to observe",
        "still analyzing",
        "i'll analyze",
        "i will analyze",
        "let me check your screen",
        "let me look at your screen",
        "checking your screen",
        "analyzing your screen",
        "one second",
        "hold on while i look",
        "taking a look at your screen",
    ];
    let has_stall = STALL_PHRASES.iter().any(|p| low.contains(p));
    let mentions_visual = low.contains("screen")
        || low.contains("observ")
        || low.contains("look")
        || low.contains("view")
        || low.contains("analyz");
    has_stall && mentions_visual
}

fn strip_capture_screen_tokens(text: &str) -> String {
    let mut out = text.to_string();
    for pat in ["[CAPTURE_SCREEN]", "[capture_screen]", "[Capture_Screen]"] {
        out = out.replace(pat, "");
    }
    out.trim().to_string()
}

fn strip_emotion_for_display(text: &str) -> String {
    strip_capture_screen_tokens(text)
}

fn build_user_message_with_screen(
    cache_dir: &Path,
    user_text: &str,
    has_native_vision: bool,
    event_tx: &Sender<BackendEvent>,
) -> (serde_json::Value, usize, usize) {
    let _ = event_tx.send(BackendEvent::AssistantState {
        phase: "scanning_screen".to_string(),
        emotion: CompanionEmotion::Attentive,
    });

    if has_native_vision {
        match capture_screen_base64() {
            Ok(b64) => {
                let _ = event_tx.send(BackendEvent::AssistantState {
                    phase: "thinking".to_string(),
                    emotion: CompanionEmotion::Thinking,
                });
                let prompt_text = format!(
                    "{user_text}\n\n[LIVE SCREENSHOT ATTACHED — answer directly based on the image]"
                );
                let toks = estimate_tokens(&prompt_text);
                let msg = serde_json::json!({
                    "role": "user",
                    "content": [
                        { "type": "text", "text": prompt_text },
                        { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } }
                    ]
                });
                return (msg, toks, 1024);
            }
            Err(e) => println!("[Vision] Screen capture failed, falling back to OCR: {e}"),
        }
    }

    let ocr_section = match capture_screen_ocr_text(cache_dir) {
        Ok(txt) if !txt.trim().is_empty() => txt,
        Ok(_) => "[Screen OCR found no readable text on screen]".to_string(),
        Err(e) => {
            println!("[OCR] Screen OCR failed: {e}");
            format!("[Screen OCR failed: {e}]")
        }
    };
    let _ = event_tx.send(BackendEvent::AssistantState {
        phase: "thinking".to_string(),
        emotion: CompanionEmotion::Thinking,
    });
    let prompt_text = format!(
        "{user_text}\n\n[LIVE SCREEN DATA — CURRENT SCREEN OCR ONLY; ANSWER DIRECTLY FROM THIS]:\n{ocr_section}"
    );
    let toks = estimate_tokens(&prompt_text);
    let msg = serde_json::json!({
        "role": "user",
        "content": prompt_text
    });
    (msg, toks, 0)
}

fn extract_reply_content(json: &serde_json::Value) -> String {
    json.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn estimate_tokens(text: &str) -> usize {
    // Conservative ~3 chars/token + message framing overhead so prompt never unexpectedly overflows
    (text.len() + 2) / 3 + 8
}

fn estimate_message_tokens(msg: &serde_json::Value) -> usize {
    if let Some(s) = msg.get("content").and_then(|c| c.as_str()) {
        estimate_tokens(s)
    } else {
        estimate_tokens(&msg.to_string())
    }
}

fn trim_history_to_budget(
    history: &[serde_json::Value],
    budget_tokens: usize,
) -> Vec<serde_json::Value> {
    let mut kept_reversed = Vec::new();
    let mut used = 0;

    for msg in history.iter().rev() {
        let cost = estimate_message_tokens(msg);
        if used + cost > budget_tokens {
            break;
        }
        used += cost;
        kept_reversed.push(msg.clone());
    }

    kept_reversed.reverse();
    kept_reversed
}

enum CompletionError {
    Status(u16),
    Json(String),
    Request(String),
}

fn send_completion_request(
    chat_url: &str,
    model_name: &str,
    messages: &[serde_json::Value],
    max_tokens: u32,
) -> Result<serde_json::Value, CompletionError> {
    let payload = serde_json::json!({
        "model": model_name,
        "messages": messages,
        "temperature": 0.7,
        "max_tokens": max_tokens
    });

    let res = ureq::post(chat_url)
        .timeout(Duration::from_secs(180))
        .send_json(&payload)
        .map_err(|e| match e {
            ureq::Error::Status(code, _) => CompletionError::Status(code),
            other => CompletionError::Request(other.to_string()),
        })?;

    res.into_json::<serde_json::Value>()
        .map_err(|e| CompletionError::Json(e.to_string()))
}

#[allow(clippy::too_many_arguments)]
fn execute_llm_chat(
    llm_base_url: &str,
    cache_dir: &Path,
    history: &mut Vec<serde_json::Value>,
    user_text: &str,
    force_screenshot: bool,
    cfg_max_tokens: u32,
    active_ctx_size: &Arc<AtomicU32>,
    active_is_strata: &Arc<AtomicBool>,
    active_has_vision: &Arc<AtomicBool>,
    active_model_label: &Arc<Mutex<String>>,
    event_tx: &Sender<BackendEvent>,
    audio: &Arc<AudioEngine>,
) {
    let _ = event_tx.send(BackendEvent::AssistantState {
        phase: "thinking".to_string(),
        emotion: CompanionEmotion::Thinking,
    });

    let take_screen = force_screenshot || should_take_screenshot(user_text);
    let has_native_vision = active_has_vision.load(Ordering::Relaxed);

    let mut screen_captured = false;
    let (mut user_msg, mut user_tokens, mut image_reserve) = if take_screen {
        screen_captured = true;
        build_user_message_with_screen(cache_dir, user_text, has_native_vision, event_tx)
    } else {
        (
            serde_json::json!({
                "role": "user",
                "content": user_text
            }),
            estimate_tokens(user_text),
            0usize,
        )
    };

    let ctx_limit = (active_ctx_size.load(Ordering::Relaxed).max(2048)) as usize;
    let max_cap = if active_is_strata.load(Ordering::Relaxed) {
        cfg_max_tokens.min(1024)
    } else {
        cfg_max_tokens
    };
    let reply_tokens = max_cap.min((ctx_limit / 2) as u32).max(256);

    let build_messages = |hist: &[serde_json::Value],
                          u_msg: &serde_json::Value,
                          u_tokens: usize,
                          img_res: usize,
                          extra_sys: Option<&str>|
     -> (Vec<serde_json::Value>, usize) {
        let sys_extra_toks = extra_sys.map(estimate_tokens).unwrap_or(0);
        let fixed_tokens =
            estimate_tokens(SYSTEM_PROMPT) + u_tokens + img_res + sys_extra_toks + 128;
        let history_budget = ctx_limit.saturating_sub(reply_tokens as usize + fixed_tokens);
        let trimmed_history = trim_history_to_budget(hist, history_budget);
        let trimmed_len = trimmed_history.len();

        let mut msgs = Vec::with_capacity(trimmed_len + 3);
        msgs.push(serde_json::json!({
            "role": "system",
            "content": SYSTEM_PROMPT
        }));
        if let Some(extra) = extra_sys {
            msgs.push(serde_json::json!({
                "role": "system",
                "content": extra
            }));
        }
        msgs.extend(trimmed_history);
        msgs.push(u_msg.clone());
        (msgs, trimmed_len)
    };

    let (messages, trimmed_len) =
        build_messages(history, &user_msg, user_tokens, image_reserve, None);

    let model_name = active_model_label
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "default".to_string());

    let chat_url = format!("{llm_base_url}/v1/chat/completions");
    let mut gen_started = Instant::now();
    let first_attempt = send_completion_request(&chat_url, &model_name, &messages, reply_tokens);

    // Auto-recover if prompt + history still hit context overflow (HTTP 400)
    let mut result = match first_attempt {
        Err(CompletionError::Status(400)) if trimmed_len > 0 || !history.is_empty() => {
            println!("[LLM] Prompt exceeded context window; pruning older history and retrying.");
            history.clear();
            let (minimal_messages, _) =
                build_messages(history, &user_msg, user_tokens, image_reserve, None);
            send_completion_request(&chat_url, &model_name, &minimal_messages, reply_tokens.min(512))
        }
        other => other,
    };

    // Pass 2: Agentic screen-capture interception & anti-stalling retry (max 1 hop)
    if let Ok(ref json) = result {
        let pass1_reply = extract_reply_content(json);
        if !screen_captured && needs_screen_capture_retry(&pass1_reply) {
            println!(
                "[Screen Tool] Model requested/stalled on screen inspection -> capturing screen and re-running completion..."
            );
            screen_captured = true;
            let (cap_msg, cap_toks, cap_img_res) =
                build_user_message_with_screen(cache_dir, user_text, has_native_vision, event_tx);
            user_msg = cap_msg;
            user_tokens = cap_toks;
            image_reserve = cap_img_res;

            const RETRY_SYS: &str = "Screen capture is now complete and attached below. \
                Answer the user's question directly and concisely from the captured screen data. \
                Do NOT output [CAPTURE_SCREEN] and do NOT tell the user to wait.";

            let (retry_messages, retry_trimmed) =
                build_messages(history, &user_msg, user_tokens, image_reserve, Some(RETRY_SYS));
            gen_started = Instant::now();
            let retry_attempt =
                send_completion_request(&chat_url, &model_name, &retry_messages, reply_tokens);
            result = match retry_attempt {
                Err(CompletionError::Status(400)) if retry_trimmed > 0 || !history.is_empty() => {
                    println!("[LLM] Retry exceeded context window; pruning history.");
                    history.clear();
                    let (minimal_retry, _) = build_messages(
                        history,
                        &user_msg,
                        user_tokens,
                        image_reserve,
                        Some(RETRY_SYS),
                    );
                    send_completion_request(
                        &chat_url,
                        &model_name,
                        &minimal_retry,
                        reply_tokens.min(512),
                    )
                }
                other => other,
            };
        }
    }

    let _ = screen_captured;
    let gen_elapsed = gen_started.elapsed().as_secs_f64().max(0.05);

    match result {
        Ok(json) => {
            let raw_reply = strip_capture_screen_tokens(&extract_reply_content(&json));

            if raw_reply.is_empty() {
                let _ = event_tx.send(BackendEvent::Error(
                    "Model returned an empty response.".to_string(),
                ));
                let _ = event_tx.send(BackendEvent::AssistantState {
                    phase: "idle".to_string(),
                    emotion: CompanionEmotion::Idle,
                });
                return;
            }

            let tokens_per_sec = json
                .get("timings")
                .and_then(|t| t.get("predicted_per_second"))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    json.get("usage")
                        .and_then(|u| u.get("completion_tokens"))
                        .and_then(|v| v.as_u64())
                        .map(|toks| toks as f64 / gen_elapsed)
                })
                .or_else(|| Some((raw_reply.len().max(1) as f64 / 3.5) / gen_elapsed))
                .and_then(|v| {
                    if v.is_finite() && v > 0.0 {
                        Some(v as f32)
                    } else {
                        None
                    }
                });

            // Append plain user prompt to rolling history so stale screen OCR never bleeds into later turns
            history.push(serde_json::json!({ "role": "user", "content": user_text }));
            history.push(serde_json::json!({ "role": "assistant", "content": raw_reply }));
            if history.len() > 24 {
                let excess = history.len() - 24;
                history.drain(0..excess);
            }

            let emotion = CompanionEmotion::from_tag(&raw_reply);
            let display_text = strip_emotion_for_display(&raw_reply);

            let _ = event_tx.send(BackendEvent::AssistantMessage {
                text: display_text,
                emotion,
                tokens_per_sec,
            });
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion,
            });

            // Trigger native Rust TTS playback (skips internally when muted)
            audio.speak(raw_reply);
        }
        Err(CompletionError::Status(503)) => {
            let _ = event_tx.send(BackendEvent::Error(
                "Model is still loading into VRAM. Please wait a moment.".to_string(),
            ));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Thinking,
            });
        }
        Err(CompletionError::Status(400)) => {
            let _ = event_tx.send(BackendEvent::Error(
                "Message is too long for the model's current context window. Try shortening it or raising ctx_size in config.toml.".to_string(),
            ));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Sad,
            });
        }
        Err(CompletionError::Status(code)) => {
            let _ = event_tx.send(BackendEvent::Error(format!(
                "Inference server returned HTTP {code}"
            )));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Sad,
            });
        }
        Err(CompletionError::Json(e)) => {
            let _ = event_tx.send(BackendEvent::Error(format!(
                "Invalid JSON from inference server: {e}"
            )));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Sad,
            });
        }
        Err(CompletionError::Request(e)) => {
            let _ = event_tx.send(BackendEvent::Error(format!(
                "Could not reach inference server at {llm_base_url} ({e})"
            )));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Sad,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_backend_worker(
    cfg: RuntimeConfig,
    cmd_rx: Receiver<BackendCommand>,
    event_tx: Sender<BackendEvent>,
    active_ctx_size: Arc<AtomicU32>,
    active_is_strata: Arc<AtomicBool>,
    active_has_vision: Arc<AtomicBool>,
    active_model_label: Arc<Mutex<String>>,
    audio: Arc<AudioEngine>,
) {
    let llm_base_url = cfg.llm_base_url();
    let cfg_max_tokens = cfg.max_tokens;
    let mut history: Vec<serde_json::Value> = Vec::new();

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            BackendCommand::SendMessage {
                text,
                force_screenshot,
            } => {
                execute_llm_chat(
                    &llm_base_url,
                    &cfg.cache_dir,
                    &mut history,
                    &text,
                    force_screenshot,
                    cfg_max_tokens,
                    &active_ctx_size,
                    &active_is_strata,
                    &active_has_vision,
                    &active_model_label,
                    &event_tx,
                    &audio,
                );
            }
            BackendCommand::ToggleMic => {
                audio.toggle_mic();
            }
            BackendCommand::CaptureScreen { prompt } => {
                let prompt_text =
                    prompt.unwrap_or_else(|| "What is on my screen right now?".to_string());
                execute_llm_chat(
                    &llm_base_url,
                    &cfg.cache_dir,
                    &mut history,
                    &prompt_text,
                    true,
                    cfg_max_tokens,
                    &active_ctx_size,
                    &active_is_strata,
                    &active_has_vision,
                    &active_model_label,
                    &event_tx,
                    &audio,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_triggers_match_natural_visual_queries() {
        assert!(should_take_screenshot("what am i looking at on the screen?"));
        assert!(should_take_screenshot("you done observing?"));
        assert!(should_take_screenshot("What does it say here?"));
        assert!(should_take_screenshot("can you see this error?"));
        assert!(should_take_screenshot("read this window for me"));
        assert!(!should_take_screenshot("tell me a quick joke about shrimp"));
        assert!(!should_take_screenshot("what is 2 + 2?"));
    }

    #[test]
    fn screen_retry_detects_capture_token_and_stalling_hallucinations() {
        assert!(needs_screen_capture_retry("[CAPTURE_SCREEN]"));
        assert!(needs_screen_capture_retry("Let me check first: [capture_screen]"));
        assert!(needs_screen_capture_retry(
            "[curious] Let me take a look! I'll analyze the content of your screen and let you know."
        ));
        assert!(needs_screen_capture_retry(
            "[attentive] I'm still analyzing your screen! One second..."
        ));
        assert!(!needs_screen_capture_retry(
            "[happy] You have Rust Rover open with main.rs and backend.rs visible!"
        ));
        assert!(!needs_screen_capture_retry(
            "[attentive] Hold on while I think about that math problem."
        ));
    }
}
