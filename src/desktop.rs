use crate::config::KorkutConfig;
use anyhow::{Context, Result};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Embedded Retina multi-resolution macOS icon (`assets/KorkutIcon.icns`).
pub const KORKUT_ICON_ICNS: &[u8] = include_bytes!("../assets/KorkutIcon.icns");

pub const APP_BUNDLE_NAME: &str = "Korkut Terminal.app";
pub const BUNDLE_IDENTIFIER: &str = "tr.korkut.terminal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacTerminalApp {
    Ghostty,
    Kitty,
    WezTerm,
    Alacritty,
    ITerm2,
    AppleTerminal,
}

impl MacTerminalApp {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Ghostty => "Ghostty (GPU + Kitty Graphics)",
            Self::Kitty => "Kitty (GPU + Kitty Graphics)",
            Self::WezTerm => "WezTerm (GPU + Kitty/iTerm2 Graphics)",
            Self::Alacritty => "Alacritty (GPU)",
            Self::ITerm2 => "iTerm2 (Inline Images)",
            Self::AppleTerminal => "macOS Terminal.app (Cyber-Anatolian Koyu Tema)",
        }
    }
}

/// Detects the highest-capability terminal emulator installed on this Mac.
pub fn detect_preferred_mac_terminal() -> MacTerminalApp {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        ("Ghostty.app", MacTerminalApp::Ghostty),
        ("kitty.app", MacTerminalApp::Kitty),
        ("WezTerm.app", MacTerminalApp::WezTerm),
        ("Alacritty.app", MacTerminalApp::Alacritty),
        ("iTerm.app", MacTerminalApp::ITerm2),
    ];

    for (bundle, kind) in candidates {
        let sys_path = Path::new("/Applications").join(bundle);
        let user_path = Path::new(&home).join("Applications").join(bundle);
        if sys_path.exists() || user_path.exists() {
            return kind;
        }
    }
    MacTerminalApp::AppleTerminal
}

/// Writes a complete native macOS `.app` bundle (`Korkut Terminal.app`) inside `parent_dir`.
pub fn write_app_bundle(parent_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent_dir)
        .with_context(|| format!("Hedef klasör oluşturulamadı: {}", parent_dir.display()))?;

    let app_dir = parent_dir.join(APP_BUNDLE_NAME);
    let contents_dir = app_dir.join("Contents");
    let macos_dir = contents_dir.join("MacOS");
    let resources_dir = contents_dir.join("Resources");

    fs::create_dir_all(&macos_dir)?;
    fs::create_dir_all(&resources_dir)?;

    let info_plist_path = contents_dir.join("Info.plist");
    fs::write(&info_plist_path, render_info_plist())
        .with_context(|| format!("Info.plist yazılamadı: {}", info_plist_path.display()))?;

    let pkg_info_path = contents_dir.join("PkgInfo");
    fs::write(&pkg_info_path, b"APPLKRKT")?;

    let icon_path = resources_dir.join("KorkutIcon.icns");
    fs::write(&icon_path, KORKUT_ICON_ICNS)
        .with_context(|| format!("KorkutIcon.icns yazılamadı: {}", icon_path.display()))?;

    let launcher_path = macos_dir.join("korkut-desktop-launcher");
    let repo_fallback = KorkutConfig::source_repo_path();
    fs::write(&launcher_path, render_launcher_script(&repo_fallback))
        .with_context(|| format!("Başlatıcı betik yazılamadı: {}", launcher_path.display()))?;

    let mut perms = fs::metadata(&launcher_path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&launcher_path, perms)?;

    // Clear any extended quarantine attributes so local macOS launch never prompts Gatekeeper.
    let _ = Command::new("/usr/bin/xattr")
        .args(["-cr"])
        .arg(&app_dir)
        .output();

    Ok(app_dir)
}

