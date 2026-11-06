use crate::config::KorkutConfig;
use crate::providers::ProviderClient;
use crate::types::UiEvent;
use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;
use tokio::process::Command as TokioCommand;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone)]
pub struct HardwareSpec {
    pub cpu_brand: String,
    pub total_ram_gib: f64,
    pub free_disk_gib: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecommendedOllamaModel {
    pub model: &'static str,
    pub approx_size_gib: f64,
    pub reason_tr: String,
    pub disk_too_low: bool,
}

#[derive(Debug, Clone)]
pub struct OllamaBootstrapResult {
    pub ollama_bin: PathBuf,
    pub installed_now: bool,
    pub daemon_started_now: bool,
    pub pulled_model_now: Option<String>,
    pub active_model: String,
    pub installed_models: Vec<String>,
    pub hardware: HardwareSpec,
    pub recommendation: RecommendedOllamaModel,
}

impl HardwareSpec {
    pub fn detect() -> Self {
        let cpu_brand = sysctl_string("machdep.cpu.brand_string")
            .unwrap_or_else(|| std::env::consts::ARCH.to_string());
        let total_ram_bytes = sysctl_u64("hw.memsize").unwrap_or(16 * 1024 * 1024 * 1024);
        let total_ram_gib = total_ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);

        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_string());
        let free_disk_bytes = statvfs_free_bytes(Path::new(&home))
            .or_else(|| statvfs_free_bytes(Path::new("/")))
            .unwrap_or(20 * 1024 * 1024 * 1024);
        let free_disk_gib = free_disk_bytes as f64 / (1024.0 * 1024.0 * 1024.0);

        Self {
            cpu_brand,
            total_ram_gib,
            free_disk_gib,
        }
    }
}

/// Hardware- and disk-aware coding model selector for Apple Silicon / macOS.
/// Never selects a model whose blob would starve macOS APFS free space.
pub fn recommend_ollama_model(hw: &HardwareSpec) -> RecommendedOllamaModel {
    if hw.free_disk_gib < 2.8 {
        return RecommendedOllamaModel {
            model: "qwen2.5-coder:1.5b",
            approx_size_gib: 1.0,
            reason_tr: format!(
                "Disk alanı kritik seviyede düşük ({:.1} GB boş) — diski doldurmamak için kurulum durduruldu",
                hw.free_disk_gib
            ),
            disk_too_low: true,
        };
    }

    if hw.total_ram_gib >= 24.0 && hw.free_disk_gib >= 24.0 {
        RecommendedOllamaModel {
            model: "qwen2.5-coder:14b",
            approx_size_gib: 9.0,
            reason_tr: format!(
                "{} ({:.0} GB birleşik bellek, {:.1} GB boş disk) için yüksek kapasiteli 14B kodlama modeli",
                hw.cpu_brand, hw.total_ram_gib, hw.free_disk_gib
            ),
            disk_too_low: false,
        }
    } else if hw.total_ram_gib >= 10.0 && hw.free_disk_gib >= 7.0 {
        RecommendedOllamaModel {
            model: "qwen2.5-coder:7b",
            approx_size_gib: 4.7,
            reason_tr: format!(
                "{} ({:.0} GB RAM, {:.1} GB boş disk) için hız, araç-çağrısı (tool-calling) ve disk dengesi en ideal 7B kodlama modeli",
                hw.cpu_brand, hw.total_ram_gib, hw.free_disk_gib
            ),
            disk_too_low: false,
        }
    } else {
        RecommendedOllamaModel {
            model: "qwen2.5-coder:3b",
            approx_size_gib: 1.9,
            reason_tr: format!(
                "{} ({:.0} GB RAM, {:.1} GB boş disk) için kompakt ve güvenli 3B kodlama modeli",
                hw.cpu_brand, hw.total_ram_gib, hw.free_disk_gib
            ),
            disk_too_low: false,
        }
    }
}

/// Checks whether `target` (e.g. `qwen2.5-coder:7b`) is present in `installed` tags.
pub fn model_matches(installed: &[String], target: &str) -> bool {
    let norm_target = target.trim().to_ascii_lowercase();
    let norm_target_latest = if norm_target.contains(':') {
        norm_target.clone()
    } else {
        format!("{norm_target}:latest")
    };

    installed.iter().any(|m| {
        let cand = m.trim().to_ascii_lowercase();
        cand == norm_target || cand == norm_target_latest
    })
}

