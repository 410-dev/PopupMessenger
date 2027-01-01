//! Pictures and files pasted into a message. They have no path, and everything that is sent
//! has one here: so they are written to a folder of the app first (`pasted/<id>/<name>`).

use crate::net::sanitize;
use crate::state::{new_id, AppState};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, State};

type R<T> = Result<T, String>;

fn root(dir: &Path) -> PathBuf {
    dir.join("pasted")
}

/// Only what this module made, never a file of the user's.
fn ours(st: &AppState, path: &str) -> Option<PathBuf> {
    let p = PathBuf::from(path);
    (p.parent()?.parent()? == root(&st.dir) && !path.contains("..")).then_some(p)
}

fn place(st: &AppState, name: &str) -> R<PathBuf> {
    let dir = root(&st.dir).join(new_id());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(sanitize(name)))
}

#[tauri::command]
pub fn paste_open(st: State<AppState>, name: String) -> R<String> {
    let p = place(&st, &name)?;
    std::fs::File::create(&p).map_err(|e| e.to_string())?;
    Ok(p.to_string_lossy().into_owned())
}

/// Appends a base64 piece.
#[tauri::command]
pub async fn paste_write(st: State<'_, AppState>, r#ref: String, data: String) -> R<()> {
    let p = ours(&st, &r#ref).ok_or("잘못된 파일입니다")?;
    let b = B64.decode(data).map_err(|e| e.to_string())?;
    let mut f = std::fs::OpenOptions::new().append(true).open(p).map_err(|e| e.to_string())?;
    f.write_all(&b).map_err(|e| e.to_string())
}

/// Taken out of the message again. Other files than pasted ones are left alone.
#[tauri::command]
pub fn paste_drop(st: State<AppState>, r#ref: String) {
    if let Some(d) = ours(&st, &r#ref).as_deref().and_then(Path::parent) {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// The clipboard as GTK sees it: WebKitGTK does not tell the page of pictures in it.
/// Returns paths.
#[tauri::command]
pub async fn paste_native(app: AppHandle) -> R<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel::<(Vec<String>, Option<Vec<u8>>)>();
        app.run_on_main_thread(move || {
            let c = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
            c.request_uris(move |c, uris| {
                let files: Vec<String> = uris
                    .iter()
                    .filter_map(|u| tauri::Url::parse(u).ok()?.to_file_path().ok())
                    .filter(|p| p.exists())
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if !files.is_empty() {
                    let _ = tx.send((files, None));
                    return;
                }
                c.request_image(move |_, i| {
                    let _ = tx.send((vec![], i.and_then(|i| i.save_to_bufferv("png", &[]).ok())));
                });
            });
        })
        .map_err(|e| e.to_string())?;
        let got = tokio::time::timeout(Duration::from_secs(10), rx).await.ok().and_then(Result::ok).unwrap_or_default();
        let Some(png) = got.1 else { return Ok(got.0) };
        let name = chrono::Local::now().format("붙여넣은 이미지 %Y-%m-%d %H.%M.%S.png").to_string();
        use tauri::Manager;
        let p = place(&app.state::<AppState>(), &name)?;
        std::fs::write(&p, png).map_err(|e| e.to_string())?;
        Ok(vec![p.to_string_lossy().into_owned()])
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        Ok(vec![])
    }
}

/// Removes what was pasted long ago, except what chats on the LAN still show from there.
pub fn clean(dir: &Path) {
    let used = std::fs::read_to_string(dir.join("lan-chat.json")).unwrap_or_default();
    for e in std::fs::read_dir(root(dir)).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(30 * 86400));
        if old && !used.contains(&*e.file_name().to_string_lossy()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}
