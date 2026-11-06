use crate::config::KorkutConfig;
use crate::types::{ChatMessage, OperatingMode, UiEvent};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReloadSnapshot {
    pub cwd: PathBuf,
    pub mode: OperatingMode,
    pub messages: Vec<ChatMessage>,
    pub timeline_entries: Vec<String>,
}

/// Locates the `cargo` binary, preferring `/opt/homebrew/bin/cargo` on Apple Silicon macOS.
pub fn locate_cargo_binary() -> PathBuf {
    let homebrew = Path::new("/opt/homebrew/bin/cargo");
    if homebrew.is_file() {
        return homebrew.to_path_buf();
    }
    if let Ok(home) = std::env::var("HOME") {
        let rustup_cargo = PathBuf::from(home).join(".cargo/bin/cargo");
        if rustup_cargo.is_file() {
            return rustup_cargo;
        }
    }
    PathBuf::from("cargo")
}

/// Resolves the best target binary path for `/reload` if no explicit build path was cached.
pub fn preferred_reload_binary() -> PathBuf {
    let current_symlink = KorkutConfig::korkut_home()
        .join("builds")
        .join("current")
        .join("korkut");
    if current_symlink.exists() {
        return current_symlink;
    }

    if let Ok(home) = std::env::var("HOME") {
        let local_bin = PathBuf::from(home).join(".local/bin/korkut");
        if local_bin.exists() {
            return local_bin;
        }
    }

    let release_bin = KorkutConfig::source_repo_path()
        .join("target")
        .join("release")
        .join("korkut");
    if release_bin.exists() {
        return release_bin;
    }

    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("korkut"))
}

/// Compiles Korkut Terminal's own repository (`cargo test --quiet` + `cargo build --release`),
/// streams compiler/test output live via `UiEvent::SelfBuildOutput`, atomically installs into
/// `~/.korkut/builds/versions/<timestamp>/korkut` + `~/.korkut/builds/current/korkut` + `~/.local/bin/korkut`,
/// and emits `UiEvent::SelfBuildReadyToReload`.
pub async fn run_self_build_and_install(
    event_tx: Option<UnboundedSender<UiEvent>>,
) -> Result<PathBuf> {
    let repo_dir = KorkutConfig::source_repo_path();
    if !repo_dir.join("Cargo.toml").is_file() {
        bail!(
            "Korkut kaynak deposu bulunamadı: {}",
            repo_dir.join("Cargo.toml").display()
        );
    }

    let cargo_bin = locate_cargo_binary();
    emit_build_line(
        &event_tx,
        format!(
            "🔨 Kaynak depo: {} (derleyici: {})",
            repo_dir.display(),
            cargo_bin.display()
        ),
    );

    emit_build_line(&event_tx, "🧪 [1/3] Birim testleri çalıştırılıyor: cargo test --quiet");
    run_cargo_streaming(&cargo_bin, &repo_dir, &["test", "--quiet"], &event_tx)
        .await
        .context("Self-build test aşaması başarısız oldu (`cargo test --quiet`)")?;

    emit_build_line(
        &event_tx,
        "⚙ [2/3] Sürüm ikilisi derleniyor: cargo build --release",
    );
    run_cargo_streaming(&cargo_bin, &repo_dir, &["build", "--release"], &event_tx)
        .await
        .context("Self-build derleme aşaması başarısız oldu (`cargo build --release`)")?;

    let built_bin = repo_dir.join("target").join("release").join("korkut");
    if !built_bin.is_file() {
        bail!(
            "Derlenen ikili dosya bulunamadı: {}",
            built_bin.display()
        );
    }

    emit_build_line(
        &event_tx,
        "📦 [3/3] Atomik sürüm kurulumu ve sembolik bağlantılar güncelleniyor...",
    );

    let korkut_home = KorkutConfig::ensure_home_dir()?;
    let home_dir = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    let local_bin_dir = home_dir.join(".local").join("bin");

    let installed_path =
        install_built_binary(&built_bin, &korkut_home, Some(&local_bin_dir), &event_tx)?;

    emit_build_line(
        &event_tx,
        format!(
            "✅ Kurulum tamamlandı: {} — Sıfır kesintili geçiş için `/reload` komutunu çalıştırın!",
            installed_path.display()
        ),
    );

    if let Some(tx) = &event_tx {
        let _ = tx.send(UiEvent::SelfBuildReadyToReload {
            binary_path: installed_path.clone(),
        });
    }

    Ok(installed_path)
}

/// Persists `snapshot` with `0600` permissions and replaces the current process image in-place
/// via Unix `execvp` (`--resume-snapshot`), preserving PID, terminal PTY, and session state.
pub fn exec_reload_with_snapshot(
    binary_path: &Path,
    snapshot: &ReloadSnapshot,
) -> Result<()> {
    let snapshot_path = KorkutConfig::reload_snapshot_path();
    let _ = KorkutConfig::ensure_home_dir()?;
    write_snapshot_file(&snapshot_path, snapshot)?;

    let target_cwd = if snapshot.cwd.is_dir() {
        snapshot.cwd.clone()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    };

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(binary_path)
            .arg("--resume-snapshot")
            .current_dir(&target_cwd)
            .exec();
        bail!(
            "`execvp` ile yeniden yükleme başarısız oldu ({}): {}",
            binary_path.display(),
            err
        );
    }

    #[cfg(not(unix))]
    {
        bail!("Sıcak `execvp` yeniden yükleme yalnızca Unix sistemlerde desteklenir.");
    }
}

