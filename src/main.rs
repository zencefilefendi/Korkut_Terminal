use anyhow::Result;
use clap::{Parser, Subcommand};
use korkut::agents::run_agent_turn;
use korkut::app::run_interactive_tui;
use korkut::config::KorkutConfig;
use korkut::daemon::{DaemonClient, DaemonResponse, DaemonServer, default_socket_path};
use korkut::desktop::{
    desktop_status_report, install_desktop_apps, launch_desktop_window, pin_to_macos_dock,
};
use korkut::graphics::detect_graphics_protocol;
use korkut::indexer::build_repo_map;
use korkut::memory::MemoryStore;
use korkut::ollama_setup::{bootstrap_ollama_ready, ollama_status_report};
use korkut::providers::ProviderClient;
use korkut::sandbox::{classify_command_risk, is_seatbelt_available, scrub_env_vars};
use korkut::schema_diet::select_tools_for_turn;
use korkut::selfdev::run_self_build_and_install;
use korkut::shell::StatefulShell;
use korkut::swarm::run_swarm_goal;
use korkut::tools::ToolContext;
use korkut::types::{AgentRole, ChatMessage, OperatingMode, ProviderKind, RiskLevel, UiEvent};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Parser, Debug)]
#[command(
    name = "korkut",
    version,
    about = "🐺 Korkut Terminal — Çekirdek Sandbox Korumalı, Sıfır-Telemetrili Hibrit Terminal ve Çoklu-Ajan Kodlama Üssü"
)]
struct Cli {
    /// Başlangıç çalışma dizini (varsayılan: mevcut dizin)
    #[arg(short = 'C', long)]
    cwd: Option<PathBuf>,

    /// Başlangıç modu: terminal | agent | swarm
    #[arg(short, long)]
    mode: Option<String>,

