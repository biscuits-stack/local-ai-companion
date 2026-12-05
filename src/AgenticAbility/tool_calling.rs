use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub parse_error: Option<String>,
}

/// OpenAI-compatible function-calling definitions for Agentic mode.
pub fn agentic_tools_schema() -> Vec<Value> {
    vec![
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Execute a command prompt inside the isolated sandbox directory. Always requires human approval before execution.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {
                            "type": "string",
                            "description": "The shell command to run inside the sandbox working directory."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Short explanation for the human reviewer of why this command is needed."
                        },
                        "timeout_secs": {
                            "type": "integer",
                            "description": "Execution timeout in seconds (1 to 120, default 30)."
                        }
                    },
                    "required": ["command"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files and directories inside the isolated sandbox.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Optional relative directory inside the sandbox (defaults to sandbox root)."
                        }
                    }
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a text file inside the isolated sandbox.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the sandbox."
                        }
                    },
                    "required": ["path"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or overwrite a text file inside the active workspace folder. Keep each file concise; for multi-part websites, split into separate files (e.g., index.html, styles.css, script.js) and write one file per call.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the workspace folder."
                        },
                        "content": {
                            "type": "string",
                            "description": "Full UTF-8 text content to write."
                        }
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replace exact existing text inside a file in the active workspace folder.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative file path inside the workspace folder."
                        },
                        "old_text": {
                            "type": "string",
                            "description": "Exact existing text to replace."
                        },
                        "new_text": {
                            "type": "string",
                            "description": "Replacement text."
                        }
                    },
                    "required": ["path", "old_text", "new_text"]
                }
            }
        }),
        serde_json::json!({
            "type": "function",
            "function": {
                "name": "delete_file",
                "description": "Delete a file or directory inside the active workspace folder.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {
                            "type": "string",
                            "description": "Relative path inside the workspace folder to delete."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Short explanation for the human reviewer."
                        }
                    },
                    "required": ["path"]
                }
            }
        }),
    ]
}

fn parse_arguments_value(raw: Option<&Value>) -> (Value, Option<String>) {
    match raw {
        Some(Value::Object(map)) => (Value::Object(map.clone()), None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return (serde_json::json!({}), None);
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(val) => (val, None),
                Err(e) => (
                    serde_json::json!({ "raw": s }),
                    Some(format!("Malformed/truncated tool JSON arguments: {e}")),
                ),
            }
        }
        Some(other) => (other.clone(), None),
        None => (serde_json::json!({}), None),
    }
}

fn parse_xml_tool_call_body(body: &str, idx: usize) -> Option<ParsedToolCall> {
    let fn_start = body.find("<function=")?;
    let after_prefix = &body[fn_start + "<function=".len()..];
    let name_end = after_prefix.find('>')?;
    let name = after_prefix[..name_end].trim().to_string();
    if name.is_empty() {
        return None;
    }

    let has_close_fn = after_prefix.contains("</function>");
    let inner_start = name_end + 1;
    let inner_end = after_prefix.rfind("</function>").unwrap_or(after_prefix.len());
    let mut rest = &after_prefix[inner_start..inner_end];

    let mut args = serde_json::Map::new();
    let mut truncated_param = false;
    while let Some(p_start) = rest.find("<parameter=") {
        let after_p = &rest[p_start + "<parameter=".len()..];
        let Some(p_name_end) = after_p.find('>') else {
            truncated_param = true;
            break;
        };
        let key = after_p[..p_name_end].trim().to_string();
        let after_tag = &after_p[p_name_end + 1..];
        let Some(val_end) = after_tag.find("</parameter>") else {
            truncated_param = true;
            break;
        };
        let raw_val = after_tag[..val_end].trim();
        let parsed_val = if raw_val == "true" || raw_val == "false" {
            Value::Bool(raw_val == "true")
        } else if let Ok(n) = raw_val.parse::<i64>() {
            Value::Number(n.into())
        } else {
            Value::String(raw_val.to_string())
        };
        args.insert(key, parsed_val);
        rest = &after_tag[val_end + "</parameter>".len()..];
    }

    let parse_error = if truncated_param {
        Some("Truncated <parameter> inside <tool_call>".to_string())
    } else if !has_close_fn {
        Some("Truncated <function> block inside <tool_call>".to_string())
    } else {
        None
    };

    Some(ParsedToolCall {
        id: format!("call_xml_{idx}"),
        name,
        arguments: Value::Object(args),
        parse_error,
    })
}

fn parse_json_tool_call_body(body: &str, idx: usize) -> Option<ParsedToolCall> {
    let val = serde_json::from_str::<Value>(body.trim()).ok()?;
    let name = val
        .get("name")
        .or_else(|| val.get("function").and_then(|f| f.get("name")))
        .and_then(|v| v.as_str())?
        .trim()
        .to_string();
    if name.is_empty() {
        return None;
    }
    let (args, parse_error) = parse_arguments_value(
        val.get("arguments")
            .or_else(|| val.get("args"))
            .or_else(|| val.get("parameters"))
            .or_else(|| val.get("function").and_then(|f| f.get("arguments"))),
    );
    Some(ParsedToolCall {
        id: format!("call_json_{idx}"),
        name,
        arguments: args,
        parse_error,
    })
}

