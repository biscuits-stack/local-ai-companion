pub mod approval;
pub mod executor;
pub mod folder_picker;
pub mod sandbox;
pub mod tool_calling;
pub mod ui;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;

use crate::backend::BackendEvent;
use approval::{ApprovalDecision, ApprovalGate};
use sandbox::Sandbox;
use tool_calling::ParsedToolCall;

pub struct ToolExecReport {
    pub tool_output: String,
    pub summary_log: String,
}

/// Pure-Rust coordinator owning the workspace sandbox, folder picker, and human approval gate.
pub struct AgenticRuntime {
    sandbox: Sandbox,
    approval_gate: ApprovalGate,
    picker_in_flight: AtomicBool,
}

impl AgenticRuntime {
    pub fn new(sandbox_root: PathBuf) -> Self {
        Self {
            sandbox: Sandbox::new(sandbox_root),
            approval_gate: ApprovalGate::new(),
            picker_in_flight: AtomicBool::new(false),
        }
    }

    pub fn approval_gate(&self) -> &ApprovalGate {
        &self.approval_gate
    }

    pub fn set_workspace_folder(&self, path: PathBuf) -> Result<PathBuf, String> {
        self.sandbox.set_root(path)
    }

    pub fn workspace_display(&self) -> String {
        self.sandbox.root_display()
    }

    #[cfg(test)]
    pub fn has_custom_workspace(&self) -> bool {
        self.sandbox.is_custom_root()
    }

    /// Opens the OS folder-picker on a background thread and updates the active workspace on selection.
    pub fn open_folder_picker(self: &Arc<Self>, event_tx: Sender<BackendEvent>) {
        if self.picker_in_flight.swap(true, Ordering::SeqCst) {
            return;
        }
        let runtime = Arc::clone(self);
        thread::spawn(move || {
            let picked = folder_picker::pick_folder(
                "Choose Agentic Workspace Folder (Full Write/Edit/Delete/Create Rights)",
            );
            if let Some(folder) = picked {
                match runtime.set_workspace_folder(folder) {
                    Ok(clean_path) => {
                        let _ = event_tx.send(BackendEvent::AgenticWorkspaceChanged(clean_path));
                    }
                    Err(err) => {
                        let _ = event_tx.send(BackendEvent::Error(err));
                    }
                }
            }
            runtime.picker_in_flight.store(false, Ordering::SeqCst);
        });
    }

    pub fn shutdown(&self) {
        self.approval_gate.cancel_all();
    }

