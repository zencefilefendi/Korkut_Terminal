use crate::sandbox::best_effort_canonicalize;
use crate::types::WorktreeInfo;
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Instant;

const WORKTREES_DIR_NAME: &str = ".korkut-worktrees";
const TASK_TITLE_META_FILE: &str = "korkut_task_title";
const RUST_DEBUG_CACHE_ENTRIES: &[&str] = &["deps", "build", ".fingerprint", "incremental"];

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn clonefile(
        src: *const libc::c_char,
        dst: *const libc::c_char,
        flags: u32,
    ) -> libc::c_int;
}

/// Telemetry-free local statistics for APFS Copy-on-Write Rust `target/` cache warming (`TurboRust`).
#[derive(Debug, Clone, Default)]
pub struct CacheCloneStats {
    pub entries_cloned: usize,
    pub used_apfs_cow: bool,
    pub duration_ms: u64,
}

pub struct WorktreeManager {
    workspace: PathBuf,
}

impl WorktreeManager {
    pub fn new(workspace: PathBuf) -> Self {
        Self { workspace }
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace
    }

    pub fn is_git_repo(&self) -> bool {
        let Ok(out) = self.git_in(&self.workspace, &["rev-parse", "--is-inside-work-tree"]) else {
            return false;
        };
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true"
    }

    pub fn has_commits(&self) -> bool {
        self.git_in(&self.workspace, &["rev-parse", "--verify", "HEAD"])
            .is_ok_and(|out| out.status.success())
    }

    pub fn create_worker_worktree(
        &self,
        worker_id: &str,
        task_title: &str,
    ) -> Result<WorktreeInfo> {
        if !self.is_git_repo() {
            bail!(
                "Çalışma alanı bir Git deposu değil: {}",
                self.workspace.display()
            );
        }
        if !self.has_commits() {
            bail!(
                "Git deposunda henüz hiç commit (HEAD) yok; worktree oluşturmak için en az bir commit gereklidir."
            );
        }

        self.ensure_worktree_dir_excluded();

        let sanitized_id = sanitize_worker_id(worker_id);
        let branch = format!("korkut/swarm-{sanitized_id}");
        let wt_root = self.workspace.join(WORKTREES_DIR_NAME);
        fs::create_dir_all(&wt_root)
            .with_context(|| format!("Worktree kök dizini oluşturulamadı: {}", wt_root.display()))?;

        let wt_path = wt_root.join(&sanitized_id);

        // Clean up any stale worktree at the same path from a prior interrupted session
        if wt_path.exists() {
            let _ = self.git_in(
                &self.workspace,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    &wt_path.to_string_lossy(),
                ],
            );
            if wt_path.exists() {
                let _ = fs::remove_dir_all(&wt_path);
            }
            let _ = self.git_in(&self.workspace, &["worktree", "prune"]);
        }

        let wt_path_str = wt_path.to_string_lossy().into_owned();
        let add_out = self.git_in(
            &self.workspace,
            &["worktree", "add", "-B", &branch, &wt_path_str, "HEAD"],
        )?;

        if !add_out.status.success() {
            bail!(
                "git worktree add başarısız oldu ({}): {}",
                branch,
                combined_output(&add_out)
            );
        }

        let canon_wt_path = wt_path.canonicalize().unwrap_or(wt_path);
        self.write_task_title_metadata(&canon_wt_path, task_title);

        let wt_info = WorktreeInfo {
            id: sanitized_id,
            branch,
            path: canon_wt_path,
            task_title: task_title.to_string(),
        };
        let _ = self.warm_rust_target_cow(&wt_info);