/// Installs `Korkut Terminal.app` to `~/Applications` (Spotlight / Launchpad / Dock)
/// and optionally `~/Desktop` (Masaüstü çift tık kısayolu).
pub fn install_desktop_apps(include_desktop_shortcut: bool) -> Result<Vec<PathBuf>> {
    let home = std::env::var("HOME").context("HOME ortam değişkeni bulunamadı")?;
    let home_path = PathBuf::from(home);

    let mut installed = Vec::new();
    let user_apps = home_path.join("Applications");
    let apps_bundle = write_app_bundle(&user_apps)?;
    register_spotlight_and_launch_services(&apps_bundle);
    installed.push(apps_bundle);

    if include_desktop_shortcut {
        let desktop_dir = home_path.join("Desktop");
        if desktop_dir.exists() {
            installed.push(write_app_bundle(&desktop_dir)?);
        }
    }

    Ok(installed)
}

/// Registers an `.app` bundle with macOS LaunchServices (`lsregister`) and Spotlight (`mdimport`).
pub fn register_spotlight_and_launch_services(app_bundle: &Path) {
    let lsregister = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
    if Path::new(lsregister).exists() {
        let _ = Command::new(lsregister)
            .arg("-f")
            .arg(app_bundle)
            .output();
    }
    let _ = Command::new("/usr/bin/mdimport").arg(app_bundle).output();
}

/// Checks whether `Korkut Terminal.app` is currently pinned in `com.apple.dock` (`persistent-apps`).
pub fn is_pinned_in_macos_dock() -> bool {
    let Ok(out) = Command::new("/usr/bin/defaults")
        .args(["export", "com.apple.dock", "-"])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let xml = String::from_utf8_lossy(&out.stdout);
    xml.contains("Korkut%20Terminal.app") || xml.contains("Korkut Terminal.app")
}

/// Ensures `~/Applications/Korkut Terminal.app` is installed, registered with Spotlight,
/// and permanently pinned to the macOS Dock ("Dock'ta Tut"). Returns `Ok(true)` if newly added,
/// or `Ok(false)` if it was already pinned.
pub fn pin_to_macos_dock() -> Result<bool> {
    let home = std::env::var("HOME").context("HOME ortam değişkeni bulunamadı")?;
    let user_apps = PathBuf::from(home).join("Applications");
    let app_bundle = write_app_bundle(&user_apps)?;
    register_spotlight_and_launch_services(&app_bundle);

    if is_pinned_in_macos_dock() {
        let _ = Command::new("/usr/bin/killall").arg("Dock").status();
        return Ok(false);
    }

    let tile_xml = render_dock_tile_xml(&app_bundle);
    let status = Command::new("/usr/bin/defaults")
        .args(["write", "com.apple.dock", "persistent-apps", "-array-add", &tile_xml])
        .status()
        .context("`defaults write com.apple.dock` çalıştırılamadı")?;

    if !status.success() {
        anyhow::bail!("macOS Dock yapılandırması güncellenemedi (çıkış kodu: {status})");
    }

    let _ = Command::new("/usr/bin/killall").arg("Dock").status();
    Ok(true)
}

fn render_dock_tile_xml(app_bundle: &Path) -> String {
    let raw_path = app_bundle.to_string_lossy();
    let trimmed = raw_path.trim_end_matches('/');
    let encoded_path = trimmed
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace(' ', "%20");
    let file_url = format!("file://{encoded_path}/");
    format!(
        "<dict><key>tile-data</key><dict><key>file-data</key><dict><key>_CFURLString</key><string>{file_url}</string><key>_CFURLStringType</key><integer>15</integer></dict><key>file-label</key><string>Korkut Terminal</string></dict><key>tile-type</key><string>file-tile</string></dict>"
    )
}

/// Launches a new native macOS window running Korkut Terminal immediately.
pub fn launch_desktop_window(start_dir: Option<&Path>) -> Result<()> {
    let tmp_bundle_parent = std::env::temp_dir().join("korkut-launcher-cache");
    let app_bundle = write_app_bundle(&tmp_bundle_parent)?;
    let launcher = app_bundle
        .join("Contents")
        .join("MacOS")
        .join("korkut-desktop-launcher");

    let mut cmd = Command::new(&launcher);
    if let Some(dir) = start_dir {
        cmd.arg(dir);
    }
    cmd.spawn()
        .with_context(|| format!("Masaüstü başlatıcı çalıştırılamadı: {}", launcher.display()))?;
    Ok(())
}