    pub fn execute_tool_call(
        &self,
        call: &ParsedToolCall,
        event_tx: &Sender<BackendEvent>,
    ) -> ToolExecReport {
        match call.name.as_str() {
            "run_command" => self.exec_run_command(call, event_tx),
            "list_files" => {
                let path = tool_calling::first_str_arg(
                    &call.arguments,
                    &["path", "file_path", "filename", "file", "target"],
                );
                match self.sandbox.list_files(path) {
                    Ok(out) => ToolExecReport {
                        tool_output: out,
                        summary_log: format!(
                            "Listed workspace directory: {}",
                            path.unwrap_or(".")
                        ),
                    },
                    Err(e) => error_report(&call.name, e),
                }
            }
            "read_file" => {
                let Some(path) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["path", "file_path", "filename", "file", "target"],
                )
                .map(str::trim)
                .filter(|s| !s.is_empty()) else {
                    return error_report(
                        &call.name,
                        "Missing required 'path' argument. Call read_file with {\"path\": \"filename.ext\"}.".to_string(),
                    );
                };
                match self.sandbox.read_file(path) {
                    Ok(out) => ToolExecReport {
                        tool_output: out,
                        summary_log: format!("Read workspace file: {path}"),
                    },
                    Err(e) => error_report(&call.name, e),
                }
            }
            "write_file" => {
                let Some(path) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["path", "file_path", "filename", "file", "target"],
                )
                .map(str::trim)
                .filter(|s| !s.is_empty()) else {
                    return error_report(
                        &call.name,
                        "Missing required 'path' argument. Call write_file with {\"path\": \"filename.ext\", \"content\": \"full file text\"}.".to_string(),
                    );
                };
                let Some(content) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["content", "text", "code", "contents", "body"],
                ) else {
                    return error_report(
                        &call.name,
                        "Missing required 'content' argument. Call write_file with {\"path\": \"filename.ext\", \"content\": \"full file text\"}.".to_string(),
                    );
                };
                match self.sandbox.write_file(path, content) {
                    Ok(out) => ToolExecReport {
                        summary_log: out.clone(),
                        tool_output: out,
                    },
                    Err(e) => error_report(&call.name, e),
                }
            }
            "edit_file" => {
                let Some(path) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["path", "file_path", "filename", "file", "target"],
                )
                .map(str::trim)
                .filter(|s| !s.is_empty()) else {
                    return error_report(
                        &call.name,
                        "Missing required 'path' argument. Call edit_file with {\"path\": \"filename.ext\", \"old_text\": \"...\", \"new_text\": \"...\"}.".to_string(),
                    );
                };
                let Some(old_text) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["old_text", "old", "search"],
                ) else {
                    return error_report(
                        &call.name,
                        "Missing required 'old_text' argument. Call edit_file with {\"path\": \"filename.ext\", \"old_text\": \"...\", \"new_text\": \"...\"}.".to_string(),
                    );
                };
                let Some(new_text) = tool_calling::first_str_arg(
                    &call.arguments,
                    &["new_text", "new", "replace"],
                ) else {
                    return error_report(
                        &call.name,
                        "Missing required 'new_text' argument. Call edit_file with {\"path\": \"filename.ext\", \"old_text\": \"...\", \"new_text\": \"...\"}.".to_string(),
                    );
                };
                match self.sandbox.edit_file(path, old_text, new_text) {
                    Ok(out) => ToolExecReport {
                        summary_log: out.clone(),
                        tool_output: out,
                    },
                    Err(e) => error_report(&call.name, e),
                }
            }
            "delete_file" => self.exec_delete_file(call, event_tx),
            other => error_report(
                other,
                format!(
                    "Unknown tool '{other}'. Available tools: run_command, list_files, read_file, write_file, edit_file, delete_file."
                ),
            ),
        }
    }

    fn exec_run_command(
        &self,
        call: &ParsedToolCall,
        event_tx: &Sender<BackendEvent>,
    ) -> ToolExecReport {
        let Some(command) = tool_calling::first_str_arg(&call.arguments, &["command", "cmd"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return error_report(
                &call.name,
                "Missing required 'command' argument. Call run_command with {\"command\": \"...\", \"reason\": \"...\"}.".to_string(),
            );
        };

        let reason = call
            .arguments
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let timeout_secs = call
            .arguments
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);

        let risk_notes = executor::analyze_command_risks(command);
        let working_dir = self
            .sandbox
            .ensure_ready()
            .map(|_| self.sandbox.root_display())
            .unwrap_or_else(|_| self.sandbox.root_display());

        let decision = self.approval_gate.request_approval(
            "run_command".to_string(),
            command.to_string(),
            reason,
            working_dir,
            risk_notes,
            event_tx,
            None,
        );

        match decision {
            ApprovalDecision::Deny(msg) => ToolExecReport {
                tool_output: serde_json::json!({
                    "status": "denied_by_user",
                    "reason": msg,
                })
                .to_string(),
                summary_log: format!("Denied command: {command} ({msg})"),
            },
            ApprovalDecision::Allow => {
                match executor::run_sandboxed_command(&self.sandbox, command, timeout_secs) {
                    Ok(out) => {
                        let code_label = out.exit_code.map(|c| c.to_string()).unwrap_or_else(|| {
                            if out.timed_out {
                                "timeout".into()
                            } else {
                                "none".into()
                            }
                        });
                        ToolExecReport {
                            tool_output: out.format_for_llm(),
                            summary_log: format!("Ran command (exit {code_label}): {command}"),
                        }
                    }
                    Err(e) => error_report(&call.name, e),
                }
            }
        }
    }

    fn exec_delete_file(
        &self,
        call: &ParsedToolCall,
        event_tx: &Sender<BackendEvent>,
    ) -> ToolExecReport {
        let Some(path) = tool_calling::first_str_arg(
            &call.arguments,
            &["path", "file_path", "filename", "file", "target"],
        )
        .map(str::trim)
        .filter(|s| !s.is_empty()) else {
            return error_report(
                &call.name,
                "Missing required 'path' argument. Call delete_file with {\"path\": \"filename.ext\", \"reason\": \"...\"}.".to_string(),
            );
        };

        // Validate path stays strictly inside the workspace before proceeding.
        if let Err(e) = self.sandbox.resolve_path(path, false) {
            return error_report(&call.name, e);
        }

        // When the user explicitly chose a folder via '+', grant full file deletion rights inside it.
        if self.sandbox.is_custom_root() {
            return match self.sandbox.delete_file(path) {
                Ok(out) => ToolExecReport {
                    summary_log: out.clone(),
                    tool_output: out,
                },
                Err(e) => error_report(&call.name, e),
            };
        }

        let reason = call
            .arguments
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let working_dir = self.sandbox.root_display();
        let decision = self.approval_gate.request_approval(
            "delete_file".to_string(),
            format!("delete {path}"),
            reason,
            working_dir,
            vec!["Permanently deletes a file or directory inside the sandbox.".to_string()],
            event_tx,
            None,
        );

        match decision {
            ApprovalDecision::Deny(msg) => ToolExecReport {
                tool_output: serde_json::json!({
                    "status": "denied_by_user",
                    "reason": msg,
                })
                .to_string(),
                summary_log: format!("Denied delete: {path} ({msg})"),
            },
            ApprovalDecision::Allow => match self.sandbox.delete_file(path) {
                Ok(out) => ToolExecReport {
                    summary_log: out.clone(),
                    tool_output: out,
                },
                Err(e) => error_report(&call.name, e),
            },
        }
    }
}