        Ok(wt_info)
    }

    /// Warms `wt_info.path.join("target")` from the main workspace's `target/` directory using
    /// macOS APFS `clonefile(2)` Copy-on-Write (`TurboRust`), while stripping `.cargo-lock` files
    /// so parallel Swarm agents never contend on Cargo locks.
    pub fn warm_rust_target_cow(&self, wt_info: &WorktreeInfo) -> Result<CacheCloneStats> {
        let started = Instant::now();
        let src_target = self.workspace.join("target");
        if !src_target.is_dir() {
            return Ok(CacheCloneStats {
                entries_cloned: 0,
                used_apfs_cow: false,
                duration_ms: started.elapsed().as_millis() as u64,
            });
        }

        let dst_target = wt_info.path.join("target");
        fs::create_dir_all(&dst_target).with_context(|| {
            format!(
                "Worktree target dizini oluşturulamadı: {}",
                dst_target.display()
            )
        })?;

        // Match Cargo's own `target/.gitignore` (`*`) so untracked cache artifacts never pollute git status/diffs.
        let target_gitignore = dst_target.join(".gitignore");
        if !target_gitignore.exists() {
            let _ = fs::write(&target_gitignore, "*\n");
        }

        let mut entries_cloned = 0usize;
        let mut used_apfs_cow = false;

        for top_meta in ["CACHEDIR.TAG", ".rustc_info.json"] {
            let src_file = src_target.join(top_meta);
            if src_file.exists() {
                let dst_file = dst_target.join(top_meta);
                let cow = clone_entry_cow_or_copy(&src_file, &dst_file)?;
                entries_cloned += 1;
                used_apfs_cow |= cow;
            }
        }

        let src_debug = src_target.join("debug");
        if src_debug.is_dir() {
            let dst_debug = dst_target.join("debug");
            fs::create_dir_all(&dst_debug).with_context(|| {
                format!(
                    "Worktree target/debug dizini oluşturulamadı: {}",
                    dst_debug.display()
                )
            })?;

            for entry_name in RUST_DEBUG_CACHE_ENTRIES {
                let src_entry = src_debug.join(entry_name);
                if src_entry.exists() {
                    let dst_entry = dst_debug.join(entry_name);
                    let cow = clone_entry_cow_or_copy(&src_entry, &dst_entry)?;
                    entries_cloned += 1;
                    used_apfs_cow |= cow;
                }
            }
        }

        purge_cargo_locks(&dst_target);

        Ok(CacheCloneStats {
            entries_cloned,
            used_apfs_cow,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    pub fn list_worktrees(&self) -> Vec<WorktreeInfo> {
        let Ok(out) = self.git_in(&self.workspace, &["worktree", "list", "--porcelain"]) else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }

        let canon_wt_root = best_effort_canonicalize(&self.workspace.join(WORKTREES_DIR_NAME));
        let raw_wt_root = self.workspace.join(WORKTREES_DIR_NAME);

        let text = String::from_utf8_lossy(&out.stdout);
        let mut results = Vec::new();
        let mut cur_path: Option<PathBuf> = None;
        let mut cur_branch: Option<String> = None;

        for line in text.lines().chain(std::iter::once("")) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if let Some(path) = cur_path.take() {
                    let branch = cur_branch.take().unwrap_or_else(|| "HEAD".to_string());
                    let is_managed = path.starts_with(&canon_wt_root)
                        || path.starts_with(&raw_wt_root)
                        || path
                            .components()
                            .any(|c| c.as_os_str() == WORKTREES_DIR_NAME);

                    if is_managed {
                        let id = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("worker")
                            .to_string();
                        let task_title = self
                            .read_task_title_metadata(&path)
                            .unwrap_or_else(|| branch.clone());
                        results.push(WorktreeInfo {
                            id,
                            branch,
                            path,
                            task_title,
                        });
                    }
                } else {
                    cur_branch = None;
                }
                continue;
            }

            if let Some(p) = trimmed.strip_prefix("worktree ") {
                cur_path = Some(PathBuf::from(p.trim()));
            } else if let Some(b) = trimmed.strip_prefix("branch ") {
                let short = b.trim().strip_prefix("refs/heads/").unwrap_or(b.trim());
                cur_branch = Some(short.to_string());
            }
        }

        results
    }

    pub fn diff_worktree(&self, info: &WorktreeInfo) -> Result<String> {
        if !info.path.exists() {
            bail!("Worktree dizini bulunamadı: {}", info.path.display());
        }

        // Stage intent-to-add (`-N`) so newly created untracked files appear in `git diff HEAD`!
        let _ = self.git_in(&info.path, &["add", "-N", "."]);

        let status_out = self.git_in(&info.path, &["status", "--short"])?;
        let diff_out = self.git_in(&info.path, &["diff", "HEAD"])?;

        let status_str = String::from_utf8_lossy(&status_out.stdout)
            .trim_end()
            .to_string();
        let diff_str = String::from_utf8_lossy(&diff_out.stdout)
            .trim_end()
            .to_string();

        if status_str.is_empty() && diff_str.is_empty() {
            return Ok(String::new());
        }
        if diff_str.is_empty() {
            return Ok(status_str);
        }
        if status_str.is_empty() {
            return Ok(diff_str);
        }

        Ok(format!("{status_str}\n\n{diff_str}"))
    }

    pub fn merge_worktree(&self, info: &WorktreeInfo) -> Result<String> {
        if !info.path.exists() {
            bail!("Worktree dizini bulunamadı: {}", info.path.display());
        }

        // 1. Stage & commit any uncommitted changes inside the isolated worktree
        let status_out = self.git_in(&info.path, &["status", "--porcelain"])?;
        let is_dirty = !String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .is_empty();

        if is_dirty {
            let add_out = self.git_in(&info.path, &["add", "-A"])?;
            if !add_out.status.success() {
                bail!(
                    "Worktree değişiklikleri sahnelenemedi (git add -A): {}",
                    combined_output(&add_out)
                );
            }

            let commit_msg = format!("korkut-swarm: {}", info.task_title.trim());
            let commit_out = self.git_commit_with_identity(&info.path, &["commit", "-m", &commit_msg])?;
            if !commit_out.status.success() {
                bail!(
                    "Worktree commit işlemi başarısız oldu: {}",
                    combined_output(&commit_out)
                );
            }
        }

        // 2. Check if the worker branch has any commits ahead of the main workspace's HEAD
        let ahead_out = self.git_in(
            &self.workspace,
            &["rev-list", "--count", &format!("HEAD..{}", info.branch)],
        )?;
        let ahead_count: usize = String::from_utf8_lossy(&ahead_out.stdout)
            .trim()
            .parse()
            .unwrap_or(0);

        if ahead_count == 0 {
            return Ok(format!(
                "'{}' dalında birleştirilecek yeni commit yok.",
                info.branch
            ));
        }

        // 3. Merge into main workspace cleanly with `--no-ff`; abort immediately on conflict!
        let merge_msg = format!("Merge korkut-swarm ({}): {}", info.id, info.task_title.trim());
        let merge_out = self.git_commit_with_identity(
            &self.workspace,
            &["merge", "--no-ff", "-m", &merge_msg, &info.branch],
        )?;

        if !merge_out.status.success() {
            let err_details = combined_output(&merge_out);
            // Roll back any partial merge state so `self.workspace` stays completely clean!
            let _ = self.git_in(&self.workspace, &["merge", "--abort"]);
            bail!(
                "'{}' dalı ana çalışma alanına birleştirilirken çakışma oluştu (otomatik geri alındı): {}",
                info.branch,
                err_details
            );
        }

        Ok(String::from_utf8_lossy(&merge_out.stdout)
            .trim()
            .to_string())
    }

    pub fn remove_worktree(&self, info: &WorktreeInfo) -> Result<()> {
        let wt_path_str = info.path.to_string_lossy().into_owned();
        let rm_out = self.git_in(
            &self.workspace,
            &["worktree", "remove", "--force", &wt_path_str],
        )?;

        if !rm_out.status.success() && info.path.exists() {
            fs::remove_dir_all(&info.path).with_context(|| {
                format!("Worktree dizini silinemedi: {}", info.path.display())
            })?;
            let _ = self.git_in(&self.workspace, &["worktree", "prune"]);
        }

        // Delete temporary swarm branch (ignore failure if already absent)
        let _ = self.git_in(&self.workspace, &["branch", "-D", &info.branch]);

        // Remove `.korkut-worktrees` parent folder if now completely empty
        let wt_root = self.workspace.join(WORKTREES_DIR_NAME);
        if wt_root.is_dir()
            && fs::read_dir(&wt_root)
                .ok()
                .is_some_and(|mut d| d.next().is_none())
        {
            let _ = fs::remove_dir(&wt_root);
        }

        Ok(())
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> Result<Output> {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .with_context(|| format!("git komutu çalıştırılamadı: git {:?}", args))
    }

    fn git_commit_with_identity(&self, dir: &Path, args: &[&str]) -> Result<Output> {
        let has_email = self
            .git_in(dir, &["config", "user.email"])
            .is_ok_and(|o| o.status.success() && !o.stdout.is_empty());

        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir);
        if !has_email {
            cmd.args([
                "-c",
                "user.name=Korkut Swarm",
                "-c",
                "user.email=swarm@korkut.local",
            ]);
        }
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .with_context(|| format!("git komutu çalıştırılamadı: git {:?}", args))
    }

    fn ensure_worktree_dir_excluded(&self) {
        let Ok(out) = self.git_in(&self.workspace, &["rev-parse", "--git-path", "info/exclude"])
        else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let raw_rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if raw_rel.is_empty() {
            return;
        }
        let exclude_path = if Path::new(&raw_rel).is_absolute() {
            PathBuf::from(raw_rel)
        } else {
            self.workspace.join(raw_rel)
        };

        if let Some(parent) = exclude_path.parent() {
            let _ = fs::create_dir_all(parent);
        }

        let marker = format!("{WORKTREES_DIR_NAME}/");
        let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
        if !existing.lines().any(|l| l.trim() == marker || l.trim() == WORKTREES_DIR_NAME) {
            let mut updated = existing;
            if !updated.is_empty() && !updated.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&marker);
            updated.push('\n');
            let _ = fs::write(&exclude_path, updated);
        }
    }

    fn worktree_git_admin_dir(&self, wt_path: &Path) -> Option<PathBuf> {
        let out = self
            .git_in(wt_path, &["rev-parse", "--git-dir"])
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if raw.is_empty() {
            return None;
        }
        let p = PathBuf::from(&raw);
        if p.is_absolute() {
            Some(p)
        } else {
            Some(wt_path.join(p))
        }
    }

    fn write_task_title_metadata(&self, wt_path: &Path, task_title: &str) {
        if let Some(admin_dir) = self.worktree_git_admin_dir(wt_path) {
            let _ = fs::write(admin_dir.join(TASK_TITLE_META_FILE), task_title);
        }
    }

    fn read_task_title_metadata(&self, wt_path: &Path) -> Option<String> {
        let admin_dir = self.worktree_git_admin_dir(wt_path)?;
        fs::read_to_string(admin_dir.join(TASK_TITLE_META_FILE))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

pub fn sanitize_worker_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;

    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }

    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "worker".to_string()
    } else {
        trimmed.to_string()
    }
}

