//! Cross-platform smart clipboard projection policy (macOS bundle IDs,
//! Linux WM_CLASS / desktop IDs, and Windows executable names).
//!
//! 1:1 port of `ClipboardProjectionMode` and `ClipboardTerminalAdapter`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClipboardProjectionMode {
    /// Normal apps & editor code/AI chat panes: pure image bytes only.
    #[default]
    ImageOnly,
    /// File managers (Finder / Dolphin / Nautilus / Thunar / Explorer): image + file URI.
    ImageAndFileUrl,
    /// Standalone terminals & editor embedded terminals: image + file URI + spaceless PNG path.
    TerminalImageAndPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EditorFocusClassification {
    #[default]
    Indeterminate,
    Terminal,
    NonTerminalInput,
}

pub struct ClipboardTerminalAdapter;

impl ClipboardTerminalAdapter {
    const EXACT_TERMINALS: &'static [&'static str] = &[
        // macOS
        "com.apple.terminal",
        "com.googlecode.iterm2",
        "com.mitchellh.ghostty",
        "dev.warp.warp-stable",
        "dev.warp.warp-preview",
        "net.kovidgoyal.kitty",
        "org.alacritty",
        "io.alacritty",
        "com.github.wez.wezterm",
        "co.zeit.hyper",
        "org.tabby",
        "com.raphaelamorim.rio",
        "dev.commandline.waveterm",
        "com.termius-dmg.mac",
        "com.panic.prompt3",
        "org.electerm.electerm",
        "com.vandyke.securecrt",
        "com.kingtoolbox.windterm",
        // Linux (KDE / GNOME / wlroots)
        "org.kde.konsole",
        "konsole",
        "org.kde.yakuake",
        "yakuake",
        "org.gnome.terminal",
        "gnome-terminal",
        "org.gnome.console",
        "kgx",
        "com.raggesilver.blackbox",
        "ghostty",
        "kitty",
        "alacritty",
        "wezterm",
        "foot",
        "tilix",
        "terminator",
        "xfce4-terminal",
        "warp-terminal",
        // Windows
        "windowsterminal.exe",
        "wt.exe",
        "powershell.exe",
        "pwsh.exe",
        "cmd.exe",
        "mintty.exe",
    ];

    const EXACT_EDITORS: &'static [&'static str] = &[
        "com.microsoft.vscode",
        "com.microsoft.vscodeinsiders",
        "com.microsoft.vscode.insiders",
        "com.todesktop.230313mzl4w4u92",
        "com.anysphere.cursor",
        "com.exafunction.windsurf",
        "com.codeium.windsurf",
        "com.google.antigravity",
        "com.trae.app",
        "com.bytedance.trae",
        "dev.kiro.desktop",
        "com.kiro.ide",
        "com.vscodium",
        "com.visualstudio.code.oss",
        "dev.zed.zed",
        "dev.zed.zed-preview",
        "dev.zed.zed-nightly",
        "com.apple.dt.xcode",
        "com.google.android.studio",
        // Linux / Windows class & exe names
        "code",
        "code.exe",
        "code-oss",
        "codium",
        "cursor",
        "cursor.exe",
        "windsurf",
        "zed",
        "antigravity",
        "neovide",
        "emacs",
    ];

    const FILE_MANAGERS: &'static [&'static str] = &[
        "com.apple.finder",
        "org.kde.dolphin",
        "dolphin",
        "org.gnome.nautilus",
        "nautilus",
        "thunar",
        "nemo",
        "pcmanfm",
        "explorer.exe",
    ];

    const TERMINAL_KEYWORDS: &'static [&'static str] = &[
        "iterm",
        "ghostty",
        "wezterm",
        "alacritty",
        "kitty",
        "waveterm",
        "tabby",
        "termius",
        "cmux",
        "windterm",
        "konsole",
        "yakuake",
        "gnome-terminal",
        "xfce4-terminal",
    ];

    const EDITOR_PREFIXES: &'static [&'static str] = &[
        "com.jetbrains.",
        "jetbrains-",
        "com.sublimetext.",
        "com.microsoft.vscode",
        "dev.zed.zed",
        "com.google.antigravity",
    ];

    const EDITOR_KEYWORDS: &'static [&'static str] = &[
        "vscodium",
        "windsurf",
        "antigravity",
        "codeedit",
        "positron",
        "kiro.ide",
        "trae.app",
    ];

    pub fn is_terminal_app(app_id: Option<&str>) -> bool {
        let Some(lower) = Self::normalized(app_id) else {
            return false;
        };
        if Self::EXACT_TERMINALS.contains(&lower.as_str()) {
            return true;
        }
        Self::TERMINAL_KEYWORDS.iter().any(|k| lower.contains(k))
    }

    pub fn is_editor_app(app_id: Option<&str>) -> bool {
        let Some(lower) = Self::normalized(app_id) else {
            return false;
        };
        if Self::is_terminal_app(Some(&lower)) {
            return false;
        }
        if Self::EXACT_EDITORS.contains(&lower.as_str()) {
            return true;
        }
        if Self::EDITOR_PREFIXES.iter().any(|p| lower.starts_with(p)) {
            return true;
        }
        Self::EDITOR_KEYWORDS.iter().any(|k| lower.contains(k))
    }

    pub fn is_file_manager(app_id: Option<&str>) -> bool {
        let Some(lower) = Self::normalized(app_id) else {
            return false;
        };
        Self::FILE_MANAGERS.contains(&lower.as_str())
    }

    pub fn projection_mode(
        app_id: Option<&str>,
        adaptive_enabled: bool,
        editor_focus: EditorFocusClassification,
    ) -> ClipboardProjectionMode {
        if !adaptive_enabled {
            return ClipboardProjectionMode::ImageOnly;
        }
        let Some(lower) = Self::normalized(app_id) else {
            return ClipboardProjectionMode::ImageOnly;
        };
        if Self::is_file_manager(Some(&lower)) {
            return ClipboardProjectionMode::ImageAndFileUrl;
        }
        if Self::is_terminal_app(Some(&lower)) {
            return ClipboardProjectionMode::TerminalImageAndPath;
        }
        if Self::is_editor_app(Some(&lower)) {
            return if editor_focus == EditorFocusClassification::Terminal {
                ClipboardProjectionMode::TerminalImageAndPath
            } else {
                ClipboardProjectionMode::ImageOnly
            };
        }
        ClipboardProjectionMode::ImageOnly
    }

    fn normalized(app_id: Option<&str>) -> Option<String> {
        let trimmed = app_id?.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_ascii_lowercase())
        }
    }
}
