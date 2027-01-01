# Rust Backend Architecture

## Module Structure (`src-tauri/src/`)
```
lib.rs          — Tauri app setup, command registration
commands/       — Tauri command handlers (thin wrappers calling services)
  mod.rs        — re-exports + auth helper fns (require_user_id, require_auth_and_cid, get_optional_auth_and_cid)
services/       — Business logic layer
models/         — Shared types (error.rs, track.rs, playlist.rs, url.rs, artist.rs)
```

## Commands (18 modules)
auth, comments, download, ffmpeg, playlist, settings, updater, library, search, player, selections, new_tracks, related, artist, follow, rekordbox, messages, like, remote

## Services (33 modules)
### Core Download Pipeline
- `pipeline.rs` — orchestrates download: PipelineConfig + CancellationHandles → download_and_convert
- `downloader.rs` — FFmpeg sidecar execution, progress parsing, format detection (WAV/FLAC/MP3/AAC), original download support
- `stream.rs` — SoundCloud API v2 track resolution, transcoding selection (score-based: codec + protocol + quality), CDN URL resolution
- `queue.rs` — DownloadQueue with concurrent processing, rate limit handling (pause/skip/cancel), progress events
- `cancellation.rs` — CancellationState with process tree killing

### Auth System
- `cookie.rs` — browser cookie extraction via rookie crate (BrowserCookie, CookieScanResult, datadome support)
- `oauth.rs` — token verification via SoundCloud /me endpoint (UserProfile)
- `storage.rs` — in-memory AuthState with refresh guard, token/datadome/user_id caching, user_id exposed to frontend
- `client_id.rs` — SoundCloud client_id scraping from JS bundles (cached, regex extraction)

### HTTP Layer
- `http.rs` — shared HTTP client (rquest), API_V2_BASE, pagination (fetch_all_pages), rate limit parsing, RequestBuilderExt trait (with_oauth, with_datadome)

### Messaging
- `messages.rs` — direct messages (conversations list, message fetching, send with DataDome, unread probe), track/playlist embed resolution, share tracks via DM

### Comments
- `comments.rs` — track comments fetching (paginated, sorted by newest), reuses ActorInfo from notifications

### SoundCloud Features
- `artist.rs` — profile fetch, all tracks, followings count, URL resolution
- `follow.rs` — follow/unfollow with HMAC signature (matches SC JS implementation), followers/followings list fetching
- `remote.rs` — axum HTTP/WS server for mobile remote control; `RemoteServerState` (Mutex<Option<RunningServer>>), `start_server`, `stop_server`, `broadcast_state`; commands: `start_remote_server`, `stop_remote_server`, `push_remote_state`; serves `remote-dist/` via rust-embed; WS token-auth forwards text messages as `remote-command` Tauri events; LAN IP via `local-ip-address`
- `search.rs` — track + user search via API v2
- `library.rs` — user playlists with caching (LibraryCache), owned playlist detection
- `selections.rs` — SoundCloud curated selections/mixes (cached)
- `new_tracks.rs` — followed artists activity feed, stream parsing, seen state persistence, release detection (30-day window)
- `related.rs` — related tracks
- `playlist.rs` — playlist track fetching
- `like.rs` — like/unlike tracks via SoundCloud API
- `liked_tracks.rs` — liked tracks fetching with LikedTracksCache
- `config.rs` — power-user config file (skip_tls_verify), loaded once at startup

### Rekordbox Integration (`services/rekordbox/`)
- `config.rs` — auto-detect Rekordbox install (options.json / settings file), DB path validation
- `database.rs` — encrypted SQLite via rusqlite, USN tracking, ID generation
- `content.rs` — track import (artist/album/content resolution)
- `playlist.rs` — InfraBooth folder management, playlist CRUD, song ordering
- `xml_sync.rs` — masterPlaylists6.xml parsing and modification
- `backup.rs` — DB backup/restore with rotation
- `file_manager.rs` — track file copying to Rekordbox directory
- `models.rs` — constants (INFRABOOTH_FOLDER_NAME, MASTER_DB_FILENAME), DTOs (ExportTrackRequest, ExportResult, RekordboxStatus, RekordboxConfig)

### Support
- `metadata.rs` — ID3 tag embedding, artwork download
- `existing_tracks.rs` — finds already-downloaded tracks in a folder without opening cloud placeholders (`mem:architecture/download-pipeline`)
- `filename.rs` — path sanitization (UNSAFE_CHARS replacement)
- `paths.rs` — default download/app data dirs + path-confinement helpers (`confine_writable`, `confine_writable_existing`) that validate untrusted caller-supplied paths via a deny-list (OS-core system dirs only): `confine_writable` for paths that may not yet exist, `confine_writable_existing` for paths that must already exist. No home-directory allowlist.
- `sidecar.rs` — FFmpeg binary version detection
- `events.rs` — Tauri event name constants, TracksBatchEvent, batch emitter
- `ffmpeg.rs`, `updater.rs` — FFmpeg check, app update

## Error System
All error types in `models/error.rs`: FfmpegError, MetadataError, DownloadError, AuthError, FollowError, RekordboxError, SearchError, ScApiError (shared error for API services)
Each implements HasErrorCode trait → ErrorResponse with code + message for frontend.

## Key Patterns
- Auth helpers in commands/mod.rs extract token/cid from Tauri state
- Services use `rquest` (not reqwest) as HTTP client
- Queue supports concurrent downloads with configurable max_concurrent
- Rate limiting: pause + wait_for_user_choice (continue/skip/cancel)
- TrackCore struct with #[serde(flatten)] for shared track fields
- Untrusted caller paths (download `output_dir`, rekordbox `manual_db_path` + export source, settings validation) are validated via `paths::confine_writable`/`confine_writable_existing` — deny-list of OS-core system dirs, rejects relative paths, resolves symlinks, forbids `..` traversal in not-yet-created tail; needed because the remote LAN bridge can supply these paths
