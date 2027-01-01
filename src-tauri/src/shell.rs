//! OS integration: autostart and "Send using PopupMessenger" on selected files
//! and folders (Explorer verb on Windows, Finder Quick Action on macOS).

use crate::state::AppState;
use crate::ui;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Explorer launches the verb once per selected file; arrivals closer than this are one batch.
const BATCH_GAP: Duration = Duration::from_millis(600);

pub fn apply(app: &AppHandle) {
    if crate::profile().is_some() || cfg!(feature = "live-test") {
        return; // test instances never touch the user's registration
    }
    let (auto, ctx) = {
        let s = app.state::<AppState>();
        let s = s.settings.lock().unwrap();
        (s.autostart, s.context_menu)
    };
    // Registering a debug build for login would be surprising; release only.
    #[cfg(target_os = "linux")]
    if !cfg!(debug_assertions) {
        let _ = linux_autostart(auto);
    }
    #[cfg(not(target_os = "linux"))]
    if !cfg!(debug_assertions) {
        use tauri_plugin_autostart::ManagerExt;
        let al = app.autolaunch();
        let on = al.is_enabled().unwrap_or(false);
        if auto && !on {
            let _ = al.enable();
        } else if !auto && on {
            let _ = al.disable();
        }
    }
    let _ = set_context_menu(ctx);
}

/// Per-user verb for all files (`*`) and folders (`Directory`); no admin rights needed.
#[cfg(windows)]
fn set_context_menu(enable: bool) -> std::io::Result<()> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    for base in [r"Software\Classes\*\shell\PopupMessenger", r"Software\Classes\Directory\shell\PopupMessenger"] {
        if !enable {
            let _ = hkcu.delete_subkey_all(base);
            continue;
        }
        let (k, _) = hkcu.create_subkey(base)?;
        k.set_value("", &"Send using PopupMessenger")?;
        k.set_value("MultiSelectModel", &"Player")?;
        k.set_value("Icon", &exe)?;
        let (c, _) = hkcu.create_subkey(format!(r"{base}\command"))?;
        c.set_value("", &format!("\"{exe}\" --send \"%1\""))?;
    }
    Ok(())
}

