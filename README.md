# 🐺 Korkut Terminal (`korkut`)

**Korkut Terminal**, macOS (Apple Silicon) için **Rust (`2024 Edition`)** ile sıfırdan inşa edilmiş; çekirdek seviyesinde sandbox korumalı, **%0 telemetri** barındıran hibrit bir **Günlük İnteraktif Terminal + Çoklu-Ajan (Swarm) Kodlama Üssü**dür.

## `jcode` ve Benzeri Araçlara Göre Üstünlükleri

| Özellik | Standart Ajanlar (`jcode` vb.) | 🐺 Korkut Terminal |
|---|---|---|
| **İşletim Sistemi Sandbox'ı** | Yok (komutlar tam yetkiyle çalışır) | **macOS `sandbox-exec` (Seatbelt)** ile çalışma alanı dışına yazma ve `~/.ssh`, `~/.aws`, `~/.claude` okuma engeli |
| **Riskli Komut Onayı** | LLM kendi `justification` metniyle kendini onaylayabilir | **Deterministik Rust Risk Kapısı** + Gerçek **İnsan Onay Penceresi** (`[E]vet / [O]turum / [H]ayır`) |
| **Telemetri & Sponsor** | Varsayılan açık telemetri + OAuth e-posta kaydı + sponsor vitrini | **%0 Telemetri, %0 Bulut İzleme, %0 Sponsor Kodu** |
| **Günlük Terminal Kullanımı** | Tek seferlik izole `!cmd` (`cd`, `export`, `vim` çalışmaz) | **Kalıcı `StatefulShell`** (`cd`, `export`, geçmiş, sekme tamamlama) + **`vim`/`ssh`/`htop`/`less` Tam Ekran TTY Geçişi** |
| **Swarm (Çoklu Ajan)** | Aynı klasörde kilit olmadan çakışan işçiler | **İzole Git Worktree Sürüsü** (`.korkut-worktrees/` altında paralel çalışıp temiz birleştirme) |
| **Proje Hafızası** | Dış sunucu API bağımlılığı (`Jev`) | **%100 Yerel Çevrimdışı SQLite WAL + FTS5 (BM25)** + Hızlı **AST Sembol Haritası** |

## Hızlı Başlangıç

Herhangi bir klasörde doğrudan başlatmak için:

```bash
korkut
```

### Temel Kısayollar (TUI İçinde)

* **`Tab` veya `Ctrl+T`**: `TERMİNAL ($)` ⇄ `AJAN (⚡)` ⇄ `SÜRÜ / SWARM (🐝)` modları arasında anında geçiş
* **`Ctrl+B`**: Sağ Denetçi Panelini (`Uzman Ajanlar`, `AST Kod Haritası`, `SQLite Hafıza`, `Worktree`) aç/kapat (`F2` sekme değiştirir)
* **`Ctrl+F`**: Son hatalı kabuk komutunu (`exit != 0`) tek tuşla yapay zekaya analiz ettirip çözdür
* **`Ctrl+R`**: Komut ve istem geçmişinde canlı arama
* **`!komut` / `!!vim dosya.rs`**: Ajan modundayken bile anında kabuk komutu veya tam ekran etkileşimli uygulama çalıştırma

### Yerleşik 5 Dahi Uzman Ajan

1. **Baş Mimar (`architect`)**: Sistem tasarımı, karmaşık görev ayrıştırma ve Swarm koordinasyonu
2. **Kodlayıcı (`coder`)**: Cerrahi, minimal ve test odaklı kod üretimi
3. **Güvenlik Denetçisi (`sentinel`)**: Sandbox, sır sızıntısı ve güvenlik açığı denetimi
4. **Kod Araştırmacısı (`scout`)**: Salt-okunur hızlı kod tabanı ve sembol keşfi
5. **Test ve Doğrulama Uzmanı (`verifier`)**: Derleme, birim testi ve regresyon doğrulaması

### Komut Satırı (CLI) Alt Komutları

```bash
korkut                        # İnteraktif Hibrit Terminal + AI Arayüzü
korkut doctor                 # Güvenlik, Seatbelt, FTS5, Ollama ve API sağlık kontrolü
korkut map                    # Kod tabanının hızlı AST/sembol haritasını çıkar
korkut exec "ls -la"          # Komutu Seatbelt sandbox + sır temizleyici içinde çalıştır
korkut ask "Mimariyi özetle"  # Tek seferlik ajan çağrısı
korkut swarm "Modülleri test et ve dokümante et"
korkut self-build             # Korkut'u kendi kaynak kodundan test edip ~/.local/bin/korkut'a kur
```
