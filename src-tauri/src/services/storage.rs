use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;

/// Cached auth state, held in Tauri managed state.
/// Re-populated from browser cookies on each app launch.
#[derive(Clone)]
pub struct CachedAuth {
    pub oauth_token: String,
    pub user_id: u64,
    pub profile_key: Option<String>,
}

impl std::fmt::Debug for CachedAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedAuth").field("oauth_token", &"[redacted]").field("user_id", &self.user_id).field("profile_key", &self.profile_key).finish()
    }
}

/// Thread-safe auth state container.
///
/// `cached` holds the current token and user info.
/// `refresh_guard` ensures only one cookie scan runs at a time
/// (prevents redundant scans when multiple downloads hit 401/403).
pub struct AuthState {
    pub(crate) cached: Mutex<Option<CachedAuth>>,
    /// Datadome cookie stored independently of auth — needed for all API calls.
    datadome: Mutex<Option<String>>,
    refresh_guard: AsyncMutex<()>,
    last_recovery_attempt: Mutex<Option<(String, Instant)>>,
    watch_generation: AtomicU64,
    sign_out_count: AtomicU64,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            cached: Mutex::new(None),
            datadome: Mutex::new(None),
            refresh_guard: AsyncMutex::new(()),
            last_recovery_attempt: Mutex::new(None),
            watch_generation: AtomicU64::new(0),
            sign_out_count: AtomicU64::new(0),
        }
    }
}

impl AuthState {
    /// Acquire the refresh guard. Hold this across the full
    /// scan-verify-cache cycle to prevent concurrent cookie scans.
    pub async fn lock_refresh(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.refresh_guard.lock().await
    }

    pub fn set(&self, auth: CachedAuth) {
        *self.cached.lock().expect("AuthState lock poisoned") = Some(auth);
    }

    pub fn clear(&self) {
        *self.cached.lock().expect("AuthState lock poisoned") = None;
    }

    pub fn get_token(&self) -> Option<String> {
        self.cached.lock().expect("AuthState lock poisoned").as_ref().map(|a| a.oauth_token.clone())
    }

    pub fn get_datadome(&self) -> Option<String> {
        self.datadome.lock().expect("AuthState datadome lock poisoned").clone()
    }

    pub fn set_datadome(&self, datadome: Option<String>) {
        *self.datadome.lock().expect("AuthState datadome lock poisoned") = datadome;
    }

    pub fn update_datadome(&self, new: Option<String>) {
        if new.is_some() {
            self.set_datadome(new);
        }
    }

    pub fn get_user_id(&self) -> Option<u64> {
        self.cached.lock().expect("AuthState lock poisoned").as_ref().map(|a| a.user_id)
    }

    pub fn get_profile_key(&self) -> Option<String> {
        self.cached.lock().expect("AuthState lock poisoned").as_ref().and_then(|a| a.profile_key.clone())
    }

