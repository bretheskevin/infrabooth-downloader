use crate::services::cookie::enumerate_profile_tokens;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::services::http::SOUNDCLOUD_URL;
use crate::services::library::LibraryCache;
use crate::services::oauth::verify_token;
use crate::services::session_watcher::{self, WatchTarget};
use crate::services::storage::{AuthState, CachedAuth};
use futures::future::join_all;
use log::{error, info, warn};
use serde::Serialize;
use specta::Type;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatePayload {
    pub is_signed_in: bool,
    pub user_id: Option<u64>,
    pub username: Option<String>,
    pub plan: Option<String>,
    pub avatar_url: Option<String>,
    pub cookie_warning: Option<String>,
}

use crate::services::events;

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSummary {
    pub key: String,
    pub browser: String,
    pub profile: String,
    pub username: String,
    pub avatar_url: Option<String>,
    pub plan: Option<String>,
}

fn signed_out_payload(cookie_warning: Option<String>) -> AuthStatePayload {
    AuthStatePayload { is_signed_in: false, user_id: None, username: None, plan: None, avatar_url: None, cookie_warning }
}

#[tauri::command]
pub async fn check_auth(app: AppHandle, profile_key: Option<String>) -> Result<bool, String> {
    let state = app.state::<AuthState>();
    let sign_outs = state.sign_out_count();

    // Hold the refresh guard across the full scan-verify-cache cycle.
    // Other callers wait here until the first one finishes.
    let _guard = state.lock_refresh().await;
    check_auth_locked(&app, profile_key, sign_outs).await
}

/// Rescans browser cookies for the cached profile and emits `auth-reauth-needed`
/// when no valid session comes out of it. Same contract as `check_auth_locked`.
pub async fn rescan_or_request_reauth_locked(app: &AppHandle, sign_outs: u64) -> Result<bool, String> {
    let state = app.state::<AuthState>();
    let profile_key = state.get_profile_key();
    info!("[auth] Rescanning browser cookies (profile key present: {})", profile_key.is_some());
    let result = check_auth_locked(app, profile_key, sign_outs).await;
    if let Err(e) = &result {
        error!("[auth] Cookie rescan failed: {}", e);
    }
    if !matches!(result, Ok(true)) && !state.signed_out_since(sign_outs) {
        warn!("[auth] No valid session after cookie rescan, emitting reauth-needed");
        let _ = app.emit(events::AUTH_REAUTH_NEEDED, ());
    }
    result
}

/// Callers must hold `AuthState::lock_refresh()`. `sign_outs` is the `AuthState::sign_out_count()` read
/// when the operation started: `sign_out` does not wait for the lock, and its effect must win.
pub async fn check_auth_locked(app: &AppHandle, profile_key: Option<String>, sign_outs: u64) -> Result<bool, String> {
    let state = app.state::<AuthState>();

    let scan = tokio::task::spawn_blocking(enumerate_profile_tokens).await.map_err(|e| e.to_string())?;

    // Always store standalone datadome — needed for all API calls
    if let Some(ref dd) = scan.standalone_datadome {
        state.update_datadome(Some(dd.clone()));
    }

    if state.signed_out_since(sign_outs) {
        info!("[auth] Signed out before the cookie scan ended, ignoring the result");
        return Ok(false);
    }

    if scan.profiles.is_empty() {
        state.clear();
        let _ = app.emit(events::AUTH_STATE_CHANGED, signed_out_payload(scan.warning));
        return Ok(false);
    }

    // Decide which profile to connect
    let chosen_idx = if let Some(ref key) = profile_key { scan.profiles.iter().position(|p| p.key == *key) } else { None };

    let chosen = match chosen_idx {
        Some(idx) => &scan.profiles[idx],
        None if scan.profiles.len() == 1 => &scan.profiles[0],
        None => {
            // 2+ profiles and no valid key -- ask the user
            let _ = app.emit(events::AUTH_PROFILE_SELECTION_NEEDED, ());
            return Ok(false);
        }
    };

    // Store datadome from the chosen profile (prefer it over standalone)
    let datadome = chosen.datadome.clone().or(scan.standalone_datadome);
    state.set_datadome(datadome);

    let chosen_key = chosen.key.clone();
    let chosen_browser = chosen.browser.clone();
    let chosen_profile = chosen.profile.clone();
    let chosen_oauth = chosen.oauth_token.clone();
    let profiles_len = scan.profiles.len();

    let verified = verify_token(&chosen_oauth).await;
    if state.signed_out_since(sign_outs) {
        info!("[auth] Signed out while verifying {}, ignoring the result", chosen_key);
        return Ok(false);
    }

    match verified {
        Ok(profile) => {
            state.next_watch_generation();
            state.set(CachedAuth { oauth_token: chosen_oauth, user_id: profile.id, profile_key: Some(chosen_key.clone()) });
            let _ = app.emit(
                events::AUTH_STATE_CHANGED,
                AuthStatePayload {
                    is_signed_in: true,
                    user_id: Some(profile.id),
                    username: Some(profile.username),
                    plan: profile.plan,
                    avatar_url: profile.avatar_url,
                    cookie_warning: None,
                },
            );
            info!("Authenticated via {} browser cookie (profile: {})", chosen_browser, chosen_profile);
            Ok(true)
        }
        Err(e) => {
            warn!("Cookie verification failed for {}: {}", chosen_key, e);
            session_watcher::start(app, WatchTarget { profile_key: chosen_key, cookie_db: chosen.cookie_db.clone(), rejected_stamp: chosen.token_stamp });
            if profiles_len > 1 {
                let _ = app.emit(events::AUTH_PROFILE_SELECTION_NEEDED, ());
            } else {
                state.clear();
                let _ = app.emit(events::AUTH_STATE_CHANGED, signed_out_payload(None));
            }
            Ok(false)
        }
    }
}

