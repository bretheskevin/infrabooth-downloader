# Download Pipeline

## Flow
1. **URL input** → validate SoundCloud URL (url_validator.rs)
2. **Media info fetch** → resolve track/playlist via API v2 (stream.rs: fetch_track_data_v2 / fetch_track_data_with_fallback)
3. **Queue creation** → DownloadQueue with QueueItems (TrackCore + track_number)
4. **Concurrent processing** → spawn_pending_tasks up to max_concurrent
5. **Per-track pipeline** (pipeline.rs: download_and_convert):
   a. Build PipelineConfig (track_url, output_dir, metadata, playlist_context, oauth_token, download_url)
   b. Already-downloaded tracks were filtered out beforehand by the queue (`TrackIndex::scan`, see Existing tracks)
   c. Resolve stream URL (stream.rs: resolve_stream_url)
   d. Try original download first (lossless if available)
   e. Fall back to transcoding download via FFmpeg sidecar
6. **FFmpeg execution** (downloader.rs):
   - Sidecar binary from `src-tauri/binaries/`
   - Progress parsing from stderr (time-based percentage)
   - Format detection: WAV, FLAC, MP3, AAC
   - Output: MP3 320kbps (or copy if already MP3)
7. **Metadata** (metadata.rs): ID3 tags + artwork download + embedding
8. **Progress events** → streamed to frontend via Tauri events

## Stream Resolution (stream.rs)
- Fetch track media info from SoundCloud API v2
- Score-based transcoding selection: codec priority (AAC > Opus > MP3), protocol (progressive > HLS), quality (hq preferred), filter snipped/DRM/ABR
- Resolve CDN URL from transcoding URL
- Auth retry on 401/403
- Geo-block detection

## Go+ preview_only
- `TrackInfo.preview_only: bool` (playlist.rs) — true when the session only gets a 30s preview (Go+/premium track without an entitled account)
- Computed by `compute_preview_only`: non-empty transcodings AND every transcoding `snipped`
- Set in `TrackInfo::from(RawTrackInfo)`; propagated by all track-listing services (playlist, liked_tracks, new_tracks, search)
- Frontend surfaces it as the Go+ badge on TrackRow (i18n `track.goPlusBadge*`)

## Existing tracks (`services/existing_tracks.rs`)
- Opening a cloud placeholder (Nextcloud, iCloud, OneDrive) makes the OS download the whole file, even just to read its ID3 tag: never open MP3s of a user folder from a display path
- `TrackIndex` (managed as `Arc<TrackIndex>`, persisted in app data `track-index.json`) maps path → size + mtime + track id; stat never triggers a download
- mtime is compared to the second: cloud providers drop subseconds once a file goes online-only
- A folder that could only be partly listed (stat or listing error) prunes nothing from the index: a forgotten placeholder can't be recognised again without downloading it
- `OnlineOnlyFiles::Skip` for display (an unknown placeholder shows as not downloaded), `Read` before a queue download or a Rekordbox export so a track is never downloaded twice
- A sync `#[tauri::command]` runs on the main thread and freezes the window: file I/O goes in an async command + `spawn_blocking`
- A `Read` scan can spend minutes downloading placeholders: it reads them last and only while a requested track is still missing. A cancel must end `scan_off_thread` at once, not after the current file: the frontend (`waitForQueueIdle`) starts the next queue after 10 s, and `CancellationState::reset` would revive the old one
- Scans run concurrently and can finish out of order: the frontend calls `scanExistingTracks` only through `useDownloadedTracks` (`src/hooks/`), which drops superseded results and counts only the current tracks

## Rate Limiting
- Detected from FFmpeg 429 errors or API responses
- RateLimitInfo: remaining_requests, reset_time, max_nr_of_requests, time_window
- User choice: wait (auto-resume), skip track, cancel queue
- rate_limit_choice.rs + auth_choice.rs for async user decision flow

## Cancellation
- CancellationState: broadcast channel + active process tracking
- Process tree killing on cancel
- Partial file cleanup