/// Extracts tool calls from standard OpenAI `choices[0].message.tool_calls` or falls back to
/// `<tool_call>...</tool_call>` blocks inside `choices[0].message.content`.
pub fn extract_tool_calls(response_json: &Value) -> Vec<ParsedToolCall> {
    let msg = response_json.get("choices").and_then(|c| c.get(0)).and_then(|c| c.get("message"));

    if let Some(arr) = msg.and_then(|m| m.get("tool_calls")).and_then(|t| t.as_array()) {
        let mut parsed = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("call_{idx}"));
            let func = item.get("function").unwrap_or(item);
            let Some(name) = func.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let (arguments, parse_error) = parse_arguments_value(func.get("arguments"));
            parsed.push(ParsedToolCall {
                id,
                name: name.trim().to_string(),
                arguments,
                parse_error,
            });
        }
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let content = msg
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let cleaned = crate::backend::strip_think_blocks(content);

    let mut out = Vec::new();
    let mut rest = cleaned.as_str();
    let mut idx = 0usize;
    while let Some(start) = rest.find("<tool_call>") {
        let after_open = &rest[start + "<tool_call>".len()..];
        let Some(end) = after_open.find("</tool_call>") else {
            out.push(ParsedToolCall {
                id: format!("call_trunc_{idx}"),
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
                parse_error: Some(
                    "Unclosed <tool_call> block (truncated before </tool_call>)".to_string(),
                ),
            });
            break;
        };
        let body = after_open[..end].trim();
        if let Some(call) =
            parse_xml_tool_call_body(body, idx).or_else(|| parse_json_tool_call_body(body, idx))
        {
            out.push(call);
        } else {
            out.push(ParsedToolCall {
                id: format!("call_malformed_{idx}"),
                name: "unknown".to_string(),
                arguments: serde_json::json!({}),
                parse_error: Some("Malformed <tool_call> block could not be parsed".to_string()),
            });
        }
        idx += 1;
        rest = &after_open[end + "</tool_call>".len()..];
    }

    out
}

/// Builds an OpenAI assistant `tool_calls` message for multi-turn context while preserving
/// exact serialized arguments (relies on turn-level context compaction for headroom).
pub fn build_compact_assistant_tool_call_message(content: &str, calls: &[ParsedToolCall]) -> Value {
    let tool_calls: Vec<Value> = calls
        .iter()
        .map(|c| {
            let args_str = match &c.arguments {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            serde_json::json!({
                "id": c.id,
                "type": "function",
                "function": {
                    "name": c.name,
                    "arguments": args_str,
                }
            })
        })
        .collect();

    serde_json::json!({
        "role": "assistant",
        "content": content,
        "tool_calls": tool_calls,
    })
}

/// Returns the first string argument matching any key in `keys`.
pub fn first_str_arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| args.get(*k).and_then(|v| v.as_str()))
}

/// Formats a concise one-line summary of a tool call for chat logs without dumping large payloads.
pub fn summarize_call_for_log(call: &ParsedToolCall) -> String {
    let raw = match call.name.as_str() {
        "write_file" => {
            let path =
                first_str_arg(&call.arguments, &["path", "file_path", "filename", "file", "target"])
                    .unwrap_or("?");
            let bytes =
                first_str_arg(&call.arguments, &["content", "text", "code", "contents", "body"])
                    .map(|s| s.len())
                    .unwrap_or(0);
            format!("Tool: write_file(path=\"{path}\", {bytes} bytes)")
        }
        "edit_file" => {
            let path =
                first_str_arg(&call.arguments, &["path", "file_path", "filename", "file", "target"])
                    .unwrap_or("?");
            format!("Tool: edit_file(path=\"{path}\")")
        }
        "read_file" | "delete_file" | "list_files" => {
            let path =
                first_str_arg(&call.arguments, &["path", "file_path", "filename", "file", "target"])
                    .unwrap_or(".");
            format!("Tool: {}(path=\"{path}\")", call.name)
        }
        "run_command" => {
            let cmd = first_str_arg(&call.arguments, &["command", "cmd"]).unwrap_or("?");
            format!("Tool: run_command(\"{cmd}\")")
        }
        _ => format!("Tool: {}({})", call.name, call.arguments),
    };
    if raw.chars().count() > 160 {
        let truncated: String = raw.chars().take(157).collect();
        format!("{truncated}...")
    } else {
        raw
    }
}

pub fn build_tool_result_message(call: &ParsedToolCall, output: &str) -> Value {
    serde_json::json!({
        "role": "tool",
        "tool_call_id": call.id,
        "name": call.name,
        "content": output,
    })
}

