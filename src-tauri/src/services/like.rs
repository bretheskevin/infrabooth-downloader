use rquest::Url;

use crate::models::error::{LikePlaylistError, LikeTrackError};
use crate::services::http::{check_api_success, send_authed, try_none, RequestBuilderExt, API_V2_BASE, HTTP_CLIENT, SC_APP_VERSION};
use crate::services::webview_send::WebviewRequest;

pub fn track_like_webview_request(current_user_id: u64, track_id: u64, client_id: &str, like: bool) -> Result<WebviewRequest, String> {
    let url = track_like_url(current_user_id, track_id, client_id).map_err(|e| e.to_string())?;
    Ok(WebviewRequest::bare(if like { "PUT" } else { "DELETE" }, url.to_string()))
}

pub fn playlist_like_webview_request(current_user_id: u64, playlist_id: u64, client_id: &str, like: bool) -> Result<WebviewRequest, String> {
    let url = playlist_like_url(current_user_id, playlist_id, client_id).map_err(|e| e.to_string())?;
    Ok(WebviewRequest::bare(if like { "PUT" } else { "DELETE" }, url.to_string()))
}

fn track_like_url(current_user_id: u64, track_id: u64, client_id: &str) -> Result<Url, LikeTrackError> {
    Url::parse_with_params(
        &format!("{}/users/{}/track_likes/{}", API_V2_BASE, current_user_id, track_id),
        &[("client_id", client_id), ("app_version", SC_APP_VERSION), ("app_locale", "en")],
    )
    .map_err(|e| LikeTrackError::NetworkError(format!("Failed to build URL: {}", e)))
}

pub async fn like_track(
    oauth_token: &str, client_id: &str, datadome: Option<&str>, current_user_id: u64, track_id: u64,
) -> (Option<String>, Result<(), LikeTrackError>) {
    log::info!("[like] Liking track {}", track_id);
    let url = try_none!(track_like_url(current_user_id, track_id, client_id));
    let response =
        try_none!(send_authed(Some(oauth_token), |t| HTTP_CLIENT.put(url.as_str()).with_oauth(t).with_datadome(datadome).header("Content-Length", "0")).await);
    check_api_success(response, track_id, "liked", "like", LikeTrackError::ApiError).await
}

pub async fn unlike_track(
    oauth_token: &str, client_id: &str, datadome: Option<&str>, current_user_id: u64, track_id: u64,
) -> (Option<String>, Result<(), LikeTrackError>) {
    log::info!("[like] Unliking track {}", track_id);
    let url = try_none!(track_like_url(current_user_id, track_id, client_id));
    let response = try_none!(send_authed(Some(oauth_token), |t| HTTP_CLIENT.delete(url.as_str()).with_oauth(t).with_datadome(datadome)).await);
    check_api_success(response, track_id, "unliked", "like", LikeTrackError::ApiError).await
}

fn playlist_like_url(current_user_id: u64, playlist_id: u64, client_id: &str) -> Result<Url, LikePlaylistError> {
    Url::parse_with_params(
        &format!("{}/users/{}/playlist_likes/{}", API_V2_BASE, current_user_id, playlist_id),
        &[("client_id", client_id), ("app_version", SC_APP_VERSION), ("app_locale", "en")],
    )
    .map_err(|e| LikePlaylistError::NetworkError(format!("Failed to build URL: {}", e)))
}

pub async fn like_playlist(
    oauth_token: &str, client_id: &str, datadome: Option<&str>, current_user_id: u64, playlist_id: u64,
) -> (Option<String>, Result<(), LikePlaylistError>) {
    log::info!("[like] Liking playlist {}", playlist_id);
    let url = try_none!(playlist_like_url(current_user_id, playlist_id, client_id));
    let response =
        try_none!(send_authed(Some(oauth_token), |t| HTTP_CLIENT.put(url.as_str()).with_oauth(t).with_datadome(datadome).header("Content-Length", "0")).await);
    check_api_success(response, playlist_id, "liked", "like", LikePlaylistError::ApiError).await
}

pub async fn unlike_playlist(
    oauth_token: &str, client_id: &str, datadome: Option<&str>, current_user_id: u64, playlist_id: u64,
) -> (Option<String>, Result<(), LikePlaylistError>) {
    log::info!("[like] Unliking playlist {}", playlist_id);
    let url = try_none!(playlist_like_url(current_user_id, playlist_id, client_id));
    let response = try_none!(send_authed(Some(oauth_token), |t| HTTP_CLIENT.delete(url.as_str()).with_oauth(t).with_datadome(datadome)).await);
    check_api_success(response, playlist_id, "unliked", "like", LikePlaylistError::ApiError).await
}