/// Returns a formatted Turkish status report of installed macOS `.app` bundles.
pub fn desktop_status_report() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let home_path = PathBuf::from(&home);
    let desktop_app = home_path.join("Desktop").join(APP_BUNDLE_NAME);
    let apps_app = home_path.join("Applications").join(APP_BUNDLE_NAME);
    let dock_pinned = is_pinned_in_macos_dock();
    let preferred = detect_preferred_mac_terminal();

    format!(
        "🖥 KORKUT TERMINAL — MACOS MASAÜSTÜ UYGULAMASI DURUMU\n\
         ─────────────────────────────────────────────────────────\n\
         • Masaüstü İkonu   : {} ({})\n\
         • Spotlight / Apps : {} ({})\n\
         • macOS Dock Sabit : {} (`korkut desktop dock` ile sabitlenir)\n\
         • Tercih Edilen Uç : {}\n\
         • İpucu            : Kurmak/güncellemek için `korkut desktop install` veya `/desktop dock` çalıştırın.",
        if desktop_app.exists() {
            "🟢 KURULU"
        } else {
            "⚪ Kurulu değil"
        },
        desktop_app.display(),
        if apps_app.exists() {
            "🟢 KURULU"
        } else {
            "⚪ Kurulu değil"
        },
        apps_app.display(),
        if dock_pinned {
            "🟢 DOCK'TA TUTULUYOR"
        } else {
            "⚪ Sabitlenmemiş"
        },
        preferred.display_name(),
    )
}

fn render_info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Korkut Terminal</string>
    <key>CFBundleDisplayName</key>
    <string>Korkut Terminal</string>
    <key>CFBundleIdentifier</key>
    <string>{BUNDLE_IDENTIFIER}</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleSignature</key>
    <string>KRKT</string>
    <key>CFBundleExecutable</key>
    <string>korkut-desktop-launcher</string>
    <key>CFBundleIconFile</key>
    <string>KorkutIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.developer-tools</string>
</dict>
</plist>
"#
    )
}

fn render_launcher_script(source_repo: &Path) -> String {
    let repo_str = source_repo.display();
    format!(
        r#"#!/bin/zsh
export LANG="${{LANG:-en_US.UTF-8}}"
export LC_ALL="${{LC_ALL:-en_US.UTF-8}}"
export PATH="$HOME/.local/bin:$HOME/.korkut/builds/current:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:$PATH"

KORKUT_BIN=""
for candidate in \
    "$HOME/.korkut/builds/current/korkut" \
    "$HOME/.local/bin/korkut" \
    "{repo_str}/target/release/korkut"
do
    if [ -x "$candidate" ]; then
        KORKUT_BIN="$candidate"
        break
    fi
done

if [ -z "$KORKUT_BIN" ]; then
    /usr/bin/osascript -e 'display alert "Korkut Terminal Bulunamadı" message "Lütfen önce Korkut_Terminal klasöründe cargo build --release veya korkut self-build çalıştırın." as critical'
    exit 1
fi

START_DIR=""
for arg in "$@"; do
    case "$arg" in
        -psn_*) ;;
        *)
            if [ -d "$arg" ]; then
                START_DIR="$arg"
                break
            elif [ -f "$arg" ]; then
                START_DIR="$(dirname "$arg")"
                break
            fi
            ;;
    esac
done

if [ -z "$START_DIR" ]; then
    if [ -d "{repo_str}" ]; then
        START_DIR="{repo_str}"
    else
        START_DIR="$HOME"
    fi
fi

# Arka plan korkutd sunucusu çalışmıyorsa sessizce başlat
mkdir -p "$HOME/.korkut/run"
chmod 700 "$HOME/.korkut/run" 2>/dev/null
if [ ! -S "$HOME/.korkut/run/korkut.sock" ]; then
    nohup "$KORKUT_BIN" serve >/dev/null 2>&1 &
fi

# Yerel Ollama kuruluysa ve 11434 portu kapalıysa Metal FlashAttention ile anında ısıt
if command -v ollama >/dev/null 2>&1; then
    if ! /usr/bin/nc -z 127.0.0.1 11434 >/dev/null 2>&1; then
        OLLAMA_HOST="127.0.0.1:11434" OLLAMA_FLASH_ATTENTION=1 OLLAMA_KV_CACHE_TYPE="q8_0" \
            nohup ollama serve >>"$HOME/.korkut/run/ollama.log" 2>&1 &
    fi
