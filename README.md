# 🐺 Korkut Terminal v2.0 (`korkut`)

**Korkut Terminal v2.0**, macOS (Apple Silicon) için **Rust (`2024 Edition`)** ile sıfırdan inşa edilmiş; **120 FPS mekansal (spatial) tuval**, **gömülü VT100 PTY**, **`korkutd` kalıcı arka plan sunucusu**, **APFS `clonefile(2)` sıfır-kopya derleme önbelleği**, **-%96.5 dinamik şema diyeti**, **macOS `sandbox-exec` (Seatbelt) çekirdek izolasyonu** ve **%0 telemetri** sunan hibrit bir **Günlük İnteraktif Terminal + Çoklu-Ajan (Swarm) Kodlama Üssü**dür.

> 📖 **Tam Mimari, `jcode.sh` Karşılaştırması ve Geliştirici Rehberi:** [`docs/KORKUT_V2_MIMARI_VE_REHBER.md`](docs/KORKUT_V2_MIMARI_VE_REHBER.md)

---

## 🚀 Nasıl Çalıştırılır? (4 Farklı Yöntem)

### 1. Masaüstünden Çift Tıklayarak (`Korkut Terminal.app`)
Masaüstünüzdeki Bozkurt ikonlu **`Korkut Terminal.app`** uygulamasına çift tıklayın.
- Arka planda `korkutd` sunucusu çalışmıyorsa otomatik başlatır.
- Bilgisayarınızda yüklü en iyi terminali (`Ghostty` → `Kitty` → `WezTerm` → `Alacritty` → `iTerm2` → koyu temalı macOS `Terminal.app`) algılayıp Korkut'u açar.
- Herhangi bir proje klasörünü doğrudan `Korkut Terminal.app` ikonunun üzerine sürükleyip bırakarak o klasörde açabilirsiniz.

### 2. Spotlight / Dock Üzerinden (`Cmd + Space`)
Klavyeden **`Cmd + Space`** tuşlarına basıp **`Korkut Terminal`** yazın ve `Enter`'a basın (`~/Applications/Korkut Terminal.app`). Dilerseniz açıkken Dock üzerindeki ikonuna sağ tıklayıp **"Seçenekler → Dock'ta Tut"** diyebilirsiniz.

### 3. Herhangi Bir Terminalden Tek Komutla (`korkut`)
İstediğiniz proje klasöründeyken:

```bash
korkut
```

### 4. Klasör İçi Hızlı Başlatıcı (`Korkut_Baslat.command`)
`Korkut_Terminal` klasörü içindeki `Korkut_Baslat.command` dosyasına Finder'dan çift tıklayarak başlatabilirsiniz.

---

## 🏆 `jcode` ve Standart Ajanlara Göre Korkut v2.0 Üstünlükleri

| Katman | Standart Ajanlar (`jcode` vb.) | 🐺 Korkut Terminal v2.0 |
|---|---|---|
| **Çekirdek Sandbox** | Yok (komutlar tam kullanıcı yetkisiyle çalışır) | **macOS `sandbox-exec` (Seatbelt)** ile çalışma alanı dışına yazma ve `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.claude` okuma engeli |
| **Riskli Komut Kapısı** | LLM kendi `justification` metniyle kendini onaylayabilir | **Deterministik Rust Risk Kapısı** + Gerçek **İnsan Onay Penceresi** (`[E]vet / [O]turum / [H]ayır`) |
| **Telemetri & Gizlilik** | Varsayılan açık telemetri + OAuth kimlik kaydı + sponsor vitrini | **%0 Telemetri, %0 Bulut İzleme, %0 Sponsor Kodu** + 32 karakterlik Sır/Token Temizleyici |
| **Mekansal Arayüz (120 FPS)** | Tekil sohbet veya basit yan bölme | **Niri Tarzı Sonsuz Yatay Kaydırmalı Mekansal Şerit (`SpatialCanvas`)** + **2B Kuş Bakışı Tuval (`Alt+O`)** + Yay Fizikli Kaydırma + DEC Mode `2026` Senkron Çizim |
| **Gömülü Canlı Kabuk** | İzole tek-seferlik `!cmd` veya ayrı harici terminal | **Gerçek `libc::openpty` + `anstyle-parse` Gömülü VT100 PTY Sütunları (`Alt+;`)** + **Kalıcı `StatefulShell`** + **`vim`/`htop`/`ssh` Tam Ekran TTY Geçişi** |
| **Görsel Zenginlik** | Kısmi görsel/diyagram desteği | **Kitty / iTerm2 Satır İçi Görsel + Unicode Half-Block (`▀`) Fallback** + **Çift Katmanlı LaTeX** + **Yerel Saf-Rust Mermaid Akış Çizici** + **3B SDF Raymarched Torus** |
| **Şema & Önbellek Ekonomisi** | ~10.231 token araç şeması şişkinliği | **Dinamik Şema Diyeti (`~353 tok`, -%96.5 tasarruf)** + **Prompt Cache Hit/TTL Sayacı** |
| **Ajan Disiplini & Swarm** | Doğrulanmamış adım atlama veya aynı dizinde çakışma | **`ConfidenceGate` + Kanıt Zorunlu `SteppedTodoBoard`** + **APFS `clonefile(2)` Sıfır-Kopya Worktree Sürüsü** + **`SwarmBus` Dosya Çakışma Kalkanı** |
| **Kalıcı Sunucu & Hafıza** | Bulut/harici bellek bağımlılığı | **`korkutd` (`0600` Unix Soket Sunucusu)** + **%100 Yerel SQLite WAL + FTS5 (BM25)** + **İki Sütunlu Canlı Önizlemeli `/resume` (`Alt+R`)** |

