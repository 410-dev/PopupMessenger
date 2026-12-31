//! Linux with NVIDIA's driver: how WebKitGTK gets its pictures to the screen.
//!
//! WebKit does not trust that driver with GPU buffers shared between processes, and copies
//! every picture through ordinary memory instead. The setting `gpu_direct` has it share
//! them all the same. That needs the driver's explicit sync off, or GTK 3 ends the app with
//! a Wayland protocol error. All of it is environment variables read once, so a change
//! takes a restart.
//!
//! Whatever the setting, with this driver WebKit draws the pieces of a page on the CPU and
//! only puts them together (blur, scrolling, movement) on the GPU: drawn there, every piece
//! leaves a `sync_file` open (seen with WebKitGTK 2.52.6 and driver 580), and at the limit
//! of 1024 open files, after seconds of use, the window freezes.
//!
//! Should the app not survive its first start that way, the next one turns it off: the file
//! `gpu-trial` says "new" when the setting was just turned on, "started" from then until a
//! window has been up for a while.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::state::{AppState, Settings};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const VARS: [(&str, &str); 2] = [("WEBKIT_FORCE_DMABUF_RENDERER", "1"), ("__NV_DISABLE_EXPLICIT_SYNC", "1")];
/// Set to anything by the user, it stays as it is.
const CPU_PAINT: &str = "WEBKIT_SKIA_ENABLE_CPU_RENDERING";
/// Set together with VARS: ours to take back after a restart, which inherits them.
const MINE: &str = "POPUPMESSENGER_GPU_DIRECT";
const RESTARTED: &str = "POPUPMESSENGER_RESTARTED";

/// There is a choice on this computer.
pub fn available() -> bool {
    cfg!(target_os = "linux") && Path::new("/proc/driver/nvidia/version").exists()
}

/// This process runs with it.
pub fn active() -> bool {
    std::env::var_os(MINE).is_some()
}

fn trial(dir: &Path) -> PathBuf {
    dir.join("gpu-trial")
}

/// Whether to use it on this start, given the setting; follows the trial.
fn decide(dir: &Path, on: bool) -> bool {
    let f = trial(dir);
    match std::fs::read_to_string(&f).as_deref() {
        Ok("started") => {
            let _ = std::fs::remove_file(&f);
            false
        }
        Ok(_) if on => {
            let _ = std::fs::write(&f, "started");
            true
        }
        _ => on,
    }
}

/// Before anything of GTK runs, and before there are threads. `dir`: the app's data.
pub fn init(dir: Option<PathBuf>) {
    if active() {
        std::env::remove_var(MINE);
        VARS.iter().for_each(|(k, _)| std::env::remove_var(k));
    }
    if !available() {
        return;
    }
    if std::env::var_os(CPU_PAINT).is_none() {
        std::env::set_var(CPU_PAINT, "1");
    }
    let Some(dir) = dir else { return };
    let mut s: Settings = AppState::load_settings(&dir);
    if !s.gpu_direct {
        return;
    }
    if decide(&dir, true) {
        std::env::set_var(MINE, "1");
        VARS.iter().for_each(|(k, v)| std::env::set_var(k, v));
    } else {
        s.gpu_direct = false;
        if let Ok(b) = serde_json::to_vec_pretty(&s) {
            let _ = std::fs::write(dir.join("settings.json"), b);
        }
    }
}

/// The setting was changed.
pub fn changed(dir: &Path, on: bool) {
    let _ = if on { std::fs::write(trial(dir), "new") } else { std::fs::remove_file(trial(dir)) };
}

/// A window has been up for a while.
#[tauri::command]
pub fn gpu_works(app: AppHandle) {
    if active() {
        let _ = std::fs::remove_file(trial(&app.state::<AppState>().dir));
    }
}

/// Starts the app again, with its main window whatever it was started with.
#[tauri::command]
pub fn restart(app: AppHandle) {
    std::env::set_var(RESTARTED, "1");
    app.request_restart();
}

/// This start comes from `restart`. Told once.
pub fn restarted() -> bool {
    let yes = std::env::var_os(RESTARTED).is_some();
    std::env::remove_var(RESTARTED);
    yes
}

/// Where the app keeps its data on Linux, before Tauri can say.
pub fn data_dir(identifier: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let base = base.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(base.join(match crate::profile() {
        Some(p) => format!("{identifier}.profile-{p}"),
        None => identifier.to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_died_turns_it_off() {
        let dir = std::env::temp_dir().join(format!("pm-gpu-{}", crate::state::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(decide(&dir, true) && !decide(&dir, false));
        changed(&dir, true);
        assert!(decide(&dir, true), "the first try");
        assert!(!decide(&dir, true), "nobody said it works");
        changed(&dir, true);
        assert!(decide(&dir, true));
        std::fs::remove_file(trial(&dir)).unwrap(); // gpu_works
        assert!(decide(&dir, true) && decide(&dir, true));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