fi

if [ -d "/Applications/Ghostty.app" ] || [ -d "$HOME/Applications/Ghostty.app" ]; then
    exec /usr/bin/open -na "Ghostty" --args --working-directory="$START_DIR" -e "$KORKUT_BIN"
elif [ -d "/Applications/kitty.app" ] || [ -d "$HOME/Applications/kitty.app" ]; then
    exec /usr/bin/open -na "kitty" --args --directory "$START_DIR" "$KORKUT_BIN"
elif [ -d "/Applications/WezTerm.app" ] || [ -d "$HOME/Applications/WezTerm.app" ]; then
    exec /usr/bin/open -na "WezTerm" --args start --cwd "$START_DIR" -- "$KORKUT_BIN"
elif [ -d "/Applications/Alacritty.app" ] || [ -d "$HOME/Applications/Alacritty.app" ]; then
    exec /usr/bin/open -na "Alacritty" --args --working-directory "$START_DIR" -e "$KORKUT_BIN"
elif [ -d "/Applications/iTerm.app" ] || [ -d "$HOME/Applications/iTerm.app" ]; then
    ESCAPED_DIR="${{START_DIR//\"/\\\"}}"
    ESCAPED_BIN="${{KORKUT_BIN//\"/\\\"}}"
    exec /usr/bin/osascript <<EOF
tell application "iTerm"
    activate
    create window with default profile command "/bin/zsh -lc \"cd '$ESCAPED_DIR' && clear && exec '$ESCAPED_BIN'\""
end tell
EOF
else
    ESCAPED_DIR="${{START_DIR//\"/\\\"}}"
    ESCAPED_BIN="${{KORKUT_BIN//\"/\\\"}}"
    exec /usr/bin/osascript <<EOF
tell application "Terminal"
    activate
    do script "cd \"$ESCAPED_DIR\" && clear && exec \"$ESCAPED_BIN\""
    try
        set current settings of front window to settings set "Pro"
    end try
    try
        set number of columns of front window to 145
        set number of rows of front window to 42
        set background color of selected tab of front window to {{2827, 3855, 5911}}
        set normal text color of selected tab of front window to {{59624, 61680, 63736}}
        set cursor color of selected tab of front window to {{64507, 49087, 9252}}
    end try
end tell
EOF
fi
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn embedded_icns_has_valid_magic_header() {
        assert!(KORKUT_ICON_ICNS.len() > 4096);
        assert_eq!(&KORKUT_ICON_ICNS[0..4], b"icns");
    }

    #[test]
    fn write_app_bundle_creates_complete_macos_structure() {
        let dir = std::env::temp_dir().join(format!("korkut-desktop-test-{}", Uuid::new_v4()));
        let bundle = write_app_bundle(&dir).expect("bundle should build");

        assert!(bundle.ends_with("Korkut Terminal.app"));
        let plist = fs::read_to_string(bundle.join("Contents/Info.plist")).expect("Info.plist");
        assert!(plist.contains("tr.korkut.terminal"));
        assert!(plist.contains("KorkutIcon"));

        let icon = fs::read(bundle.join("Contents/Resources/KorkutIcon.icns")).expect("icns");
        assert_eq!(&icon[0..4], b"icns");

        let launcher = bundle.join("Contents/MacOS/korkut-desktop-launcher");
        let meta = fs::metadata(&launcher).expect("launcher metadata");
        assert_eq!(meta.permissions().mode() & 0o111, 0o111);
        let script = fs::read_to_string(&launcher).expect("launcher script");
        assert!(script.contains("korkut.sock"));
        assert!(script.contains("Ghostty.app"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dock_tile_xml_encodes_spaces_and_trailing_slash() {
        let xml = render_dock_tile_xml(Path::new("/Users/test/Applications/Korkut Terminal.app"));
        assert!(xml.contains("file:///Users/test/Applications/Korkut%20Terminal.app/"));
        assert!(xml.contains("<string>Korkut Terminal</string>"));
        assert!(xml.contains("<string>file-tile</string>"));
    }
}