---

## ⌨️ Temel Kısayollar ve TUI Komutları

### Klavye Kısayolları
* **`Tab` / `Ctrl+T`**: `TERMİNAL ($)` ⇄ `AJAN (⚡)` ⇄ `SÜRÜ / SWARM (🐝)` modları arasında geçiş
* **`Alt+;` veya `F5`**: Yan sütunda canlı **Gömülü VT100 PTY Kabuğu** aç
* **`Alt+H` / `Alt+L`**: Mekansal şeritteki sütunlar arasında sola/sağa yay animasyonlu geçiş (`Alt+W` sütun genişliği: `1/3`, `1/2`, `2/3`, `Tam`)
* **`Alt+O` veya `F3`**: **2B Kuş Bakışı Mekansal Tuval (Spatial Overview)** görünümü
* **`Alt+I` veya `F4`**: Yüzen **Zen Bilgi Kartlarını** (`Önbellek`, `Şema Diyeti`, `Todo`, `Arka Plan`) aç/kapat
* **`Alt+R`**: İki sütunlu, canlı sohbet önizlemeli **Geçmiş Oturum Seçici (`/resume`)**
* **`Alt+E`**: Daraltılmış diff raylarını genişlet / daralt
* **`Ctrl+B` / `F2`**: Sağ Denetçi Panelini (`1:Ajan/Swarm`, `2:AST Harita`, `3:FTS5 Hafıza`, `4:Sistem`) yönet
* **`Ctrl+F`**: Son hatalı kabuk komutunu (`exit != 0`) tek tuşla yapay zekaya çözdür

### İlk Kurulum ve Sık Kullanılan Slash (`/`) Komutları
* `/ollama setup` *(veya otomatik başlangıç)* — Ollama yoksa Homebrew ile kurar, `ollama serve` sunucusunu Apple Silicon Metal (`FlashAttention + Q8 KV`) optimizasyonuyla başlatır ve RAM/boş diskinize en uygun kodlama modelini (`qwen2.5-coder:7b` vb.) indirir
* `/key openrouter sk-or-...` *(veya `anthropic`, `openai`, `gemini`)* — API anahtarınızı `0600` izinle `~/.korkut/config.toml` içine kaydeder
* `/provider ollama` — %100 ücretsiz ve çevrimdışı yerel modellere geçer
* `/spawn pty` / `/spawn agent guvenlik` — Yan sütunda yeni PTY veya uzman ajan açar
* `/bg spawn cargo test` — Seatbelt korumalı olay güdümlü arka plan görevi başlatır
* `/desktop install` — Masaüstü ve Spotlight `Korkut Terminal.app` paketini günceller
* `/self-build` ardından `/reload` — Korkut'u kendi kaynak kodundan derleyip oturumu kaybetmeden sıcak geçiş (`execvp`) yapar

---

## 🛠 Komut Satırı (CLI) Alt Komutları

```bash
korkut                        # 120 FPS İnteraktif Hibrit Terminal + Mekansal AI Üssü
korkut desktop install        # Masaüstü ve ~/Applications altına Korkut Terminal.app kur
korkut desktop dock           # Spotlight'a kaydet ve macOS Dock'a kalıcı sabitle ("Dock'ta Tut")
korkut desktop launch         # Yeni bir yerel macOS penceresinde Korkut'u aç
korkut desktop status         # Masaüstü, Spotlight ve Dock durumunu göster
korkut ollama setup           # Ollama + arka plan sunucusu + donanıma uygun modeli otomatik kur
korkut ollama status          # Apple Silicon RAM/Disk analizi ve yerel Ollama durumunu göster
korkut serve                  # korkutd arka plan sunucusunu 0600 Unix soketinde başlat
korkut status                 # korkutd sunucusu ve son oturumların durumunu sorgula
korkut doctor                 # Seatbelt, APFS CoW, Şema Diyeti, FTS5, Ollama ve API denetimi
korkut map                    # Kod tabanının düşük token'lı AST sembol haritasını çıkar
korkut exec "ls -la"          # Komutu Seatbelt sandbox + sır temizleyici içinde çalıştır
korkut ask "Mimariyi özetle"  # Tek seferlik uzman ajan çağrısı (--role architect|coder|sentinel|scout|verifier)
korkut swarm "Testleri yaz"   # APFS CoW destekli paralel Git Worktree sürüsünü başlat
korkut self-build             # Kaynak koddan test + release derleme + ~/.local/bin/korkut kurulumu
```