/// Installs a Finder Quick Action (right-click > Quick Actions / Services) as an
/// Automator workflow in ~/Library/Services. It starts a new instance with
/// `--send <paths>`; the single-instance plugin hands the paths to the running
/// app (or that instance becomes the app if none is running).
#[cfg(target_os = "macos")]
fn set_context_menu(enable: bool) -> std::io::Result<()> {
    let home = std::env::var("HOME").map_err(std::io::Error::other)?;
    let wf = Path::new(&home).join("Library/Services/Send using PopupMessenger.workflow");
    if !enable {
        if wf.exists() {
            std::fs::remove_dir_all(&wf)?;
            refresh_services();
        }
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let q = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"));
    // Through LaunchServices when bundled, so the app is not a child of the Automator runner.
    let script = match exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")) {
        Some(bundle) => format!("open -n -a {} --args --send \"$@\"", q(bundle)),
        None => format!("nohup {} --send \"$@\" >/dev/null 2>&1 &", q(&exe)),
    };
    let contents = wf.join("Contents");
    std::fs::create_dir_all(&contents)?;
    let wflow = WORKFLOW.replace("{{COMMAND}}", &xml_escape(&script));
    let changed = std::fs::read_to_string(contents.join("document.wflow")).ok().as_deref() != Some(&wflow);
    if changed {
        std::fs::write(contents.join("Info.plist"), WORKFLOW_INFO)?;
        std::fs::write(contents.join("document.wflow"), wflow)?;
        refresh_services();
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn refresh_services() {
    let _ = std::process::Command::new("/System/Library/CoreServices/pbs").arg("-update").spawn();
}

#[cfg(target_os = "macos")]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(target_os = "macos")]
const WORKFLOW_INFO: &str = include_str!("../macos/workflow-Info.plist");
#[cfg(target_os = "macos")]
const WORKFLOW: &str = include_str!("../macos/workflow-document.wflow");

/// XDG autostart entry name. The .deb installs the same name in /etc/xdg/autostart
/// (for every user); a file of the same name in ~/.config/autostart overrides it.
#[cfg(target_os = "linux")]
const AUTOSTART_FILE: &str = "PopupMessenger.desktop";
#[cfg(target_os = "linux")]
const SYSTEM_AUTOSTART: &str = "/etc/xdg/autostart/PopupMessenger.desktop";

/// Linux autostart, aware of the system-wide entry installed by the .deb:
/// - on, with the system entry: drop any user override so the system entry runs;
/// - on, without it (standalone AppImage): write a user entry pointing at this
///   AppImage (rewritten each start, so a moved AppImage keeps working);
/// - off: remove the user entry, or hide the system entry with a user override.
#[cfg(target_os = "linux")]
fn linux_autostart(enable: bool) -> std::io::Result<()> {
    let home = std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("no HOME"))?;
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| Path::new(&home).join(".config"));
    let dir = config.join("autostart");
    let file = dir.join(AUTOSTART_FILE);
    let system = Path::new(SYSTEM_AUTOSTART).exists();
    let contents = match (enable, system) {
        (true, true) => None,
        (true, false) => {
            // Inside an AppImage, current_exe is in a temporary mount; $APPIMAGE is the file itself.
            let exe = std::env::var_os("APPIMAGE")
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_file())
                .map_or_else(std::env::current_exe, Ok)?;
            // Started without FUSE (no libfuse2): login must start it the same way.
            let env = if std::env::var_os("APPIMAGE").is_some() && std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").is_some() {
                "env APPIMAGE_EXTRACT_AND_RUN=1 "
            } else {
                ""
            };
            Some(format!(
                "[Desktop Entry]\nType=Application\nVersion=1.0\nName=PopupMessenger\nComment=LAN popup messenger\n\
                 Exec={env}{} --autostart\nIcon=popup-messenger\nStartupNotify=false\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                desktop_quote(&exe.to_string_lossy())
            ))
        }
        (false, true) => Some(
            "[Desktop Entry]\nType=Application\nName=PopupMessenger\nExec=popup-messenger --autostart\n\
             Hidden=true\nX-GNOME-Autostart-enabled=false\n"
                .to_string(),
        ),
        (false, false) => None,
    };
    match contents {
        Some(c) => {
            if std::fs::read_to_string(&file).ok().as_deref() != Some(c.as_str()) {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&file, c)?;
            }
        }
        None if file.exists() => std::fs::remove_file(&file)?,
        None => {}
    }
    Ok(())
}

/// Quotes an Exec= argument per the Desktop Entry spec when it needs it.
#[cfg(target_os = "linux")]
fn desktop_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return s.to_string();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set_context_menu(_enable: bool) -> std::io::Result<()> {
    Ok(())
}

/// Files and folders following `--send` in a command line.
pub fn files_from_args(args: &[String], cwd: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut on = false;
    for a in args.iter().skip(1) {
        if a == "--send" {
            on = true;
        } else if a.starts_with("--") {
            on = false;
        } else if on {
            let p = Path::new(cwd).join(a);
            if p.is_file() || p.is_dir() {
                out.push(p.to_string_lossy().into_owned());
            }
        }
    }
    out
}

/// Collects files from successive launches, then opens one recipient picker.
pub fn queue_files(app: &AppHandle, files: Vec<String>) {
    if files.is_empty() {
        return;
    }
    let first = {
        let st = app.state::<AppState>();
        let mut p = st.pending.lock().unwrap();
        let first = p.0.is_empty();
        p.0.extend(files);
        p.1 = Some(Instant::now());
        first
    };
    if !first {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let batch = {
                let st = app.state::<AppState>();
                let mut p = st.pending.lock().unwrap();
                if p.1.map_or(true, |t| t.elapsed() >= BATCH_GAP) {
                    p.1 = None;
                    Some(std::mem::take(&mut p.0))
                } else {
                    None
                }
            };
            if let Some(mut f) = batch {
                f.sort();
                f.dedup();
                ui::open_picker(&app, f);
                break;
            }
        }
    });
}