fn combined_output(out: &Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => format!("exit status {}", out.status),
        (false, true) => stdout,
        (true, false) => stderr,
        (false, false) => format!("{stderr} ({stdout})"),
    }
}

fn clone_entry_cow_or_copy(src: &Path, dst: &Path) -> Result<bool> {
    if fs::symlink_metadata(dst).is_ok() {
        if dst.is_dir() && !dst.is_symlink() {
            fs::remove_dir_all(dst)
                .with_context(|| format!("Failed to clear existing {}", dst.display()))?;
        } else {
            fs::remove_file(dst)
                .with_context(|| format!("Failed to remove existing {}", dst.display()))?;
        }
    }

    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        if let (Ok(c_src), Ok(c_dst)) = (
            CString::new(src.as_os_str().as_bytes()),
            CString::new(dst.as_os_str().as_bytes()),
        ) {
            let rc = unsafe { clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) };
            if rc == 0 {
                return Ok(true);
            }
        }
    }

    copy_entry_without_cargo_locks(src, dst)?;
    Ok(false)
}

fn copy_entry_without_cargo_locks(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)
        .with_context(|| format!("Failed to stat {}", src.display()))?;

    if meta.is_dir() {
        fs::create_dir_all(dst)
            .with_context(|| format!("Failed to create directory {}", dst.display()))?;
        for entry_res in fs::read_dir(src)
            .with_context(|| format!("Failed to read directory {}", src.display()))?
        {
            let entry = entry_res?;
            let name = entry.file_name();
            if name == ".cargo-lock" {
                continue;
            }
            copy_entry_without_cargo_locks(&entry.path(), &dst.join(name))?;
        }
    } else if meta.is_file() {
        fs::copy(src, dst)
            .with_context(|| format!("Failed to copy {} -> {}", src.display(), dst.display()))?;
    }

    Ok(())
}

