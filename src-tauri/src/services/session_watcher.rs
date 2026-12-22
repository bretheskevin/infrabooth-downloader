//! Reconnects automatically once the browser saves a fresh `oauth_token`.
//!
//! Browsers write cookies to disk with a delay (up to ~30s for Chromium), so right after
//! SoundCloud renews the session the database still holds the rejected token. The watcher
//! polls the raw cookie row and only runs a real scan when it changes: a scan reads the OS
//! keychain on macOS and may release the browser's file lock on Windows.

use std::path::PathBuf;
use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::commands::auth::check_auth_locked;
use crate::services::cookie::token_stamp;
use crate::services::storage::AuthState;

const POLL_INTERVAL: Duration = Duration::from_secs(2);

pub struct WatchTarget {
    pub profile_key: String,
    pub cookie_db: PathBuf,
    pub rejected_stamp: Option<u64>,
}

fn is_new_token(current: Option<u64>, rejected: Option<u64>) -> bool {
    current.is_some() && current != rejected
}

/// Replaces any running watcher. Stops on sign-in, sign-out, or when another watcher starts.
pub fn start(app: &AppHandle, target: WatchTarget) {
    let generation = app.state::<AuthState>().next_watch_generation();
    log::info!("[session_watcher] Watching {} for a new session (watch {})", target.profile_key, generation);
    tauri::async_runtime::spawn(watch(app.clone(), target, generation));
}

async fn watch(app: AppHandle, target: WatchTarget, generation: u64) {
    let state = app.state::<AuthState>();
    let mut last_error: Option<String> = None;

    loop {
        tokio::time::sleep(POLL_INTERVAL).await;
        if !state.is_current_watch(generation) {
            log::info!("[session_watcher] Watch {} stopped", generation);
            return;
        }

        let db = target.cookie_db.clone();
        let stamp = tokio::task::spawn_blocking(move || token_stamp(&db)).await.unwrap_or_else(|e| Err(e.to_string()));
        match stamp {
            Ok(current) if is_new_token(current, target.rejected_stamp) => break,
            Ok(_) => last_error = None,
            Err(e) => {
                if last_error.as_ref() != Some(&e) {
                    log::warn!("[session_watcher] Cannot read {}: {}", target.cookie_db.display(), e);
                    last_error = Some(e);
                }
            }
        }
    }

    let _guard = state.lock_refresh().await;
    let sign_outs = state.sign_out_count();
    if !state.is_current_watch(generation) {
        log::info!("[session_watcher] Watch {} superseded before reconnecting", generation);
        return;
    }
    log::info!("[session_watcher] Session cookie changed in {}, reconnecting", target.profile_key);
    let result = check_auth_locked(&app, Some(target.profile_key), sign_outs).await;
    log::info!("[session_watcher] Reconnect result: {:?}", result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_new_token() {
        assert!(is_new_token(Some(2), Some(1)));
        assert!(is_new_token(Some(1), None));
        assert!(!is_new_token(Some(1), Some(1)));
        assert!(!is_new_token(None, Some(1)));
    }
}
