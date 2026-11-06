use anyhow::Result;
use ignore::WalkBuilder;
use std::fs;
use std::path::Path;

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_SYMBOLS_PER_FILE: usize = 48;
const MAX_FORMATTED_MAP_CHARS: usize = 24_000;
const MAX_SIGNATURE_CHARS: usize = 115;

const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "vendor",
    "node_modules",
    ".korkut-worktrees",
    "dist",
    "build",
    "out",
    "coverage",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".turbo",
    ".cargo",
];

#[derive(Debug, Clone, Default)]
pub struct RepoSymbolMap {
    pub files_scanned: usize,
    pub total_symbols: usize,
    pub formatted_map: String,
    pub entries: Vec<(String, Vec<String>)>,
}

/// Scans up to `max_files` source files in `workspace` (respecting `.gitignore` and skipping
/// heavy build/vendor folders) and extracts structural symbols with 1-indexed line numbers.
pub fn build_repo_map(workspace: &Path, max_files: usize) -> Result<RepoSymbolMap> {
    if max_files == 0 || !workspace.exists() {
        return Ok(RepoSymbolMap::default());
    }

    let mut walker = WalkBuilder::new(workspace);
    walker
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .sort_by_file_path(|a, b| a.cmp(b))
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if let Some(ft) = entry.file_type()
                && ft.is_dir()
                && let Some(name) = entry.file_name().to_str()
            {
                return !SKIPPED_DIRS.contains(&name);
            }
            true
        });

    let mut files_scanned = 0usize;
    let mut total_symbols = 0usize;
    let mut entries: Vec<(String, Vec<String>)> = Vec::new();

    for result in walker.build() {
        if files_scanned >= max_files {
            break;
        }
        let entry = match result {
            Ok(e) => e,
            Err(_) => continue,
        };
        let Some(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }

        let path = entry.path();
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !is_supported_extension(&ext_lower) {
            continue;
        }

        if let Ok(meta) = entry.metadata()
            && meta.len() > MAX_FILE_BYTES
        {
            continue;
        }

        let Ok(raw_bytes) = fs::read(path) else {
            continue;
        };
        if raw_bytes.contains(&0) {
            continue; // Binary file guard
        }
        let Ok(source) = String::from_utf8(raw_bytes) else {
            continue;
        };

        files_scanned += 1;
        let symbols = extract_symbols_for_extension(&ext_lower, &source);
        total_symbols += symbols.len();

        if !symbols.is_empty() {
            let rel_path = path
                .strip_prefix(workspace)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            entries.push((rel_path, symbols));
        }
    }

    let formatted_map = format_symbol_tree(&entries, files_scanned, total_symbols);

    Ok(RepoSymbolMap {
        files_scanned,
        total_symbols,
        formatted_map,
        entries,
    })
}

/// Pure symbol extractor exposed for unit testing and direct single-file inspection.
pub fn extract_symbols_for_extension(ext: &str, source: &str) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut in_block_comment = false;
    let mut in_py_docstring: Option<&str> = None;

    for (idx, &raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Handle Python triple-quoted docstrings so code examples in docstrings are skipped
        if matches!(ext, "py" | "pyi") {
            if let Some(delim) = in_py_docstring {
                if trimmed.contains(delim) {
                    in_py_docstring = None;
                }
                continue;
            }
            for delim in ["\"\"\"", "'''"] {
                if let Some(rest) = trimmed.strip_prefix(delim) {
                    if !rest.contains(delim) {
                        in_py_docstring = Some(delim);
                    }
                    break;
                }
            }
            if in_py_docstring.is_some()
                || trimmed.starts_with("\"\"\"")
                || trimmed.starts_with("'''")
                || trimmed.starts_with('#')
            {
                continue;
            }
        } else {
            // Handle C-family /* ... */ block comments
            if in_block_comment {
                if let Some(end_pos) = trimmed.find("*/") {
                    in_block_comment = false;
                    let after = trimmed[end_pos + 2..].trim();
                    if after.is_empty() {
                        continue;
                    }
                } else {
                    continue;
                }
            }
            if trimmed.starts_with("/*") {
                if !trimmed.contains("*/") {
                    in_block_comment = true;
                }
                continue;
            }
            if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with('#') {
                continue;
            }
        }

        let indent = leading_indent_spaces(raw_line);
        let matched = match ext {
            "rs" => match_rust_symbol(trimmed, indent),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => match_ts_js_symbol(trimmed, indent),
            "py" | "pyi" => match_python_symbol(trimmed, indent),
            "go" => match_go_symbol(trimmed, indent),
            "swift" => match_swift_symbol(trimmed, indent),
            "kt" | "kts" | "java" => match_jvm_symbol(trimmed, indent),
            "c" | "h" | "cpp" | "hpp" | "cc" | "hh" | "cxx" => match_c_cpp_symbol(trimmed, indent),
            _ => false,
        };

        if matched {
            let sig = compact_signature(&lines, idx, MAX_SIGNATURE_CHARS);
            if !sig.is_empty() {
                symbols.push(format!("L{}: {}", idx + 1, sig));
            }
        }
    }

    symbols
}

