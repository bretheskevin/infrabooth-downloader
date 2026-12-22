use std::sync::OnceLock;
use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::commands::auth::rescan_or_request_reauth_locked;
use crate::services::oauth::verify_token;
use crate::services::storage::AuthState;

const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn init(app: AppHandle) {
    if APP.set(app).is_err() {
        log::warn!("[auth_recovery] init called more than once, keeping the first AppHandle");
    }
}

#[derive(PartialEq, Eq)]
enum RecoveryAction {
    UseCached(String),
    GiveUp,
    VerifyStale,
}

impl std::fmt::Debug for RecoveryAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UseCached(_) => f.write_str("UseCached([redacted])"),
            Self::GiveUp => f.write_str("GiveUp"),
            Self::VerifyStale => f.write_str("VerifyStale"),
        }
    }
}

fn decide(cached: Option<&str>, stale: &str, recently_attempted: bool) -> RecoveryAction {
    match cached {
        None => RecoveryAction::GiveUp,
        Some(token) if token != stale => RecoveryAction::UseCached(token.to_string()),
        Some(_) if recently_attempted => RecoveryAction::GiveUp,
        Some(_) => RecoveryAction::VerifyStale,
    }
}

pub async fn recover_after_401(stale_token: &str) -> Option<String> {
    log::info!("[auth_recovery] 401 received, starting recovery");
    let Some(app) = APP.get() else {
        log::warn!("[auth_recovery] AppHandle not initialised, cannot recover");
        return None;
    };
    let state = app.state::<AuthState>();
    let _guard = state.lock_refresh().await;

    let sign_outs = state.sign_out_count();
    let cached = state.get_token();
    let action = decide(cached.as_deref(), stale_token, state.recovery_attempted_within(stale_token, ATTEMPT_WINDOW));
    log::info!("[auth_recovery] Cached token present: {}, decided action: {:?}", cached.is_some(), action);

    match action {
        RecoveryAction::UseCached(token) => Some(token),
        RecoveryAction::GiveUp => None,
        RecoveryAction::VerifyStale => {
            let recovered = verify_or_rescan(app, &state, stale_token, sign_outs).await;
            state.mark_recovery_attempted(stale_token);
            recovered
        }
    }
}

async fn verify_or_rescan(app: &AppHandle, state: &AuthState, stale_token: &str, sign_outs: u64) -> Option<String> {
    match verify_token(stale_token).await {
        Ok(_) => {
            log::info!("[auth_recovery] Stale token still valid via /me, 401 is not token-related; not retrying");
            return None;
        }
        Err(e) => log::warn!("[auth_recovery] Token verification failed, rescanning browser cookies: {}", e),
    }

    match rescan_or_request_reauth_locked(app, sign_outs).await {
        Ok(true) => {
            let new_token = state.get_token();
            log::info!(
                "[auth_recovery] Rescan succeeded, new token present: {}, token changed: {}",
                new_token.is_some(),
                new_token.as_deref().is_some_and(|t| t != stale_token)
            );
            new_token
        }
        Ok(false) | Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decide_uses_cached_when_token_changed() {
        assert_eq!(decide(Some("new"), "old", false), RecoveryAction::UseCached("new".to_string()));
    }

    #[test]
    fn test_recovery_action_debug_redacts_token() {
        assert_eq!(format!("{:?}", RecoveryAction::UseCached("secret".to_string())), "UseCached([redacted])");
    }

    #[test]
    fn test_decide_gives_up_when_signed_out() {
        assert_eq!(decide(None, "old", false), RecoveryAction::GiveUp);
    }

    #[test]
    fn test_decide_gives_up_when_stale_recently_attempted() {
        assert_eq!(decide(Some("old"), "old", true), RecoveryAction::GiveUp);
    }

    #[test]
    fn test_decide_verifies_stale_when_not_recently_attempted() {
        assert_eq!(decide(Some("old"), "old", false), RecoveryAction::VerifyStale);
    }
}
