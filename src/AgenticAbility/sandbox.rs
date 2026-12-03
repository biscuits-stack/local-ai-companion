use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

const MAX_READ_BYTES: usize = 16 * 1024;
const MAX_WRITE_BYTES: usize = 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 200;

/// Isolated filesystem workspace confining all agentic file operations and command execution.
#[derive(Debug)]
pub struct Sandbox {
    active_root: RwLock<PathBuf>,
    tmp_root: PathBuf,
    is_custom: AtomicBool,
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn is_placeholder_write_content(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.len() >= 80 || !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return false;
    }
    let inner = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
    inner.starts_with("written:") || inner.contains("truncated") || inner.contains("omitted")
}

impl Sandbox {
    pub fn new(default_root: PathBuf) -> Self {
        let tmp_root = default_root.join(".tmp");
        Self {
            active_root: RwLock::new(default_root),
            tmp_root,
            is_custom: AtomicBool::new(false),
        }
    }

    fn current_root(&self) -> PathBuf {
        self.active_root
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub fn is_custom_root(&self) -> bool {
        self.is_custom.load(Ordering::Relaxed)
    }

    /// Switches the active workspace to a user-selected directory, granting full read/write/edit/delete
    /// rights within it while keeping `.tmp` out of the chosen folder.
    pub fn set_root(&self, new_root: PathBuf) -> Result<PathBuf, String> {
        if !new_root.exists() {
            return Err(format!("Selected folder does not exist: {:?}", new_root));
        }
        if !new_root.is_dir() {
            return Err(format!("Selected path is not a folder: {:?}", new_root));
        }
        let canonical = fs::canonicalize(&new_root)
            .map_err(|e| format!("Failed resolving selected folder {:?}: {e}", new_root))?;
        let display_path = strip_verbatim_prefix(&canonical);

        if let Ok(mut guard) = self.active_root.write() {
            *guard = canonical;
        }
        self.is_custom.store(true, Ordering::Relaxed);
        Ok(display_path)
    }

    pub fn root_display(&self) -> String {
        strip_verbatim_prefix(&self.current_root())
            .to_string_lossy()
            .into_owned()
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.tmp_root.clone()
    }

    /// Ensures the active workspace (for default sandbox) and `.tmp` directory exist, returning the canonical root.
    pub fn ensure_ready(&self) -> Result<PathBuf, String> {
        let root = self.current_root();
        if !self.is_custom_root() {
            fs::create_dir_all(&root)
                .map_err(|e| format!("Failed creating sandbox directory {:?}: {e}", root))?;
        } else if !root.is_dir() {
            return Err(format!("Selected workspace folder is unavailable: {:?}", root));
        }

        fs::create_dir_all(&self.tmp_root)
            .map_err(|e| format!("Failed creating sandbox temp directory {:?}: {e}", self.tmp_root))?;
        fs::canonicalize(&root)
            .map_err(|e| format!("Failed canonicalizing workspace root {:?}: {e}", root))
    }

    /// Resolves a relative path strictly inside the active workspace, blocking traversal, drive prefixes,
    /// absolute paths, and symlink escapes.
    pub fn resolve_path(&self, rel: &str, allow_root: bool) -> Result<PathBuf, String> {
        if rel.contains('\0') {
            return Err("Path contains invalid null byte.".to_string());
        }

        let trimmed = rel.trim();
        if trimmed.is_empty() || trimmed == "." {
            if allow_root {
                return self.ensure_ready();
            }
            return Err("Path must not be empty or refer to workspace root.".to_string());
        }

        let rel_path = Path::new(trimmed);
        if rel_path.is_absolute() {
            return Err(format!("Absolute paths are not allowed inside workspace: {trimmed}"));
        }

        let mut clean_parts: Vec<std::ffi::OsString> = Vec::new();
        for comp in rel_path.components() {
            match comp {
                Component::Normal(part) => clean_parts.push(part.to_os_string()),
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(format!("Parent directory traversal ('..') is blocked: {trimmed}"));
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err(format!("Root/drive prefix paths are not allowed: {trimmed}"));
                }
            }
        }

        if clean_parts.is_empty() {
            if allow_root {
                return self.ensure_ready();
            }
            return Err("Path must point to a file or directory inside the workspace.".to_string());
        }

        let canonical_root = self.ensure_ready()?;
        let mut candidate = canonical_root.clone();
        for part in &clean_parts {
            candidate.push(part);
        }

        // Canonicalize the deepest existing ancestor to guard against symlink escapes.
        let mut probe = candidate.clone();
        while !probe.exists() {
            if !probe.pop() {
                break;
            }
        }
        let canonical_ancestor = fs::canonicalize(&probe)
            .map_err(|e| format!("Failed resolving workspace path {:?}: {e}", probe))?;
        if !canonical_ancestor.starts_with(&canonical_root) {
            return Err(format!("Path escapes workspace boundary: {trimmed}"));
        }

        // If target already exists (e.g. symlink), verify the canonical target itself stays inside.
        if candidate.exists() {
            let canonical_target = fs::canonicalize(&candidate)
                .map_err(|e| format!("Failed resolving workspace target {:?}: {e}", candidate))?;
            if !canonical_target.starts_with(&canonical_root) {
                return Err(format!("Target symlink escapes workspace boundary: {trimmed}"));
            }
        }

        Ok(candidate)
    }

