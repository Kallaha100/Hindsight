//! Looks for new versions on GitHub and installs them when the user says so.
//! Every update has to be signed with our own key, so nothing else can be installed this way.
use crate::{App, Res};
use parking_lot::Mutex;
use serde::Serialize;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct Updates {
    found: Mutex<Option<Update>>,
    state: Mutex<Status>,
}

#[derive(Clone, Default, Serialize)]
pub struct Status {
    current: String,
    /// The newer version, if there is one.
    version: Option<String>,
    notes: String,
    /// Looked at least once without a problem.
    checked: bool,
    checking: bool,
    /// How much is downloaded, 0 to 1. Only set while installing.
    progress: Option<f64>,
}

fn change(app: &AppHandle, f: impl FnOnce(&mut Status)) {
    let st = app.state::<App>();
    let now = {
        let mut s = st.updates.state.lock();
        f(&mut s);
        s.clone()
    };
    let _ = app.emit_to("main", "update", now);
}

pub fn start(app: AppHandle) {
    change(&app, |s| s.current = app.package_info().version.to_string());
    std::thread::spawn(move || {
        // Let Windows and the recorder start in peace first.
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if app.state::<App>().config.lock().check_updates {
                // Being offline is no reason to bother anyone.
                let _ = tauri::async_runtime::block_on(look(&app));
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

async fn look(app: &AppHandle) -> Res<()> {
    {
        let st = app.state::<App>();
        let s = st.updates.state.lock();
        if s.checking || s.progress.is_some() {
            return Ok(());
        }
    }
    change(app, |s| s.checking = true);
    let found = match app.updater_builder().timeout(Duration::from_secs(30)).build() {
        Ok(u) => u.check().await,
        Err(e) => Err(e),
    };
    let r = found.map_err(|e| format!("Couldn't look for updates: {e}"));
    change(app, |s| {
        s.checking = false;
        if let Ok(u) = &r {
            s.checked = true;
            s.version = u.as_ref().map(|u| u.version.clone());
            s.notes = u.as_ref().and_then(|u| u.body.clone()).unwrap_or_default();
        }
    });
    let u = r.inspect_err(|e| crate::report::log(e))?;
    if let Some(t) = app.tray_by_id("tray") {
        let _ = t.set_tooltip(Some(u.as_ref().map_or("Hindsight".into(), |u| format!("Hindsight, version {} is ready to install", u.version))));
    }
    *app.state::<App>().updates.found.lock() = u;
    Ok(())
}

#[tauri::command]
pub fn update_status(st: State<App>) -> Status {
    st.updates.state.lock().clone()
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Res<()> {
    look(&app).await
}

/// Downloads while recording goes on, then closes, installs and starts again.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Res<()> {
    let update = {
        let st = app.state::<App>();
        if st.updates.state.lock().progress.is_some() {
            return Ok(());
        }
        let u = st.updates.found.lock().clone();
        u.ok_or("There is no update to install")?
    };
    change(&app, |s| s.progress = Some(0.0));
    let (mut got, mut shown) = (0u64, 0.0);
    let bytes = update
        .download(
            |n, total| {
                got += n as u64;
                let p = total.map_or(0.0, |t| got as f64 / t.max(1) as f64);
                if p - shown >= 0.01 {
                    shown = p;
                    change(&app, |s| s.progress = Some(p));
                }
            },
            || {},
        )
        .await;
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) => {
            change(&app, |s| s.progress = None);
            return Err(format!("Couldn't download the update: {e}")); // logged by the window
        }
    };
    if app.state::<App>().is_busy() {
        change(&app, |s| s.progress = None);
        return Err("A clip is still being made. Try again when it is done.".into());
    }
    change(&app, |s| s.progress = Some(1.0));
    let h = app.clone();
    // Waits for a clip that is just being saved, so it can take a moment.
    let _ = tauri::async_runtime::spawn_blocking(move || h.state::<App>().sup.stop()).await;
    // Starts the installer and ends this program, so it only returns if that failed.
    if let Err(e) = update.install(bytes) {
        crate::report::log(&format!("the update wasn't installed: {e}"));
    }
    app.restart()
}
