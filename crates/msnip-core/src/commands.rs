//! Snipaste-compatible CLI command model and parser (`snip`, `paste`,
//! `toggle-images`, group commands, etc.) shared by local CLI parsing and
//! single-instance IPC forwarding so desktop-environment custom shortcuts
//! (`msnip-app snip`, `msnip-app paste`, `msnip-app toggle-images`) work
//! without the XDG GlobalShortcuts Portal.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum SnipGeometryMode {
    Region,
    Full,
    Last,
    Area { x: f64, y: f64, w: f64, h: f64 },
    Size { w: f64, h: f64, keep_aspect: bool },
    ActiveWindow,
    ActiveScreen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnipOutput {
    Interactive,
    Pin,
    Clipboard,
    QuickSave,
    FileDialog,
    OcrClipboard,
    SaveFile(String),
    Success,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PasteSource {
    Clipboard,
    PlainText(String),
    Html(String),
    Files(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AppCommand {
    Snip {
        mode: SnipGeometryMode,
        delay_secs: f64,
        output: SnipOutput,
        shadow: bool,
        hold: bool,
        silent: bool,
    },
    Paste {
        source: PasteSource,
        pos: Option<(f64, f64)>,
    },
    ToggleImages,
    ShowImages,
    HideImages,
    ToggleClickThrough,
    NoClickThrough,
    CreateGroup(Option<String>),
    SwitchGroup(Option<String>),
    SwitchGroups,
    SwitchGroupPrev,
    EmptyGroup,
    PickColor,
    OpenPreferences,
    Exit,
    DisableHotkeys,
    EnableHotkeys,
    ToggleHotkeys,
    ClearSnipHistory,
    /// Bare launch (`msnip-app` while already running): bring up preferences.
    BringToFront,
}

fn parse_f64(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parses command-line arguments (excluding program name) into an `AppCommand`.
/// Supports Snipaste's `snip ...` and `paste ...` syntax plus simple aliases
/// (`--snip`, `--paste`, `--full`, `--last`, `--delay N`, `--settings`, `exit`).
pub fn parse_cli_args(args: &[String], _cwd: &str) -> Option<AppCommand> {
    if args.is_empty() {
        return None;
    }
    // Ignore framework/development switches that are not user commands.
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--vision-worker" | "--dev" | "--dev-tools" | "-h" | "--help" | "-v" | "--version"
        )
    }) {
        return None;
    }

    let first = args[0].as_str();
    match first {
        "toggle-images" | "--toggle-images" => return Some(AppCommand::ToggleImages),
        "show-images" | "--show-images" => return Some(AppCommand::ShowImages),
        "hide-images" | "--hide-images" => return Some(AppCommand::HideImages),
        "toggle-click-through" | "--toggle-click-through" => {
            return Some(AppCommand::ToggleClickThrough);
        }
        "no-click-through" | "--no-click-through" => return Some(AppCommand::NoClickThrough),
        "create-group" | "--create-group" => {
            let name = args.get(1).filter(|s| !s.starts_with('-')).cloned();
            return Some(AppCommand::CreateGroup(name));
        }
        "switch-group" | "--switch-group" => {
            let name = args.get(1).filter(|s| !s.starts_with('-')).cloned();
            return Some(AppCommand::SwitchGroup(name));
        }
        "switch-groups" | "--switch-groups" => return Some(AppCommand::SwitchGroups),
        "switch-group-prev" | "--switch-group-prev" => return Some(AppCommand::SwitchGroupPrev),
        "empty-group" | "--empty-group" => return Some(AppCommand::EmptyGroup),
        "pick-color" | "--pick-color" => return Some(AppCommand::PickColor),
        "open-preferences" | "--settings" | "--preferences" => {
            return Some(AppCommand::OpenPreferences)
        }
        "exit" | "--quit" | "--exit" => return Some(AppCommand::Exit),
        "disable-hotkeys" => return Some(AppCommand::DisableHotkeys),
        "enable-hotkeys" => return Some(AppCommand::EnableHotkeys),
        "toggle-hotkeys" => return Some(AppCommand::ToggleHotkeys),
        "clear-snip-history" => return Some(AppCommand::ClearSnipHistory),
        "paste" | "--paste" => return Some(parse_paste_args(&args[1..])),
        "snip" | "--snip" => return Some(parse_snip_args(&args[1..])),
        _ => {}
    }

    // Allow Snipaste's bare option form (`msnip-app --full -o clipboard`), but
    // never turn unknown flags into an unexpected interactive snip.
    let bare_snip = matches!(
        first,
        "--area"
            | "--size"
            | "--full"
            | "--last"
            | "--active-window"
            | "--active-screen"
            | "--delay"
            | "--shadow"
            | "--no-shadow"
            | "--hold"
            | "--silent"
            | "--output"
            | "-o"
    ) || first.starts_with("--output=");
    if bare_snip {
        return Some(parse_snip_args(args));
    }
    None
}

fn parse_paste_args(args: &[String]) -> AppCommand {
    let mut source = PasteSource::Clipboard;
    let mut pos = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--clipboard" => source = PasteSource::Clipboard,
            "--plain" => {
                if let Some(v) = args.get(i + 1) {
                    source = PasteSource::PlainText(v.clone());
                    i += 1;
                }
            }
            "--html" => {
                if let Some(v) = args.get(i + 1) {
                    source = PasteSource::Html(v.clone());
                    i += 1;
                }
            }
            "--files" => {
                let mut files = Vec::new();
                i += 1;
                while i < args.len() && !args[i].starts_with("--") {
                    files.push(args[i].clone());
                    i += 1;
                }
                source = PasteSource::Files(files);
                continue;
            }
            "--pos" => {
                if let (Some(x), Some(y)) =
                    (args.get(i + 1).and_then(|s| parse_f64(s)), args.get(i + 2).and_then(|s| parse_f64(s)))
                {
                    pos = Some((x, y));
                    i += 2;
                }
            }
            _ => {}
        }
        i += 1;
    }
    AppCommand::Paste { source, pos }
}

