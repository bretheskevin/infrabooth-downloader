# OAuth 401 auto-recovery (send_authed / get_authed)

The app borrows the browser's `oauth_token` cookie (no refresh token exists). When the browser rotates it, the old token gets 401s; recovery picks up the new cookie and retries once.

- Every authenticated SoundCloud API call goes through `services::http::send_authed(token, |t| builder.with_oauth(t)...)` or, for a plain GET with no extra headers/body, `services::http::get_authed(token, url)`. Never use a bare `.with_oauth(..).send()`. The closure is `Fn` and may run twice: build the whole request (URL, headers, body, datadome) inside it.
- On 401 with a token, `auth_recovery::recover_after_401(stale)` runs under `AuthState::lock_refresh()` and the request is resent once with the returned token. Decision (`decide`): cached token differs from stale → reuse it (someone already refreshed); no cached token → give up; recovery already attempted on that token within 60s (`AuthState::recovery_attempted_within`) → give up; else verify `/me`, and if invalid rescan cookies via `commands::auth::rescan_or_request_reauth_locked` (emits `auth-reauth-needed` when no session is found).
- `lock_refresh()` is a non-reentrant tokio Mutex. Code holding it must use the `_locked` variants in `commands/auth.rs`, never `check_auth`, and must never call `send_authed` (deadlock on a 401). `oauth::verify_token` and the FFmpeg `Authorization` header in `downloader.rs` deliberately bypass `send_authed` (verify_token is called by recovery → would recurse).
- `auth_recovery::init(app_handle)` is called in `lib.rs` `.setup` right after `mount_events`; without it recovery is a no-op (warn log).
- Accepted cost: in-flight multi-request operations (pagination, `resolve_sc_url` redirect, WebView DataDome replay) keep the token they started with, so after a rotation each later request costs one extra 401 + a cheap reuse-cached retry.
- Token values are never logged; `RecoveryAction`'s Debug redacts the token.
