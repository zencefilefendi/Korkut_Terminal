# 🐺 Korkut Terminal v2.0 — Tam Mimari, Güvenlik ve Geliştirme Rehberi

Bu doküman, **Korkut Terminal (`korkut`)** projesinin tüm mühendislik kararlarını, 26 Rust modülünün görevlerini, güvenlik garantilerini, kullanım kılavuzunu ve gelecek oturumlarda kaldığımız yerden sıfır veri kaybıyla devam edebilmemiz için teknik yol haritasını içerir.

---

## 1. Proje Kimliği ve Dizin Haritası

| Bileşen | Konum | Açıklama |
|---|---|---|
| **Ana Git Deposu** | `/Users/zencefilefendi/Korkut_Terminal` | Tüm Rust kaynak kodu (`src/`), ikon varlığı (`assets/KorkutIcon.icns`), çevrimdışı derleme ayarları (`.cargo/config.toml`) ve dokümantasyon |
| **Çevrimdışı Paket Önbelleği** | `/Users/zencefilefendi/Korkut_Terminal/vendor/` | 248 adet doğrulanmış Rust paketi (internet kesik olsa bile `cargo test` ve `cargo build --release` %100 çevrimdışı çalışır) |
| **Global CLI Binary** | `/Users/zencefilefendi/.local/bin/korkut` | Aktif sürüme (`~/.korkut/builds/current/korkut`) işaret eden atomik sembolik bağ |
| **Masaüstü Uygulaması** | `~/Desktop/Korkut Terminal.app` ve `~/Applications/Korkut Terminal.app` | Bozkurt ikonlu yerel macOS `.app` paketi (`tr.korkut.terminal`) — çift tık, Spotlight (`Cmd+Space`) ve Dock desteği |
| **Kullanıcı Ayarları & Soket** | `~/.korkut/config.toml` (`0600`), `~/.korkut/memory.db`, `~/.korkut/run/korkut.sock` (`0600`) | Maskelenmiş API anahtarları, SQLite WAL + FTS5 yerel hafıza ve `korkutd` sunucu soketi |

---

## 2. 26 Rust Modülü Mimari Envanteri (`src/`)