/// Reads and immediately deletes `~/.korkut/reload_snapshot.json` when resuming after `execvp`.
pub fn take_reload_snapshot() -> Option<ReloadSnapshot> {
    take_snapshot_from_path(&KorkutConfig::reload_snapshot_path())
}

fn emit_build_line(event_tx: &Option<UnboundedSender<UiEvent>>, line: impl Into<String>) {
    if let Some(tx) = event_tx {
        let _ = tx.send(UiEvent::SelfBuildOutput(line.into()));
    }
}

fn augmented_path_env() -> String {
    let existing = std::env::var("PATH").unwrap_or_default();
    if existing.split(':').any(|p| p == "/opt/homebrew/bin") {
        existing
    } else if existing.is_empty() {
        "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_string()
    } else {
        format!("/opt/homebrew/bin:{existing}")
    }
}

async fn run_cargo_streaming(
    cargo_bin: &Path,
    repo_dir: &Path,
    args: &[&str],
    event_tx: &Option<UnboundedSender<UiEvent>>,
) -> Result<()> {
    let mut cmd = Command::new(cargo_bin);
    cmd.args(args)
        .current_dir(repo_dir)
        .env("PATH", augmented_path_env())
        .env("CARGO_TERM_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "`{}` başlatılamadı (dizin: {})",
            cargo_bin.display(),
            repo_dir.display()
        )
    })?;

    let stdout = child.stdout.take().context("stdout yakalanamadı")?;
    let stderr = child.stderr.take().context("stderr yakalanamadı")?;

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let tx_out = line_tx.clone();
    let out_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = tx_out.send(line);
        }
    });

    let tx_err = line_tx;
    let err_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let _ = tx_err.send(line);
        }
    });

    let mut tail_lines: VecDeque<String> = VecDeque::with_capacity(24);
    while let Some(line) = line_rx.recv().await {
        if !line.trim().is_empty() {
            if tail_lines.len() >= 24 {
                tail_lines.pop_front();
            }
            tail_lines.push_back(line.clone());
            emit_build_line(event_tx, line);
        }
    }

    let _ = out_task.await;
    let _ = err_task.await;

    let status = child.wait().await.context("cargo süreci beklenemedi")?;
    if !status.success() {
        let tail = Vec::from(tail_lines).join("\n");
        bail!(
            "`cargo {}` hata kodu ile sonlandı ({:?}):\n{}",
            args.join(" "),
            status.code(),
            tail
        );
    }

    Ok(())
}

fn install_built_binary(
    built_bin: &Path,
    korkut_home: &Path,
    local_bin_dir: Option<&Path>,
    event_tx: &Option<UnboundedSender<UiEvent>>,
) -> Result<PathBuf> {
    let timestamp = chrono::Utc::now().format("%Y%m%d-%H%M%S-%3f").to_string();
    let version_dir = korkut_home.join("builds").join("versions").join(&timestamp);
    fs::create_dir_all(&version_dir)
        .with_context(|| format!("Sürüm dizini oluşturulamadı: {}", version_dir.display()))?;

    let temp_bin = version_dir.join(format!(".korkut.tmp.{}", Uuid::new_v4()));
    let version_bin = version_dir.join("korkut");

    fs::copy(built_bin, &temp_bin).with_context(|| {
        format!(
            "İkili kopyalanamadı: {} -> {}",
            built_bin.display(),
            temp_bin.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp_bin, fs::Permissions::from_mode(0o755))
            .context("İkili çalıştırma izinleri (0755) ayarlanamadı")?;
    }

    fs::rename(&temp_bin, &version_bin).with_context(|| {
        format!(
            "Atomik ikili taşıma başarısız: {} -> {}",
            temp_bin.display(),
            version_bin.display()
        )
    })?;

    clear_macos_quarantine(&version_bin);

    let current_dir = korkut_home.join("builds").join("current");
    fs::create_dir_all(&current_dir).with_context(|| {
        format!(
            "Güncel derleme dizini oluşturulamadı: {}",
            current_dir.display()
        )
    })?;
    let current_link = current_dir.join("korkut");
    atomic_symlink(&version_bin, &current_link)?;
    clear_macos_quarantine(&current_link);

    if let Some(bin_dir) = local_bin_dir {
        match fs::create_dir_all(bin_dir)
            .and_then(|_| {
                let link_path = bin_dir.join("korkut");
                atomic_symlink_io(&version_bin, &link_path)?;
                clear_macos_quarantine(&link_path);
                Ok(link_path)
            }) {
            Ok(link_path) => {
                emit_build_line(
                    event_tx,
                    format!("🔗 Küresel ikili güncellendi: {}", link_path.display()),
                );
            }
            Err(err) => {
                emit_build_line(
                    event_tx,
                    format!(
                        "⚠ `{}` güncellenemedi (sandbox kısıtlaması olabilir: {err}); `{}` hazır.",
                        bin_dir.join("korkut").display(),
                        current_link.display()
                    ),
                );
            }
        }
    }

    Ok(current_link)
}

fn atomic_symlink(target: &Path, link_path: &Path) -> Result<()> {
    atomic_symlink_io(target, link_path).with_context(|| {
        format!(
            "Atomik sembolik bağlantı oluşturulamadı: {} -> {}",
            link_path.display(),
            target.display()
        )
    })
}

fn atomic_symlink_io(target: &Path, link_path: &Path) -> std::io::Result<()> {
    let parent = link_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_link = parent.join(format!(".korkut.link.{}", Uuid::new_v4()));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, &tmp_link)?;
    }
    #[cfg(not(unix))]
    {
        fs::copy(target, &tmp_link)?;
    }

    if let Err(err) = fs::rename(&tmp_link, link_path) {
        let _ = fs::remove_file(&tmp_link);
        return Err(err);
    }
    Ok(())
}