/// Removes any `<tool_call>...</tool_call>` blocks from text intended for display or TTS.
pub fn strip_tool_call_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<tool_call>") {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + "<tool_call>".len()..];
        if let Some(end) = after_start.find("</tool_call>") {
            rest = &after_start[end + "</tool_call>".len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_openai_tool_calls_with_string_and_object_args() {
        let resp = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "",
                    "tool_calls": [
                        {
                            "id": "call_1",
                            "type": "function",
                            "function": {
                                "name": "run_command",
                                "arguments": "{\"command\":\"dir\",\"reason\":\"list files\"}"
                            }
                        },
                        {
                            "id": "call_2",
                            "type": "function",
                            "function": {
                                "name": "read_file",
                                "arguments": { "path": "notes.txt" }
                            }
                        }
                    ]
                }
            }]
        });

        let calls = extract_tool_calls(&resp);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "run_command");
        assert_eq!(calls[0].arguments["command"], "dir");
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].arguments["path"], "notes.txt");
    }

    #[test]
    fn extracts_xml_and_json_fallback_tool_calls() {
        let xml_resp = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "<think>checking</think>\n<tool_call>\n<function=run_command>\n<parameter=command>\necho hi\n</parameter>\n<parameter=timeout_secs>\n15\n</parameter>\n</function>\n</tool_call>"
                }
            }]
        });
        let xml_calls = extract_tool_calls(&xml_resp);
        assert_eq!(xml_calls.len(), 1);
        assert_eq!(xml_calls[0].name, "run_command");
        assert_eq!(xml_calls[0].arguments["command"], "echo hi");
        assert_eq!(xml_calls[0].arguments["timeout_secs"], 15);

        let json_resp = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "<tool_call>{\"name\":\"write_file\",\"arguments\":{\"path\":\"a.txt\",\"content\":\"abc\"}}</tool_call>"
                }
            }]
        });
        let json_calls = extract_tool_calls(&json_resp);
        assert_eq!(json_calls.len(), 1);
        assert_eq!(json_calls[0].name, "write_file");
        assert_eq!(json_calls[0].arguments["path"], "a.txt");
        assert_eq!(json_calls[0].arguments["content"], "abc");
    }

    #[test]
    fn strip_tool_call_tags_cleans_display_text() {
        assert_eq!(
            strip_tool_call_tags("Checking...\n<tool_call><function=list_files></function></tool_call>\nDone."),
            "Checking...\n\nDone."
        );
    }

    #[test]
    fn detects_truncated_json_arguments_and_compacts_history() {
        let truncated_resp = serde_json::json!({
            "choices": [{
                "finish_reason": "length",
                "message": {
                    "content": "",
                    "tool_calls": [{
                        "id": "call_trunc",
                        "type": "function",
                        "function": {
                            "name": "write_file",
                            "arguments": "{\"path\":\"index.html\",\"content\":\"<!DOCTYPE html>..."
                        }
                    }]
                }
            }]
        });

        let calls = extract_tool_calls(&truncated_resp);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].parse_error.is_some());

        let big = "a".repeat(1200);
        let ok_call = ParsedToolCall {
            id: "call_ok".to_string(),
            name: "write_file".to_string(),
            arguments: serde_json::json!({"path": "index.html", "content": big}),
            parse_error: None,
        };
        let preserved = build_compact_assistant_tool_call_message("", &[ok_call.clone()]);
        let args_str = preserved["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .unwrap();
        assert!(!args_str.contains("[written:"));
        assert!(args_str.contains(&"a".repeat(1200)));
        assert!(summarize_call_for_log(&ok_call).contains("1200 bytes"));
    }

    #[test]
    fn detects_unclosed_and_malformed_xml_tool_calls() {
        let unclosed = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "Let me write the file:\n<tool_call>\n<function=write_file>\n<parameter=path>styles.css</parameter>\n<parameter=content>body { margin: 0;"
                }
            }]
        });
        let calls = extract_tool_calls(&unclosed);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].parse_error.is_some());

        let malformed = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "<tool_call>not valid xml or json</tool_call>"
                }
            }]
        });
        let bad_calls = extract_tool_calls(&malformed);
        assert_eq!(bad_calls.len(), 1);
        assert!(bad_calls[0].parse_error.is_some());

        let truncated_param = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "<tool_call><function=write_file><parameter=path>a.txt</parameter><parameter=content>abc</function></tool_call>"
                }
            }]
        });
        let trunc_calls = extract_tool_calls(&truncated_param);
        assert_eq!(trunc_calls.len(), 1);
        assert!(trunc_calls[0].parse_error.is_some());
    }

    #[test]
    fn parses_inkling_args_key_in_json_tool_call() {
        let resp = serde_json::json!({
            "choices": [{
                "message": {
                    "content": "<tool_call>{\"name\":\"write_file\",\"args\":{\"path\":\"notes.txt\",\"content\":\"hello\"}}</tool_call>"
                }
            }]
        });
        let calls = extract_tool_calls(&resp);
        assert_eq!(calls.len(), 1);
        assert!(calls[0].parse_error.is_none());
        assert_eq!(calls[0].arguments["path"], "notes.txt");
        assert_eq!(calls[0].arguments["content"], "hello");
    }
}