1. **`main.rs`** — CLI giriş noktası (`korkut`, `ask`, `swarm`, `exec`, `map`, `memory`, `doctor`, `serve`, `status`, `self-build`, `desktop`).
2. **`lib.rs`** — Kütüphane kök modül ihracı.
3. **`desktop.rs`** — Yerel macOS Retina `.app` paketi üreticisi (`include_bytes!("../assets/KorkutIcon.icns")`), akıllı terminal algılayıcı (`Ghostty` → `Kitty` → `WezTerm` → `Alacritty` → `iTerm2` → `Terminal.app`) ve `korkutd` otomatik başlatıcı.
4. **`app.rs`** — 120 FPS olay güdümlü TUI orkestratörü, DEC Mode `2026` yırtılmasız senkron çizim, mekansal sütun yönetimi, iki sütunlu canlı önizlemeli `/resume` penceresi ve 26 slash (`/`) komutu.
5. **`tui.rs`** — Cyber-Anatolian Ratatui arayüz çizicisi, 3B SDF Raymarched Torus bekleme animasyonu, yüzen Zen kartları (`Önbellek`, `Şema Diyeti`, `Todo`, `Arka Plan`), daraltılabilir diff rayları ve sağ denetçi paneli.
6. **`spatial.rs`** — Niri tarzı sonsuz yatay kaydırmalı mekansal şerit (`SpatialCanvas`), yay fizikli kamera (`Spring1D`), `1/3`–`Tam` sütun genişlikleri ve 2B Kuş Bakışı Tuval (`Overview`).
7. **`pty_pane.rs`** — `libc::openpty` + `anstyle-parse` tabanlı gerçek gömülü 24-bit TrueColor VT100 sanal terminal emülatörü, alt-screen, scrollback ve ajanlar için `debug_tui` ekran denetçisi.
8. **`graphics.rs`** — Kitty Graphics Protocol (`\x1b_G...`), iTerm2 `OSC 1337` ve evrensel Unicode Half-Block (`▀`) 24-bit TrueColor görsel işleyici + yerel saf-Rust `Mermaid` diyagram çizicisi (`flowchart TD` / `LR` & `sequenceDiagram`) + 3B SDF Torus.
9. **`markdown.rs`** — Canlı akış uyumlu Markdown ayrıştırıcı, çift katmanlı LaTeX matematik motoru (Unicode sembolik + 2B matris/kesir/integral kutusu) ve sözcüksel kod renklendirme.
10. **`stream_buffer.rs`** — Kesilmeyen UTF-8 ve kod bloğu dengeli canlı LLM akış tamponu.
11. **`daemon.rs`** — `korkutd` kalıcı arka plan sunucusu (`0600` izinli Unix Domain Socket, NDJSON RPC protokolü ve 12 mitolojik Anadolu kod adı: *🐺 Bozkurt, 🦅 Tuğrul, 🔥 Simurg...*).
12. **`schema_diet.rs`** — Dinamik Tembel Araç Şeması Diyeti (`select_tools_for_turn`): her turda yalnızca çekirdek 6 aracı (~353 token) gönderip uzman araçları niyete veya `activate_tools` çağrısına göre açarak **-%96.5** token tasarrufu sağlar.
13. **`gates.rs`** — Halüsinasyon önleyici güven kapısı, kanıt zorunlu `SteppedTodoBoard` (`todo_step`), Auto-Poke erken çıkış bekçisi, `PromptCacheTracker` (KV önbellek TTL bekçisi `🧊`) ve `QuotaFailoverRouter` (çoklu-hesap kota devretme).
14. **`tools.rs`** — 15 yerleşik ajan aracı (`read_file`, `write_file`, `edit_file`, `list_files`, `grep_search`, `shell_exec`, `repo_map`, `memory_save`, `memory_search`, `activate_tools`, `todo_step`, `bg_task`, `swarm_bus`, `debug_tui` vb.) ve çok-modlu görsel rozeti (`[📷 Görsel: ...]`).
15. **`agents.rs`** — 5 yerleşik uzman ajan (*Baş Mimar, Kodlayıcı, Güvenlik Denetçisi, Kod Araştırmacısı, Test ve Doğrulama Uzmanı*) ve çok turlu araç-çağrı döngüsü.
16. **`swarm.rs`** — Paralel Git Worktree sürü orkestratörü (hedef ayrıştırma, izole işçi yürütme ve otomatik temiz birleştirme).
17. **`swarm_bus.rs`** — Gerçek zamanlı ajanlar arası `Pub/Sub` koordinasyon veri yolu ve çakışan dosya kilidi dedektörü (`lock_file` / `check_conflicts`).
18. **`bg_tasks.rs`** — Sıfır-yoklamalı (event-driven) Seatbelt arka plan görev yöneticisi ve otomatik `%XX` ilerleme ayrıştırıcısı.
19. **`worktree.rs`** — `.korkut-worktrees/` yöneticisi ve macOS APFS `clonefile(2)` sıfır-kopya `target/` derleme önbelleği ısındırıcısı (`warm_rust_target_cow`).
20. **`sandbox.rs`** — macOS `/usr/bin/sandbox-exec` (Seatbelt SBPL) profil üreticisi (`StrictWorkspace`, `WorkspaceWithNetwork`, `HostTrusted`), deterministik komut risk sınıflandırıcısı ve ortam değişkeni sır temizleyicisi.
21. **`shell.rs`** — Kalıcı çalışma dizini (`cd`), ortam değişkeni (`export`) ve geçmiş koruyan `StatefulShell` + etkileşimli TUI programları (`vim`, `nvim`, `htop`, `less`, `ssh`) için ham TTY devri.
22. **`ollama_setup.rs`** — Sıfır-dokunuşlu yerel yapay zeka hazırlayıcısı: açılışta Ollama yoksa Homebrew ile kurar, `ollama serve` sunucusunu `127.0.0.1:11434` üzerinde Metal `FlashAttention + Q8_0 KV Cache` ile başlatır ve RAM + boş APFS disk alanını ölçerek en ideal kodlama modelini (`qwen2.5-coder:7b` / `14b` / `3b`) otomatik seçip indirir.
23. **`providers.rs`** — Sıfır-telemetrili yerel HTTP/SSE istemcisi (`OpenRouter`, `Anthropic`, `OpenAI`, `Gemini`, `Ollama`) + Anthropic `cache_control` önbellek başlıkları.
23. **`router.rs`** — Görev karmaşıklığına göre Frontier ve Hızlı model arasında otomatik seçim yapan `SmartRouter`.
24. **`memory.rs`** — SQLite WAL + FTS5 (`BM25`) tabanlı %100 yerel proje hafızası ve çoklu oturum (`sessions`) kayıt/arama motoru.
25. **`indexer.rs`** — Rust, Python, TypeScript/JS ve Go dosyaları için hızlı sembol/AST özet haritası üreticisi.
26. **`selfdev.rs` & `config.rs` & `types.rs`** — Kanarya testli atomik kendi-kendini derleme (`self-build`), sıfır-kesintili `execvp` sıcak geçiş (`reload`), `0600` izinli yapılandırma ve ortak veri tipleri.

---

## 3. Geliştirme ve Bakım Komutları (Gelecek Oturumlar İçin)

Yeni özellik ekledikten sonra Korkut'u test etmek, derlemek ve hem global CLI'ı hem de Masaüstü uygulamasını tek seferde güncellemek için:

```bash
cd /Users/zencefilefendi/Korkut_Terminal

# 1. Tüm birim ve entegrasyon testlerini çalıştır
cargo test

# 2. Optimize edilmiş release derlemesi al ve ~/.local/bin/korkut'u atomik güncelle
./target/release/korkut self-build

# 3. Masaüstü ve Spotlight macOS uygulamasını (Korkut Terminal.app) güncelle
./target/release/korkut desktop install
```

---

## 4. Gelecek Fazlar İçin Hazır Evrim Noktaları (v3.0 Adayları)

Bir sonraki çalışma oturumumuzda üzerine inşa edebileceğimiz ileri seviye modüller:
1. **Tam Metal GPU Pencere Motoru (`wgpu` / `objc2`):** Harici bir terminal emülatörüne hiç ihtiyaç duymadan kendi Metal shader'larıyla çalışan bağımsız macOS penceresi.
2. **LSP (Language Server Protocol) Köprüsü (`rust-analyzer` / `pyright` / `tsserver`):** Kodlayıcı ajanların düzenleme sonrası milisaniyeler içinde gerçek derleyici tip/tanı bildirimlerini alması.
3. **Sesli Komut & Yerel Whisper Köprüsü:** Apple Silicon Neural Engine üzerinde tamamen çevrimdışı sesli ajan komutu verme.
4. **Zaman Makinesi (APFS Snapshot Checkpoint):** Swarm görevlerinden önce tüm çalışma ağacının anlık kopyasız APFS görüntüsünü alıp tek tuşla geri sarma (`/rewind`).