#[tauri::command]
pub async fn list_profiles(_app: AppHandle) -> Result<Vec<ProfileSummary>, String> {
    let scan = tokio::task::spawn_blocking(enumerate_profile_tokens).await.map_err(|e| e.to_string())?;

    let futures: Vec<_> = scan
        .profiles
        .into_iter()
        .map(|token| async move {
            match verify_token(&token.oauth_token).await {
                Ok(profile) => Some(ProfileSummary {
                    key: token.key,
                    browser: token.browser,
                    profile: token.profile,
                    username: profile.username,
                    avatar_url: profile.avatar_url,
                    plan: profile.plan,
                }),
                Err(e) => {
                    warn!("Token verification failed for {}: {}", token.key, e);
                    None
                }
            }
        })
        .collect();

    let results = join_all(futures).await;
    Ok(results.into_iter().flatten().collect())
}

/// Re-verifies auth on demand (e.g., after download 401/403).
/// First tries to re-verify the cached token (cheap API call) before
/// falling back to a full browser cookie scan (expensive I/O).
/// If no valid token is found, emits `auth-reauth-needed` so the frontend can prompt the user.
#[tauri::command]
pub async fn refresh_auth(app: AppHandle) -> Result<bool, String> {
    let state = app.state::<AuthState>();
    let sign_outs = state.sign_out_count();

    // Fast path: re-verify the cached token without rescanning cookies.
    let cached_token = state.get_token();
    if let Some(token) = cached_token {
        if verify_token(&token).await.is_ok() {
            return Ok(true);
        }
        info!("Cached token verification failed, falling back to cookie scan");
    }

    let _guard = state.lock_refresh().await;
    rescan_or_request_reauth_locked(&app, sign_outs).await
}

/// Signs out by clearing cached auth state and emitting signed-out event.
///
/// Note: This does NOT delete the browser cookie — the user remains logged in
/// to SoundCloud in their browser. It only clears the app's cached token.
#[tauri::command]
pub async fn sign_out(app: AppHandle) -> Result<(), String> {
    app.state::<AuthState>().sign_out();
    app.state::<LibraryCache>().clear();
    app.state::<crate::services::playlist_tracks_cache::PlaylistTracksCache>().clear();
    app.state::<crate::services::selections::SelectionCache>().clear();
    app.state::<crate::services::new_tracks::NewTracksCache>().clear();
    app.state::<crate::services::notifications::NotificationsCache>().clear();
    app.state::<crate::services::messages::MessagesCache>().clear();
    let activities_path = crate::commands::notifications::last_seen_activities_path(&app);
    let _ = app.state::<crate::services::notifications::LastSeenActivityState>().clear_and_persist(&activities_path);
    let _ = app.emit(events::AUTH_STATE_CHANGED, signed_out_payload(None));
    info!("User signed out");
    Ok(())
}

