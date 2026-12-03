use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::sandbox::Sandbox;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_OUTPUT_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u128,
}

impl CommandOutput {
    pub fn format_for_llm(&self) -> String {
        serde_json::json!({
            "status": if self.timed_out { "timed_out" } else { "completed" },
            "exit_code": self.exit_code,
            "timed_out": self.timed_out,
            "duration_ms": self.duration_ms,
            "stdout": self.stdout,
            "stderr": self.stderr,
        })
        .to_string()
    }
}

/// Scans a shell command for risky constructs so the human reviewer sees clear warnings.
pub fn analyze_command_risks(command: &str) -> Vec<String> {
    let low = command.to_ascii_lowercase();
    let mut notes = Vec::new();

    if low.contains("..") {
        notes.push("Contains '..' parent-directory traversal.".to_string());
    }

    let has_abs_win = low
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && (w[2] == b'\\' || w[2] == b'/'));
    if has_abs_win || low.contains("\\\\") || low.contains("/etc/") || low.contains("/usr/") {
        notes.push("References an absolute or network path outside the sandbox.".to_string());
    }

    const DESTRUCTIVE: &[&str] = &[
        "del ", "erase ", "rmdir", "rd ", "rm ", "format ", "diskpart", "reg ", "shutdown",
    ];
    if DESTRUCTIVE.iter().any(|p| low.contains(p)) {
        notes.push("Contains destructive/system-modifying command keywords.".to_string());
    }

    if ["&&", "||", ";", "|", ">"]
        .iter()
        .any(|op| command.contains(op))
    {
        notes.push("Uses shell command chaining or output redirection.".to_string());
    }

    const NETWORK: &[&str] = &[
        "curl",
        "wget",
        "invoke-webrequest",
        "iwr ",
        "bitsadmin",
        "certutil",
    ];
    if NETWORK.iter().any(|p| low.contains(p)) {
        notes.push("May perform network requests or downloads.".to_string());
    }

    notes
}

fn spawn_capped_reader<R: Read + Send + 'static>(mut reader: R) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut collected: Vec<u8> = Vec::new();
        let mut truncated = false;
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if collected.len() < MAX_OUTPUT_BYTES {
                        let take = (MAX_OUTPUT_BYTES - collected.len()).min(n);
                        collected.extend_from_slice(&buf[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
            }
        }
        let mut text = String::from_utf8_lossy(&collected).into_owned();
        if truncated {
            text.push_str("\n...[output truncated at 32 KiB]");
        }
        text
    })
}

fn kill_process_tree(child: &mut Child) {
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

/// Runs a shell command inside `sandbox`'s directory with isolated `TEMP`/`TMP`, output caps,
/// and a hard execution timeout.
pub fn run_sandboxed_command(
    sandbox: &Sandbox,
    command: &str,
    timeout_secs: u64,
) -> Result<CommandOutput, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Command must not be empty.".to_string());
    }

    let canonical_root = sandbox.ensure_ready()?;
    let tmp_dir = sandbox.tmp_dir();
    let timeout = Duration::from_secs(timeout_secs.clamp(1, 120));

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd.exe");
        c.args(["/D", "/C", trimmed]);
        #[cfg(windows)]
        c.creation_flags(CREATE_NO_WINDOW);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", trimmed]);
        c
    };

    cmd.current_dir(&canonical_root)
        .env("TEMP", &tmp_dir)
        .env("TMP", &tmp_dir)
        .env("SANDBOX_ROOT", &canonical_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed spawning sandbox command: {e}"))?;

    let stdout_handle = child.stdout.take().map(spawn_capped_reader);
    let stderr_handle = child.stderr.take().map(spawn_capped_reader);

    let mut exit_code: Option<i32> = None;
    let mut timed_out = false;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    kill_process_tree(&mut child);
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                kill_process_tree(&mut child);
                return Err(format!("Failed polling command process: {e}"));
            }
        }
    }

    let duration_ms = started.elapsed().as_millis();
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(CommandOutput {
        exit_code,
        timed_out,
        stdout,
        stderr,
        duration_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn analyze_command_risks_flags_dangerous_patterns() {
        let risks = analyze_command_risks(r"del ..\secret.txt && curl https://example.com");
        assert!(risks.iter().any(|r| r.contains("..")));
        assert!(risks.iter().any(|r| r.contains("destructive")));
        assert!(risks.iter().any(|r| r.contains("chaining")));
        assert!(risks.iter().any(|r| r.contains("network")));

        assert!(analyze_command_risks("dir").is_empty());
    }

    #[test]
    fn run_sandboxed_command_executes_in_sandbox_dir() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("local_ai_exec_test_{nanos}"));
        let sb = Sandbox::new(dir.clone());

        let out = run_sandboxed_command(&sb, "echo hello_sandbox", 10).unwrap();
        assert!(!out.timed_out);
        assert_eq!(out.exit_code, Some(0));
        assert!(out.stdout.contains("hello_sandbox"));

        let _ = fs::remove_dir_all(dir);
    }
}
