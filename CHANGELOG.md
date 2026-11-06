# 🐺 Korkut Terminal — Sürüm Geçmişi (`CHANGELOG`)

## [`v2.2.0`] — Sıfır-Dokunuşlu Yerel Yapay Zeka (Ollama) & macOS Dock Entegrasyonu
- **Otomatik Yerel Yapay Zeka Hazırlayıcı (`src/ollama_setup.rs`):**
  - Açılışta `ollama` kurulu değilse Homebrew üzerinden otomatik kurar.
  - `ollama serve` sunucusunu bağımsız süreç grubunda, yalnızca yerel `127.0.0.1:11434` adresinde ve Apple Silicon Metal **`FlashAttention + Q8_0 KV Cache`** optimizasyonuyla başlatır.
  - `sysctl` (Birleşik RAM) ve `statvfs` (boş APFS disk alanı) ölçümleriyle diski asla doldurmayacak en ideal kodlama modelini (`qwen2.5-coder:14b` / `qwen2.5-coder:7b` / `qwen2.5-coder:3b`) otomatik seçip indirir.
  - CLI (`korkut ollama [setup|status|pull]`) ve TUI (`/ollama [status|setup|pull]`) komutları eklendi.
- **macOS Dock & Spotlight Otomasyonu (`src/desktop.rs`):**
  - `korkut desktop dock` ve `/desktop dock` komutlarıyla `Korkut Terminal.app` paketini `lsregister` + `mdimport` üzerinden Spotlight'a tanıtma ve `com.apple.dock` (`persistent-apps`) içine kalıcı sabitleme ("Dock'ta Tut").
- **Taşınabilirlik & Dokümantasyon:** `Korkut_Baslat.command` betiği tüm macOS kullanıcı dizinleriyle (`$HOME`) uyumlu hale getirildi; birim test sayısı **105/105**'e ulaştı.

## [`v2.1.0`] — Yerel macOS Retina Uygulaması (`Korkut Terminal.app`) & Mimari Rehber
- **Yerel macOS `.app` Paketi (`src/desktop.rs`, `assets/KorkutIcon.icns`):**
  - Özel tasarım Retina Cyber-Anatolian Bozkurt `.icns` ikonu ikiliye gömüldü.
  - Yüklü en yetenekli terminali (`Ghostty` → `Kitty` → `WezTerm` → `Alacritty` → `iTerm2` → koyu temalı macOS `Terminal.app`) otomatik seçen ve `korkutd` sunucusunu arka planda başlatan `Korkut Terminal.app` üreticisi eklendi.
- **Kalıcı Teknik Rehber:** 26+ Rust modülünün tam mimari haritası `docs/KORKUT_V2_MIMARI_VE_REHBER.md` ve `README.md` içerisine eklendi.

## [`v2.0.0`] — 120 FPS Mekansal Tuval, Gömülü PTY, `korkutd` Sunucusu ve Öncü Zeka Kapıları
- **120 FPS Mekansal Şerit & 2B Kuş Bakışı Tuval (`src/spatial.rs`, `src/tui.rs`):** Niri tarzı sonsuz yatay kayan sütunlar, yay fiziği (`Spring1D`), DEC Mode `2026` senkron çizim ve `Alt+O` kuş bakışı görünüm.
- **Gerçek Gömülü VT100 PTY (`src/pty_pane.rs`):** `libc::openpty` + `anstyle-parse` 24-bit TrueColor sanal terminal sütunları (`Alt+;`) ve `debug_tui` ajan aracı.
- **`korkutd` Arka Plan Sunucusu (`src/daemon.rs`):** `0600` izinli `~/.korkut/run/korkut.sock` Unix Domain Socket sunucusu ve Anadolu kod adları.
- **APFS Sıfır-Kopya Derleme Önbelleği (`src/worktree.rs`):** `clonefile(2)` ile paralel Git worktree ajanları için anlık kopyasız Rust `target/` ısındırma.
- **Sinematik Görsel TUI (`src/graphics.rs`, `src/markdown.rs`):** Kitty + iTerm2 + Half-Block görsel protokolü, Çift-Katmanlı LaTeX, saf-Rust Mermaid çizicisi ve 3B SDF Raymarched Torus.
- **Dinamik Şema Diyeti & Güven Kapıları (`src/schema_diet.rs`, `src/gates.rs`, `src/swarm_bus.rs`, `src/bg_tasks.rs`):** `-%96.5` araç şeması tasarrufu (`~353` token çekirdek), kanıt zorunlu `SteppedTodoBoard`, `Auto-Poke`, KV önbellek sayacı, gerçek zamanlı `SwarmBus` dosya kilidi ve olay güdümlü arka plan görevleri (`/bg`).

## [`v0.1.0`] — Çekirdek Güvenlik, Kalıcı Kabuk ve Çoklu-Ajan Temeli
- **macOS Seatbelt Çekirdek Sandbox (`src/sandbox.rs`):** Çalışma alanı dışına yazma ve `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.claude` okuma engeli + deterministik insan onay kapısı + ortam değişkeni sır temizleyicisi.
- **%0 Telemetri Sağlayıcı Motoru (`src/providers.rs`, `src/router.rs`):** `OpenRouter`, `Anthropic`, `OpenAI`, `Gemini` ve yerel `Ollama` desteği.
- **5 Uzman Ajan & SQLite FTS5 Hafıza (`src/agents.rs`, `src/memory.rs`, `src/indexer.rs`, `src/selfdev.rs`):** *Baş Mimar, Kodlayıcı, Güvenlik Denetçisi, Kod Araştırmacısı, Test Uzmanı*, BM25 yerel hafıza, AST sembol haritası ve atomik `/self-build` + `execvp` `/reload`.