    /// Invalidates the running session watcher, if any, and returns the id for the next one.
    pub fn next_watch_generation(&self) -> u64 {
        self.watch_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn is_current_watch(&self, generation: u64) -> bool {
        self.watch_generation.load(Ordering::SeqCst) == generation
    }

    /// Clears the cached auth, stops the session watcher and invalidates the checks in progress.
    pub fn sign_out(&self) {
        self.next_watch_generation();
        self.sign_out_count.fetch_add(1, Ordering::SeqCst);
        self.clear();
    }

    pub fn sign_out_count(&self) -> u64 {
        self.sign_out_count.load(Ordering::SeqCst)
    }

    pub fn signed_out_since(&self, sign_outs: u64) -> bool {
        self.sign_out_count() != sign_outs
    }

    pub fn mark_recovery_attempted(&self, token: &str) {
        *self.last_recovery_attempt.lock().unwrap_or_else(PoisonError::into_inner) = Some((token.to_string(), Instant::now()));
    }

    pub fn recovery_attempted_within(&self, token: &str, window: Duration) -> bool {
        self.last_recovery_attempt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(attempted, at)| attempted == token && at.elapsed() < window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_state_default_is_empty() {
        let state = AuthState::default();
        assert!(state.get_token().is_none());
    }

    #[test]
    fn test_auth_state_set_and_get_token() {
        let state = AuthState::default();
        state.set(CachedAuth { oauth_token: "test_token".to_string(), user_id: 0, profile_key: None });
        assert_eq!(state.get_token(), Some("test_token".to_string()));
    }

    #[test]
    fn test_auth_state_clear() {
        let state = AuthState::default();
        state.set(CachedAuth { oauth_token: "token".to_string(), user_id: 0, profile_key: None });
        assert!(state.get_token().is_some());
        state.clear();
        assert!(state.get_token().is_none());
    }

    #[test]
    fn test_cached_auth_clone() {
        let auth = CachedAuth { oauth_token: "token".to_string(), user_id: 0, profile_key: Some("Chrome:Default".to_string()) };
        let cloned = auth.clone();
        assert_eq!(cloned.oauth_token, "token");
        assert_eq!(cloned.profile_key, Some("Chrome:Default".to_string()));
    }

    #[test]
    fn test_cached_auth_debug_redacts_token() {
        let auth = CachedAuth { oauth_token: "secret_token".to_string(), user_id: 0, profile_key: Some("Firefox:default".to_string()) };
        let debug = format!("{:?}", auth);
        assert!(!debug.contains("secret_token"));
        assert!(debug.contains("[redacted]"));
        assert!(debug.contains("Firefox:default"));
    }

    #[test]
    fn test_recovery_attempted_within_true_right_after_mark() {
        let state = AuthState::default();
        state.mark_recovery_attempted("t");
        assert!(state.recovery_attempted_within("t", Duration::from_secs(60)));
    }

    #[test]
    fn test_recovery_attempted_within_false_for_other_token() {
        let state = AuthState::default();
        state.mark_recovery_attempted("t");
        assert!(!state.recovery_attempted_within("other", Duration::from_secs(60)));
    }

    #[test]
    fn test_recovery_attempted_within_false_for_zero_window() {
        let state = AuthState::default();
        state.mark_recovery_attempted("t");
        assert!(!state.recovery_attempted_within("t", Duration::ZERO));
    }

    #[test]
    fn test_recovery_attempted_within_false_when_never_attempted() {
        let state = AuthState::default();
        assert!(!state.recovery_attempted_within("t", Duration::from_secs(60)));
    }

    #[test]
    fn test_next_watch_generation_invalidates_previous_watch() {
        let state = AuthState::default();
        let first = state.next_watch_generation();
        assert!(state.is_current_watch(first));
        let second = state.next_watch_generation();
        assert!(!state.is_current_watch(first));
        assert!(state.is_current_watch(second));
    }

    #[test]
    fn test_sign_out_clears_auth_and_invalidates_watch_and_checks() {
        let state = AuthState::default();
        state.set(CachedAuth { oauth_token: "t".to_string(), user_id: 1, profile_key: None });
        let watch = state.next_watch_generation();
        let sign_outs = state.sign_out_count();

        state.sign_out();

        assert!(state.get_token().is_none());
        assert!(!state.is_current_watch(watch));
        assert!(state.signed_out_since(sign_outs));
        assert!(!state.signed_out_since(state.sign_out_count()));
    }

    #[test]
    fn test_rejection_by_a_concurrent_check_is_not_a_sign_out() {
        let state = AuthState::default();
        let queued_check = state.sign_out_count();
        state.next_watch_generation();
        state.clear();
        assert!(!state.signed_out_since(queued_check));
    }

    #[test]
    fn test_auth_state_get_profile_key() {
        let state = AuthState::default();
        assert!(state.get_profile_key().is_none());
        state.set(CachedAuth { oauth_token: "token".to_string(), user_id: 42, profile_key: Some("Chrome:Profile 1".to_string()) });
        assert_eq!(state.get_profile_key(), Some("Chrome:Profile 1".to_string()));
    }
}