fn clear_macos_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let xattr_bin = Path::new("/usr/bin/xattr");
        if xattr_bin.is_file() {
            let _ = std::process::Command::new(xattr_bin)
                .args(["-d", "com.apple.quarantine"])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

fn write_snapshot_file(path: &Path, snapshot: &ReloadSnapshot) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Snapshot dizini oluşturulamadı: {}", parent.display()))?;
    }
    let tmp_path = path.with_extension(format!("tmp.{}", Uuid::new_v4()));
    let json = serde_json::to_string_pretty(snapshot)
        .context("ReloadSnapshot JSON serileştirme hatası")?;
    fs::write(&tmp_path, json)
        .with_context(|| format!("Geçici snapshot yazılamadı: {}", tmp_path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))
            .context("Snapshot izinleri (0600) ayarlanamadı")?;
    }

    fs::rename(&tmp_path, path)
        .with_context(|| format!("Snapshot taşınamadı: {}", path.display()))?;
    Ok(())
}

fn take_snapshot_from_path(path: &Path) -> Option<ReloadSnapshot> {
    let raw = fs::read_to_string(path).ok()?;
    let _ = fs::remove_file(path);
    serde_json::from_str::<ReloadSnapshot>(&raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trip_writes_0600_and_deletes_on_take() {
        let temp_root = std::env::temp_dir().join(format!("korkut-selfdev-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&temp_root).unwrap();
        let snap_path = temp_root.join("reload_snapshot.json");

        let original = ReloadSnapshot {
            cwd: temp_root.clone(),
            mode: OperatingMode::Agent,
            messages: vec![ChatMessage::user("Merhaba Korkut")],
            timeline_entries: vec!["$ cargo test (✓ 0)".to_string()],
        };

        write_snapshot_file(&snap_path, &original).expect("write snapshot");
        assert!(snap_path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&snap_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = take_snapshot_from_path(&snap_path).expect("take snapshot");
        assert!(!snap_path.exists(), "snapshot file must be deleted after take");
        assert_eq!(loaded.cwd, original.cwd);
        assert_eq!(loaded.mode, OperatingMode::Agent);
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0].content, "Merhaba Korkut");
        assert_eq!(loaded.timeline_entries, vec!["$ cargo test (✓ 0)"]);

        // Taking again returns None.
        assert!(take_snapshot_from_path(&snap_path).is_none());
        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn atomic_install_creates_versioned_binary_and_rotates_symlinks() {
        let temp_root = std::env::temp_dir().join(format!("korkut-install-test-{}", Uuid::new_v4()));
        let fake_home = temp_root.join("korkut_home");
        let fake_local_bin = temp_root.join("local_bin");
        fs::create_dir_all(&temp_root).unwrap();

        let dummy_bin = temp_root.join("dummy_korkut_v1");
        fs::write(&dummy_bin, b"#!/bin/sh\necho v1\n").unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let current_link =
            install_built_binary(&dummy_bin, &fake_home, Some(&fake_local_bin), &Some(tx))
                .expect("install v1");

        assert!(current_link.exists());
        assert!(fake_local_bin.join("korkut").exists());
        assert_eq!(fs::read_to_string(&current_link).unwrap(), "#!/bin/sh\necho v1\n");

        // Second build rotation atomically updates existing symlinks without conflict.
        let dummy_bin_v2 = temp_root.join("dummy_korkut_v2");
        fs::write(&dummy_bin_v2, b"#!/bin/sh\necho v2\n").unwrap();
        let current_link_v2 =
            install_built_binary(&dummy_bin_v2, &fake_home, Some(&fake_local_bin), &None)
                .expect("install v2");

        assert_eq!(current_link, current_link_v2);
        assert_eq!(
            fs::read_to_string(fake_local_bin.join("korkut")).unwrap(),
            "#!/bin/sh\necho v2\n"
        );
        assert!(rx.try_recv().is_ok());

        let _ = fs::remove_dir_all(&temp_root);
    }
}