/// Locates the `ollama` CLI binary across Homebrew, `/usr/local`, `~/.local`, and `Ollama.app`.
pub fn locate_ollama_binary() -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        PathBuf::from("/opt/homebrew/bin/ollama"),
        PathBuf::from("/usr/local/bin/ollama"),
        PathBuf::from(&home).join(".local/bin/ollama"),
        PathBuf::from("/Applications/Ollama.app/Contents/Resources/ollama"),
        PathBuf::from(&home).join("Applications/Ollama.app/Contents/Resources/ollama"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let full = dir.join("ollama");
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

fn locate_brew_binary() -> Option<PathBuf> {
    for c in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Pings `GET {base_url}/api/version` with a short timeout to verify if `ollama serve` is alive
/// (even when zero models are installed yet).
pub async fn is_ollama_daemon_alive(base_url: &str) -> bool {
    let url = format!("{}/api/version", base_url.trim_end_matches('/'));
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_millis(450))
        .build()
    else {
        return false;
    };
    match client.get(url).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn notify(ui_tx: Option<&UnboundedSender<UiEvent>>, msg: impl Into<String>) {
    let text = msg.into();
    if let Some(tx) = ui_tx {
        let _ = tx.send(UiEvent::SystemNotice(text));
    }
}

/// Installs `ollama` automatically via Homebrew if not present on the system.
pub async fn ensure_ollama_installed(
    ui_tx: Option<&UnboundedSender<UiEvent>>,
) -> Result<(PathBuf, bool)> {
    if let Some(bin) = locate_ollama_binary() {
        return Ok((bin, false));
    }

    let brew = locate_brew_binary().context(
        "Ollama kurulu değil ve Homebrew (`/opt/homebrew/bin/brew`) bulunamadı. Lütfen https://ollama.com adresinden kurun.",
    )?;

    notify(
        ui_tx,
        "📦 Ollama sistemde bulunamadı — Homebrew üzerinden otomatik kuruluyor (`brew install ollama`)...",
    );

    let out = TokioCommand::new(&brew)
        .args(["install", "ollama"])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_INSTALL_CLEANUP", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .stdin(Stdio::null())
        .output()
        .await
        .context("`brew install ollama` çalıştırılamadı")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!(
            "`brew install ollama` başarısız oldu ({}): {}",
            out.status,
            stderr.trim()
        );
    }

    let bin = locate_ollama_binary()
        .context("`brew install ollama` tamamlandı ancak `ollama` ikilisi bulunamadı")?;

    notify(
        ui_tx,
        format!("✓ Ollama başarıyla kuruldu: `{}`", bin.display()),
    );
    Ok((bin, true))
}

/// Starts `ollama serve` in the background (with Apple Silicon FlashAttention + Q8_0 KV cache)
/// if it is not already listening on `base_url`.
pub async fn ensure_ollama_daemon_running(
    ollama_bin: &Path,
    base_url: &str,
    ui_tx: Option<&UnboundedSender<UiEvent>>,
) -> Result<bool> {
    if is_ollama_daemon_alive(base_url).await {
        return Ok(false);
    }

    let run_dir = KorkutConfig::korkut_home().join("run");
    let _ = fs::create_dir_all(&run_dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700));
    }
    let log_path = run_dir.join("ollama.log");
    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let stderr_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());

    let mut cmd = StdCommand::new(ollama_bin);
    cmd.arg("serve")
        .env("OLLAMA_HOST", "127.0.0.1:11434")
        .env("OLLAMA_FLASH_ATTENTION", "1")
        .env("OLLAMA_KV_CACHE_TYPE", "q8_0")
        .stdin(Stdio::null())
        .stdout(stdout_file)
        .stderr(stderr_file);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .with_context(|| format!("`{} serve` başlatılamadı", ollama_bin.display()))?;

    for _ in 0..32 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if is_ollama_daemon_alive(base_url).await {
            notify(
                ui_tx,
                "🟢 Yerel `ollama serve` arka planda otomatik başlatıldı (`127.0.0.1:11434` · Metal FlashAttention + Q8 KV Cache).",
            );
            return Ok(true);
        }
    }

    anyhow::bail!(
        "`ollama serve` başlatıldı ancak 8 saniye içinde `{base_url}` yanıt vermedi (`{}` günlüğünü kontrol edin)",
        log_path.display()
    )
}

#[derive(Deserialize)]
struct PullChunk {
    #[serde(default)]
    status: String,
    #[serde(default)]
    completed: Option<u64>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    error: Option<String>,
}