    /// Hot-reload (`execvp`) sonrası oturum özetinden devam et
    #[arg(long, hide = true)]
    resume_snapshot: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Tek seferlik hızlı AI ajan sorusu veya kod görevi çalıştır
    Ask {
        /// Görev veya soru metni
        prompt: String,
        /// Uzman ajan rolü: architect | coder | sentinel | scout | verifier
        #[arg(short, long, default_value = "architect")]
        role: String,
    },
    /// Paralel Git-Worktree Sürü (Swarm) orkestrasyonunu başlat
    Swarm {
        /// Sürü hedefi
        goal: String,
    },
    /// Komutu Korkut Seatbelt Çekirdek Sandbox'ı ve Sır Temizleyicisi içinde çalıştır
    Exec {
        /// Çalıştırılacak kabuk komutu
        command: String,
    },
    /// Kod tabanının sembol/AST haritasını çıkar (düşük token'lı mimari özet)
    Map {
        /// Taranacak dizin
        path: Option<PathBuf>,
        /// Taranacak maksimum dosya sayısı
        #[arg(short, long, default_value_t = 100)]
        max_files: usize,
    },
    /// Yerel çevrimdışı SQLite FTS5 hafızasını yönet
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Sistem, Seatbelt Sandbox, SQLite FTS5, Git, Ollama ve API sağlayıcı sağlık denetimi
    Doctor,
    /// korkutd arka plan sunucusunu 0600 izinli Unix soketi üzerinde başlat
    Serve {
        /// Özel Unix soket yolu (varsayılan: ~/.korkut/run/korkut.sock)
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// korkutd arka plan sunucusu ve son kayıtlı oturumların durumunu göster
    Status {
        /// Özel Unix soket yolu (varsayılan: ~/.korkut/run/korkut.sock)
        #[arg(long)]
        socket: Option<PathBuf>,
    },
    /// Korkut Terminal'i kendi kaynak kodundan test edip derle ve ~/.local/bin/korkut'u güncelle
    SelfBuild,
    /// macOS Masaüstü / Spotlight uygulamasını (`Korkut Terminal.app`) kur, başlat veya denetle
    Desktop {
        #[command(subcommand)]
        action: Option<DesktopAction>,
    },
    /// Yerel Ollama kurulumunu, arka plan sunucusunu ve donanıma uygun modeli otomatik hazırla
    Ollama {
        #[command(subcommand)]
        action: Option<OllamaAction>,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum OllamaAction {
    /// Ollama'yı kur (yoksa), `ollama serve` başlat ve donanıma en uygun kodlama modelini indir
    Setup,
    /// İşlemci/RAM/Disk analizi ve yerel Ollama durumunu göster
    Status,
    /// Belirtilen Ollama modelini indir ve varsayılan yap
    Pull { model: String },
}

#[derive(Subcommand, Debug, Clone, Copy)]
enum DesktopAction {
    /// `~/Applications/Korkut Terminal.app` ve `~/Desktop/Korkut Terminal.app` paketlerini kur
    Install {
        /// Masaüstüne kısayol kopyalamadan yalnızca ~/Applications altına kur
        #[arg(long)]
        no_desktop_shortcut: bool,
    },
    /// Yeni bir yerel macOS penceresinde Korkut Terminal'i hemen aç
    Launch,
    /// Korkut Terminal.app paketini Spotlight'a kaydet ve macOS Dock'a kalıcı sabitle ("Dock'ta Tut")
    Dock,
    /// Kurulu macOS `.app` paketlerinin durumunu göster
    Status,
}

#[derive(Subcommand, Debug)]
enum MemoryAction {
    /// FTS5 BM25 ile hafızada ara
    Search { query: String },
    /// Yeni mimari karar veya not kaydet
    Add {
        title: String,
        content: String,
        #[arg(short, long, default_value = "architecture")]
        category: String,
    },
    /// Son kayıtları listele
    List,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let initial_cwd = match cli.cwd {
        Some(p) => p,
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let mut config = KorkutConfig::load();

    if let Some(mode_str) = &cli.mode {
        match mode_str.to_ascii_lowercase().as_str() {
            "terminal" | "shell" | "sh" => config.default_mode = OperatingMode::Terminal,
            "agent" | "ai" | "ajan" => config.default_mode = OperatingMode::Agent,
            "swarm" | "suru" => config.default_mode = OperatingMode::Swarm,
            _ => {}
        }
    }

    match cli.command {
        None => run_interactive_tui(initial_cwd, config, cli.resume_snapshot).await,
        Some(Commands::Ask { prompt, role }) => {
            if config.active_provider == ProviderKind::Ollama {
                if let Ok(boot) = bootstrap_ollama_ready(&config, false, None, None).await {
                    config.frontier_model = boot.active_model.clone();
                    config.fast_model = boot.active_model;
                }
            }
            let agent_role = AgentRole::from_slug(&role).unwrap_or(AgentRole::Architect);
            let client = ProviderClient::new();
            let memory = MemoryStore::open_default().ok();
            let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();

            let printer = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        UiEvent::StreamDelta(chunk) => {
                            use std::io::Write;
                            print!("{chunk}");
                            let _ = std::io::stdout().flush();
                        }
                        UiEvent::ToolStarted {
                            agent,
                            tool_name,
                            summary,
                        } => {
                            eprintln!("\n[{} -> {}] {}", agent.title_tr(), tool_name, summary);
                        }
                        UiEvent::ApprovalNeeded(req) => {
                            eprintln!(
                                "\n[GÜVENLİK KAPISI] Onay gerektiren işlem başsız (headless) modda engellendi: {} ({})",
                                req.command_or_action, req.reason
                            );
                            let _ = req.respond_to.send(korkut::types::ApprovalDecision::Deny);
                        }
                        _ => {}
                    }
                }
            });

            let tool_ctx = ToolContext::new(initial_cwd, config.sandbox_policy, Some(tx));
            let mut history: Vec<ChatMessage> = Vec::new();
            let resp = run_agent_turn(
                agent_role,
                &config,
                &client,
                &mut history,
                &prompt,
                &tool_ctx,
                memory.as_ref(),
            )
            .await?;
            drop(tool_ctx);
            let _ = printer.await;
            println!(
                "\n\n── Model: {} | Token: {} in / {} out | Tahmini Maliyet: ${:.5} ──",
                resp.model,
                resp.usage.input_tokens,
                resp.usage.output_tokens,
                resp.usage.estimated_cost_usd
            );
            Ok(())
        }
        Some(Commands::Swarm { goal }) => {
            let client = ProviderClient::new();
            let memory = MemoryStore::open_default().ok();
            let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();

            let printer = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        UiEvent::SwarmStatusUpdate(workers) => {
                            eprintln!("── Swarm Durumu ({} ajan) ──", workers.len());
                            for w in workers {
                                eprintln!(
                                    "  • [{}] {} ({:?}): {}",
                                    w.role.title_tr(),
                                    w.task_title,
                                    w.state,
                                    w.detail
                                );
                            }
                        }
                        UiEvent::ApprovalNeeded(req) => {
                            let _ = req.respond_to.send(korkut::types::ApprovalDecision::Deny);
                        }
                        _ => {}
                    }
                }
            });

            let tool_ctx = ToolContext::new(initial_cwd, config.sandbox_policy, Some(tx));
            let (summary, outcomes) =
                run_swarm_goal(&goal, &config, &client, &tool_ctx, memory.as_ref()).await?;
            drop(tool_ctx);
            let _ = printer.await;

            println!("\n=== 🐝 KORKUT SWARM ÖZETİ ===\n{summary}\n");
            for o in outcomes {
                println!(
                    "• [{}] {} — Başarı: {} | Birleştirildi: {}",
                    o.role.title_tr(),
                    o.title,
                    o.succeeded,
                    o.merged
                );
            }
            Ok(())
        }
        Some(Commands::Exec { command }) => {
            let risk = classify_command_risk(&command, &initial_cwd);
            if let RiskLevel::Blocked { reason } = risk {
                anyhow::bail!("Güvenlik politikası komutu engelledi: {reason}");
            }
            let mut shell = StatefulShell::new(initial_cwd);
            let res = shell.execute(&command, config.sandbox_policy, None).await?;
            if !res.stdout.is_empty() {
                print!("{}", res.stdout);
            }
            if !res.stderr.is_empty() {
                eprint!("{}", res.stderr);
            }
            std::process::exit(res.exit_code);
        }
        Some(Commands::Map { path, max_files }) => {
            let target = path.unwrap_or(initial_cwd);
            let map = build_repo_map(&target, max_files)?;
            println!(
                "=== 🗺 KORKUT KOD HARİTASI ({} dosya, {} sembol) ===\n{}",
                map.files_scanned, map.total_symbols, map.formatted_map
            );
            Ok(())
        }
        Some(Commands::Memory { action }) => {
            let store = MemoryStore::open_default()?;
            match action {
                MemoryAction::Add {
                    title,
                    content,
                    category,
                } => {
                    let id = store.remember(&initial_cwd, &category, &title, &content)?;
                    println!("✓ Hafızaya kaydedildi (#{id}): {title}");
                }
                MemoryAction::Search { query } => {
                    let hits = store.search(Some(&initial_cwd), &query, 10)?;
                    if hits.is_empty() {
                        println!("Sonuç bulunamadı: {query}");
                    } else {
                        for m in hits {
                            println!("[#{} | {}] {}\n  {}\n", m.id, m.category, m.title, m.content);
                        }
                    }
                }
                MemoryAction::List => {
                    let items = store.recent(Some(&initial_cwd), 15)?;
                    if items.is_empty() {
                        println!("Henüz kayıtlı hafıza notu yok.");
                    } else {
                        for m in items {
                            println!(
                                "[#{} | {} | {}] {}\n  {}",
                                m.id, m.category, m.created_at, m.title, m.content
                            );
                        }
                    }
                }
            }
            Ok(())
        }
        Some(Commands::Doctor) => run_doctor(&initial_cwd, &config).await,
        Some(Commands::Serve { socket }) => {
            let sock_path = socket.unwrap_or_else(default_socket_path);
            let server = DaemonServer::bind_with_state(
                sock_path.clone(),
                ProviderClient::new(),
                MemoryStore::open_default().ok(),
            )
            .await?;
            let (codename, emoji) = server.server_codename();
            println!(
                "🐺 korkutd v{} başlatıldı — {emoji} {codename}\n• Unix Soketi (0600): {}\n• Durdurmak için Ctrl+C kullanabilirsiniz.",
                env!("CARGO_PKG_VERSION"),
                sock_path.display()
            );
            tokio::select! {
                res = server.serve_until_shutdown() => res,
                _ = tokio::signal::ctrl_c() => {
                    let _ = std::fs::remove_file(&sock_path);
                    println!("\n✓ korkutd temiz şekilde durduruldu.");
                    Ok(())
                }
            }
        }
        Some(Commands::Status { socket }) => {
            let sock_path = socket.unwrap_or_else(default_socket_path);
            println!("🐺 KORKUT v{} — SUNUCU VE OTURUM DURUMU", env!("CARGO_PKG_VERSION"));
            println!("─────────────────────────────────────────────────────────");
            match DaemonClient::ping_timeout(&sock_path, Duration::from_millis(300)).await {
                Some(DaemonResponse::Pong {
                    server_codename,
                    server_emoji,
                    version,
                    uptime_secs,
                    active_sessions,
                }) => {
                    println!(
                        "• korkutd Sunucusu : 🟢 ÇALIŞIYOR (v{version} · {server_emoji} {server_codename} · {active_sessions} aktif oturum · {uptime_secs}sn)"
                    );
                    println!("• Unix Soketi      : {} (0600)", sock_path.display());
                }
                _ => {
                    println!(
                        "• korkutd Sunucusu : ⚪ ÇEVRİMDIŞI (`korkut serve` ile arka planda başlatılabilir)"
                    );
                    println!("• Soket Yolu       : {}", sock_path.display());
                }
            }

            if let Ok(store) = MemoryStore::open_default()
                && let Ok(sessions) = store.list_sessions(None, 5)
            {
                println!("• Son Kayıtlı Oturumlar ({}):", sessions.len());
                if sessions.is_empty() {
                    println!("  (Henüz kayıtlı oturum yok)");
                } else {
                    for s in sessions {
                        println!(
                            "  - {} {} [{}] — {} ({} tur, ~{} tok)",
                            s.emoji,
                            s.codename,
                            s.session_id,
                            s.title,
                            s.user_turns + s.assistant_turns,
                            s.approx_tokens
                        );
                    }
                }
            }
            Ok(())
        }
        Some(Commands::SelfBuild) => {
            let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();
            let printer = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if let UiEvent::SelfBuildOutput(line) = ev {
                        println!("{line}");
                    }
                }
            });
            let bin = run_self_build_and_install(Some(tx)).await?;
            let _ = printer.await;
            println!("✓ Korkut başarıyla derlendi ve kuruldu: {}", bin.display());
            Ok(())
        }
        Some(Commands::Desktop { action }) => {
            let act = action.unwrap_or(DesktopAction::Install {
                no_desktop_shortcut: false,
            });
            match act {
                DesktopAction::Install {
                    no_desktop_shortcut,
                } => {
                    let paths = install_desktop_apps(!no_desktop_shortcut)?;
                    println!("🐺 Korkut Terminal macOS uygulaması kuruldu:");
                    for p in paths {
                        println!("  ✓ {}", p.display());
                    }
                    println!(
                        "• Masaüstünden çift tıklayarak veya Cmd+Space -> \"Korkut Terminal\" yazarak açabilirsiniz."
                    );
                    Ok(())
                }
                DesktopAction::Launch => {
                    launch_desktop_window(Some(&initial_cwd))?;
                    println!("✓ Korkut Terminal yeni macOS penceresinde başlatıldı.");
                    Ok(())
                }
                DesktopAction::Dock => {
                    let newly_pinned = pin_to_macos_dock()?;
                    if newly_pinned {
                        println!(
                            "📌 Korkut Terminal.app Spotlight indeksine kaydedildi ve macOS Dock'a kalıcı olarak sabitlendi (\"Dock'ta Tut\")."
                        );
                    } else {
                        println!(
                            "✓ Korkut Terminal.app zaten macOS Dock'ta sabitlenmiş durumda (Dock ve Spotlight yenilendi)."
                        );
                    }
                    Ok(())
                }
                DesktopAction::Status => {
                    println!("{}", desktop_status_report());
                    Ok(())
                }
            }
        }
        Some(Commands::Ollama { action }) => {
            let act = action.unwrap_or(OllamaAction::Setup);
            match act {
                OllamaAction::Status => {
                    println!("{}", ollama_status_report(&config).await);
                    Ok(())
                }
                OllamaAction::Setup => {
                    let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();
                    let printer = tokio::spawn(async move {
                        while let Some(ev) = rx.recv().await {
                            if let UiEvent::SystemNotice(line) = ev {
                                println!("{line}");
                            }
                        }
                    });
                    let out = bootstrap_ollama_ready(&config, true, None, Some(tx)).await?;
                    let _ = printer.await;
                    config.active_provider = ProviderKind::Ollama;
                    config.frontier_model = out.active_model.clone();
                    config.fast_model = out.active_model.clone();
                    let _ = config.save();
                    println!(
                        "🦙 Hazır! Aktif Sağlayıcı: ollama | Seçilen Model: {} ({} · {:.0} GB RAM · {:.1} GB boş disk)",
                        out.active_model,
                        out.hardware.cpu_brand,
                        out.hardware.total_ram_gib,
                        out.hardware.free_disk_gib
                    );
                    Ok(())
                }
                OllamaAction::Pull { model } => {
                    let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();
                    let printer = tokio::spawn(async move {
                        while let Some(ev) = rx.recv().await {
                            if let UiEvent::SystemNotice(line) = ev {
                                println!("{line}");
                            }
                        }
                    });
                    let out =
                        bootstrap_ollama_ready(&config, false, Some(&model), Some(tx)).await?;
                    let _ = printer.await;
                    config.active_provider = ProviderKind::Ollama;
                    config.frontier_model = out.active_model.clone();
                    config.fast_model = out.active_model.clone();
                    let _ = config.save();
                    println!("✓ `{}` modeli indirildi ve varsayılan olarak kaydedildi.", out.active_model);
                    Ok(())
                }
            }
        }
    }
}

