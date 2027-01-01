//! For tests/live only (feature "live-test", never in a release): runs what is written to
//! `$POPUPMESSENGER_LIVE/<profile>.cmd` in the main window and answers in `.out`.

use std::path::PathBuf;
use std::time::Duration;
use tauri::AppHandle;

fn base() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("POPUPMESSENGER_LIVE")?).join(crate::profile().unwrap_or_else(|| "app".into())))
}

pub fn start(app: &AppHandle) {
    let Some(base) = base() else { return };
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(50));
        let cmd = base.with_extension("cmd");
        let Ok(js) = std::fs::read_to_string(&cmd) else { continue };
        if std::fs::remove_file(&cmd).is_err() {
            continue; // still being written
        }
        if let Some(w) = crate::ui::find(&app, "main") {
            let _ = w.eval(&format!("(async()=>{{let r;try{{r=await (async()=>{{{js}\n}})()}}catch(e){{r='ERR '+(e?.stack||e)}}window.__TAURI__.core.invoke('live_out',{{s:JSON.stringify(r)??'null'}})}})()"));
        }
    });
}

#[tauri::command]
pub fn live_out(s: String) {
    if let Some(b) = base() {
        let _ = std::fs::write(b.with_extension("tmp"), s);
        let _ = std::fs::rename(b.with_extension("tmp"), b.with_extension("out"));
    }
}