fn is_supported_extension(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "py"
            | "pyi"
            | "go"
            | "swift"
            | "kt"
            | "kts"
            | "java"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "hh"
            | "cxx"
    )
}

fn leading_indent_spaces(line: &str) -> usize {
    let mut count = 0;
    for ch in line.chars() {
        match ch {
            ' ' => count += 1,
            '\t' => count += 4,
            _ => break,
        }
    }
    count
}

fn has_keyword_prefix(s: &str, kw: &str) -> bool {
    if let Some(rest) = s.strip_prefix(kw) {
        rest.starts_with(|c: char| c.is_whitespace() || c == '<' || c == '(')
    } else {
        false
    }
}

fn strip_rust_visibility(s: &str) -> &str {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix("pub") {
        let rest = rest.trim_start();
        if let Some(after_paren) = rest.strip_prefix('(') {
            if let Some(close_idx) = after_paren.find(')') {
                return after_paren[close_idx + 1..].trim_start();
            }
        } else if rest.len() < s.len() - 3 {
            return rest;
        }
    }
    s
}

fn match_rust_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 8 {
        return false;
    }
    let mut core = strip_rust_visibility(trimmed);
    loop {
        let prev = core;
        for kw in ["default ", "const ", "async ", "unsafe "] {
            if let Some(rest) = core.strip_prefix(kw) {
                core = rest.trim_start();
            }
        }
        if core.len() == prev.len() {
            break;
        }
    }

    has_keyword_prefix(core, "fn")
        || has_keyword_prefix(core, "struct")
        || has_keyword_prefix(core, "enum")
        || has_keyword_prefix(core, "trait")
        || has_keyword_prefix(core, "impl")
        || (indent == 0 && (has_keyword_prefix(core, "mod") || has_keyword_prefix(core, "type")))
}

fn match_ts_js_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 6 {
        return false;
    }
    let s = trimmed
        .strip_prefix("export ")
        .unwrap_or(trimmed)
        .trim_start();
    let s = s.strip_prefix("default ").unwrap_or(s).trim_start();
    let s = s.strip_prefix("declare ").unwrap_or(s).trim_start();
    let s = s.strip_prefix("abstract ").unwrap_or(s).trim_start();
    let s = s.strip_prefix("async ").unwrap_or(s).trim_start();

    if has_keyword_prefix(s, "function")
        || has_keyword_prefix(s, "class")
        || has_keyword_prefix(s, "interface")
        || has_keyword_prefix(s, "type")
        || has_keyword_prefix(s, "enum")
    {
        return true;
    }

    // Exported arrow functions: `export const foo = (...) =>` or `export const foo = async (`
    if trimmed.starts_with("export const ") && (trimmed.contains("=>") || trimmed.contains("= (")) {
        return true;
    }

    false
}

fn match_python_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 8 {
        return false;
    }
    has_keyword_prefix(trimmed, "def")
        || trimmed.starts_with("async def ")
        || has_keyword_prefix(trimmed, "class")
}

fn match_go_symbol(trimmed: &str, indent: usize) -> bool {
    indent == 0 && (has_keyword_prefix(trimmed, "func") || has_keyword_prefix(trimmed, "type"))
}

fn match_swift_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 8 {
        return false;
    }
    let mut s = trimmed;
    for kw in [
        "public ",
        "internal ",
        "private ",
        "fileprivate ",
        "open ",
        "final ",
        "static ",
        "override ",
        "mutating ",
    ] {
        if let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    has_keyword_prefix(s, "func")
        || has_keyword_prefix(s, "struct")
        || has_keyword_prefix(s, "class")
        || has_keyword_prefix(s, "enum")
        || has_keyword_prefix(s, "protocol")
        || has_keyword_prefix(s, "actor")
        || has_keyword_prefix(s, "extension")
}