fn purge_cargo_locks(target_dir: &Path) {
    for candidate in [
        target_dir.join(".cargo-lock"),
        target_dir.join("debug").join(".cargo-lock"),
        target_dir.join("release").join(".cargo-lock"),
    ] {
        if fs::symlink_metadata(&candidate).is_ok() {
            let _ = fs::remove_file(&candidate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn init_temp_git_repo(prefix: &str) -> PathBuf {
        let dir = PathBuf::from(format!("/tmp/{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap_or(dir);

        Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&dir)
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Korkut Test"])
            .current_dir(&dir)
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@korkut.local"])
            .current_dir(&dir)
            .output()
            .unwrap();

        fs::write(dir.join("lib.rs"), "pub fn base() -> i32 { 1 }\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(&dir)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "initial commit"])
            .current_dir(&dir)
            .output()
            .unwrap();

        dir
    }

    #[test]
    fn test_worktree_lifecycle_create_diff_merge_and_remove() {
        let repo = init_temp_git_repo("korkut-wt-lifecycle");
        let mgr = WorktreeManager::new(repo.clone());

        assert!(mgr.is_git_repo());
        assert!(mgr.has_commits());

        let wt = mgr
            .create_worker_worktree("Coder #1 / Auth!", "JWT doğrulayıcı ekle")
            .expect("create worktree");
        assert_eq!(wt.id, "coder-1-auth");
        assert_eq!(wt.branch, "korkut/swarm-coder-1-auth");
        assert!(wt.path.exists());

        // Listed in active `.korkut-worktrees`
        let listed = mgr.list_worktrees();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "coder-1-auth");
        assert_eq!(listed[0].task_title, "JWT doğrulayıcı ekle");

        // Modify tracked file AND create a brand-new untracked file inside the worktree
        fs::write(
            wt.path.join("lib.rs"),
            "pub fn base() -> i32 { 42 }\n",
        )
        .unwrap();
        fs::write(
            wt.path.join("auth.rs"),
            "pub fn verify_token(tok: &str) -> bool { !tok.is_empty() }\n",
        )
        .unwrap();

        // `diff_worktree` captures BOTH modified `lib.rs` and newly created `auth.rs`!
        let diff = mgr.diff_worktree(&wt).expect("diff worktree");
        assert!(diff.contains("+pub fn base() -> i32 { 42 }"));
        assert!(diff.contains("+pub fn verify_token"));

        // Main workspace has NOT been touched before merge
        assert!(!repo.join("auth.rs").exists());

        // Merge worktree into main workspace
        let merge_summary = mgr.merge_worktree(&wt).expect("merge worktree");
        assert!(!merge_summary.is_empty());
        assert!(repo.join("auth.rs").exists());
        assert!(
            fs::read_to_string(repo.join("lib.rs"))
                .unwrap()
                .contains("42")
        );

        // Remove worktree & temporary branch
        mgr.remove_worktree(&wt).expect("remove worktree");
        assert!(!wt.path.exists());
        assert!(mgr.list_worktrees().is_empty());

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn test_worktree_merge_conflict_aborts_cleanly_without_corrupting_workspace() {
        let repo = init_temp_git_repo("korkut-wt-conflict");
        let mgr = WorktreeManager::new(repo.clone());

        let wt1 = mgr
            .create_worker_worktree("worker-a", "A değişikliği")
            .unwrap();
        let wt2 = mgr
            .create_worker_worktree("worker-b", "B çakışan değişikliği")
            .unwrap();

        fs::write(wt1.path.join("lib.rs"), "pub fn base() -> i32 { 100 }\n").unwrap();
        fs::write(wt2.path.join("lib.rs"), "pub fn base() -> i32 { 999 }\n").unwrap();

        // First worker merges cleanly
        mgr.merge_worktree(&wt1).expect("wt1 should merge cleanly");
        mgr.remove_worktree(&wt1).unwrap();

        // Second worker conflicts on the same line -> must return Err AND abort merge cleanly!
        let conflict_res = mgr.merge_worktree(&wt2);
        assert!(conflict_res.is_err());

        // Verify main workspace has NO conflict markers (`<<<<<<<`) and no lingering `MERGE_HEAD`!
        let main_lib = fs::read_to_string(repo.join("lib.rs")).unwrap();
        assert_eq!(main_lib, "pub fn base() -> i32 { 100 }\n");
        assert!(!repo.join(".git/MERGE_HEAD").exists());

        mgr.remove_worktree(&wt2).unwrap();
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn test_warm_rust_target_cow_clones_deps_via_apfs_without_cargo_lock() {
        let repo = init_temp_git_repo("korkut-wt-cow");

        // Populate mock Rust `target/` cache including `.cargo-lock` files that MUST be excluded.
        let src_target = repo.join("target");
        let src_deps = src_target.join("debug/deps");
        let src_fp = src_target.join("debug/.fingerprint");
        fs::create_dir_all(&src_deps).unwrap();
        fs::create_dir_all(&src_fp).unwrap();
        fs::write(
            src_target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        fs::write(src_target.join(".cargo-lock"), "locked-root").unwrap();
        fs::write(src_target.join("debug/.cargo-lock"), "locked-debug").unwrap();
        fs::write(src_deps.join("libserde-mock.rlib"), b"MOCK_RLIB_PAYLOAD").unwrap();
        fs::write(src_fp.join("serde-hash"), b"FP_OK").unwrap();

        let mgr = WorktreeManager::new(repo.clone());
        let wt = mgr
            .create_worker_worktree("turborust-worker", "CoW target testi")
            .expect("create worker worktree with automatic CoW warm");

        // Automatically warmed during `create_worker_worktree`
        assert!(wt.path.join("target/CACHEDIR.TAG").exists());
        assert_eq!(
            fs::read(wt.path.join("target/debug/deps/libserde-mock.rlib")).unwrap(),
            b"MOCK_RLIB_PAYLOAD"
        );
        assert!(wt.path.join("target/debug/.fingerprint/serde-hash").exists());
        assert!(!wt.path.join("target/.cargo-lock").exists());
        assert!(!wt.path.join("target/debug/.cargo-lock").exists());

        // Direct invocation is idempotent and reports APFS CoW stats on macOS
        let stats = mgr
            .warm_rust_target_cow(&wt)
            .expect("explicit warm_rust_target_cow");
        assert_eq!(stats.entries_cloned, 3);
        #[cfg(target_os = "macos")]
        assert!(
            stats.used_apfs_cow,
            "expected APFS clonefile(2) CoW on macOS"
        );

        // Mutating the cloned worktree artifact must NOT mutate the parent workspace's file (true CoW isolation!)
        fs::write(
            wt.path.join("target/debug/deps/libserde-mock.rlib"),
            b"MUTATED_IN_WORKER",
        )
        .unwrap();
        assert_eq!(
            fs::read(src_deps.join("libserde-mock.rlib")).unwrap(),
            b"MOCK_RLIB_PAYLOAD"
        );

        // CoW target/ directory must NOT pollute `diff_worktree`!
        let diff = mgr.diff_worktree(&wt).expect("diff after CoW warm");
        assert!(
            diff.is_empty(),
            "warmed target/ must be git-ignored inside worktree, got diff: {diff}"
        );

        mgr.remove_worktree(&wt).unwrap();
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn test_warm_rust_target_cow_noop_when_workspace_has_no_target() {
        let repo = init_temp_git_repo("korkut-wt-notarget");
        let mgr = WorktreeManager::new(repo.clone());
        let wt = mgr
            .create_worker_worktree("clean-worker", "Target yok")
            .unwrap();

        let stats = mgr.warm_rust_target_cow(&wt).unwrap();
        assert_eq!(stats.entries_cloned, 0);
        assert!(!stats.used_apfs_cow);
        assert!(!wt.path.join("target").exists());

        mgr.remove_worktree(&wt).unwrap();
        let _ = fs::remove_dir_all(&repo);
    }
}
