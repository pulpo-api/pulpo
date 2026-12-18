//! Updates from Pulpo's GitHub releases (B10.1): the release's `latest.json` says the newest
//! version and where its installer is; the installer is checked against Pulpo's updater key
//! before it runs. Desktop only.

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, State};

/// A newer version found by `update_check`, ready for `update_install`.
#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Found>>);

#[cfg(desktop)]
type Found = tauri_plugin_updater::Update;
#[cfg(not(desktop))]
type Found = ();

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    version: String,
    current: String,
    notes: String,
    date: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

/// The newer version, or `None` when this one is the newest.
#[tauri::command]
pub async fn update_check(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<UpdateInfo>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_updater::UpdaterExt;
        let found = app
            .updater()
            .map_err(|e| e.to_string())?
            .check()
            .await
            .map_err(|e| format!("Could not check for updates: {e}"))?;
        let info = found.as_ref().map(|u| UpdateInfo {
            version: u.version.clone(),
            current: u.current_version.clone(),
            notes: u.body.clone().unwrap_or_default(),
            date: u.date.map(|d| d.date().to_string()),
        });
        *pending.0.lock().map_err(|e| e.to_string())? = found;
        Ok(info)
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, pending);
        Ok(None)
    }
}

/// Downloads the version `update_check` found, installs it and opens it.
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<(), String> {
    #[cfg(desktop)]
    {
        use tauri::Emitter;
        let update = pending
            .0
            .lock()
            .map_err(|e| e.to_string())?
            .take()
            .ok_or("Check for updates first")?;
        let mut downloaded = 0u64;
        let events = app.clone();
        update
            .download_and_install(
                move |chunk, total| {
                    downloaded += chunk as u64;
                    let _ = events.emit("update-progress", UpdateProgress { downloaded, total });
                },
                || {},
            )
            .await
            .map_err(|e| format!("Could not install the update: {e}"))?;
        app.restart()
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, pending);
        Err("Updates come from the store on this device".into())
    }
}