fn match_jvm_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 8 {
        return false;
    }
    let mut s = trimmed;
    loop {
        let prev = s;
        for kw in [
            "public ",
            "private ",
            "protected ",
            "internal ",
            "open ",
            "final ",
            "abstract ",
            "static ",
            "suspend ",
            "inline ",
            "data ",
            "sealed ",
            "override ",
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        if s.len() == prev.len() {
            break;
        }
    }

    has_keyword_prefix(s, "fun")
        || has_keyword_prefix(s, "class")
        || has_keyword_prefix(s, "interface")
        || has_keyword_prefix(s, "object")
        || has_keyword_prefix(s, "enum")
        || has_keyword_prefix(s, "record")
}

fn match_c_cpp_symbol(trimmed: &str, indent: usize) -> bool {
    if indent > 4 {
        return false;
    }
    let s = trimmed.strip_prefix("template").map(|_| trimmed).unwrap_or(trimmed);
    if has_keyword_prefix(s, "struct")
        || has_keyword_prefix(s, "class")
        || has_keyword_prefix(s, "enum")
        || has_keyword_prefix(s, "namespace")
        || has_keyword_prefix(s, "typedef")
    {
        return true;
    }

    // Top-level C/C++ function heuristic
    if indent == 0
        && trimmed.contains('(')
        && !trimmed.ends_with(';')
        && !trimmed.starts_with("if ")
        && !trimmed.starts_with("if(")
        && !trimmed.starts_with("for ")
        && !trimmed.starts_with("for(")
        && !trimmed.starts_with("while ")
        && !trimmed.starts_with("while(")
        && !trimmed.starts_with("switch ")
        && !trimmed.starts_with("return ")
    {
        return true;
    }
    false
}

/// Joins multi-line declarations up to `{` or `:` (for Python) and normalizes whitespace.
fn compact_signature(lines: &[&str], start_idx: usize, max_chars: usize) -> String {
    let mut combined = String::new();
    let mut paren_depth: i32 = 0;
    let mut saw_open_paren = false;

    let end_idx = (start_idx + 7).min(lines.len());
    for line in &lines[start_idx..end_idx] {
        let clean = strip_inline_comment(line).trim();
        if clean.is_empty() {
            continue;
        }
        if !combined.is_empty() {
            combined.push(' ');
        }
        combined.push_str(clean);

        for ch in clean.chars() {
            if ch == '(' {
                paren_depth += 1;
                saw_open_paren = true;
            } else if ch == ')' {
                paren_depth = (paren_depth - 1).max(0);
            }
        }

        if clean.contains('{') || clean.ends_with(';') {
            break;
        }
        if !saw_open_paren || paren_depth == 0 {
            // Check if next line only starts `{` or return arrow `->`
            break;
        }
    }

    // Strip body starter `{ ...`
    if let Some(brace_idx) = combined.find('{') {
        combined.truncate(brace_idx);
    }
    let normalized = combined
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(';')
        .trim()
        .to_string();

    truncate_chars(&normalized, max_chars)
}