    pub fn list_files(&self, rel_dir: Option<&str>) -> Result<String, String> {
        let dir = match rel_dir {
            Some(p) => self.resolve_path(p, true)?,
            None => self.ensure_ready()?,
        };
        if !dir.is_dir() {
            return Err(format!("Not a directory: {}", rel_dir.unwrap_or(".")));
        }

        let mut items: Vec<(bool, String, u64)> = Vec::new();
        let entries = fs::read_dir(&dir)
            .map_err(|e| format!("Failed reading workspace directory {:?}: {e}", dir))?;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".tmp" && !self.is_custom_root() {
                continue;
            }
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            items.push((is_dir, name, size));
        }

        items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));

        if items.is_empty() {
            return Ok("(workspace directory is empty)".to_string());
        }

        let total = items.len();
        let mut lines = Vec::with_capacity(total.min(MAX_LIST_ENTRIES) + 1);
        for (is_dir, name, size) in items.into_iter().take(MAX_LIST_ENTRIES) {
            if is_dir {
                lines.push(format!("[DIR]  {name}/"));
            } else {
                lines.push(format!("[FILE] {name} ({size} bytes)"));
            }
        }
        if total > MAX_LIST_ENTRIES {
            lines.push(format!("... ({} more entries omitted)", total - MAX_LIST_ENTRIES));
        }
        Ok(lines.join("\n"))
    }

    pub fn read_file(&self, rel_path: &str) -> Result<String, String> {
        let target = self.resolve_path(rel_path, false)?;
        if !target.is_file() {
            return Err(format!("File does not exist in workspace: {rel_path}"));
        }

        let bytes = fs::read(&target)
            .map_err(|e| format!("Failed reading workspace file {rel_path}: {e}"))?;
        if bytes.len() > MAX_READ_BYTES {
            let slice = &bytes[..MAX_READ_BYTES];
            let text = String::from_utf8_lossy(slice);
            Ok(format!(
                "{text}\n\n[Truncated: showing first {MAX_READ_BYTES} of {} bytes]",
                bytes.len()
            ))
        } else {
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }

    pub fn write_file(&self, rel_path: &str, content: &str) -> Result<String, String> {
        if is_placeholder_write_content(content) {
            return Err(
                "Refused to write placeholder summary text. Pass the complete actual file source code in 'content'."
                    .to_string(),
            );
        }
        if content.len() > MAX_WRITE_BYTES {
            return Err(format!(
                "Content exceeds maximum workspace write size ({} > {MAX_WRITE_BYTES} bytes).",
                content.len()
            ));
        }

        let target = self.resolve_path(rel_path, false)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating parent directories for {rel_path}: {e}"))?;
        }
        fs::write(&target, content.as_bytes())
            .map_err(|e| format!("Failed writing workspace file {rel_path}: {e}"))?;

        Ok(format!(
            "Wrote {} bytes to workspace path '{rel_path}'.",
            content.len()
        ))
    }

    pub fn edit_file(&self, rel_path: &str, old_text: &str, new_text: &str) -> Result<String, String> {
        if old_text.is_empty() {
            return Err("old_text must not be empty.".to_string());
        }
        let target = self.resolve_path(rel_path, false)?;
        if !target.is_file() {
            return Err(format!("File does not exist in workspace: {rel_path}"));
        }

        let content = fs::read_to_string(&target)
            .map_err(|e| format!("Failed reading UTF-8 file {rel_path}: {e}"))?;
        let occurrences = content.matches(old_text).count();
        if occurrences == 0 {
            return Err(format!("Target text not found in '{rel_path}'."));
        }

        let updated = content.replace(old_text, new_text);
        if updated.len() > MAX_WRITE_BYTES {
            return Err(format!(
                "Edited file exceeds maximum workspace write size ({} > {MAX_WRITE_BYTES} bytes).",
                updated.len()
            ));
        }

        fs::write(&target, updated.as_bytes())
            .map_err(|e| format!("Failed writing edited file {rel_path}: {e}"))?;

        Ok(format!(
            "Edited '{rel_path}' ({occurrences} occurrence(s) replaced, {} bytes).",
            updated.len()
        ))
    }

    pub fn delete_file(&self, rel_path: &str) -> Result<String, String> {
        let canonical_root = self.ensure_ready()?;
        let target = self.resolve_path(rel_path, false)?;
        if target == canonical_root || target == self.tmp_dir() {
            return Err("Cannot delete the workspace root directory.".to_string());
        }
        if !target.exists() {
            return Err(format!("Path does not exist in workspace: {rel_path}"));
        }

        if target.is_dir() {
            fs::remove_dir_all(&target)
                .map_err(|e| format!("Failed deleting workspace directory {rel_path}: {e}"))?;
            Ok(format!("Deleted workspace directory '{rel_path}'."))
        } else {
            fs::remove_file(&target)
                .map_err(|e| format!("Failed deleting workspace file {rel_path}: {e}"))?;
            Ok(format!("Deleted workspace file '{rel_path}'."))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("local_ai_sandbox_{label}_{nanos}"))
    }

    fn temp_sandbox() -> (PathBuf, Sandbox) {
        let dir = unique_temp_dir("test");
        let sb = Sandbox::new(dir.clone());
        (dir, sb)
    }

    #[test]
    fn blocks_path_traversal_and_absolute_paths() {
        let (dir, sb) = temp_sandbox();
        assert!(sb.resolve_path("../outside.txt", false).is_err());
        assert!(sb.resolve_path("sub/../../outside.txt", false).is_err());
        assert!(sb.resolve_path("/etc/passwd", false).is_err());
        assert!(sb.resolve_path(r"C:\Windows\System32\cmd.exe", false).is_err());
        assert!(sb.resolve_path("", false).is_err());
        assert!(sb.resolve_path(".", false).is_err());
        assert!(sb.resolve_path("", true).is_ok());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_edit_list_read_delete_roundtrip() {
        let (dir, sb) = temp_sandbox();
        let write_msg = sb.write_file("notes/hello.txt", "hello sandbox").unwrap();
        assert!(write_msg.contains("13 bytes"));

        let edit_msg = sb.edit_file("notes/hello.txt", "sandbox", "world").unwrap();
        assert!(edit_msg.contains("1 occurrence"));

        let root_listing = sb.list_files(None).unwrap();
        assert!(root_listing.contains("[DIR]  notes/"));

        let sub_listing = sb.list_files(Some("notes")).unwrap();
        assert!(sub_listing.contains("[FILE] hello.txt"));

        let read_back = sb.read_file("notes/hello.txt").unwrap();
        assert_eq!(read_back, "hello world");

        let del_msg = sb.delete_file("notes/hello.txt").unwrap();
        assert!(del_msg.contains("Deleted workspace file"));
        assert!(sb.read_file("notes/hello.txt").is_err());

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn set_root_uses_chosen_folder_without_polluting_it_with_tmp() {
        let (default_dir, sb) = temp_sandbox();
        let custom_dir = unique_temp_dir("custom");
        fs::create_dir_all(&custom_dir).unwrap();

        let chosen = sb.set_root(custom_dir.clone()).unwrap();
        assert!(sb.is_custom_root());
        assert!(!chosen.to_string_lossy().starts_with(r"\\?\"));

        sb.write_file("app.txt", "data").unwrap();
        assert!(custom_dir.join("app.txt").exists());
        assert!(!custom_dir.join(".tmp").exists());
        assert!(sb.resolve_path("../escape.txt", false).is_err());

        let _ = fs::remove_dir_all(default_dir);
        let _ = fs::remove_dir_all(custom_dir);
    }

    #[test]
    fn blocks_placeholder_write_content_but_allows_real_short_code() {
        let (dir, sb) = temp_sandbox();
        assert!(sb.write_file("styles.css", "[written: 1186 bytes]").is_err());
        assert!(sb.write_file("a.txt", "[Truncated: showing first 100 bytes]").is_err());
        assert!(sb.write_file("styles.css", "body { margin: 0; }").is_ok());
        let _ = fs::remove_dir_all(dir);
    }
}