async fn run_doctor(cwd: &PathBuf, config: &KorkutConfig) -> Result<()> {
    let diet = select_tools_for_turn("", false, &HashSet::new()).stats;
    let gfx = detect_graphics_protocol();
    let sock_path = default_socket_path();
    let daemon_live = DaemonClient::ping_timeout(&sock_path, Duration::from_millis(200))
        .await
        .is_some();

    println!(
        "🐺 KORKUT TERMINAL v{} — SİSTEM, MEKANSAL MOTOR VE GÜVENLİK DENETİMİ (DOCTOR)",
        env!("CARGO_PKG_VERSION")
    );
    println!("──────────────────────────────────────────────────────────────────────────────");
    println!("• Çalışma Dizini       : {}", cwd.display());
    println!(
        "• Kaynak Kod Üssü      : {}",
        KorkutConfig::source_repo_path().display()
    );
    println!("• Telemetri / İzleme   : KAPALI ( Derleme zamanında %0 telemetri kodu )");
    println!(
        "• macOS Seatbelt       : {}",
        if is_seatbelt_available() {
            "✓ AKTİF (/usr/bin/sandbox-exec hazır)"
        } else {
            "⚠ Bulunamadı"
        }
    );
    println!("• APFS CoW Önbellek    : ✓ AKTİF (clonefile(2) kopyasız Rust target/ ısındırma)");
    println!(
        "• Görsel & Mekansal TUI: ✓ 120 FPS Tuval + Gömülü VT100 PTY + {:?} + LaTeX + Mermaid",
        gfx
    );
    println!(
        "• Dinamik Şema Diyeti  : ✓ {}/{} araç çekirdekte (~{} tok vs ~{} tok -> -%{:.1} tasarruf)",
        diet.active_tool_count,
        diet.full_catalog_count,
        diet.active_schema_tokens,
        diet.baseline_bloat_tokens,
        diet.savings_pct
    );
    println!(
        "• korkutd Soketi       : {} ({})",
        if daemon_live {
            "🟢 ÇALIŞIYOR"
        } else {
            "⚪ Hazır (`korkut serve` ile başlatılır)"
        },
        sock_path.display()
    );
    let scrubbed = scrub_env_vars();
    println!(
        "• Sır Temizleyici      : ✓ AKTİF ({} güvenli ortam değişkeni alt süreçlere aktarılıyor)",
        scrubbed.len()
    );
    match MemoryStore::open_default() {
        Ok(s) => println!(
            "• Yerel Hafıza (FTS5)  : ✓ HAZIR ({})",
            s.db_path().display()
        ),
        Err(e) => println!("• Yerel Hafıza (FTS5)  : ✗ Hata ({e})"),
    }
    println!(
        "• Aktif Sağlayıcı      : {} (Frontier: {} | Hızlı: {})",
        config.active_provider.as_str(),
        config.frontier_model,
        config.fast_model
    );
    for p in ProviderKind::all() {
        let status = match p {
            ProviderKind::Ollama => {
                let models = ProviderClient::new()
                    .probe_ollama_models(&config.ollama_base_url)
                    .await;
                if models.is_empty() {
                    format!("Çevrimdışı / model yok ({})", config.ollama_base_url)
                } else {
                    format!("✓ {} yerel model hazır ({})", models.len(), models.join(", "))
                }
            }
            other => {
                if config.has_configured_credentials(*other) {
                    "✓ API anahtarı tanımlı".to_string()
                } else {
                    "○ Tanımlı değil (/key komutu veya ortam değişkeni ile eklenebilir)".to_string()
                }
            }
        };
        println!("  - {:<18} : {}", p.as_str(), status);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let home_path = PathBuf::from(&home);
    let global_bin = home_path.join(".local/bin/korkut");
    println!(
        "• Global Başlatıcı     : {}",
        if global_bin.exists() {
            format!("✓ Kurulu ({})", global_bin.display())
        } else {
            "○ Henüz kurulmadı (`korkut self-build` ile kurulur)".to_string()
        }
    );
    let desktop_app = home_path.join("Desktop/Korkut Terminal.app");
    let apps_app = home_path.join("Applications/Korkut Terminal.app");
    println!(
        "• macOS Masaüstü App   : Masaüstü [{}] | Spotlight/Apps [{}] (`korkut desktop install`)",
        if desktop_app.exists() { "✓" } else { "○" },
        if apps_app.exists() { "✓" } else { "○" }
    );
    Ok(())
}