fn strip_inline_comment(line: &str) -> &str {
    if let Some(idx) = line.find(" //") {
        &line[..idx]
    } else {
        line
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = s.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn format_symbol_tree(
    entries: &[(String, Vec<String>)],
    files_scanned: usize,
    total_symbols: usize,
) -> String {
    if entries.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    let mut truncated = false;
    let per_file_cap = if entries.len() > 1 {
        (MAX_FORMATTED_MAP_CHARS / entries.len().max(1) / 64).clamp(6, MAX_SYMBOLS_PER_FILE)
    } else {
        MAX_SYMBOLS_PER_FILE
    };

    for (rel_path, symbols) in entries {
        let header = format!("{rel_path}:\n");
        if out.len() + header.len() > MAX_FORMATTED_MAP_CHARS {
            truncated = true;
            break;
        }
        out.push_str(&header);

        for (idx, sym) in symbols.iter().enumerate() {
            if idx >= per_file_cap {
                let rem = symbols.len() - idx;
                let more_line = format!("  ... (+{rem} sembol daha)\n");
                if out.len() + more_line.len() <= MAX_FORMATTED_MAP_CHARS {
                    out.push_str(&more_line);
                }
                break;
            }
            let line = format!("  {sym}\n");
            if out.len() + line.len() > MAX_FORMATTED_MAP_CHARS {
                truncated = true;
                break;
            }
            out.push_str(&line);
        }

        if truncated {
            break;
        }
    }

    if truncated {
        out.push_str(&format!(
            "... (harita kısaltıldı: {files_scanned} dosya tarandı, toplam {total_symbols} sembol)\n"
        ));
    }

    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn extracts_rust_typescript_python_and_go_symbols() {
        let rust_src = r#"
// Commented pub fn ignored_fn() {}
pub struct SandboxRunner {
    strict: bool,
}

pub enum PolicyMode {
    Strict,
}

pub trait Executor {
    fn execute(&self);
}

impl SandboxRunner {
    pub async fn generate_seatbelt_profile(
        workspace: &str,
        allow_net: bool,
    ) -> String {
        String::new()
    }
}
"#;
        let rs_syms = extract_symbols_for_extension("rs", rust_src);
        assert!(rs_syms.iter().any(|s| s.contains("pub struct SandboxRunner")));
        assert!(rs_syms.iter().any(|s| s.contains("pub enum PolicyMode")));
        assert!(rs_syms.iter().any(|s| s.contains("pub trait Executor")));
        assert!(rs_syms.iter().any(|s| s.contains("impl SandboxRunner")));
        assert!(
            rs_syms
                .iter()
                .any(|s| s.contains("pub async fn generate_seatbelt_profile( workspace: &str, allow_net: bool, ) -> String")
                    || s.contains("pub async fn generate_seatbelt_profile("))
        );
        assert!(!rs_syms.iter().any(|s| s.contains("ignored_fn")));

        let ts_src = r#"
export interface AgentConfig {
  model: string;
}
export async function streamChat(prompt: string): Promise<void> {}
class InternalQueue {}
"#;
        let ts_syms = extract_symbols_for_extension("ts", ts_src);
        assert_eq!(ts_syms.len(), 3);

        let py_src = r#"
"""
def fake_in_docstring():
    pass
"""
class MemoryIndex:
    async def query_fts(self, q: str):
        return []
"#;
        let py_syms = extract_symbols_for_extension("py", py_src);
        assert_eq!(py_syms.len(), 2);
        assert!(!py_syms.iter().any(|s| s.contains("fake_in_docstring")));

        let go_src = "package main\ntype Server struct {}\nfunc (s *Server) Start() error { return nil }\n";
        let go_syms = extract_symbols_for_extension("go", go_src);
        assert_eq!(go_syms.len(), 2);
    }

    #[test]
    fn builds_repo_map_skipping_ignored_and_vendor_dirs() {
        let temp_dir = std::env::temp_dir().join(format!("korkut_idx_test_{}", Uuid::new_v4()));
        fs::create_dir_all(temp_dir.join("src")).unwrap();
        fs::create_dir_all(temp_dir.join("vendor/dep")).unwrap();
        fs::create_dir_all(temp_dir.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(temp_dir.join(".korkut-worktrees/w1/src")).unwrap();

        fs::write(
            temp_dir.join("src/lib.rs"),
            "pub struct CoreEngine;\npub fn boot() {}\n",
        )
        .unwrap();
        fs::write(temp_dir.join("vendor/dep/lib.rs"), "pub fn vendored() {}\n").unwrap();
        fs::write(
            temp_dir.join("node_modules/pkg/index.js"),
            "export function bloat() {}\n",
        )
        .unwrap();
        fs::write(
            temp_dir.join(".korkut-worktrees/w1/src/lib.rs"),
            "pub fn worktree_dup() {}\n",
        )
        .unwrap();

        let map = build_repo_map(&temp_dir, 50).unwrap();
        assert_eq!(map.files_scanned, 1);
        assert_eq!(map.total_symbols, 2);
        assert!(map.formatted_map.contains("src/lib.rs:"));
        assert!(map.formatted_map.contains("L1: pub struct CoreEngine"));
        assert!(map.formatted_map.contains("L2: pub fn boot()"));
        assert!(!map.formatted_map.contains("vendored"));
        assert!(!map.formatted_map.contains("bloat"));
        assert!(!map.formatted_map.contains("worktree_dup"));

        // Also verify indexing directly INSIDE a `.korkut-worktrees/w1` workspace works!
        let wt_map = build_repo_map(&temp_dir.join(".korkut-worktrees/w1"), 50).unwrap();
        assert_eq!(wt_map.files_scanned, 1);
        assert!(wt_map.formatted_map.contains("worktree_dup"));

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn indexes_own_korkut_repository_and_respects_max_files() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let full_map = build_repo_map(root, 50).unwrap();
        assert!(full_map.files_scanned >= 6);
        assert!(full_map.total_symbols >= 20);
        assert!(full_map.formatted_map.contains("src/indexer.rs:"));

        let capped = build_repo_map(root, 2).unwrap();
        assert_eq!(capped.files_scanned, 2);
    }
}