fn parse_snip_args(args: &[String]) -> AppCommand {
    let mut mode = SnipGeometryMode::Region;
    let mut delay_secs = 0.0_f64;
    let mut output = SnipOutput::Interactive;
    let mut shadow = false;
    let mut hold = false;
    let mut silent = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--area" => {
                let vals: Vec<f64> = args
                    .get(i + 1..i + 5)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|s| parse_f64(s))
                    .collect();
                if vals.len() == 4 && vals[2] > 0.0 && vals[3] > 0.0 {
                    mode = SnipGeometryMode::Area {
                        x: vals[0],
                        y: vals[1],
                        w: vals[2],
                        h: vals[3],
                    };
                    i += 4;
                }
            }
            "--size" => {
                let vals: Vec<f64> = args
                    .get(i + 1..i + 3)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|s| parse_f64(s))
                    .collect();
                if vals.len() == 2 && vals[0] > 0.0 && vals[1] > 0.0 {
                    mode = SnipGeometryMode::Size {
                        w: vals[0],
                        h: vals[1],
                        keep_aspect: false,
                    };
                    i += 2;
                }
            }
            "--keep_aspect_ratio" => {
                if let SnipGeometryMode::Size { w, h, .. } = mode {
                    mode = SnipGeometryMode::Size {
                        w,
                        h,
                        keep_aspect: true,
                    };
                }
            }
            "--full" => mode = SnipGeometryMode::Full,
            "--last" => mode = SnipGeometryMode::Last,
            "--active-window" => mode = SnipGeometryMode::ActiveWindow,
            "--active-screen" => mode = SnipGeometryMode::ActiveScreen,
            "--delay" => {
                if let Some(v) = args.get(i + 1).and_then(|s| parse_f64(s)) {
                    delay_secs = v.clamp(0.0, 60.0);
                    i += 1;
                }
            }
            "--shadow" => shadow = true,
            "--no-shadow" => shadow = false,
            "--hold" => hold = true,
            "--silent" => silent = true,
            "--output" | "-o" => {
                if let Some(raw) = args.get(i + 1) {
                    output = match raw.as_str() {
                        "pin" => SnipOutput::Pin,
                        "clipboard" => SnipOutput::Clipboard,
                        "quick-save" => SnipOutput::QuickSave,
                        "file-dialog" => SnipOutput::FileDialog,
                        "ocr_clipboard" => SnipOutput::OcrClipboard,
                        "success" | "no-auto-save" => SnipOutput::Success,
                        other => SnipOutput::SaveFile(other.to_owned()),
                    };
                    i += 1;
                }
            }
            other if other.starts_with("--output=") => {
                let val = &other["--output=".len()..];
                output = match val {
                    "pin" => SnipOutput::Pin,
                    "clipboard" => SnipOutput::Clipboard,
                    "quick-save" => SnipOutput::QuickSave,
                    "file-dialog" => SnipOutput::FileDialog,
                    "ocr_clipboard" => SnipOutput::OcrClipboard,
                    "success" | "no-auto-save" => SnipOutput::Success,
                    other => SnipOutput::SaveFile(other.to_owned()),
                };
            }
            _ => {}
        }
        i += 1;
    }
    AppCommand::Snip {
        mode,
        delay_secs,
        output,
        shadow,
        hold,
        silent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Option<AppCommand> {
        let args: Vec<String> = s.split_whitespace().map(str::to_owned).collect();
        parse_cli_args(&args, "/tmp")
    }

    #[test]
    fn snipaste_snip_variants() {
        assert!(matches!(
            parse("snip").unwrap(),
            AppCommand::Snip {
                mode: SnipGeometryMode::Region,
                ..
            }
        ));
        assert!(matches!(
            parse("snip --full -o clipboard").unwrap(),
            AppCommand::Snip {
                mode: SnipGeometryMode::Full,
                output: SnipOutput::Clipboard,
                ..
            }
        ));
        assert!(matches!(
            parse("snip --last -o pin").unwrap(),
            AppCommand::Snip {
                mode: SnipGeometryMode::Last,
                output: SnipOutput::Pin,
                ..
            }
        ));
        assert!(matches!(
            parse("snip --area 10 20 300 200 --delay 1.5").unwrap(),
            AppCommand::Snip {
                mode: SnipGeometryMode::Area { x: 10.0, y: 20.0, w: 300.0, h: 200.0 },
                delay_secs: 1.5,
                ..
            }
        ));
        assert!(matches!(
            parse("snip -o quick-save").unwrap(),
            AppCommand::Snip {
                output: SnipOutput::QuickSave,
                ..
            }
        ));
    }

    #[test]
    fn paste_and_other_verbs() {
        assert_eq!(
            parse("paste").unwrap(),
            AppCommand::Paste {
                source: PasteSource::Clipboard,
                pos: None
            }
        );
        assert_eq!(
            parse("toggle-images").unwrap(),
            AppCommand::ToggleImages
        );
        assert_eq!(
            parse("create-group Work").unwrap(),
            AppCommand::CreateGroup(Some("Work".into()))
        );
        assert_eq!(
            parse("switch-group").unwrap(),
            AppCommand::SwitchGroup(None)
        );
        assert_eq!(
            parse("exit").unwrap(),
            AppCommand::Exit
        );
        assert!(parse("--vision-worker").is_none());
        assert!(parse("--dev").is_none());
    }

    #[test]
    fn output_equals_and_unknown_flags() {
        assert!(matches!(
            parse("snip --output=no-auto-save").unwrap(),
            AppCommand::Snip { output: SnipOutput::Success, .. }
        ));
        assert!(matches!(
            parse("snip --output=success").unwrap(),
            AppCommand::Snip { output: SnipOutput::Success, .. }
        ));
        assert!(matches!(
            parse("snip -o out.png").unwrap(),
            AppCommand::Snip { output: SnipOutput::SaveFile(ref p), .. } if p == "out.png"
        ));
        assert!(parse("--unknown-flag").is_none());
        assert!(parse("unknown-verb").is_none());
        assert!(matches!(
            parse("--full -o clipboard").unwrap(),
            AppCommand::Snip {
                mode: SnipGeometryMode::Full,
                output: SnipOutput::Clipboard,
                ..
            }
        ));
    }
}