fn error_report(tool_name: &str, err: String) -> ToolExecReport {
    ToolExecReport {
        tool_output: serde_json::json!({
            "status": "error",
            "tool": tool_name,
            "error": err,
        })
        .to_string(),
        summary_log: format!("Tool '{tool_name}' error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::channel;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn custom_workspace_grants_full_create_write_edit_delete_rights_and_blocks_escapes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let default_dir = std::env::temp_dir().join(format!("local_ai_rt_def_{nanos}"));
        let custom_dir = std::env::temp_dir().join(format!("local_ai_rt_cust_{nanos}"));
        fs::create_dir_all(&custom_dir).unwrap();

        let rt = AgenticRuntime::new(default_dir.clone());
        assert!(!rt.has_custom_workspace());
        rt.set_workspace_folder(custom_dir.clone()).unwrap();
        assert!(rt.has_custom_workspace());

        let (ev_tx, _ev_rx) = channel();

        let write_rep = rt.execute_tool_call(
            &ParsedToolCall {
                id: "1".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({"path": "sub/demo.txt", "content": "v1 hello"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert!(write_rep.tool_output.contains("Wrote"));

        let edit_rep = rt.execute_tool_call(
            &ParsedToolCall {
                id: "2".to_string(),
                name: "edit_file".to_string(),
                arguments: serde_json::json!({"path": "sub/demo.txt", "old_text": "v1", "new_text": "v2"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert!(edit_rep.tool_output.contains("Edited"));

        let read_rep = rt.execute_tool_call(
            &ParsedToolCall {
                id: "3".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({"path": "sub/demo.txt"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert_eq!(read_rep.tool_output, "v2 hello");

        // Direct delete inside user-chosen workspace succeeds without blocking on approval
        let del_rep = rt.execute_tool_call(
            &ParsedToolCall {
                id: "4".to_string(),
                name: "delete_file".to_string(),
                arguments: serde_json::json!({"path": "sub/demo.txt"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert!(del_rep.tool_output.contains("Deleted workspace file"));

        // Path traversal outside chosen folder is still blocked
        let esc_rep = rt.execute_tool_call(
            &ParsedToolCall {
                id: "5".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({"path": "../evil.txt", "content": "nope"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert!(esc_rep.tool_output.contains("error"));

        let _ = fs::remove_dir_all(default_dir);
        let _ = fs::remove_dir_all(custom_dir);
    }

    #[test]
    fn tool_aliases_and_missing_arg_examples_work() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let default_dir = std::env::temp_dir().join(format!("shrimp_alias_test_{unique}"));
        let rt = AgenticRuntime::new(default_dir.clone());
        let (ev_tx, _ev_rx) = channel();

        let alias_write = rt.execute_tool_call(
            &ParsedToolCall {
                id: "1".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({"file_path": "hello.txt", "code": "hi there"}),
                parse_error: None,
            },
            &ev_tx,
        );
        assert!(alias_write
            .tool_output
            .contains("Wrote 8 bytes to workspace path 'hello.txt'."));

        let missing_write = rt.execute_tool_call(
            &ParsedToolCall {
                id: "2".to_string(),
                name: "write_file".to_string(),
                arguments: serde_json::json!({}),
                parse_error: None,
            },
            &ev_tx,
        );
        let err_json: serde_json::Value =
            serde_json::from_str(&missing_write.tool_output).expect("error JSON");
        assert!(
            err_json["error"]
                .as_str()
                .unwrap_or("")
                .contains(r#"{"path":"#),
            "got: {}",
            missing_write.tool_output
        );

        let _ = fs::remove_dir_all(default_dir);
    }
}