/// Streams `POST /api/pull` from local `ollama serve` and emits milestone progress notices.
pub async fn pull_ollama_model_streaming(
    base_url: &str,
    model: &str,
    ui_tx: Option<&UnboundedSender<UiEvent>>,
) -> Result<()> {
    notify(
        ui_tx,
        format!("📥 `{model}` modeli yerel Ollama'ya indiriliyor (ilk kurulumda birkaç dakika sürebilir)..."),
    );

    let url = format!("{}/api/pull", base_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()?;

    let resp = client
        .post(&url)
        .json(&serde_json::json!({
            "model": model,
            "stream": true
        }))
        .send()
        .await
        .with_context(|| format!("`{url}` adresine model indirme isteği gönderilemedi"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("Ollama model indirme hatası ({status}): {body}");
    }

    let mut stream = resp.bytes_stream();
    let mut pending = String::new();
    let milestones = [15u64, 35, 60, 85, 100];
    let mut next_milestone_idx = 0usize;

    while let Some(item) = stream.next().await {
        let bytes = item.context("Model indirme akışı kesildi")?;
        pending.push_str(&String::from_utf8_lossy(&bytes));

        while let Some(nl) = pending.find('\n') {
            let line = pending[..nl].trim().to_string();
            pending.drain(..=nl);
            if line.is_empty() {
                continue;
            }
            if let Ok(chunk) = serde_json::from_str::<PullChunk>(&line) {
                if let Some(err) = chunk.error {
                    anyhow::bail!("Ollama pull hatası (`{model}`): {err}");
                }
                if let (Some(done), Some(total)) = (chunk.completed, chunk.total)
                    && total > 10 * 1024 * 1024
                {
                    let pct = (done.saturating_mul(100)) / total;
                    if next_milestone_idx < milestones.len() && pct >= milestones[next_milestone_idx]
                    {
                        let done_gb = done as f64 / (1024.0 * 1024.0 * 1024.0);
                        let total_gb = total as f64 / (1024.0 * 1024.0 * 1024.0);
                        notify(
                            ui_tx,
                            format!(
                                "⏳ `{model}` indiriliyor: %{pct} ({done_gb:.2} / {total_gb:.2} GB) — {}",
                                chunk.status
                            ),
                        );
                        while next_milestone_idx < milestones.len()
                            && pct >= milestones[next_milestone_idx]
                        {
                            next_milestone_idx += 1;
                        }
                    }
                }
            }
        }
    }

    notify(
        ui_tx,
        format!("✅ `{model}` yerel modeli hazır ve Metal GPU önbelleğine tanımlandı!"),
    );
    Ok(())
}

/// Full zero-touch bootstrapper:
/// 1) Installs `ollama` via Homebrew if missing
/// 2) Starts `ollama serve` on `127.0.0.1:11434` if offline
/// 3) Selects & pulls the optimal coding model for this Mac's RAM and free disk space if needed
pub async fn bootstrap_ollama_ready(
    config: &KorkutConfig,
    force_optimal_model: bool,
    explicit_model: Option<&str>,
    ui_tx: Option<UnboundedSender<UiEvent>>,
) -> Result<OllamaBootstrapResult> {
    let hw = HardwareSpec::detect();
    let rec = recommend_ollama_model(&hw);

    let (ollama_bin, installed_now) = ensure_ollama_installed(ui_tx.as_ref()).await?;
    let daemon_started_now =
        ensure_ollama_daemon_running(&ollama_bin, &config.ollama_base_url, ui_tx.as_ref()).await?;

    let provider_client = ProviderClient::new();
    let mut installed_models = provider_client
        .probe_ollama_models(&config.ollama_base_url)
        .await;

    // Determine target model:
    // - Explicit override (e.g. `korkut ollama pull <m>`) wins.
    // - If `force_optimal_model` is requested, use hardware-recommended model.
    // - If `config.frontier_model` is ALREADY installed locally, keep it (0-byte fast path!).
    // - Otherwise fall back to the hardware-recommended model (`qwen2.5-coder:7b` on M3 Pro / 12GB free).
    let target_model = if let Some(exp) = explicit_model {
        exp.trim().to_string()
    } else if force_optimal_model {
        rec.model.to_string()
    } else if model_matches(&installed_models, &config.frontier_model) {
        config.frontier_model.clone()
    } else if model_matches(&installed_models, rec.model) {
        rec.model.to_string()
    } else if let Some(first_coder) = installed_models
        .iter()
        .find(|m| m.to_ascii_lowercase().contains("coder"))
        .cloned()
    {
        first_coder
    } else {
        rec.model.to_string()
    };

    let mut pulled_model_now = None;
    if !model_matches(&installed_models, &target_model) {
        if rec.disk_too_low && explicit_model.is_none() {
            anyhow::bail!("{}", rec.reason_tr);
        }
        pull_ollama_model_streaming(&config.ollama_base_url, &target_model, ui_tx.as_ref()).await?;
        pulled_model_now = Some(target_model.clone());
        installed_models = provider_client
            .probe_ollama_models(&config.ollama_base_url)
            .await;
    }

    Ok(OllamaBootstrapResult {
        ollama_bin,
        installed_now,
        daemon_started_now,
        pulled_model_now,
        active_model: target_model,
        installed_models,
        hardware: hw,
        recommendation: rec,
    })
}

/// Formats a comprehensive Turkish status report for Ollama + hardware fit.
pub async fn ollama_status_report(config: &KorkutConfig) -> String {
    let hw = HardwareSpec::detect();
    let rec = recommend_ollama_model(&hw);
    let bin = locate_ollama_binary();
    let alive = is_ollama_daemon_alive(&config.ollama_base_url).await;
    let models = if alive {
        ProviderClient::new()
            .probe_ollama_models(&config.ollama_base_url)
            .await
    } else {
        Vec::new()
    };

    format!(
        "🦙 KORKUT YEREL YAPAY ZEKA (OLLAMA) VE DONANIM DURUMU\n\
         ──────────────────────────────────────────────────────────────────\n\
         • İşlemci & Bellek : {} · {:.0} GB Birleşik RAM · {:.1} GB Boş Disk\n\
         • Önerilen Model   : `{}` (~{:.1} GB) — {}\n\
         • Ollama İkilisi   : {}\n\
         • Arka Plan Sunucu : {} (`{}`)\n\
         • Yüklü Modeller   : {}\n\
         • Aktif Yapılandırma: Sağlayıcı `{}` | Frontier `{}` | Fast `{}`",
        hw.cpu_brand,
        hw.total_ram_gib,
        hw.free_disk_gib,
        rec.model,
        rec.approx_size_gib,
        rec.reason_tr,
        bin.map(|p| format!("🟢 Kurulu ({})", p.display()))
            .unwrap_or_else(|| "⚪ Kurulu değil (`korkut ollama setup` ile otomatik kurulur)".to_string()),
        if alive { "🟢 ÇALIŞIYOR" } else { "⚪ Kapalı (Korkut açılışında otomatik başlar)" },
        config.ollama_base_url,
        if models.is_empty() {
            "(Henüz model indirilmemiş)".to_string()
        } else {
            models.join(", ")
        },
        config.active_provider.as_str(),
        config.frontier_model,
        config.fast_model,
    )
}

fn sysctl_string(name: &str) -> Option<String> {
    let out = StdCommand::new("/usr/sbin/sysctl")
        .args(["-n", name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    sysctl_string(name)?.parse::<u64>().ok()
}

fn statvfs_free_bytes(path: &Path) -> Option<u64> {
    let c_path = CString::new(path.to_string_lossy().as_bytes()).ok()?;
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c_path.as_ptr(), &mut stat) == 0 {
            Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_7b_when_ram_is_high_but_disk_is_12gb() {
        let hw = HardwareSpec {
            cpu_brand: "Apple M3 Pro".to_string(),
            total_ram_gib: 36.0,
            free_disk_gib: 12.0,
        };
        let rec = recommend_ollama_model(&hw);
        assert_eq!(rec.model, "qwen2.5-coder:7b");
        assert!(!rec.disk_too_low);
    }

    #[test]
    fn selects_14b_when_both_ram_and_disk_are_abundant() {
        let hw = HardwareSpec {
            cpu_brand: "Apple M3 Pro".to_string(),
            total_ram_gib: 36.0,
            free_disk_gib: 48.0,
        };
        let rec = recommend_ollama_model(&hw);
        assert_eq!(rec.model, "qwen2.5-coder:14b");
        assert!(!rec.disk_too_low);
    }

    #[test]
    fn flags_disk_too_low_under_2_8_gb() {
        let hw = HardwareSpec {
            cpu_brand: "Apple M3 Pro".to_string(),
            total_ram_gib: 36.0,
            free_disk_gib: 2.1,
        };
        let rec = recommend_ollama_model(&hw);
        assert!(rec.disk_too_low);
    }

    #[test]
    fn model_matches_handles_tags_and_case() {
        let installed = vec![
            "qwen2.5-coder:7b".to_string(),
            "llama3.2:latest".to_string(),
        ];
        assert!(model_matches(&installed, "qwen2.5-coder:7b"));
        assert!(model_matches(&installed, "QWEN2.5-CODER:7B"));
        assert!(model_matches(&installed, "llama3.2"));
        assert!(!model_matches(&installed, "qwen2.5-coder:14b"));
    }
}
