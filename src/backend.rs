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

use crate::agentic_ability::{
    approval::{ApprovalDecision, ApprovalRequest},
    tool_calling, AgenticRuntime,
};
use crate::audio::AudioEngine;
use crate::config::RuntimeConfig;
use crate::hardware::{self, HardwareProfile, ReleaseAsset, SelectedAssets, TargetArch, TargetOs};
use crate::models::{self, DownloadableModel, InferenceEngine, InstalledModel, ModelFormat};
use crate::screen::{capture_screen_base64, capture_screen_ocr_text};
use crate::types::{CompanionEmotion, LlmStatus};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEXT_TOKEN_SCALE_PERMILLE: AtomicU32 = AtomicU32::new(1000);
static IMAGE_TOKEN_ESTIMATE: AtomicU32 = AtomicU32::new(1024);
const AGENTIC_MIN_CTX: u32 = 65_536;

fn reset_token_calibration() {
    TEXT_TOKEN_SCALE_PERMILLE.store(1000, Ordering::Relaxed);
    IMAGE_TOKEN_ESTIMATE.store(1024, Ordering::Relaxed);
}

const COMPANION_SYSTEM_PROMPT: &str = "You are Shrimp, an intelligent, charming, and lively desktop AI companion. \
You have three core capabilities: you can HEAR the user through their microphone, \
you can TALK back naturally with expressive emotion and neural voice, and you can SEE the user's screen \
whenever they ask or send a screenshot.\n\n\
CRITICAL RULES:\n\
1. Answer in this format: [emotion] output. Example: [Happy] Hi there user! Every sentence you speak MUST begin with an emotion bracket reflecting your tone, \
such as [happy], [attentive], [curious], [vibing], [surprise], [surprisepout], [guilty], or [sad].\n\
2. Keep your answers brief, natural, engaging, and conversational, from 1 to 3 sentences.\n\
3. When [LIVE SCREEN DATA] (text currently visible on the user's screen) or a screenshot image is attached to the latest user message, \
answer immediately, concisely, and strictly from that latest capture. Ignore older screen topics from previous turns.\n\
4. If the user asks about their screen, window, or visual content and NO [LIVE SCREEN DATA] or screenshot is attached yet, \
reply with ONLY the exact token [CAPTURE_SCREEN] and nothing else so the system captures it for you. \
NEVER pretend to be looking, analyzing, or ask the user to wait (never say \"let me take a look\", \"give me a moment\", or \"still analyzing\").";

const AGENTIC_SYSTEM_PROMPT: &str = "Define the reality, separate symptoms from the problem, check the facts, set the boundary. \
Then diagnose the root cause, break it down, ask \"Why?\" repeatedly at most 5 times, spot your assumptions. \
Then go on to design options: generate multiple paths, remove constraints temporarily, and do not judge yet. \
Then, decide and commit, weight trade offs, check second order effects, pick one and define your next step. \
Finally, deliver and review: whether it work or not, execute in small loop, measure against your goal to make sure you do not drift. \
Do the whole process at most 3 times\n\n\
SCREEN VISION:\n\
- You can SEE the user's screen whenever they ask or send a screenshot.\n\
- When [LIVE SCREEN DATA] (text currently visible on the user's screen) or a screenshot image is attached to the latest user message, \
answer immediately and strictly from that latest capture, ignoring older screen topics from previous turns.\n\
- If the user asks about their screen, window, or visual content and NO [LIVE SCREEN DATA] or screenshot is attached yet, \
reply with ONLY the exact token [CAPTURE_SCREEN] and nothing else so the system captures it for you. \
NEVER pretend to be looking, analyzing, or ask the user to wait.\n\n\
SANDBOX & TOOLS:\n\
- You have access to an active workspace folder and tools: run_command, list_files, read_file, write_file, edit_file, and delete_file.\n\
- Inside the user-chosen workspace folder, you have full rights to create, read, write, edit, and delete files.\n\
- Prefer list_files, read_file, write_file, and edit_file over run_command whenever possible.\n\
- Every run_command call requires explicit human approval before executing. Always explain why in the reason field and keep commands scoped to the workspace folder.\n\
- Always call read_file on an existing file before calling edit_file on it.\n\
- Call tools directly instead of announcing what you are about to do. Write complete code—never write placeholders like \"[written: ...]\" or \"// TODO: rest of code\".\n\
- When building websites or large outputs, split into clean modular files (e.g., index.html, styles.css, script.js) and write one file per tool call.\n\
- Before your final answer, verify the files you created/edited using list_files or a quick syntax check (e.g., node --check if Node.js is available) and clean up any temporary test files you made.\n\
- Only report file paths, behaviors, and command/test results that you directly observed in tool outputs from this session. If a tool failed, fix it or report the exact error.\n\n\
TOOL ARGUMENT RULES (STRICT):\n\
- Never call any tool with empty {} arguments. Every call must include all required keys:\n\
  * list_files: {\"path\": \".\"}\n\
  * read_file: {\"path\": \"file.ext\"}\n\
  * write_file: {\"path\": \"file.ext\", \"content\": \"full file text\"}\n\
  * edit_file: {\"path\": \"file.ext\", \"old_text\": \"exact snippet\", \"new_text\": \"replacement\"}\n\
  * delete_file: {\"path\": \"file.ext\", \"reason\": \"why\"}\n\
  * run_command: {\"command\": \"...\", \"reason\": \"why\"}\n\
- Use the exact key name \"path\" (NOT \"file_path\", \"filename\", or \"file\") and \"content\" (NOT \"text\" or \"code\").\n\
- If a tool call returns an error, NEVER repeat the same arguments—read the error and fix the missing/invalid fields on the next call.\n\
- Never run the same test or command twice unless you edited a file in between. Once a check passes (exit 0), immediately move to the next step or deliver your final summary.\n\
- Keep each write_file call concise (under ~200 lines); split larger files into smaller modules so JSON arguments do not break.";

fn active_system_prompt(agentic_mode: bool) -> &'static str {
    if agentic_mode {
        AGENTIC_SYSTEM_PROMPT
    } else {
        COMPANION_SYSTEM_PROMPT
    }
}

fn agentic_os_shell_hint() -> &'static str {
    if cfg!(windows) {
        "OS & SHELL: Windows (cmd.exe), NOT Linux/bash. Never use ls, cat, pwd, rm, or python3; use dir, type, or del if you need shell commands."
    } else if cfg!(target_os = "macos") {
        "OS & SHELL: macOS (sh). Use standard POSIX commands (ls, cat, rm, python3) if you need shell commands."
    } else {
        "OS & SHELL: Linux (sh). Use standard POSIX commands (ls, cat, rm, python3) if you need shell commands."
    }
}

const SCREENSHOT_TRIGGERS: &[&str] = &[
    "on my screen",
    "on the screen",
    "at my screen",
    "at the screen",
    "see my screen",
    "check my screen",
    "watch my screen",
    "read my screen",
    "from my screen",
    "off my screen",
    "my screen right now",
    "what's on my",
    "what is on my",
    "screenshot",
    "on my monitor",
    "on the monitor",
    "at my monitor",
    "on my desktop",
    "on the desktop",
    "my desktop right now",
    "my display",
    "this display",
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
    ClearHistory,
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
    ApprovalRequested(ApprovalRequest),
    AgenticWorkspaceChanged(PathBuf),
    ToolLog(String),
    Error(String),
}

enum LlmControl {
    SwitchModel(PathBuf),
    DownloadAndSwitch(DownloadableModel),
    RefreshCatalog,
    CatalogFetched(Vec<DownloadableModel>),
    SetAgenticMode(bool),
}