#[cfg(target_os = "windows")]
const WINDOWS_FIREFOX_FALLBACK_PATHS: &[&str] = &[r"C:\Program Files\Mozilla Firefox\firefox.exe", r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe"];

#[cfg(target_os = "windows")]
fn firefox_exe_from_registry() -> Option<String> {
    let output =
        std::process::Command::new("reg").args(["query", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\firefox.exe", "/ve"]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().find_map(|line| line.split("REG_SZ").nth(1)).map(|s| s.trim().to_string()).filter(|path| std::path::Path::new(path).exists())
}

#[cfg(target_os = "windows")]
fn find_firefox_exe() -> Option<String> {
    firefox_exe_from_registry().or_else(|| WINDOWS_FIREFOX_FALLBACK_PATHS.iter().find(|p| std::path::Path::new(p).exists()).map(|p| p.to_string()))
}

#[cfg(target_os = "macos")]
fn is_firefox_installed_macos() -> bool {
    let home = std::env::var("HOME").unwrap_or_default();
    std::path::Path::new("/Applications/Firefox.app").exists() || std::path::Path::new(&format!("{home}/Applications/Firefox.app")).exists()
}

#[tauri::command]
pub fn check_firefox_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        find_firefox_exe().is_some()
    }

    #[cfg(target_os = "macos")]
    {
        is_firefox_installed_macos()
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

#[tauri::command]
pub fn open_in_firefox() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let firefox = find_firefox_exe().ok_or_else(|| "Firefox not found".to_string())?;
        std::process::Command::new(firefox).arg(SOUNDCLOUD_URL).spawn().map_err(|e| format!("Failed to launch Firefox: {e}"))?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").args(["-a", "Firefox", SOUNDCLOUD_URL]).spawn().map_err(|e| format!("Failed to launch Firefox: {e}"))?;
        Ok(())
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Err("Unsupported platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_state_payload_serializes() {
        let payload = AuthStatePayload {
            is_signed_in: true,
            user_id: Some(12345),
            username: Some("testuser".to_string()),
            plan: Some("Pro Unlimited".to_string()),
            avatar_url: Some("https://i1.sndcdn.com/avatars-xxx.jpg".to_string()),
            cookie_warning: None,
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"isSignedIn\":true"));
        assert!(json.contains("\"username\":\"testuser\""));
        assert!(json.contains("\"plan\":\"Pro Unlimited\""));
        assert!(json.contains("\"avatarUrl\":\"https://i1.sndcdn.com/avatars-xxx.jpg\""));
    }

    #[test]
    fn test_auth_state_payload_serializes_without_optional_fields() {
        let payload = AuthStatePayload {
            is_signed_in: true,
            user_id: Some(12345),
            username: Some("testuser".to_string()),
            plan: None,
            avatar_url: None,
            cookie_warning: None,
        };
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"isSignedIn\":true"));
        assert!(json.contains("\"plan\":null"));
        assert!(json.contains("\"avatarUrl\":null"));
    }

    #[test]
    fn test_signed_out_payload_is_correct() {
        let payload = signed_out_payload(None);
        let json = serde_json::to_string(&payload).unwrap();
        assert!(json.contains("\"isSignedIn\":false"));
        assert!(json.contains("\"username\":null"));
        assert!(json.contains("\"plan\":null"));
        assert!(json.contains("\"avatarUrl\":null"));
        assert!(json.contains("\"cookieWarning\":null"));
    }

    #[test]
    fn test_profile_summary_serializes_camel_case() {
        let summary = ProfileSummary {
            key: "Chrome:Profile 1".to_string(),
            browser: "Chrome".to_string(),
            profile: "Profile 1".to_string(),
            username: "dj_cool".to_string(),
            avatar_url: Some("https://i1.sndcdn.com/avatars-xxx.jpg".to_string()),
            plan: Some("Pro Unlimited".to_string()),
        };
        let json = serde_json::to_string(&summary).unwrap();
        assert!(json.contains("\"avatarUrl\""));
        assert!(json.contains("\"dj_cool\""));
        assert!(json.contains("\"Pro Unlimited\""));
        assert!(json.contains("\"Chrome:Profile 1\""));
    }

    #[test]
    fn test_profile_summary_serializes_without_optional_fields() {
        let summary = ProfileSummary {
            key: "Firefox:default-release".to_string(),
            browser: "Firefox".to_string(),
            profile: "default-release".to_string(),
            username: "user123".to_string(),
            avatar_url: None,
            plan: None,
        };
        let json = serde_json::to_string(&summary).unwrap();
        assert!(json.contains("\"avatarUrl\":null"));
        assert!(json.contains("\"plan\":null"));
    }
}