pub struct BackendHandle {
    pub cmd_sender: Sender<BackendCommand>,
    llm_ctrl_sender: Sender<LlmControl>,
    event_tx: Sender<BackendEvent>,
    pub event_receiver: Receiver<BackendEvent>,
    #[allow(dead_code)]
    pub is_connected: Arc<AtomicBool>,
    #[allow(dead_code)]
    pub llm_status: Arc<Mutex<LlmStatus>>,
    voice_muted: Arc<AtomicBool>,
    agentic_mode: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    agentic_runtime: Arc<AgenticRuntime>,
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
        let agentic_mode = Arc::new(AtomicBool::new(false));
        let cancel_requested = Arc::new(AtomicBool::new(false));
        let agentic_runtime = Arc::new(AgenticRuntime::new(cfg.root_dir.join("sandbox")));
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
            let agentic_ref = agentic_mode.clone();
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
                    agentic_ref,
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
            let agentic_ref = agentic_mode.clone();
            let cancel_ref = cancel_requested.clone();
            let runtime_ref = agentic_runtime.clone();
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
                    agentic_ref,
                    cancel_ref,
                    runtime_ref,
                    audio_ref,
                );
            });
        }

        Self {
            cmd_sender: cmd_tx,
            llm_ctrl_sender: llm_ctrl_tx,
            event_tx,
            event_receiver: event_rx,
            is_connected,
            llm_status,
            voice_muted,
            agentic_mode,
            cancel_requested,
            agentic_runtime,
            audio,
            llama_child,
            we_spawned_llama,
        }
    }

    pub fn set_voice_muted(&self, muted: bool) {
        self.voice_muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_mic_muted(&self, muted: bool) {
        self.audio.set_mic_active(!muted);
    }

    pub fn set_agentic_mode(&self, enabled: bool) {
        let prev = self.agentic_mode.swap(enabled, Ordering::Relaxed);
        if prev != enabled {
            let _ = self.llm_ctrl_sender.send(LlmControl::SetAgenticMode(enabled));
        }
    }

    pub fn pick_agentic_workspace_folder(&self) {
        self.agentic_runtime
            .open_folder_picker(self.event_tx.clone());
    }

    pub fn respond_approval(&self, request_id: u64, allow: bool) {
        let decision = if allow {
            ApprovalDecision::Allow
        } else {
            ApprovalDecision::Deny("Denied by user.".to_string())
        };
        self.agentic_runtime
            .approval_gate()
            .respond(request_id, decision);
    }

    /// Cleanly kills ONLY the child process trees spawned by this app and stops native audio.
    pub fn shutdown(&self) {
        self.agentic_runtime.shutdown();
        self.audio.shutdown();
        terminate_owned_child(
            &self.llama_child,
            &self.we_spawned_llama,
            "Inference server",
        );
    }

    pub fn send_message(&self, text: String, force_screenshot: bool) {
        self.cancel_requested.store(false, Ordering::SeqCst);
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
        self.cancel_requested.store(false, Ordering::SeqCst);
        let _ = self.cmd_sender.send(BackendCommand::CaptureScreen { prompt });
    }

    pub fn clear_history(&self) {
        let _ = self.cmd_sender.send(BackendCommand::ClearHistory);
    }

    pub fn cancel_generation(&self) {
        self.cancel_requested.store(true, Ordering::SeqCst);
        self.agentic_runtime.shutdown();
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

fn estimate_kv_cache_mb(ctx: u32, kv_type: &str, is_compact_8b: bool) -> u64 {
    let elems_per_token: u64 = if is_compact_8b { 49_152 } else { 32_768 };
    let bytes_x100: u64 = match kv_type {
        "f16" => 200,
        "q8_0" => 106,
        "q4_0" => 56,
        _ => 106,
    };
    (ctx as u64)
        .saturating_mul(elems_per_token)
        .saturating_mul(bytes_x100)
        / (100 * 1024 * 1024)
}

fn available_vram_for_kv_mb(
    free_vram_mb: Option<u64>,
    model_bytes: u64,
    mmproj_bytes: u64,
) -> Option<u64> {
    let model_mb = model_bytes / (1024 * 1024);
    let mmproj_mb = mmproj_bytes / (1024 * 1024);
    let overhead_mb = 1024;
    free_vram_mb.map(|free| free.saturating_sub(model_mb + mmproj_mb + overhead_mb))
}

fn select_kv_cache_for_vram(
    leftover_vram_mb: Option<u64>,
    ctx: u32,
    is_compact_8b: bool,
) -> &'static str {
    if let Some(avail) = leftover_vram_mb {
        for cand in ["f16", "q8_0", "q4_0"] {
            if estimate_kv_cache_mb(ctx, cand, is_compact_8b) <= avail {
                return cand;
            }
        }
        "q4_0"
    } else if ctx <= 16_384 {
        "q8_0"
    } else {
        "q4_0"
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_llama_launch_params(
    profile: &HardwareProfile,
    cfg_ctx_size: u32,
    effective_ngl: u32,
    effective_ctx: u32,
    is_compact_8b: bool,
    agentic_mode: bool,
    free_vram_mb: Option<u64>,
    model_bytes: u64,
    mmproj_bytes: u64,
) -> (u32, u32, &'static str) {
    let (base_ngl, base_ctx) = if is_compact_8b {
        let ngl = if !matches!(profile.backend, hardware::AcceleratorBackend::Cpu)
            && profile
                .vram_mb
                .map(|mb| mb >= 2_500)
                .unwrap_or(effective_ngl > 0)
        {
            99
        } else {
            effective_ngl
        };
        let ctx = match profile.vram_mb {
            Some(mb) if mb <= 4_096 => 4096,
            Some(mb) if mb >= 6_144 => cfg_ctx_size.clamp(8192, 16384),
            _ => effective_ctx.min(8192),
        };
        (ngl, ctx)
    } else {
        (effective_ngl, effective_ctx)
    };

    let ctx = if agentic_mode {
        base_ctx.max(AGENTIC_MIN_CTX)
    } else {
        base_ctx
    };
    let leftover = available_vram_for_kv_mb(free_vram_mb, model_bytes, mmproj_bytes);
    let kv = select_kv_cache_for_vram(leftover, ctx, is_compact_8b);

    let mut ngl = base_ngl;
    if !matches!(profile.backend, hardware::AcceleratorBackend::Cpu) && base_ngl > 0 {
        if let Some(free) = free_vram_mb {
            let model_mb = model_bytes / (1024 * 1024);
            let mmproj_mb = mmproj_bytes / (1024 * 1024);
            let kv_mb = estimate_kv_cache_mb(ctx, kv, is_compact_8b);
            let needed_mb = model_mb + mmproj_mb + kv_mb + 1024;
            if needed_mb > free && model_mb > 0 {
                let weight_budget = free.saturating_sub(mmproj_mb + kv_mb + 1024);
                let total_layers: u64 = if is_compact_8b { 36 } else { 64 };
                ngl = ((total_layers * weight_budget) / model_mb).min(base_ngl as u64) as u32;
            }
        }
    }

    (ngl, ctx, kv)
}

fn estimate_strata_kv_cache_mb(ctx: u32, kv_type: &str) -> u64 {
    let elems_per_token: u64 = 24_576;
    let bytes_x100: u64 = match kv_type {
        "fp16" => 200,
        "fp8" => 100,
        "k8v4" => 75,
        _ => 100,
    };
    (ctx as u64)
        .saturating_mul(elems_per_token)
        .saturating_mul(bytes_x100)
        / (100 * 1024 * 1024)
}

fn resolve_strata_launch_params(
    profile: &HardwareProfile,
    agentic_mode: bool,
    free_vram_mb: Option<u64>,
    model_bytes: u64,
    vision_bytes: u64,
) -> (u32, &'static str) {
    let base_ctx: u32 = if profile.vram_mb.map(|mb| mb >= 12_288).unwrap_or(false) {
        8192
    } else {
        4096
    };
    let ctx = if agentic_mode {
        base_ctx.max(AGENTIC_MIN_CTX)
    } else {
        base_ctx
    };
    let leftover = available_vram_for_kv_mb(free_vram_mb, model_bytes, vision_bytes);
    let supports_k8v4 = matches!(
        profile.backend,
        hardware::AcceleratorBackend::Cuda { .. } | hardware::AcceleratorBackend::Cpu
    );
    let candidates: &[&'static str] = if supports_k8v4 {
        &["fp16", "fp8", "k8v4"]
    } else {
        &["fp16", "fp8"]
    };
    let kv = if let Some(avail) = leftover {
        candidates
            .iter()
            .copied()
            .find(|cand| estimate_strata_kv_cache_mb(ctx, cand) <= avail)
            .unwrap_or_else(|| *candidates.last().unwrap_or(&"fp8"))
    } else if ctx > 16_384 && supports_k8v4 {
        "k8v4"
    } else {
        "fp8"
    };
    (ctx, kv)
}

#[allow(clippy::too_many_arguments)]
fn launch_selected_model(
    cfg: &mut RuntimeConfig,
    profile: &HardwareProfile,
    installed: &mut Vec<InstalledModel>,
    effective_ngl: u32,
    effective_ctx: u32,
    agentic_mode: bool,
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

            let model_bytes = fs::metadata(&cfg.model_path).map(|m| m.len()).unwrap_or(0);
            let mmproj_bytes = cfg
                .mmproj_path
                .as_ref()
                .filter(|p| p.exists())
                .and_then(|p| fs::metadata(p).ok())
                .map(|m| m.len())
                .unwrap_or(0);
            let free_vram = hardware::probe_free_vram_mb(profile);
            let (llama_ngl, llama_ctx, llama_kv) = resolve_llama_launch_params(
                profile,
                cfg.ctx_size,
                effective_ngl,
                effective_ctx,
                is_compact_8b,
                agentic_mode,
                free_vram,
                model_bytes,
                mmproj_bytes,
            );

            let has_mmproj = cfg
                .mmproj_path
                .as_ref()
                .map(|p| p.exists())
                .unwrap_or(false);
            active_ctx_size.store(llama_ctx, Ordering::Relaxed);
            reset_token_calibration();
            active_is_strata.store(false, Ordering::Relaxed);
            active_has_vision.store(has_mmproj, Ordering::Relaxed);

            println!(
                "[LLM Supervisor] Spawning PrismML llama-server on {} (model: {:?}, agentic={}, free_vram={:?}MiB -> ngl={}, ctx={}, kv={}, vision={})",
                cfg.llm_addr(),
                cfg.model_path,
                agentic_mode,
                free_vram,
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

            let pack_dir = cfg
                .model_path
                .parent()
                .ok_or_else(|| "Invalid Strata model directory".to_string())?;
            let vision_path = pack_dir.join("Inkling-2-Mini-Vision.strata");
            let model_bytes = fs::metadata(&cfg.model_path).map(|m| m.len()).unwrap_or(0);
            let vision_bytes = if vision_path.exists() {
                fs::metadata(&vision_path).map(|m| m.len()).unwrap_or(0)
            } else {
                0
            };
            let free_vram = hardware::probe_free_vram_mb(profile);
            let (strata_ctx, strata_kv) = resolve_strata_launch_params(
                profile,
                agentic_mode,
                free_vram,
                model_bytes,
                vision_bytes,
            );
            active_ctx_size.store(strata_ctx, Ordering::Relaxed);
            reset_token_calibration();
            active_is_strata.store(true, Ordering::Relaxed);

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
                "--kv".to_string(),
                strata_kv.to_string(),
                "--kv-offload".to_string(),
                "auto".to_string(),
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
                "[LLM Supervisor] Spawning Strata Inkling HTTP server on {} (model: {:?}, agentic={}, free_vram={:?}MiB -> ctx={}, kv={})",
                cfg.llm_addr(),
                cfg.model_path,
                agentic_mode,
                free_vram,
                strata_ctx,
                strata_kv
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
fn relaunch_current_model(
    cfg: &mut RuntimeConfig,
    profile: &HardwareProfile,
    installed: &mut Vec<InstalledModel>,
    effective_ngl: u32,
    effective_ctx: u32,
    agentic_mode: bool,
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
        agentic_mode,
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
fn switch_active_model(
    cfg: &mut RuntimeConfig,
    new_path: PathBuf,
    profile: &HardwareProfile,
    installed: &mut Vec<InstalledModel>,
    effective_ngl: u32,
    effective_ctx: u32,
    agentic_mode: bool,
    active_ctx_size: &Arc<AtomicU32>,
    active_is_strata: &Arc<AtomicBool>,
    active_has_vision: &Arc<AtomicBool>,
    llama_child: &Arc<Mutex<Option<Child>>>,
    we_spawned_llama: &Arc<AtomicBool>,
    llm_status: &Arc<Mutex<LlmStatus>>,
    last_server_stderr: &Arc<Mutex<Vec<String>>>,
    event_tx: &Sender<BackendEvent>,
) {
    if let Err(e) = cfg.save_active_model(&new_path) {
        println!("[Config] Warning: could not persist active_model: {e}");
    }
    cfg.model_path = new_path;
    cfg.mmproj_path = None;
    *installed = models::scan_local_models(&cfg.models_dir);

    relaunch_current_model(
        cfg,
        profile,
        installed,
        effective_ngl,
        effective_ctx,
        agentic_mode,
        active_ctx_size,
        active_is_strata,
        active_has_vision,
        llama_child,
        we_spawned_llama,
        llm_status,
        last_server_stderr,
        event_tx,
    );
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
    agentic_mode: Arc<AtomicBool>,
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
    println!(
        "[Hardware] OS={:?} Arch={:?} Backend={} GPU={:?} VRAM={:?}MiB -> ngl={}, ctx={} (KV cache auto-tuned per launch)",
        profile.os,
        profile.arch,
        profile.backend.display_name(),
        profile.gpu_name,
        profile.vram_mb,
        effective_ngl,
        effective_ctx,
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
        if let Ok(props) = http_get_json_resilient(&format!("{llm_base_url}/props"), 3) {
            if let Some(n_ctx) = props
                .get("default_generation_settings")
                .and_then(|d| d.get("n_ctx"))
                .and_then(|v| v.as_u64())
                .filter(|&c| c >= 2048)
            {
                active_ctx_size.store(n_ctx as u32, Ordering::Relaxed);
                println!("[LLM Supervisor] Synced active_ctx_size from server /props: {n_ctx}");
            }
        }
    } else {
        if let Err(err) = launch_selected_model(
            &mut cfg,
            &profile,
            &mut installed,
            effective_ngl,
            effective_ctx,
            agentic_mode.load(Ordering::Relaxed),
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
                                agentic_mode.load(Ordering::Relaxed),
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
                                        agentic_mode.load(Ordering::Relaxed),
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
                        LlmControl::SetAgenticMode(enabled) => {
                            if enabled
                                && we_spawned_llama.load(Ordering::SeqCst)
                                && active_ctx_size.load(Ordering::Relaxed) < AGENTIC_MIN_CTX
                            {
                                println!(
                                    "[LLM Supervisor] Agentic mode enabled -> reloading inference server with >=64k context and VRAM-adaptive KV cache..."
                                );
                                let _ = event_tx.send(BackendEvent::ToolLog(
                                    "Reloading inference server for 64k Agentic context..."
                                        .to_string(),
                                ));
                                relaunch_current_model(
                                    &mut cfg,
                                    &profile,
                                    &mut installed,
                                    effective_ngl,
                                    effective_ctx,
                                    true,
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
                let img_toks = IMAGE_TOKEN_ESTIMATE.load(Ordering::Relaxed) as usize;
                let msg = serde_json::json!({
                    "role": "user",
                    "content": [
                        { "type": "text", "text": prompt_text },
                        { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } }
                    ]
                });
                return (msg, toks, img_toks);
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

pub(crate) fn strip_think_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + "<think>".len()..];
        if let Some(end) = after_start.find("</think>") {
            rest = &after_start[end + "</think>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn extract_reply_content(json: &serde_json::Value) -> String {
    let raw = json
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .unwrap_or("");
    strip_think_blocks(raw)
}

fn estimate_tokens(text: &str) -> usize {
    // Conservative ~3 chars/token + message framing overhead, scaled by overflow calibration.
    let base = (text.len() + 2) / 3 + 8;
    let scale = TEXT_TOKEN_SCALE_PERMILLE
        .load(Ordering::Relaxed)
        .clamp(1000, 3000) as usize;
    base.saturating_mul(scale) / 1000
}

fn estimate_message_tokens(msg: &serde_json::Value) -> usize {
    let image_reserve = IMAGE_TOKEN_ESTIMATE.load(Ordering::Relaxed) as usize;
    let content_toks = match msg.get("content") {
        Some(serde_json::Value::String(s)) => estimate_tokens(s),
        Some(serde_json::Value::Array(parts)) => {
            let mut total = 8usize;
            for part in parts {
                match part.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        let txt = part.get("text").and_then(|t| t.as_str()).unwrap_or("");
                        total += estimate_tokens(txt);
                    }
                    Some("image_url") => {
                        // Fixed multimodal vision budget; never count raw base64 byte length.
                        total += image_reserve;
                    }
                    _ => total += 64,
                }
            }
            total
        }
        _ => 16,
    };
    let tool_call_toks = msg
        .get("tool_calls")
        .map(|tc| estimate_tokens(&tc.to_string()) + 16)
        .unwrap_or(0);
    content_toks + tool_call_toks
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ContextOverflow {
    prompt_tokens: Option<usize>,
    ctx: Option<usize>,
}

fn scan_digits_after(low: &str, patterns: &[&str]) -> Option<usize> {
    for pat in patterns {
        if let Some(pos) = low.find(pat) {
            let rest = &low[pos + pat.len()..];
            let trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '"');
            let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                if let Ok(val) = digits.parse::<usize>() {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn parse_context_overflow(body: &str) -> Option<ContextOverflow> {
    let low = body.to_ascii_lowercase();
    if !low.contains("context") {
        return None;
    }
    const MARKERS: &[&str] = &[
        "exceed",
        "no room",
        "too long",
        "context size",
        "context length",
        "context window",
    ];
    if !MARKERS.iter().any(|m| low.contains(m)) {
        return None;
    }
    let prompt_tokens = scan_digits_after(
        &low,
        &[
            "prompt (",
            "prompt(",
            "\"n_prompt_tokens\":",
            "n_prompt_tokens:",
            "n_prompt_tokens=",
        ],
    );
    let ctx = scan_digits_after(
        &low,
        &[
            "context (",
            "context(",
            "\"n_ctx\":",
            "n_ctx:",
            "n_ctx=",
        ],
    );
    Some(ContextOverflow { prompt_tokens, ctx })
}

fn calibrated_text_scale(current: u32, estimated: usize, actual: usize) -> u32 {
    if estimated == 0 {
        return (current.saturating_mul(135) / 100).clamp(current, 3000);
    }
    let scaled = (current as u64)
        .saturating_mul(actual as u64)
        .saturating_mul(11)
        / (estimated as u64).saturating_mul(10);
    (scaled as u32).max(current).min(3000)
}

fn calibrated_image_estimate(current: u32, estimated_total: usize, actual: usize) -> u32 {
    let delta = actual.saturating_sub(estimated_total).saturating_mul(11) / 10;
    let next = (current as usize).saturating_add(delta);
    (next.min(16_384) as u32).max(current)
}

fn messages_contain_image(msgs: &[serde_json::Value]) -> bool {
    msgs.iter().any(|msg| {
        msg.get("content")
            .and_then(|c| c.as_array())
            .map(|parts| {
                parts.iter().any(|part| {
                    part.get("type").and_then(|t| t.as_str()) == Some("image_url")
                })
            })
            .unwrap_or(false)
    })
}

fn apply_overflow_calibration(
    msgs: &[serde_json::Value],
    ov: &ContextOverflow,
    estimated_total: usize,
) {
    if let Some(actual) = ov.prompt_tokens {
        if messages_contain_image(msgs) {
            let cur = IMAGE_TOKEN_ESTIMATE.load(Ordering::Relaxed);
            let next = calibrated_image_estimate(cur, estimated_total, actual);
            IMAGE_TOKEN_ESTIMATE.store(next, Ordering::Relaxed);
            println!(
                "[LLM] Context overflow calibration: image estimate {cur} -> {next} (estimated={estimated_total}, actual={actual})"
            );
        } else {
            let cur = TEXT_TOKEN_SCALE_PERMILLE.load(Ordering::Relaxed);
            let next = calibrated_text_scale(cur, estimated_total, actual);
            TEXT_TOKEN_SCALE_PERMILLE.store(next, Ordering::Relaxed);
            println!(
                "[LLM] Context overflow calibration: text scale {cur} -> {next} permille (estimated={estimated_total}, actual={actual})"
            );
        }
    } else {
        let cur = TEXT_TOKEN_SCALE_PERMILLE.load(Ordering::Relaxed);
        let next = (cur.saturating_mul(135) / 100).max(cur).min(3000);
        TEXT_TOKEN_SCALE_PERMILLE.store(next, Ordering::Relaxed);
        println!("[LLM] Context overflow calibration: bumped text scale {cur} -> {next} permille");
    }
}

fn sync_ctx_limit_from_overflow(active_ctx_size: &AtomicU32, ov: &ContextOverflow) {
    if let Some(server_ctx) = ov.ctx {
        if server_ctx >= 2048 {
            let prev = active_ctx_size.fetch_min(server_ctx as u32, Ordering::Relaxed);
            if prev > server_ctx as u32 {
                println!(
                    "[LLM] Synced context ceiling from overflow error: {prev} -> {server_ctx}"
                );
            }
        }
    }
}

fn text_only_user_message(user_text: &str, note: &str) -> serde_json::Value {
    serde_json::json!({
        "role": "user",
        "content": format!("{user_text}\n\n{note}"),
    })
}

fn truncate_str_chars(s: &str, max_chars: usize) -> String {
    let mut iter = s.char_indices();
    if let Some((byte_idx, _)) = iter.nth(max_chars) {
        format!(
            "{}\n...[truncated to fit the model's context window]",
            &s[..byte_idx]
        )
    } else {
        s.to_string()
    }
}

fn truncate_user_message_to_chars(msg: &serde_json::Value, max_chars: usize) -> serde_json::Value {
    let mut cloned = msg.clone();
    match cloned.get_mut("content") {
        Some(serde_json::Value::String(s)) => {
            *s = truncate_str_chars(s, max_chars);
        }
        Some(serde_json::Value::Array(parts)) => {
            if let Some(slot) = parts
                .iter_mut()
                .find(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"))
                .and_then(|p| p.get_mut("text"))
            {
                if let Some(s) = slot.as_str() {
                    *slot = serde_json::Value::String(truncate_str_chars(s, max_chars));
                }
            }
        }
        _ => {}
    }
    cloned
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

fn looks_like_unfinished_tool_intent(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 600 {
        return false;
    }
    if trimmed.ends_with(':') {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    const INTENT_PHRASES: &[&str] = &[
        "let me verify",
        "let me check",
        "let me inspect",
        "let me read",
        "let me write",
        "let me create",
        "let me edit",
        "let me update",
        "let me fix",
        "let me run",
        "let me test",
        "let me do a final review",
        "let me now ",
        "i will now write",
        "i'll now write",
        "next, i'll write",
        "next, let me",
    ];
    INTENT_PHRASES.iter().any(|p| low.contains(p))
}

fn append_progress_to_user_message(
    base_user_msg: &serde_json::Value,
    progress_note: &str,
) -> serde_json::Value {
    let mut cloned = base_user_msg.clone();
    match cloned.get_mut("content") {
        Some(serde_json::Value::String(s)) => {
            s.push_str("\n\n");
            s.push_str(progress_note);
        }
        Some(serde_json::Value::Array(parts)) => {
            if let Some(first_text) = parts
                .iter_mut()
                .find(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"))
                .and_then(|p| p.get_mut("text"))
                .and_then(|t| t.as_str().map(|s| s.to_string()))
            {
                if let Some(text_slot) = parts
                    .iter_mut()
                    .find(|p| p.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .and_then(|p| p.get_mut("text"))
                {
                    *text_slot = serde_json::Value::String(format!(
                        "{first_text}\n\n{progress_note}"
                    ));
                }
            } else {
                parts.push(serde_json::json!({
                    "type": "text",
                    "text": progress_note,
                }));
            }
        }
        _ => {
            cloned["content"] = serde_json::Value::String(progress_note.to_string());
        }
    }
    cloned
}

fn build_compaction_progress_note(executed_tool_logs: &[String]) -> String {
    let recent_logs: Vec<&str> = executed_tool_logs
        .iter()
        .rev()
        .take(24)
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let summary_body = if recent_logs.is_empty() {
        "- (no workspace tools completed yet)".to_string()
    } else {
        format!("- {}", recent_logs.join("\n- "))
    };
    format!(
        "[Earlier tool rounds were compacted to preserve context headroom. Completed workspace actions so far:\n{summary_body}\nContinue with remaining steps; call read_file if you need to inspect any file.]"
    )
}

fn force_compact_working_messages(
    working_messages: &mut Vec<serde_json::Value>,
    base_user_msg: &serde_json::Value,
    executed_tool_logs: &[String],
) {
    if working_messages.is_empty() {
        return;
    }
    let progress_note = build_compaction_progress_note(executed_tool_logs);
    let system_msg = working_messages[0].clone();
    *working_messages = vec![
        system_msg,
        append_progress_to_user_message(base_user_msg, &progress_note),
    ];
}

fn clip_str_head_tail(s: &str, max_chars: usize, notice: &str) -> String {
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s.to_string();
    }
    let head_chars = (max_chars.saturating_mul(65)) / 100;
    let tail_chars = max_chars.saturating_sub(head_chars);
    let head_end = s
        .char_indices()
        .nth(head_chars)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let tail_start = if tail_chars == 0 {
        s.len()
    } else {
        s.char_indices()
            .nth(total_chars.saturating_sub(tail_chars))
            .map(|(i, _)| i)
            .unwrap_or(0)
    };
    if tail_start <= head_end {
        return s.to_string();
    }
    format!("{}{}{}", &s[..head_end], notice, &s[tail_start..])
}

fn truncate_tool_output_for_ctx(output: &str, ctx_limit: usize) -> String {
    let max_chars = ((ctx_limit.saturating_mul(3)) / 4).clamp(2_000, 32_000);
    clip_str_head_tail(
        output,
        max_chars,
        "\n...[output clipped to fit active context window]...\n",
    )
}

fn compact_working_messages_if_needed(
    working_messages: &mut Vec<serde_json::Value>,
    base_user_msg: &serde_json::Value,
    executed_tool_logs: &[String],
    ctx_limit: usize,
    estimate_fn: impl Fn(&[serde_json::Value]) -> usize,
) -> bool {
    let target_budget = (ctx_limit.saturating_mul(65)) / 100;
    let current_est = estimate_fn(working_messages);
    if working_messages.len() <= 2 || current_est <= target_budget {
        return false;
    }

    let n = working_messages.len();
    let progress_note = build_compaction_progress_note(executed_tool_logs);
    let pinned_header = vec![
        working_messages[0].clone(),
        append_progress_to_user_message(base_user_msg, &progress_note),
    ];

    // 1. Slide window forward across assistant-turn boundaries (keeping as many recent turns as fit)
    let turn_starts: Vec<usize> = (3..n)
        .filter(|&idx| {
            working_messages[idx]
                .get("role")
                .and_then(|r| r.as_str())
                == Some("assistant")
        })
        .collect();

    for &tail_start in &turn_starts {
        let mut candidate = Vec::with_capacity(pinned_header.len() + n.saturating_sub(tail_start));
        candidate.extend(pinned_header.iter().cloned());
        candidate.extend(working_messages[tail_start..].iter().cloned());
        if estimate_fn(&candidate) <= target_budget {
            *working_messages = candidate;
            return true;
        }
    }

    // 2. Single-turn oversized tool output fallback: clip only `tool` role outputs in the latest turn
    if let Some(last_asst_idx) = (2..n).rev().find(|&idx| {
        working_messages[idx]
            .get("role")
            .and_then(|r| r.as_str())
            == Some("assistant")
    }) {
        let mut tail_msgs: Vec<serde_json::Value> = working_messages[last_asst_idx..].to_vec();
        let tool_indices: Vec<usize> = tail_msgs
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                if m.get("role").and_then(|r| r.as_str()) == Some("tool") {
                    Some(i)
                } else {
                    None
                }
            })
            .collect();
        if !tool_indices.is_empty() {
            let mut non_tool_prefix = pinned_header.clone();
            non_tool_prefix.push(tail_msgs[0].clone());
            let non_tool_tokens = estimate_fn(&non_tool_prefix);
            let remaining_tokens = target_budget.saturating_sub(non_tool_tokens);
            let per_tool_chars = ((remaining_tokens * 2) / tool_indices.len()).max(512);
            for idx in tool_indices {
                if let Some(serde_json::Value::String(content)) = tail_msgs[idx].get("content") {
                    let clipped = clip_str_head_tail(
                        content,
                        per_tool_chars,
                        "\n...[tool output trimmed by sliding context window]...\n",
                    );
                    tail_msgs[idx]["content"] = serde_json::Value::String(clipped);
                }
            }
            let mut candidate = Vec::with_capacity(pinned_header.len() + tail_msgs.len());
            candidate.extend(pinned_header.iter().cloned());
            candidate.extend(tail_msgs);
            if estimate_fn(&candidate) <= target_budget || estimate_fn(&candidate) < current_est {
                *working_messages = candidate;
                return true;
            }
        }
    }

    // 3. Final fallback: keep pinned system + base user with progress summary
    if pinned_header.len() < n || estimate_fn(&pinned_header) < current_est {
        *working_messages = pinned_header;
        return true;
    }

    false
}

fn push_user_nudge_with_alternation(
    working_messages: &mut Vec<serde_json::Value>,
    assistant_placeholder: &str,
    user_nudge: &str,
) {
    let ends_with_user = working_messages
        .last()
        .and_then(|m| m.get("role"))
        .and_then(|r| r.as_str())
        == Some("user");
    if ends_with_user {
        working_messages.push(serde_json::json!({
            "role": "assistant",
            "content": assistant_placeholder,
        }));
    }
    working_messages.push(serde_json::json!({
        "role": "user",
        "content": user_nudge,
    }));
}

enum CompletionError {
    Status(u16, String),
    Json(String),
    Request(String),
}

fn compact_http_error_body(raw: String) -> String {
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > 300 {
        let clipped: String = single_line.chars().take(297).collect();
        format!("{clipped}...")
    } else {
        single_line
    }
}

fn compute_think_budget(max_tokens: u32) -> u32 {
    let reserve_for_output = (max_tokens / 2)
        .max(256)
        .min(max_tokens.saturating_sub(64));
    let max_think = max_tokens.saturating_sub(reserve_for_output).max(64);
    (max_tokens / 4).clamp(256, 2048).min(max_think)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuplicateAction {
    Allow,
    BlockOnce,
    StopLoop,
}

#[derive(Default)]
struct DuplicateToolTracker {
    counts: std::collections::HashMap<(String, String), usize>,
}

impl DuplicateToolTracker {
    fn normalize_key(name: &str, args: &serde_json::Value) -> (String, String) {
        if name == "run_command" {
            let cmd = tool_calling::first_str_arg(args, &["command", "cmd"])
                .map(str::trim)
                .unwrap_or("");
            return (name.to_string(), cmd.to_string());
        }
        (name.to_string(), args.to_string())
    }

    fn is_non_mutating(name: &str) -> bool {
        matches!(name, "run_command" | "list_files" | "read_file")
    }

    fn record_call(&mut self, name: &str, args: &serde_json::Value) -> DuplicateAction {
        if !Self::is_non_mutating(name) {
            return DuplicateAction::Allow;
        }
        let key = Self::normalize_key(name, args);
        let entry = self.counts.entry(key).or_insert(0);
        *entry += 1;
        match *entry {
            1 => DuplicateAction::Allow,
            2 => DuplicateAction::BlockOnce,
            _ => DuplicateAction::StopLoop,
        }
    }

    fn on_workspace_mutated(&mut self) {
        self.counts.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingConfig {
    Off,
    OffMinimal,
    Effort(&'static str),
    EnabledDefault,
}

fn build_completion_payload(
    model_name: &str,
    messages: &[serde_json::Value],
    max_tokens: u32,
    thinking: ThinkingConfig,
    is_strata: bool,
    tools: Option<&[serde_json::Value]>,
) -> serde_json::Value {
    let temperature = match thinking {
        ThinkingConfig::Off | ThinkingConfig::OffMinimal => 0.7,
        ThinkingConfig::Effort(_) | ThinkingConfig::EnabledDefault => 0.2,
    };
    let mut payload = serde_json::json!({
        "model": model_name,
        "messages": messages,
        "temperature": temperature,
        "max_tokens": max_tokens
    });

    if let Some(obj) = payload.as_object_mut() {
        if let Some(t) = tools.filter(|arr| !arr.is_empty()) {
            obj.insert("tools".to_string(), serde_json::json!(t));
            obj.insert("tool_choice".to_string(), serde_json::json!("auto"));
        }
        match thinking {
            ThinkingConfig::Off => {
                obj.insert("enable_thinking".to_string(), serde_json::json!(false));
                obj.insert("reasoning_budget_tokens".to_string(), serde_json::json!(0));
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({ "enable_thinking": false }),
                );
            }
            ThinkingConfig::OffMinimal => {
                obj.insert("enable_thinking".to_string(), serde_json::json!(false));
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({ "enable_thinking": false }),
                );
            }
            ThinkingConfig::Effort(effort) => {
                obj.insert("enable_thinking".to_string(), serde_json::json!(true));
                obj.insert("reasoning_effort".to_string(), serde_json::json!(effort));
                obj.insert("presence_penalty".to_string(), serde_json::json!(0.15));
                if !is_strata {
                    let think_budget = compute_think_budget(max_tokens);
                    obj.insert(
                        "reasoning_budget_tokens".to_string(),
                        serde_json::json!(think_budget),
                    );
                    obj.insert(
                        "reasoning_budget_message".to_string(),
                        serde_json::json!(
                            "\nConclude reasoning now and output the tool call or final answer.\n"
                        ),
                    );
                }
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({
                        "enable_thinking": true,
                        "reasoning_effort": effort
                    }),
                );
            }
            ThinkingConfig::EnabledDefault => {
                obj.insert("enable_thinking".to_string(), serde_json::json!(true));
                obj.insert("presence_penalty".to_string(), serde_json::json!(0.15));
                if !is_strata {
                    let think_budget = compute_think_budget(max_tokens);
                    obj.insert(
                        "reasoning_budget_tokens".to_string(),
                        serde_json::json!(think_budget),
                    );
                    obj.insert(
                        "reasoning_budget_message".to_string(),
                        serde_json::json!(
                            "\nConclude reasoning now and output the tool call or final answer.\n"
                        ),
                    );
                }
                obj.insert(
                    "chat_template_kwargs".to_string(),
                    serde_json::json!({ "enable_thinking": true }),
                );
            }
        }
    }

    payload
}

fn request_timeout_for_thinking(thinking: ThinkingConfig) -> Option<Duration> {
    match thinking {
        ThinkingConfig::Off | ThinkingConfig::OffMinimal => Some(Duration::from_secs(180)),
        ThinkingConfig::Effort(_) | ThinkingConfig::EnabledDefault => None,
    }
}

fn send_completion_request(
    chat_url: &str,
    model_name: &str,
    messages: &[serde_json::Value],
    max_tokens: u32,
    thinking: ThinkingConfig,
    is_strata: bool,
    tools: Option<&[serde_json::Value]>,
) -> Result<serde_json::Value, CompletionError> {
    let payload =
        build_completion_payload(model_name, messages, max_tokens, thinking, is_strata, tools);

    let mut req = ureq::post(chat_url);
    if let Some(dur) = request_timeout_for_thinking(thinking) {
        req = req.timeout(dur);
    }

    let res = req
        .send_json(&payload)
        .map_err(|e| match e {
            ureq::Error::Status(code, resp) => {
                let body = compact_http_error_body(resp.into_string().unwrap_or_default());
                if !body.is_empty() {
                    println!("[LLM] HTTP {code} error body: {body}");
                }
                CompletionError::Status(code, body)
            }
            other => CompletionError::Request(other.to_string()),
        })?;

    res.into_json::<serde_json::Value>()
        .map_err(|e| CompletionError::Json(e.to_string()))
}

fn should_retry_thinking_fallback(err: &CompletionError, allow_400_effort_fallback: bool) -> bool {
    match err {
        CompletionError::Status(500, _) => true,
        CompletionError::Status(400, body) => {
            allow_400_effort_fallback && parse_context_overflow(body).is_none()
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn send_completion_for_mode(
    chat_url: &str,
    model_name: &str,
    messages: &[serde_json::Value],
    max_tokens: u32,
    is_agentic: bool,
    is_strata: bool,
    allow_400_effort_fallback: bool,
    tools: Option<&[serde_json::Value]>,
) -> Result<serde_json::Value, CompletionError> {
    let candidates: &[ThinkingConfig] = if is_agentic {
        &[
            ThinkingConfig::Effort("xhigh"),
            ThinkingConfig::Effort("high"),
            ThinkingConfig::EnabledDefault,
        ]
    } else {
        &[ThinkingConfig::Off, ThinkingConfig::OffMinimal]
    };

    let mut last_err = None;
    for (idx, &cfg) in candidates.iter().enumerate() {
        match send_completion_request(
            chat_url,
            model_name,
            messages,
            max_tokens,
            cfg,
            is_strata,
            tools,
        ) {
            Ok(json) => return Ok(json),
            Err(err) => {
                let has_next = idx + 1 < candidates.len();
                if has_next && should_retry_thinking_fallback(&err, allow_400_effort_fallback) {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| CompletionError::Request("No completion attempts executed".to_string())))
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
    agentic_mode: &Arc<AtomicBool>,
    cancel_requested: &AtomicBool,
    agentic_runtime: &Arc<AgenticRuntime>,
    event_tx: &Sender<BackendEvent>,
    audio: &Arc<AudioEngine>,
) {
    let _ = event_tx.send(BackendEvent::AssistantState {
        phase: "thinking".to_string(),
        emotion: CompanionEmotion::Thinking,
    });

    let is_agentic = agentic_mode.load(Ordering::Relaxed);
    let is_strata = active_is_strata.load(Ordering::Relaxed);
    let system_prompt = active_system_prompt(is_agentic);
    let tools_schema = if is_agentic {
        Some(tool_calling::agentic_tools_schema())
    } else {
        None
    };
    let tool_reserve = tools_schema
        .as_ref()
        .map(|s| estimate_tokens(&serde_json::Value::Array(s.clone()).to_string()) + 64)
        .unwrap_or(0);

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

    let live_ctx_limit = || (active_ctx_size.load(Ordering::Relaxed).max(2048)) as usize;
    let live_reply_cap = |cur_ctx: usize| -> u32 {
        let max_cap = if is_agentic {
            if is_strata {
                cfg_max_tokens.max(4096)
            } else {
                cur_ctx as u32
            }
        } else if is_strata {
            cfg_max_tokens.min(1024)
        } else {
            cfg_max_tokens
        };
        max_cap.min((cur_ctx / 2) as u32).max(256)
    };

    let estimate_turn_tokens = |msgs: &[serde_json::Value]| -> usize {
        let msg_toks: usize = msgs.iter().map(estimate_message_tokens).sum();
        msg_toks + tool_reserve + 256
    };
    let compute_reply_tokens = |msgs: &[serde_json::Value]| -> u32 {
        let cur_ctx = live_ctx_limit();
        if is_agentic {
            let used = estimate_turn_tokens(msgs);
            let avail = cur_ctx.saturating_sub(used);
            let max_cap = if is_strata {
                cfg_max_tokens.max(4096)
            } else {
                cur_ctx as u32
            };
            (max_cap as usize).min(avail).max(512) as u32
        } else {
            live_reply_cap(cur_ctx)
        }
    };

    let build_messages = |hist: &[serde_json::Value],
                          u_msg: &serde_json::Value,
                          _u_tokens: usize,
                          _img_res: usize,
                          extra_sys: Option<&str>|
     -> (Vec<serde_json::Value>, usize) {
        let mut full_system = system_prompt.to_string();
        if is_agentic {
            full_system.push_str(&format!(
                "\n\n{}\nACTIVE WORKSPACE FOLDER: {}",
                agentic_os_shell_hint(),
                agentic_runtime.workspace_display()
            ));
        }
        if let Some(extra) = extra_sys {
            full_system.push_str("\n\n");
            full_system.push_str(extra);
        }
        let cur_ctx = live_ctx_limit();
        let base_reply = live_reply_cap(cur_ctx);
        let reply_reserve = if is_agentic {
            (base_reply as usize).min(cur_ctx / 4)
        } else {
            base_reply as usize
        };
        let fixed_tokens =
            estimate_tokens(&full_system) + estimate_message_tokens(u_msg) + tool_reserve + 128;
        let history_budget = cur_ctx.saturating_sub(reply_reserve + fixed_tokens);
        let trimmed_history = trim_history_to_budget(hist, history_budget);
        let trimmed_len = trimmed_history.len();

        let mut msgs = Vec::with_capacity(trimmed_len + 2);
        msgs.push(serde_json::json!({
            "role": "system",
            "content": full_system
        }));
        msgs.extend(trimmed_history);
        msgs.push(u_msg.clone());
        (msgs, trimmed_len)
    };

    let (mut working_messages, trimmed_len) =
        build_messages(history, &user_msg, user_tokens, image_reserve, None);

    let model_name = active_model_label
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "default".to_string());

    let chat_url = format!("{llm_base_url}/v1/chat/completions");
    let mut gen_started = Instant::now();
    let first_attempt = send_completion_for_mode(
        &chat_url,
        &model_name,
        &working_messages,
        compute_reply_tokens(&working_messages),
        is_agentic,
        is_strata,
        trimmed_len == 0 && history.is_empty(),
        tools_schema.as_deref(),
    );

    // Auto-recover if prompt + history still hit context overflow (HTTP 400)
    let mut result = first_attempt;
    for attempt in 1..=3 {
        let Err(CompletionError::Status(400, ref body)) = result else {
            break;
        };
        if let Some(ov) = parse_context_overflow(body) {
            let est = estimate_turn_tokens(&working_messages);
            apply_overflow_calibration(&working_messages, &ov, est);
            sync_ctx_limit_from_overflow(active_ctx_size, &ov);
            match attempt {
                1 => {}
                2 => {
                    println!(
                        "[LLM] Prompt exceeded context window; clearing conversation history and retrying."
                    );
                    history.clear();
                }
                _ => {
                    if messages_contain_image(std::slice::from_ref(&user_msg)) {
                        println!(
                            "[LLM] Prompt exceeded context window with screenshot; omitting screenshot and retrying."
                        );
                        user_msg = text_only_user_message(
                            user_text,
                            "[Screenshot omitted: it did not fit in the model's context window.]",
                        );
                        image_reserve = 0;
                    } else {
                        println!(
                            "[LLM] Prompt exceeded context window; truncating user input and retrying."
                        );
                        let allowed_tokens = live_ctx_limit().saturating_sub(
                            estimate_tokens(system_prompt) + tool_reserve + 512 + 256,
                        );
                        let scale = TEXT_TOKEN_SCALE_PERMILLE
                            .load(Ordering::Relaxed)
                            .clamp(1000, 3000) as usize;
                        let max_chars =
                            allowed_tokens.saturating_mul(3).saturating_mul(1000) / scale;
                        user_msg = truncate_user_message_to_chars(&user_msg, max_chars);
                    }
                }
            }
            let (rebuilt, _) =
                build_messages(history, &user_msg, user_tokens, image_reserve, None);
            working_messages = rebuilt;
            let retry_cap = if is_agentic {
                compute_reply_tokens(&working_messages).min(4096)
            } else {
                compute_reply_tokens(&working_messages).min(512)
            };
            gen_started = Instant::now();
            result = send_completion_for_mode(
                &chat_url,
                &model_name,
                &working_messages,
                retry_cap,
                is_agentic,
                is_strata,
                true,
                tools_schema.as_deref(),
            );
        } else if attempt == 1 && (trimmed_len > 0 || !history.is_empty()) {
            println!("[LLM] Prompt rejected (HTTP 400); pruning older history and retrying.");
            history.clear();
            let (minimal_messages, _) =
                build_messages(history, &user_msg, user_tokens, image_reserve, None);
            working_messages = minimal_messages;
            let retry_cap = if is_agentic {
                compute_reply_tokens(&working_messages).min(4096)
            } else {
                compute_reply_tokens(&working_messages).min(512)
            };
            result = send_completion_for_mode(
                &chat_url,
                &model_name,
                &working_messages,
                retry_cap,
                is_agentic,
                is_strata,
                true,
                tools_schema.as_deref(),
            );
            break;
        } else {
            break;
        }
    }

    if cancel_requested.load(Ordering::Relaxed) {
        let _ = event_tx.send(BackendEvent::AssistantState {
            phase: "idle".to_string(),
            emotion: CompanionEmotion::Idle,
        });
        return;
    }

    // Pass 2: Agentic screen-capture interception & anti-stalling retry (max 1 hop)
    if let Ok(ref json) = result {
        let initial_calls = if is_agentic {
            tool_calling::extract_tool_calls(json)
        } else {
            Vec::new()
        };
        let pass1_reply = extract_reply_content(json);
        if initial_calls.is_empty()
            && !screen_captured
            && needs_screen_capture_retry(&pass1_reply)
        {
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
            working_messages = retry_messages;
            gen_started = Instant::now();
            let retry_attempt = send_completion_for_mode(
                &chat_url,
                &model_name,
                &working_messages,
                compute_reply_tokens(&working_messages),
                is_agentic,
                is_strata,
                retry_trimmed == 0 && history.is_empty(),
                tools_schema.as_deref(),
            );
            result = retry_attempt;
            for attempt in 1..=3 {
                let Err(CompletionError::Status(400, ref body)) = result else {
                    break;
                };
                if let Some(ov) = parse_context_overflow(body) {
                    let est = estimate_turn_tokens(&working_messages);
                    apply_overflow_calibration(&working_messages, &ov, est);
                    sync_ctx_limit_from_overflow(active_ctx_size, &ov);
                    match attempt {
                        1 => {}
                        2 => {
                            println!("[LLM] Retry exceeded context window; pruning history.");
                            history.clear();
                        }
                        _ => {
                            if messages_contain_image(std::slice::from_ref(&user_msg)) {
                                println!(
                                    "[LLM] Retry exceeded context window with screenshot; omitting screenshot and retrying."
                                );
                                user_msg = text_only_user_message(
                                    user_text,
                                    "[Screenshot omitted: it did not fit in the model's context window.]",
                                );
                                image_reserve = 0;
                            } else {
                                println!(
                                    "[LLM] Retry exceeded context window; truncating user input and retrying."
                                );
                                let allowed_tokens = live_ctx_limit().saturating_sub(
                                    estimate_tokens(system_prompt) + tool_reserve + 512 + 256,
                                );
                                let scale = TEXT_TOKEN_SCALE_PERMILLE
                                    .load(Ordering::Relaxed)
                                    .clamp(1000, 3000)
                                    as usize;
                                let max_chars =
                                    allowed_tokens.saturating_mul(3).saturating_mul(1000) / scale;
                                user_msg = truncate_user_message_to_chars(&user_msg, max_chars);
                            }
                        }
                    }
                    let (rebuilt_retry, _) = build_messages(
                        history,
                        &user_msg,
                        user_tokens,
                        image_reserve,
                        Some(RETRY_SYS),
                    );
                    working_messages = rebuilt_retry;
                    let retry_cap = if is_agentic {
                        compute_reply_tokens(&working_messages).min(4096)
                    } else {
                        compute_reply_tokens(&working_messages).min(512)
                    };
                    gen_started = Instant::now();
                    result = send_completion_for_mode(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        retry_cap,
                        is_agentic,
                        is_strata,
                        true,
                        tools_schema.as_deref(),
                    );
                } else if attempt == 1 && (retry_trimmed > 0 || !history.is_empty()) {
                    println!("[LLM] Retry rejected (HTTP 400); pruning history.");
                    history.clear();
                    let (minimal_retry, _) = build_messages(
                        history,
                        &user_msg,
                        user_tokens,
                        image_reserve,
                        Some(RETRY_SYS),
                    );
                    working_messages = minimal_retry;
                    let retry_cap = if is_agentic {
                        compute_reply_tokens(&working_messages).min(4096)
                    } else {
                        compute_reply_tokens(&working_messages).min(512)
                    };
                    result = send_completion_for_mode(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        retry_cap,
                        is_agentic,
                        is_strata,
                        true,
                        tools_schema.as_deref(),
                    );
                    break;
                } else {
                    break;
                }
            }
        }
    }

    // Pass 3: Agentic tool-calling loop with human verification for commands & deletions
    let mut executed_tool_logs: Vec<String> = Vec::new();
    if is_agentic {
        const MAX_AGENTIC_TOOL_ROUNDS: usize = 36;
        let mut length_retries = 0usize;
        let mut unfinished_nudges = 0usize;
        let mut overflow_recoveries = 0usize;
        let mut last_error_sig: Option<(String, String, String)> = None;
        let mut identical_error_repeats = 0usize;
        let mut dup_tracker = DuplicateToolTracker::default();
        for _round in 0..MAX_AGENTIC_TOOL_ROUNDS {
            if cancel_requested.load(Ordering::Relaxed) {
                break;
            }
            if let Err(CompletionError::Status(400, ref body)) = result {
                if let Some(ov) = parse_context_overflow(body) {
                    if overflow_recoveries < 3 {
                        overflow_recoveries += 1;
                        let est = estimate_turn_tokens(&working_messages);
                        apply_overflow_calibration(&working_messages, &ov, est);
                        sync_ctx_limit_from_overflow(active_ctx_size, &ov);
                        force_compact_working_messages(
                            &mut working_messages,
                            &user_msg,
                            &executed_tool_logs,
                        );
                        if overflow_recoveries >= 2
                            && messages_contain_image(std::slice::from_ref(&user_msg))
                        {
                            user_msg = text_only_user_message(
                                user_text,
                                "[Screenshot omitted: it did not fit in the model's context window.]",
                            );
                            force_compact_working_messages(
                                &mut working_messages,
                                &user_msg,
                                &executed_tool_logs,
                            );
                        }
                        let _ = event_tx.send(BackendEvent::ToolLog(
                            "Context window full; compacted earlier steps and retrying...".to_string(),
                        ));
                        let _ = event_tx.send(BackendEvent::AssistantState {
                            phase: "thinking".to_string(),
                            emotion: CompanionEmotion::Thinking,
                        });
                        gen_started = Instant::now();
                        result = send_completion_for_mode(
                            &chat_url,
                            &model_name,
                            &working_messages,
                            compute_reply_tokens(&working_messages),
                            is_agentic,
                            is_strata,
                            true,
                            tools_schema.as_deref(),
                        );
                        continue;
                    }
                }
            }
            let Ok(ref json) = result else {
                break;
            };
            let calls = tool_calling::extract_tool_calls(json);
            if calls.is_empty() {
                let finish_reason = json
                    .get("choices")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("finish_reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let clean_text = tool_calling::strip_tool_call_tags(&strip_capture_screen_tokens(
                    &extract_reply_content(json),
                ));
                let empty_text = clean_text.is_empty();
                if empty_text && finish_reason == "length" && length_retries < 2 {
                    length_retries += 1;
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Model reached token limit while reasoning; retrying with concise thinking..."
                            .to_string(),
                    ));
                    if compact_working_messages_if_needed(
                        &mut working_messages,
                        &user_msg,
                        &executed_tool_logs,
                        live_ctx_limit(),
                        estimate_turn_tokens,
                    ) {
                        let _ = event_tx.send(BackendEvent::ToolLog(
                            "Compacted earlier tool rounds to preserve context headroom."
                                .to_string(),
                        ));
                    }
                    push_user_nudge_with_alternation(
                        &mut working_messages,
                        "(previous turn hit token limit)",
                        "Please keep reasoning brief and immediately call write_file / list_files tools or provide your final answer.",
                    );
                    let _ = event_tx.send(BackendEvent::AssistantState {
                        phase: "thinking".to_string(),
                        emotion: CompanionEmotion::Thinking,
                    });
                    gen_started = Instant::now();
                    result = send_completion_request(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        compute_reply_tokens(&working_messages),
                        ThinkingConfig::Effort("medium"),
                        is_strata,
                        tools_schema.as_deref(),
                    )
                    .or_else(|err| {
                        if should_retry_thinking_fallback(&err, true) {
                            send_completion_request(
                                &chat_url,
                                &model_name,
                                &working_messages,
                                compute_reply_tokens(&working_messages),
                                ThinkingConfig::EnabledDefault,
                                is_strata,
                                tools_schema.as_deref(),
                            )
                        } else {
                            Err(err)
                        }
                    });
                    continue;
                }
                if !empty_text
                    && looks_like_unfinished_tool_intent(&clean_text)
                    && unfinished_nudges < 3
                {
                    unfinished_nudges += 1;
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Model paused mid-task; continuing agentic loop...".to_string(),
                    ));
                    working_messages.push(serde_json::json!({
                        "role": "assistant",
                        "content": clean_text,
                    }));
                    if compact_working_messages_if_needed(
                        &mut working_messages,
                        &user_msg,
                        &executed_tool_logs,
                        live_ctx_limit(),
                        estimate_turn_tokens,
                    ) {
                        let _ = event_tx.send(BackendEvent::ToolLog(
                            "Compacted earlier tool rounds to preserve context headroom."
                                .to_string(),
                        ));
                    }
                    push_user_nudge_with_alternation(
                        &mut working_messages,
                        "(continuing task)",
                        "Execute the next tool call directly now instead of narrating it. If all files are already finished and verified, provide your final summary.",
                    );
                    let _ = event_tx.send(BackendEvent::AssistantState {
                        phase: "thinking".to_string(),
                        emotion: CompanionEmotion::Thinking,
                    });
                    gen_started = Instant::now();
                    result = send_completion_for_mode(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        compute_reply_tokens(&working_messages),
                        is_agentic,
                        is_strata,
                        true,
                        tools_schema.as_deref(),
                    );
                    continue;
                }
                break;
            }

            let has_truncated_call = calls.iter().any(|c| c.parse_error.is_some());
            if has_truncated_call {
                let _ = event_tx.send(BackendEvent::ToolLog(
                    "Tool call exceeded single-turn output limit; retrying with modular files..."
                        .to_string(),
                ));
                if compact_working_messages_if_needed(
                    &mut working_messages,
                    &user_msg,
                    &executed_tool_logs,
                    live_ctx_limit(),
                    estimate_turn_tokens,
                ) {
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Compacted earlier tool rounds to preserve context headroom."
                            .to_string(),
                    ));
                }
                push_user_nudge_with_alternation(
                    &mut working_messages,
                    "(previous tool call was truncated before completion)",
                    "Your previous tool call was truncated before finishing its arguments. Split the solution into smaller modular files (for example: index.html, styles.css, and script.js) and write one concise complete file per tool call.",
                );
            } else {
                let assistant_text = extract_reply_content(json);
                working_messages.push(tool_calling::build_compact_assistant_tool_call_message(
                    &assistant_text,
                    &calls,
                ));

                let mut stop_for_duplicate_loop = false;
                for call in &calls {
                    if cancel_requested.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        tool_calling::summarize_call_for_log(call),
                    ));
                    match dup_tracker.record_call(&call.name, &call.arguments) {
                        DuplicateAction::BlockOnce => {
                            let msg = "Skipped duplicate tool call (no file changes since last run).";
                            let _ = event_tx.send(BackendEvent::ToolLog(msg.to_string()));
                            working_messages.push(tool_calling::build_tool_result_message(
                                call,
                                "Duplicate call blocked: you already ran this exact call with no file changes since. Do NOT call it again—move to the next step or provide your final answer.",
                            ));
                            continue;
                        }
                        DuplicateAction::StopLoop => {
                            stop_for_duplicate_loop = true;
                            working_messages.push(tool_calling::build_tool_result_message(
                                call,
                                "Duplicate tool call loop stopped. Summarize what was completed without calling more tools.",
                            ));
                            continue;
                        }
                        DuplicateAction::Allow => {}
                    }
                    let report = agentic_runtime.execute_tool_call(call, event_tx);
                    let is_err = report.tool_output.contains("\"status\":\"error\"")
                        || (report.summary_log.starts_with("Tool '")
                            && report.summary_log.contains("' error:"));
                    if is_err {
                        let sig = (
                            call.name.clone(),
                            call.arguments.to_string(),
                            report.tool_output.clone(),
                        );
                        if last_error_sig.as_ref() == Some(&sig) {
                            identical_error_repeats += 1;
                        } else {
                            last_error_sig = Some(sig);
                            identical_error_repeats = 1;
                        }
                    } else {
                        last_error_sig = None;
                        identical_error_repeats = 0;
                        if matches!(call.name.as_str(), "write_file" | "edit_file" | "delete_file") {
                            dup_tracker.on_workspace_mutated();
                        }
                    }
                    executed_tool_logs.push(report.summary_log.clone());
                    let _ = event_tx.send(BackendEvent::ToolLog(report.summary_log));
                    let clipped_output =
                        truncate_tool_output_for_ctx(&report.tool_output, live_ctx_limit());
                    working_messages.push(tool_calling::build_tool_result_message(
                        call,
                        &clipped_output,
                    ));
                }

                if cancel_requested.load(Ordering::Relaxed) {
                    break;
                }

                if stop_for_duplicate_loop {
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Stopped repeated duplicate tool call loop.".to_string(),
                    ));
                    push_user_nudge_with_alternation(
                        &mut working_messages,
                        "(duplicate tool call loop stopped)",
                        "Stop repeating duplicate tool calls. All checks already ran—provide your final summary now without calling tools.",
                    );
                    gen_started = Instant::now();
                    result = send_completion_for_mode(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        compute_reply_tokens(&working_messages),
                        is_agentic,
                        is_strata,
                        true,
                        None,
                    );
                    break;
                }

                if identical_error_repeats >= 3 {
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Stopped repeated identical failing tool call loop.".to_string(),
                    ));
                    push_user_nudge_with_alternation(
                        &mut working_messages,
                        "(repeated failing tool call stopped)",
                        "Stop repeating the identical failing tool call. Summarize what happened and what could not be completed.",
                    );
                    gen_started = Instant::now();
                    result = send_completion_for_mode(
                        &chat_url,
                        &model_name,
                        &working_messages,
                        compute_reply_tokens(&working_messages),
                        is_agentic,
                        is_strata,
                        true,
                        None,
                    );
                    break;
                }

                if compact_working_messages_if_needed(
                    &mut working_messages,
                    &user_msg,
                    &executed_tool_logs,
                    live_ctx_limit(),
                    estimate_turn_tokens,
                ) {
                    let _ = event_tx.send(BackendEvent::ToolLog(
                        "Compacted earlier tool rounds to preserve context headroom."
                            .to_string(),
                    ));
                }
            }

            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "thinking".to_string(),
                emotion: CompanionEmotion::Thinking,
            });
            gen_started = Instant::now();
            result = send_completion_for_mode(
                &chat_url,
                &model_name,
                &working_messages,
                compute_reply_tokens(&working_messages),
                is_agentic,
                is_strata,
                true,
                tools_schema.as_deref(),
            );
        }

        if let Ok(ref json) = result {
            if !tool_calling::extract_tool_calls(json).is_empty() {
                let _ = compact_working_messages_if_needed(
                    &mut working_messages,
                    &user_msg,
                    &executed_tool_logs,
                    live_ctx_limit(),
                    estimate_turn_tokens,
                );
                push_user_nudge_with_alternation(
                    &mut working_messages,
                    "(tool round limit reached)",
                    "Tool round limit reached. Stop calling tools now and provide a clear summary of all files created and any remaining work.",
                );
                gen_started = Instant::now();
                result = send_completion_for_mode(
                    &chat_url,
                    &model_name,
                    &working_messages,
                    compute_reply_tokens(&working_messages),
                    is_agentic,
                    is_strata,
                    true,
                    None,
                );
            }
        }

        if let Err(CompletionError::Status(400, ref body)) = result {
            if let Some(ov) = parse_context_overflow(body) {
                let est = estimate_turn_tokens(&working_messages);
                apply_overflow_calibration(&working_messages, &ov, est);
                sync_ctx_limit_from_overflow(active_ctx_size, &ov);
                force_compact_working_messages(
                    &mut working_messages,
                    &user_msg,
                    &executed_tool_logs,
                );
                if messages_contain_image(std::slice::from_ref(&user_msg)) {
                    user_msg = text_only_user_message(
                        user_text,
                        "[Screenshot omitted: it did not fit in the model's context window.]",
                    );
                    force_compact_working_messages(
                        &mut working_messages,
                        &user_msg,
                        &executed_tool_logs,
                    );
                }
                let _ = event_tx.send(BackendEvent::ToolLog(
                    "Context window full; compacted steps and retrying summary...".to_string(),
                ));
                gen_started = Instant::now();
                result = send_completion_for_mode(
                    &chat_url,
                    &model_name,
                    &working_messages,
                    compute_reply_tokens(&working_messages),
                    is_agentic,
                    is_strata,
                    true,
                    None,
                );
            }
        }
    }

    if cancel_requested.load(Ordering::Relaxed) {
        let _ = event_tx.send(BackendEvent::AssistantState {
            phase: "idle".to_string(),
            emotion: CompanionEmotion::Idle,
        });
        return;
    }

    let _ = screen_captured;
    let gen_elapsed = gen_started.elapsed().as_secs_f64().max(0.05);

    match result {
        Ok(json) => {
            let mut raw_reply = tool_calling::strip_tool_call_tags(&strip_capture_screen_tokens(
                &extract_reply_content(&json),
            ));

            if raw_reply.is_empty() && is_agentic && !executed_tool_logs.is_empty() {
                raw_reply = format!(
                    "Completed {} workspace action(s) in {}:\n- {}",
                    executed_tool_logs.len(),
                    agentic_runtime.workspace_display(),
                    executed_tool_logs.join("\n- ")
                );
            }

            if raw_reply.is_empty() {
                let finish_reason = json
                    .get("choices")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("finish_reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let err_msg = if finish_reason == "length" {
                    "Model reached the token/context limit while thinking or generating tool output."
                } else {
                    "Model returned an empty response."
                };
                let _ = event_tx.send(BackendEvent::Error(err_msg.to_string()));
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
        Err(CompletionError::Status(503, body)) => {
            let detail = if body.is_empty() {
                "Model is still loading into VRAM. Please wait a moment.".to_string()
            } else {
                format!("Model is still loading into VRAM ({body}).")
            };
            let _ = event_tx.send(BackendEvent::Error(detail));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Thinking,
            });
        }
        Err(CompletionError::Status(400, body)) => {
            let detail = if let Some(ov) = parse_context_overflow(&body) {
                let ctx = ov.ctx.unwrap_or_else(live_ctx_limit);
                if let Some(prompt) = ov.prompt_tokens {
                    format!(
                        "This conversation no longer fits in the model's {ctx}-token context window (prompt: {prompt} tokens), even after trimming. Clear the chat (trash icon) and try again, or use a smaller request."
                    )
                } else {
                    format!(
                        "This conversation no longer fits in the model's {ctx}-token context window, even after trimming. Clear the chat (trash icon) and try again, or use a smaller request."
                    )
                }
            } else if body.is_empty() {
                "Message is too long or invalid for the model's current context window. Try shortening it or raising ctx_size in config.toml.".to_string()
            } else {
                format!("Inference server rejected request (HTTP 400): {body}")
            };
            let _ = event_tx.send(BackendEvent::Error(detail));
            let _ = event_tx.send(BackendEvent::AssistantState {
                phase: "idle".to_string(),
                emotion: CompanionEmotion::Sad,
            });
        }
        Err(CompletionError::Status(code, body)) => {
            let detail = if body.is_empty() {
                format!("Inference server returned HTTP {code}")
            } else {
                format!("Inference server returned HTTP {code}: {body}")
            };
            let _ = event_tx.send(BackendEvent::Error(detail));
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
    agentic_mode: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    agentic_runtime: Arc<AgenticRuntime>,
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
                    &agentic_mode,
                    &cancel_requested,
                    &agentic_runtime,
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
                    &agentic_mode,
                    &cancel_requested,
                    &agentic_runtime,
                    &event_tx,
                    &audio,
                );
            }
            BackendCommand::ClearHistory => {
                history.clear();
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
        assert!(!should_take_screenshot(
            "Make a japanese theme website, displaying a scenery with a japanese temple"
        ));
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

    #[test]
    fn active_system_prompt_matches_mode() {
        let companion = active_system_prompt(false);
        assert_eq!(companion, COMPANION_SYSTEM_PROMPT);
        assert!(companion.contains("[emotion] output"));
        assert!(companion.contains("Example: [Happy] Hi there user!"));
        assert!(companion.contains("1 to 3 sentences"));
        assert!(companion.contains("HEAR"));
        assert!(companion.contains("TALK"));
        assert!(companion.contains("SEE"));
        assert!(companion.contains("[LIVE SCREEN DATA]"));
        assert!(companion.contains("[CAPTURE_SCREEN]"));

        let agentic = active_system_prompt(true);
        assert_eq!(agentic, AGENTIC_SYSTEM_PROMPT);
        assert!(agentic.starts_with("Define the reality, separate symptoms from the problem, check the facts, set the boundary."));
        assert!(agentic.contains("SEE the user's screen"));
        assert!(agentic.contains("[LIVE SCREEN DATA]"));
        assert!(agentic.contains("[CAPTURE_SCREEN]"));
        assert!(agentic.contains("SANDBOX & TOOLS"));
    }

    #[test]
    fn build_completion_payload_sets_thinking_controls() {
        let msgs = vec![serde_json::json!({"role": "user", "content": "hi"})];

        let off = build_completion_payload("m", &msgs, 512, ThinkingConfig::Off, false, None);
        assert_eq!(off["enable_thinking"], serde_json::json!(false));
        assert_eq!(off["reasoning_budget_tokens"], serde_json::json!(0));
        assert_eq!(
            off["chat_template_kwargs"]["enable_thinking"],
            serde_json::json!(false)
        );
        assert!(off.get("reasoning_effort").is_none());
        assert!(off.get("tools").is_none());

        let tools = tool_calling::agentic_tools_schema();
        let xhigh = build_completion_payload(
            "m",
            &msgs,
            4096,
            ThinkingConfig::Effort("xhigh"),
            false,
            Some(&tools),
        );
        assert_eq!(xhigh["enable_thinking"], serde_json::json!(true));
        assert_eq!(xhigh["temperature"], serde_json::json!(0.2));
        assert_eq!(xhigh["reasoning_effort"], serde_json::json!("xhigh"));
        assert_eq!(xhigh["reasoning_budget_tokens"], serde_json::json!(1024));
        assert_eq!(
            xhigh["reasoning_budget_message"],
            serde_json::json!(
                "\nConclude reasoning now and output the tool call or final answer.\n"
            )
        );
        assert_eq!(
            xhigh["chat_template_kwargs"]["enable_thinking"],
            serde_json::json!(true)
        );
        assert_eq!(
            xhigh["chat_template_kwargs"]["reasoning_effort"],
            serde_json::json!("xhigh")
        );
        assert_eq!(xhigh["tool_choice"], serde_json::json!("auto"));
        assert_eq!(xhigh["tools"].as_array().unwrap().len(), 6);

        let high_strata = build_completion_payload(
            "m",
            &msgs,
            2048,
            ThinkingConfig::Effort("high"),
            true,
            None,
        );
        assert_eq!(high_strata["enable_thinking"], serde_json::json!(true));
        assert_eq!(high_strata["reasoning_effort"], serde_json::json!("high"));
        assert!(high_strata.get("reasoning_budget_tokens").is_none());
        assert_eq!(
            high_strata["chat_template_kwargs"]["reasoning_effort"],
            serde_json::json!("high")
        );
    }

    #[test]
    fn screenshot_triggers_ignore_game_screen_phrases_but_catch_visual_queries() {
        assert!(!should_take_screenshot(
            "make a japanese temple with a torii gate game in HTML5. Put sakura petals falling as particles, and let me move around in it with wasd. By pressing shift, my mouse will lock to the middle of my screen, and move my POV. Pressing shift again, and my mouse will be free, something like that. Remember, use HTML5"
        ));
        assert!(!should_take_screenshot("make a full screen canvas game on desktop"));
        assert!(should_take_screenshot("what is on my screen?"));
        assert!(should_take_screenshot("take a screenshot"));
        assert!(should_take_screenshot("look at my screen"));
        assert!(should_take_screenshot("can you see this error"));
    }

    #[test]
    fn multimodal_message_token_estimate_ignores_base64_blob() {
        let fake_b64 = "A".repeat(200_000);
        let msg = serde_json::json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "describe this" },
                { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{fake_b64}") } }
            ]
        });
        let est = estimate_message_tokens(&msg);
        assert!(
            est < 2000,
            "Expected image message estimate < 2000 tokens, got {est}"
        );
        assert!(est >= 1024, "Expected image reserve in estimate, got {est}");
    }

    #[test]
    fn think_budget_never_starves_max_tokens() {
        assert!(compute_think_budget(512) < 512);
        assert!(compute_think_budget(1024) < 1024);
        assert_eq!(compute_think_budget(4096), 1024);
        assert_eq!(compute_think_budget(15000), 2048);

        let msgs = vec![serde_json::json!({"role": "user", "content": "hi"})];
        let payload = build_completion_payload(
            "m",
            &msgs,
            512,
            ThinkingConfig::Effort("xhigh"),
            false,
            None,
        );
        let budget = payload["reasoning_budget_tokens"].as_u64().unwrap();
        assert!(budget < 512, "think_budget {budget} must stay below 512");
    }

    #[test]
    fn strip_think_blocks_removes_reasoning_tags() {
        assert_eq!(
            strip_think_blocks("<think>step 1\nstep 2</think>\n\n[Happy] Hello!"),
            "[Happy] Hello!"
        );
        assert_eq!(
            strip_think_blocks("[Happy] Normal answer without tags."),
            "[Happy] Normal answer without tags."
        );
        assert_eq!(
            strip_think_blocks("Prefix <think>hidden</think> suffix"),
            "Prefix  suffix"
        );
    }

    #[test]
    fn request_timeout_for_thinking_keeps_chat_timeout_and_disables_agentic_timeout() {
        assert_eq!(
            request_timeout_for_thinking(ThinkingConfig::Off),
            Some(Duration::from_secs(180))
        );
        assert_eq!(
            request_timeout_for_thinking(ThinkingConfig::OffMinimal),
            Some(Duration::from_secs(180))
        );
        assert_eq!(
            request_timeout_for_thinking(ThinkingConfig::Effort("xhigh")),
            None
        );
        assert_eq!(
            request_timeout_for_thinking(ThinkingConfig::Effort("high")),
            None
        );
        assert_eq!(
            request_timeout_for_thinking(ThinkingConfig::EnabledDefault),
            None
        );
    }

    #[test]
    fn parse_context_overflow_reads_counts() {
        let user_err = r#"{"error": {"type": "invalid_request_error", "message": "request exceeds the context window: prompt (11217 tokens) leaves no room to answer in the context (8192); requests are never truncated"}}"#;
        let parsed = parse_context_overflow(user_err).expect("should parse user server error");
        assert_eq!(parsed.prompt_tokens, Some(11217));
        assert_eq!(parsed.ctx, Some(8192));

        let llama_err = r#"{"error":{"code":400,"message":"the request exceeds the available context size, try increasing it","type":"exceed_context_size_error","n_prompt_tokens":9000,"n_ctx":8192}}"#;
        let parsed_llama = parse_context_overflow(llama_err).expect("should parse llama.cpp error");
        assert_eq!(parsed_llama.prompt_tokens, Some(9000));
        assert_eq!(parsed_llama.ctx, Some(8192));

        assert!(parse_context_overflow("unknown field reasoning_effort").is_none());
    }

    #[test]
    fn calibration_helpers_only_grow() {
        let grown = calibrated_text_scale(1000, 7000, 11217);
        assert!(
            (1700..=1800).contains(&grown),
            "expected grown text scale in 1700..=1800, got {grown}"
        );
        assert_eq!(calibrated_text_scale(1500, 9000, 5000), 1500);
        assert_eq!(calibrated_text_scale(1000, 100, 50_000), 3000);

        let img_grown = calibrated_image_estimate(1024, 7000, 11217);
        assert!(img_grown > 1024 && img_grown <= 16_384, "got {img_grown}");
    }

    #[test]
    fn force_compaction_keeps_system_and_progress_user() {
        let mut msgs = vec![
            serde_json::json!({"role": "system", "content": "sys"}),
            serde_json::json!({"role": "user", "content": "build game"}),
            serde_json::json!({"role": "assistant", "content": "step 1"}),
            serde_json::json!({"role": "tool", "content": "ok"}),
        ];
        let base_user = serde_json::json!({"role": "user", "content": "build game"});
        let logs = vec!["wrote index.html (4096 bytes)".to_string()];
        force_compact_working_messages(&mut msgs, &base_user, &logs);

        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        let user_txt = msgs[1]["content"].as_str().unwrap();
        assert!(
            user_txt.contains("Completed workspace actions so far"),
            "unexpected compacted user content: {user_txt}"
        );
        assert!(user_txt.contains("wrote index.html"));
    }

    #[test]
    fn should_retry_thinking_fallback_skips_overflow_400() {
        let ov_err = CompletionError::Status(
            400,
            r#"{"error":{"message":"request exceeds the context window: prompt (11217 tokens) leaves no room to answer in the context (8192)"}}"#.to_string(),
        );
        assert!(!should_retry_thinking_fallback(&ov_err, true));

        let plain_err = CompletionError::Status(400, "unknown field reasoning_effort".to_string());
        assert!(should_retry_thinking_fallback(&plain_err, true));
        assert!(!should_retry_thinking_fallback(&plain_err, false));
    }

    #[test]
    fn select_kv_cache_tiers_by_leftover_vram() {
        // 27B hybrid-attention 64k KV cache: f16 ~4096 MB, q8_0 ~2170 MB, q4_0 ~1146 MB
        assert_eq!(select_kv_cache_for_vram(Some(5_000), 65_536, false), "f16");
        assert_eq!(select_kv_cache_for_vram(Some(2_500), 65_536, false), "q8_0");
        assert_eq!(select_kv_cache_for_vram(Some(1_300), 65_536, false), "q4_0");
        assert_eq!(select_kv_cache_for_vram(Some(300), 65_536, false), "q4_0");
        assert_eq!(select_kv_cache_for_vram(None, 65_536, false), "q4_0");
        assert_eq!(select_kv_cache_for_vram(None, 8_192, false), "q8_0");
    }

    #[test]
    fn agentic_launch_forces_at_least_64k_and_adapts_kv_and_ngl() {
        let model_27b = 7_318u64 * 1024 * 1024;
        let mmproj_bytes = 600u64 * 1024 * 1024;
        let model_8b = 4_500u64 * 1024 * 1024;

        let make_profile = |vram_mb: u64, ngl: u32, ctx: u32| HardwareProfile {
            os: TargetOs::Windows,
            arch: TargetArch::X64,
            backend: hardware::AcceleratorBackend::Cuda {
                major: 12,
                minor: 4,
            },
            gpu_name: Some("Test GPU".to_string()),
            vram_mb: Some(vram_mb),
            recommended_ngl: ngl,
            recommended_ctx: ctx,
        };

        // Normal mode preserves normal context
        let prof_24g = make_profile(24_576, 99, 16_384);
        let (ngl_norm, ctx_norm, _) = resolve_llama_launch_params(
            &prof_24g,
            16_384,
            99,
            16_384,
            false,
            false,
            Some(22_000),
            model_27b,
            mmproj_bytes,
        );
        assert_eq!(ngl_norm, 99);
        assert_eq!(ctx_norm, 16_384);

        // 24 GB GPU in Agentic mode: >=64k ctx, f16 KV cache, full GPU offload
        let (ngl_24g, ctx_24g, kv_24g) = resolve_llama_launch_params(
            &prof_24g,
            16_384,
            99,
            16_384,
            false,
            true,
            Some(22_000),
            model_27b,
            mmproj_bytes,
        );
        assert_eq!(ngl_24g, 99);
        assert!(ctx_24g >= 65_536);
        assert_eq!(kv_24g, "f16");

        // 12 GB GPU in Agentic mode: >=64k ctx, q8_0 KV cache
        let prof_12g = make_profile(12_288, 99, 16_384);
        let (ngl_12g, ctx_12g, kv_12g) = resolve_llama_launch_params(
            &prof_12g,
            16_384,
            99,
            16_384,
            false,
            true,
            Some(11_500),
            model_27b,
            mmproj_bytes,
        );
        assert_eq!(ngl_12g, 99);
        assert!(ctx_12g >= 65_536);
        assert_eq!(kv_12g, "q8_0");

        // 8 GB GPU with 27B in Agentic mode: >=64k ctx, q4_0 KV cache, ngl safely reduced
        let prof_8g = make_profile(8_192, 99, 8_192);
        let (ngl_8g, ctx_8g, kv_8g) = resolve_llama_launch_params(
            &prof_8g,
            16_384,
            99,
            8_192,
            false,
            true,
            Some(7_500),
            model_27b,
            mmproj_bytes,
        );
        assert!(ctx_8g >= 65_536);
        assert_eq!(kv_8g, "q4_0");
        assert!(ngl_8g < 99 && ngl_8g > 0, "expected safe partial ngl, got {ngl_8g}");

        // 8B model in Agentic mode also enforces >=64k ctx and adapts KV cache
        let (ngl_8b, ctx_8b, kv_8b) = resolve_llama_launch_params(
            &prof_8g,
            16_384,
            99,
            8_192,
            true,
            true,
            Some(7_500),
            model_8b,
            0,
        );
        assert_eq!(ngl_8b, 99);
        assert!(ctx_8b >= 65_536);
        assert_eq!(kv_8b, "q4_0");
    }

    fn run_live_agentic_prompt_in_workspace(
        workspace_dir: &Path,
        use_custom_workspace: bool,
        prompt: &str,
    ) -> (Option<String>, Vec<String>, Vec<(String, String)>) {
        struct ServerGuard(Option<Child>);
        impl Drop for ServerGuard {
            fn drop(&mut self) {
                if let Some(mut child) = self.0.take() {
                    let pid = child.id();
                    #[cfg(windows)]
                    {
                        let mut tk = Command::new("taskkill");
                        tk.args(["/F", "/T", "/PID", &pid.to_string()]);
                        tk.creation_flags(CREATE_NO_WINDOW);
                        let _ = tk.output();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        let cfg = RuntimeConfig::load();
        let base_url = cfg.llm_base_url();
        let health_url = format!("{base_url}/health");

        let mut _server_guard = ServerGuard(None);
        let already_up = ureq::get(&health_url)
            .timeout(Duration::from_secs(2))
            .call()
            .is_ok();

        if !already_up {
            let installed = models::scan_local_models(&cfg.models_dir);
            let gguf = installed
                .iter()
                .find(|m| m.format == ModelFormat::Gguf)
                .expect("At least one local GGUF model must be installed in runtime/models");
            println!("[LIVE TEST] Starting llama-server with {:?}", gguf.path);
            let mut cmd = Command::new(&cfg.llama_server_bin);
            cmd.arg("-m").arg(&gguf.path);
            if let Some(mmproj) = &cfg.mmproj_path {
                cmd.arg("--mmproj").arg(mmproj);
            }
            cmd.args([
                "--host",
                &cfg.host,
                "--port",
                &cfg.port.to_string(),
                "-ngl",
                "99",
                "-fa",
                "on",
                "-ctk",
                "q8_0",
                "-ctv",
                "q8_0",
                "-c",
                "16384",
                "--parallel",
                "1",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            if let Some(bin_dir) = cfg.llama_server_bin.parent() {
                cmd.current_dir(bin_dir);
            }
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let child = cmd.spawn().expect("Failed to spawn llama-server for live test");
            _server_guard.0 = Some(child);

            let start = Instant::now();
            loop {
                if ureq::get(&health_url)
                    .timeout(Duration::from_secs(2))
                    .call()
                    .is_ok()
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(90),
                    "Timed out waiting 90s for llama-server /health"
                );
                thread::sleep(Duration::from_millis(500));
            }
            println!(
                "[LIVE TEST] llama-server ready in {:.1}s",
                start.elapsed().as_secs_f32()
            );
        }

        let n_ctx = http_get_json_resilient(&format!("{base_url}/props"), 3)
            .ok()
            .and_then(|p| {
                p.get("default_generation_settings")
                    .and_then(|d| d.get("n_ctx"))
                    .and_then(|v| v.as_u64())
            })
            .unwrap_or(16384) as u32;

        let runtime = Arc::new(AgenticRuntime::new(cfg.root_dir.join("sandbox")));
        if use_custom_workspace {
            fs::create_dir_all(workspace_dir).expect("Failed to create custom workspace dir");
            runtime
                .set_workspace_folder(workspace_dir.to_path_buf())
                .expect("Failed to set custom workspace folder");
            assert!(runtime.has_custom_workspace());
        } else {
            let _ = runtime.set_workspace_folder(workspace_dir.to_path_buf());
        }

        let (cmd_tx, _cmd_rx) = channel::<BackendCommand>();
        let (event_tx, event_rx) = channel::<BackendEvent>();
        let voice_muted = Arc::new(AtomicBool::new(true));
        let audio = Arc::new(AudioEngine::new(
            cfg.clone(),
            cmd_tx,
            event_tx.clone(),
            voice_muted,
        ));

        let done = Arc::new(AtomicBool::new(false));
        let done_reader = Arc::clone(&done);
        let rt_for_events = Arc::clone(&runtime);
        let listener = thread::spawn(move || {
            let mut final_reply: Option<String> = None;
            let mut errors: Vec<String> = Vec::new();
            loop {
                match event_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(ev) => match ev {
                        BackendEvent::ApprovalRequested(req) => {
                            println!(
                                "[LIVE TEST] Auto-allowing {}: {}",
                                req.tool_name, req.command
                            );
                            rt_for_events
                                .approval_gate()
                                .respond(req.id, ApprovalDecision::Allow);
                        }
                        BackendEvent::ToolLog(log) => println!("[LIVE TEST][ToolLog] {log}"),
                        BackendEvent::AssistantMessage {
                            text,
                            tokens_per_sec,
                            ..
                        } => {
                            println!(
                                "[LIVE TEST][AssistantMessage] tps={tokens_per_sec:?}, len={}",
                                text.len()
                            );
                            final_reply = Some(text);
                        }
                        BackendEvent::Error(err) => {
                            println!("[LIVE TEST][Error] {err}");
                            errors.push(err);
                        }
                        _ => {}
                    },
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if done_reader.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            (final_reply, errors)
        });

        let active_ctx_size = Arc::new(AtomicU32::new(n_ctx));
        let active_is_strata = Arc::new(AtomicBool::new(false));
        let active_has_vision = Arc::new(AtomicBool::new(cfg.mmproj_path.is_some()));
        let active_model_label = Arc::new(Mutex::new("Ternary-Bonsai-2.5-27B-Q2_0".to_string()));
        let agentic_mode = Arc::new(AtomicBool::new(true));
        let cancel_requested = AtomicBool::new(false);
        let mut history = Vec::new();

        execute_llm_chat(
            &base_url,
            &cfg.cache_dir,
            &mut history,
            prompt,
            false,
            cfg.max_tokens,
            &active_ctx_size,
            &active_is_strata,
            &active_has_vision,
            &active_model_label,
            &agentic_mode,
            &cancel_requested,
            &runtime,
            &event_tx,
            &audio,
        );

        done.store(true, Ordering::SeqCst);
        audio.shutdown();
        runtime.shutdown();
        drop(event_tx);

        let (final_reply, errors) = listener.join().unwrap();
        let mut files = Vec::new();
        if let Ok(entries) = fs::read_dir(workspace_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string();
                    let body = fs::read_to_string(&p).unwrap_or_default();
                    println!(
                        "[LIVE TEST] Workspace file: {:?} ({} bytes)",
                        p,
                        body.len()
                    );
                    files.push((name, body));
                }
            }
        }
        (final_reply, errors, files)
    }

    #[test]
    #[ignore]
    fn agentic_live_japanese_website_prompt() {
        let cfg = RuntimeConfig::load();
        let sandbox_dir = cfg.root_dir.join("sandbox");
        let prompt = "Make a japanese theme website, displaying a scenery with a japanese temple, with a torii gate, and cherry blossom leaf falling particles throughout the website. Use HTML5.";
        let (final_reply, errors, _files) =
            run_live_agentic_prompt_in_workspace(&sandbox_dir, false, prompt);
        assert!(errors.is_empty(), "Unexpected errors during live run: {errors:?}");
        let reply = final_reply.expect("Expected a non-empty AssistantMessage from live LLM");
        assert!(!reply.trim().is_empty());
        println!(
            "[LIVE TEST] Final reply preview:\n{}",
            &reply[..reply.len().min(800)]
        );
    }

    #[test]
    fn unfinished_tool_intent_detects_narration_and_ignores_final_summaries() {
        assert!(looks_like_unfinished_tool_intent(
            "The read output is being truncated in my view. Let me verify the file with the command tool:"
        ));
        assert!(looks_like_unfinished_tool_intent(
            "Let me do a final review of the complete script to make sure everything is consistent."
        ));
        assert!(looks_like_unfinished_tool_intent(
            "Now let me write styles.css."
        ));
        assert!(!looks_like_unfinished_tool_intent(
            "Done! I created index.html, styles.css, and script.js inside your workspace folder. Open index.html in a browser and press Shift to lock your mouse."
        ));
        assert!(!looks_like_unfinished_tool_intent(""));
    }

    #[test]
    fn compact_working_messages_preserves_role_alternation_and_shrinks_tokens() {
        let base_user = serde_json::json!({
            "role": "user",
            "content": "Build a Japanese temple game"
        });
        let big_code = "console.log('sakura');\n".repeat(300);
        let mut msgs = vec![
            serde_json::json!({"role": "system", "content": "System prompt"}),
            base_user.clone(),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "write_file", "arguments": serde_json::json!({"path": "a.js", "content": big_code}).to_string()}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "name": "write_file", "content": "Wrote a.js"}),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c2", "type": "function", "function": {"name": "write_file", "arguments": serde_json::json!({"path": "b.js", "content": big_code}).to_string()}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c2", "name": "write_file", "content": "Wrote b.js"}),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c3", "type": "function", "function": {"name": "list_files", "arguments": "{}"}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c3", "name": "list_files", "content": "a.js\nb.js"}),
        ];
        let logs = vec![
            "Wrote a.js".to_string(),
            "Wrote b.js".to_string(),
            "Listed workspace directory: .".to_string(),
        ];
        let est = |m: &[serde_json::Value]| m.iter().map(estimate_message_tokens).sum::<usize>();
        let before = est(&msgs);
        assert!(compact_working_messages_if_needed(&mut msgs, &base_user, &logs, 4096, est));
        let after = est(&msgs);
        assert!(after < before, "Expected compacted tokens {after} < {before}");
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        let user_text = msgs[1]["content"].as_str().unwrap();
        assert!(user_text.contains("Build a Japanese temple game"));
        assert!(user_text.contains("Wrote b.js"));
        if msgs.len() > 2 {
            assert_eq!(msgs[2]["role"], "assistant");
        }
    }

    #[test]
    fn sliding_window_drops_oldest_turns_until_under_budget() {
        let base_user = serde_json::json!({
            "role": "user",
            "content": "Polish styles.css and verify the website"
        });
        let big_css = "body { margin: 0; color: #fff; }\n".repeat(450);
        let mut msgs = vec![
            serde_json::json!({"role": "system", "content": "System prompt"}),
            base_user.clone(),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path":"styles.css"}"#}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "name": "read_file", "content": big_css.clone()}),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c2", "type": "function", "function": {"name": "read_file", "arguments": r#"{"path":"styles.css"}"#}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c2", "name": "read_file", "content": big_css}),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c3", "type": "function", "function": {"name": "list_files", "arguments": "{}"}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c3", "name": "list_files", "content": "index.html\nstyles.css"}),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c4", "type": "function", "function": {"name": "list_files", "arguments": "{}"}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c4", "name": "list_files", "content": "verified"}),
        ];
        let logs = vec![
            "Read styles.css".to_string(),
            "Listed workspace".to_string(),
        ];
        let est = |m: &[serde_json::Value]| m.iter().map(estimate_message_tokens).sum::<usize>();
        let ctx = 8192usize;
        let budget = (ctx * 65) / 100;
        assert!(est(&msgs) > budget);

        assert!(compact_working_messages_if_needed(&mut msgs, &base_user, &logs, ctx, est));
        assert!(
            est(&msgs) <= budget,
            "sliding window must shrink tokens ({}) below 65% budget ({budget})",
            est(&msgs)
        );
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[2]["role"], "assistant");
    }

    #[test]
    fn sliding_window_handles_oversized_single_tool_turn_even_with_few_messages() {
        let base_user = serde_json::json!({
            "role": "user",
            "content": "Read styles.css"
        });
        let big_css = "/* css rule */\n".repeat(1200);
        let original_args = r#"{"path":"styles.css"}"#;
        let mut msgs = vec![
            serde_json::json!({"role": "system", "content": "System prompt"}),
            base_user.clone(),
            serde_json::json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": original_args}}]
            }),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "name": "read_file", "content": big_css}),
        ];
        assert_eq!(msgs.len(), 4);
        let logs = vec!["Read styles.css (18000 bytes)".to_string()];
        let est = |m: &[serde_json::Value]| m.iter().map(estimate_message_tokens).sum::<usize>();
        let ctx = 4096usize;
        let budget = (ctx * 65) / 100;
        assert!(est(&msgs) > budget);

        assert!(compact_working_messages_if_needed(&mut msgs, &base_user, &logs, ctx, est));
        assert!(
            est(&msgs) <= budget,
            "single oversized tool output must still compact below {budget}, got {}",
            est(&msgs)
        );
        if msgs.len() > 2 {
            assert_eq!(
                msgs[2]["tool_calls"][0]["function"]["arguments"],
                original_args,
                "assistant tool_calls arguments must never be mutated"
            );
        }
    }

    #[test]
    fn strata_agentic_launch_forces_64k_and_adapts_kv() {
        let model_strata = 3_000u64 * 1024 * 1024;
        let vision_strata = 600u64 * 1024 * 1024;

        let cuda_prof = HardwareProfile {
            os: TargetOs::Windows,
            arch: TargetArch::X64,
            backend: hardware::AcceleratorBackend::Cuda {
                major: 12,
                minor: 4,
            },
            gpu_name: Some("RTX GPU".to_string()),
            vram_mb: Some(12_288),
            recommended_ngl: 99,
            recommended_ctx: 16_384,
        };
        let (ctx_norm, _) =
            resolve_strata_launch_params(&cuda_prof, false, Some(10_000), model_strata, vision_strata);
        assert_eq!(ctx_norm, 8192);

        // Ample VRAM -> >=64k ctx + fp16 (~3072 MB KV)
        let (ctx_hi, kv_hi) =
            resolve_strata_launch_params(&cuda_prof, true, Some(9_000), model_strata, vision_strata);
        assert!(ctx_hi >= 65_536);
        assert_eq!(kv_hi, "fp16");

        // Moderate VRAM -> >=64k ctx + fp8 (~1536 MB KV)
        let (ctx_mid, kv_mid) =
            resolve_strata_launch_params(&cuda_prof, true, Some(6_500), model_strata, vision_strata);
        assert!(ctx_mid >= 65_536);
        assert_eq!(kv_mid, "fp8");

        // Tight NVIDIA VRAM -> >=64k ctx + k8v4
        let (ctx_low, kv_low) =
            resolve_strata_launch_params(&cuda_prof, true, Some(5_000), model_strata, vision_strata);
        assert!(ctx_low >= 65_536);
        assert_eq!(kv_low, "k8v4");

        // Tight Metal/AMD VRAM never picks k8v4 (falls back to fp8)
        let metal_prof = HardwareProfile {
            os: TargetOs::MacOs,
            arch: TargetArch::Arm64,
            backend: hardware::AcceleratorBackend::Metal,
            gpu_name: Some("Apple Silicon".to_string()),
            vram_mb: Some(8_192),
            recommended_ngl: 99,
            recommended_ctx: 4_096,
        };
        let (ctx_mac, kv_mac) =
            resolve_strata_launch_params(&metal_prof, true, Some(5_000), model_strata, vision_strata);
        assert!(ctx_mac >= 65_536);
        assert_eq!(kv_mac, "fp8");
    }

    #[test]
    fn duplicate_tool_tracker_blocks_repeats_and_resets_after_file_mutation() {
        let mut tracker = DuplicateToolTracker::default();
        let cmd1 = serde_json::json!({"command": "node _check_three.cjs", "reason": "check syntax"});
        let cmd1_diff_reason =
            serde_json::json!({"command": " node _check_three.cjs ", "reason": "verify again"});

        assert_eq!(
            tracker.record_call("run_command", &cmd1),
            DuplicateAction::Allow
        );
        assert_eq!(
            tracker.record_call("run_command", &cmd1_diff_reason),
            DuplicateAction::BlockOnce
        );
        assert_eq!(
            tracker.record_call("run_command", &cmd1),
            DuplicateAction::StopLoop
        );

        // Editing/writing a file clears duplicate tracking so re-running tests is allowed
        tracker.on_workspace_mutated();
        assert_eq!(
            tracker.record_call("run_command", &cmd1),
            DuplicateAction::Allow
        );

        // Mutating tools themselves are never blocked as read/test duplicates
        let edit_args = serde_json::json!({"path": "a.js", "old_text": "1", "new_text": "2"});
        assert_eq!(
            tracker.record_call("edit_file", &edit_args),
            DuplicateAction::Allow
        );
        assert_eq!(
            tracker.record_call("edit_file", &edit_args),
            DuplicateAction::Allow
        );
    }

    #[test]
    #[ignore]
    fn agentic_live_japanese_temple_game_custom_folder() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let custom_dir = std::env::temp_dir().join(format!("shrimp_temple_game_{unique}"));
        let prompt = "make a japanese temple with a torii gate game in HTML5. Put sakura petals falling as particles, and let me move around in it with wasd. By pressing shift, my mouse will lock to the middle of my screen, and move my POV. Pressing shift again, and my mouse will be free, something like that. Remember, use HTML5";

        let (final_reply, errors, files) =
            run_live_agentic_prompt_in_workspace(&custom_dir, true, prompt);
        let combined_source = files
            .iter()
            .map(|(_, body)| body.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join("\n");
        let file_names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
        let _ = fs::remove_dir_all(&custom_dir);

        assert!(errors.is_empty(), "Unexpected errors during live run: {errors:?}");
        let reply = final_reply.expect("Expected a non-empty AssistantMessage from live LLM");
        assert!(!reply.trim().is_empty());
        assert!(
            !looks_like_unfinished_tool_intent(&reply),
            "Final assistant reply looks unfinished/stalled mid-task: {reply}"
        );
        assert!(
            !combined_source.contains("[written:"),
            "Generated file contained placeholder summary text instead of source code"
        );
        for (name, body) in &files {
            if name.ends_with(".css") || name.ends_with(".js") {
                assert!(
                    body.len() > 100,
                    "Expected non-trivial content for {name}, got {} bytes: {body:?}",
                    body.len()
                );
            }
        }
        assert!(
            file_names.iter().any(|n| n.ends_with(".html")),
            "Expected at least one .html file in custom workspace, got {file_names:?}"
        );
        assert!(
            combined_source.contains("torii") || combined_source.contains("temple"),
            "Expected torii/temple scenery in generated files {file_names:?}"
        );
        assert!(
            combined_source.contains("sakura") || combined_source.contains("petal") || combined_source.contains("blossom"),
            "Expected sakura petal particles in generated files {file_names:?}"
        );
        assert!(
            combined_source.contains("requestpointerlock") || combined_source.contains("pointerlock"),
            "Expected pointer lock Shift toggle in generated files {file_names:?}"
        );
        println!(
            "[LIVE TEST] Final reply preview:\n{}",
            &reply[..reply.len().min(800)]
        );
    }
}
