use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, UNIX_EPOCH};

use id3::Tag;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::services::cancellation::cancelled;
use crate::services::metadata::TRACK_ID_FRAME;
use crate::services::private_file::{describe_io_error, read_json, write_atomic_private};

const INDEX_FILE_NAME: &str = "track-index.json";

/// What to do with a cloud placeholder the index doesn't know: reading its tag makes the OS download the whole file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnlineOnlyFiles {
    Skip,
    Read,
}

#[derive(Clone, Copy, Debug)]
pub struct ScanOptions {
    pub recursive: bool,
    pub online_only: OnlineOnlyFiles,
}

/// Cloud providers drop the subseconds of modification times, so a finer stamp would stop matching once a file goes online-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    size: u64,
    modified_secs: u64,
}

impl FileStamp {
    fn of(metadata: &Metadata) -> Option<Self> {
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self { size: metadata.len(), modified_secs: modified.as_secs() })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexedFile {
    #[serde(flatten)]
    stamp: FileStamp,
    track_id: Option<String>,
}

#[derive(Debug, Default)]
struct ScanStats {
    mp3_files: usize,
    already_indexed: usize,
    tags_read: usize,
    online_only: usize,
    online_only_skipped: usize,
    index_changed: bool,
}

#[derive(Default)]
struct Listing {
    mp3s: Vec<(PathBuf, Metadata)>,
    fully_listed_dirs: HashSet<PathBuf>,
}

impl Listing {
    /// Adds the MP3s directly in `dir` and returns its subfolders.
    fn add_dir(&mut self, dir: PathBuf) -> Vec<PathBuf> {
        let mut subdirs = Vec::new();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                log::warn!("[existing_tracks] Could not list {:?}: {}", dir, describe_io_error(&e));
                return subdirs;
            }
        };
        let mut fully_listed = true;
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(e) => {
                    log::warn!("[existing_tracks] Could not list an entry of {:?}: {}", dir, describe_io_error(&e));
                    fully_listed = false;
                    continue;
                }
            };
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.is_dir() => subdirs.push(path),
                Ok(metadata) if path.extension().is_some_and(|extension| extension == "mp3") => self.mp3s.push((path, metadata)),
                Ok(_) => {}
                Err(e) => {
                    log::warn!("[existing_tracks] Could not stat {:?}: {}", path, describe_io_error(&e));
                    fully_listed &= e.kind() == std::io::ErrorKind::NotFound;
                }
            }
        }
        if fully_listed {
            self.fully_listed_dirs.insert(dir);
        }
        subdirs
    }
}

/// Remembers which SoundCloud track each MP3 holds, so known files are recognised without being opened.
#[derive(Default)]
pub struct TrackIndex {
    dir: Option<PathBuf>,
    files: Mutex<HashMap<PathBuf, IndexedFile>>,
}

impl TrackIndex {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(INDEX_FILE_NAME);
        let files: HashMap<PathBuf, IndexedFile> = read_json("existing_tracks", "track index", &path).unwrap_or_default();
        log::info!("[existing_tracks] Loaded {} files from {:?}", files.len(), path);
        Self { dir: Some(dir.to_path_buf()), files: Mutex::new(files) }
    }

    /// A cancellation returns at once with nothing found, and the scan stops after the file it is reading: the OS can take minutes to download it.
    pub async fn scan_off_thread(
        self: Arc<Self>, output_dir: PathBuf, track_ids: Vec<String>, options: ScanOptions, cancel_rx: watch::Receiver<bool>,
    ) -> Result<HashMap<String, PathBuf>, tokio::task::JoinError> {
        let cancel_rx = Some(cancel_rx);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_requested = Arc::clone(&stop);
        let scan =
            tokio::task::spawn_blocking(move || self.scan_with(&output_dir, &track_ids, options, is_online_only, || stop_requested.load(Ordering::Relaxed)));
        tokio::select! {
            found = scan => found,
            _ = cancelled(&cancel_rx) => {
                stop.store(true, Ordering::Relaxed);
                Ok(HashMap::new())
            }
        }
    }

    pub fn scan(&self, output_dir: &Path, track_ids: &[String], options: ScanOptions) -> HashMap<String, PathBuf> {
        self.scan_with(output_dir, track_ids, options, is_online_only, || false)
    }

    fn scan_with(
        &self, output_dir: &Path, track_ids: &[String], options: ScanOptions, is_online_only: impl Fn(&Metadata) -> bool, is_cancelled: impl Fn() -> bool,
    ) -> HashMap<String, PathBuf> {
        let started = Instant::now();
        log::info!("[existing_tracks] Scanning {:?} for {} tracks, {:?}", output_dir, track_ids.len(), options);

        let wanted: HashSet<&str> = track_ids.iter().map(String::as_str).collect();
        let mut listing = list_mp3s(output_dir, options.recursive);
        let mut stats = ScanStats { index_changed: self.forget_missing(&listing), ..ScanStats::default() };
        let mut found = HashMap::new();
        // Files the OS would have to download come last, and are left alone once every track is found.
        listing.mp3s.sort_by_cached_key(|(path, metadata)| is_online_only(metadata) && self.indexed(path, metadata).is_none());
        for (path, metadata) in listing.mp3s {
            if is_cancelled() {
                log::info!("[existing_tracks] Scan of {:?} cancelled", output_dir);
                break;
            }
            let policy = if found.len() == wanted.len() { OnlineOnlyFiles::Skip } else { options.online_only };
            let track_id = self.track_id_of(&path, &metadata, policy, is_online_only(&metadata), &mut stats);
            if let Some(id) = track_id.filter(|id| wanted.contains(id.as_str())) {
                found.entry(id).or_insert(path);
            }
        }

        if stats.index_changed {
            self.save();
        }
        log::info!("[existing_tracks] Scanned {:?} in {:?}: {} tracks found, {:?}", output_dir, started.elapsed(), found.len(), stats);
        found
    }

    fn track_id_of(&self, path: &Path, metadata: &Metadata, policy: OnlineOnlyFiles, online_only: bool, stats: &mut ScanStats) -> Option<String> {
        stats.mp3_files += 1;
        stats.online_only += usize::from(online_only);

        if let Some(file) = self.indexed(path, metadata) {
            stats.already_indexed += 1;
            return file.track_id;
        }
        if online_only {
            if policy == OnlineOnlyFiles::Skip {
                stats.online_only_skipped += 1;
                return None;
            }
            log::info!("[existing_tracks] Reading online-only {:?}, the OS downloads it first", path);
        }

        stats.tags_read += 1;
        let track_id = read_track_id(path).ok()?;
        if let Some(stamp) = FileStamp::of(metadata) {
            self.lock().insert(path.to_path_buf(), IndexedFile { stamp, track_id: track_id.clone() });
            stats.index_changed = true;
        }
        track_id
    }

    fn indexed(&self, path: &Path, metadata: &Metadata) -> Option<IndexedFile> {
        let stamp = FileStamp::of(metadata)?;
        self.lock().get(path).filter(|file| file.stamp == stamp).cloned()
    }

    fn forget_missing(&self, listing: &Listing) -> bool {
        let present: HashSet<&Path> = listing.mp3s.iter().map(|(path, _)| path.as_path()).collect();
        let mut files = self.lock();
        let before = files.len();
        files.retain(|path, _| present.contains(path.as_path()) || !path.parent().is_some_and(|dir| listing.fully_listed_dirs.contains(dir)));
        files.len() != before
    }

    fn save(&self) {
        let Some(dir) = &self.dir else { return };
        let files = self.lock();
        let json = match serde_json::to_vec(&*files) {
            Ok(json) => json,
            Err(e) => {
                log::error!("[existing_tracks] Could not serialize the index of {} files: {}", files.len(), e);
                return;
            }
        };
        match write_atomic_private(dir, INDEX_FILE_NAME, &json) {
            Ok(path) => log::info!("[existing_tracks] Saved {} files to {:?}", files.len(), path),
            Err(e) => log::error!("[existing_tracks] Could not save the index in {:?}: {}", dir, describe_io_error(&e)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, IndexedFile>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn list_mp3s(output_dir: &Path, recursive: bool) -> Listing {
    let mut listing = Listing::default();
    let mut dirs = vec![output_dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let subdirs = listing.add_dir(dir);
        if recursive {
            dirs.extend(subdirs);
        }
    }
    listing
}

fn read_track_id(path: &Path) -> id3::Result<Option<String>> {
    match Tag::read_from_path(path) {
        Ok(tag) => {
            let frame = tag.extended_texts().find(|frame| frame.description == TRACK_ID_FRAME);
            Ok(frame.map(|frame| frame.value.clone()))
        }
        Err(e) if matches!(e.kind, id3::ErrorKind::NoTag) => Ok(None),
        Err(e) => {
            log::warn!("[existing_tracks] Could not read tags from {:?}: {:?}", path, e);
            Err(e)
        }
    }
}

#[cfg(target_os = "macos")]
fn is_online_only(metadata: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    metadata.st_flags() & SF_DATALESS != 0
}

#[cfg(target_os = "windows")]
fn is_online_only(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    metadata.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn is_online_only(_metadata: &Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use id3::{frame::ExtendedText, TagLike, Version};
    use std::fs;
    use tempfile::{tempdir, TempDir};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const DISPLAY: ScanOptions = ScanOptions { recursive: false, online_only: OnlineOnlyFiles::Skip };
    const DOWNLOAD: ScanOptions = ScanOptions { recursive: false, online_only: OnlineOnlyFiles::Read };

    fn write_mp3(path: &Path, track_id: Option<&str>) -> TestResult {
        fs::write(path, [0xFF, 0xFB, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00])?;
        if let Some(id) = track_id {
            let mut tag = Tag::new();
            tag.add_frame(ExtendedText { description: TRACK_ID_FRAME.to_string(), value: id.to_string() });
            tag.write_to_path(path, Version::Id3v24)?;
        }
        Ok(())
    }

    fn music_dir_with(file_name: &str, track_id: &str) -> TestResult<TempDir> {
        let dir = tempdir()?;
        write_mp3(&dir.path().join(file_name), Some(track_id))?;
        Ok(dir)
    }

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn scan_as_online_only(index: &TrackIndex, dir: &Path, track_ids: &[&str], options: ScanOptions) -> HashMap<String, PathBuf> {
        index.scan_with(dir, &ids(track_ids), options, |_| true, || false)
    }

    #[test]
    fn finds_only_requested_tracks() -> TestResult {
        let music = music_dir_with("a.mp3", "12345")?;
        write_mp3(&music.path().join("b.mp3"), Some("777"))?;

        let found = TrackIndex::default().scan(music.path(), &ids(&["12345", "99999"]), DISPLAY);

        assert_eq!(found, HashMap::from([("12345".to_string(), music.path().join("a.mp3"))]));
        Ok(())
    }

    #[test]
    fn ignores_files_without_a_track_id() -> TestResult {
        let music = tempdir()?;
        write_mp3(&music.path().join("a.mp3"), None)?;
        assert!(TrackIndex::default().scan(music.path(), &ids(&["12345"]), DISPLAY).is_empty());
        Ok(())
    }

    #[test]
    fn returns_nothing_for_a_missing_directory() {
        assert!(TrackIndex::default().scan(Path::new("/nonexistent/dir"), &ids(&["12345"]), DISPLAY).is_empty());
    }

    #[test]
    fn visits_subfolders_only_when_recursive() -> TestResult {
        let music = tempdir()?;
        let artist = music.path().join("Artist A");
        fs::create_dir_all(&artist)?;
        write_mp3(&artist.join("Song.mp3"), Some("67890"))?;
        let index = TrackIndex::default();

        assert!(index.scan(music.path(), &ids(&["67890"]), DISPLAY).is_empty());
        let found = index.scan(music.path(), &ids(&["67890"]), ScanOptions { recursive: true, ..DISPLAY });
        assert_eq!(found.get("67890"), Some(&artist.join("Song.mp3")));
        Ok(())
    }

    #[test]
    fn display_scan_does_not_read_an_unknown_online_only_file() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        assert!(scan_as_online_only(&TrackIndex::default(), music.path(), &["1"], DISPLAY).is_empty());
        Ok(())
    }

    #[test]
    fn download_scan_reads_an_unknown_online_only_file() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        assert!(scan_as_online_only(&TrackIndex::default(), music.path(), &["1"], DOWNLOAD).contains_key("1"));
        Ok(())
    }

    #[test]
    fn cancelled_scan_reads_no_further_file() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        write_mp3(&music.path().join("b.mp3"), Some("2"))?;
        let index = TrackIndex::default();
        let cancelled_after_one_file = || !index.lock().is_empty();

        let found = index.scan_with(music.path(), &ids(&["1", "2"]), DOWNLOAD, |_| true, cancelled_after_one_file);

        assert_eq!(found.len(), 1);
        assert_eq!(index.lock().len(), 1);
        Ok(())
    }

    #[test]
    fn download_scan_reads_no_online_only_file_once_every_track_is_found() -> TestResult {
        let music = music_dir_with("b.mp3", "1")?;
        let local_size = fs::metadata(music.path().join("b.mp3"))?.len();
        for name in ["a.mp3", "c.mp3"] {
            write_mp3(&music.path().join(name), Some("unrelated"))?;
        }
        let index = TrackIndex::default();

        let found = index.scan_with(music.path(), &ids(&["1"]), DOWNLOAD, |metadata| metadata.len() != local_size, || false);

        assert_eq!(found, HashMap::from([("1".to_string(), music.path().join("b.mp3"))]));
        assert_eq!(index.lock().len(), 1);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_does_not_wait_for_the_file_being_read() -> TestResult {
        let music = tempdir()?;
        let pipe = music.path().join("a.mp3");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status()?.success());
        let (cancel, cancel_rx) = watch::channel(false);
        let scan = tokio::spawn(Arc::new(TrackIndex::default()).scan_off_thread(music.path().to_path_buf(), ids(&["1"]), DOWNLOAD, cancel_rx));
        let stalled_read = tokio::task::spawn_blocking(move || fs::File::options().write(true).open(pipe)).await??;

        cancel.send(true)?;
        let found = tokio::time::timeout(std::time::Duration::from_secs(5), scan).await;
        drop(stalled_read);

        assert!(found???.is_empty());
        Ok(())
    }

    #[test]
    fn recognises_an_online_only_file_read_by_an_earlier_scan() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        let index = TrackIndex::default();
        index.scan(music.path(), &ids(&["other"]), DISPLAY);
        assert!(scan_as_online_only(&index, music.path(), &["1"], DISPLAY).contains_key("1"));
        Ok(())
    }

    #[test]
    fn recognises_an_online_only_file_when_the_cloud_drops_subseconds() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        let file = fs::File::options().write(true).open(music.path().join("a.mp3"))?;
        let whole_second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_784_572_192);
        file.set_modified(whole_second + std::time::Duration::from_millis(640))?;
        let index = TrackIndex::default();
        index.scan(music.path(), &ids(&["1"]), DISPLAY);

        file.set_modified(whole_second)?;

        assert!(scan_as_online_only(&index, music.path(), &["1"], DISPLAY).contains_key("1"));
        Ok(())
    }

    #[test]
    fn reads_a_modified_file_again() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        let index = TrackIndex::default();
        index.scan(music.path(), &ids(&["1"]), DISPLAY);

        write_mp3(&music.path().join("a.mp3"), Some("22222"))?;

        let found = index.scan(music.path(), &ids(&["1", "22222"]), DISPLAY);
        assert_eq!(found.into_keys().collect::<Vec<_>>(), ids(&["22222"]));
        Ok(())
    }

    #[test]
    fn remembers_tracks_after_a_restart() -> TestResult {
        let data = tempdir()?;
        let music = music_dir_with("a.mp3", "1")?;
        TrackIndex::load(data.path()).scan(music.path(), &ids(&["1"]), DISPLAY);

        let restarted = TrackIndex::load(data.path());

        assert!(scan_as_online_only(&restarted, music.path(), &["1"], DISPLAY).contains_key("1"));
        Ok(())
    }

    #[test]
    fn forgets_deleted_files_of_the_scanned_folder_only() -> TestResult {
        let data = tempdir()?;
        let music = music_dir_with("a.mp3", "1")?;
        let other = music_dir_with("b.mp3", "2")?;
        let index = TrackIndex::load(data.path());
        index.scan(music.path(), &ids(&["1"]), DISPLAY);
        index.scan(other.path(), &ids(&["2"]), DISPLAY);

        fs::remove_file(music.path().join("a.mp3"))?;
        index.scan(music.path(), &ids(&["1"]), DISPLAY);

        let saved = fs::read_to_string(data.path().join(INDEX_FILE_NAME))?;
        assert!(!saved.contains("a.mp3"), "{saved}");
        assert!(saved.contains("b.mp3"), "{saved}");
        Ok(())
    }

    #[test]
    fn recursive_scan_forgets_files_deleted_from_subfolders() -> TestResult {
        let data = tempdir()?;
        let music = music_dir_with("a.mp3", "1")?;
        let artist = music.path().join("Artist A");
        fs::create_dir_all(&artist)?;
        write_mp3(&artist.join("b.mp3"), Some("2"))?;
        let recursive = ScanOptions { recursive: true, ..DISPLAY };
        let index = TrackIndex::load(data.path());
        index.scan(music.path(), &ids(&["1", "2"]), recursive);

        fs::remove_file(artist.join("b.mp3"))?;
        index.scan(music.path(), &ids(&["1", "2"]), recursive);

        let saved = fs::read_to_string(data.path().join(INDEX_FILE_NAME))?;
        assert!(saved.contains("a.mp3"), "{saved}");
        assert!(!saved.contains("b.mp3"), "{saved}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn remembers_a_file_that_could_not_be_listed_for_a_while() -> TestResult {
        let music = music_dir_with("a.mp3", "1")?;
        let elsewhere = tempdir()?;
        let (song, moved) = (music.path().join("a.mp3"), elsewhere.path().join("a.mp3"));
        let index = TrackIndex::default();
        index.scan(music.path(), &ids(&["1"]), DISPLAY);

        fs::rename(&song, &moved)?;
        std::os::unix::fs::symlink(&song, &song)?;
        assert!(index.scan(music.path(), &ids(&["1"]), DISPLAY).is_empty());
        fs::remove_file(&song)?;
        fs::rename(&moved, &song)?;

        assert!(scan_as_online_only(&index, music.path(), &["1"], DISPLAY).contains_key("1"));
        Ok(())
    }

    #[test]
    fn remembers_the_files_of_a_folder_that_was_unreachable_for_a_while() -> TestResult {
        let root = tempdir()?;
        let (music, unmounted) = (root.path().join("music"), root.path().join("unmounted"));
        fs::create_dir(&music)?;
        write_mp3(&music.join("a.mp3"), Some("1"))?;
        let index = TrackIndex::default();
        index.scan(&music, &ids(&["1"]), DISPLAY);

        fs::rename(&music, &unmounted)?;
        assert!(index.scan(&music, &ids(&["1"]), DISPLAY).is_empty());
        fs::rename(&unmounted, &music)?;

        assert!(scan_as_online_only(&index, &music, &["1"], DISPLAY).contains_key("1"));
        Ok(())
    }

    #[test]
    fn does_not_remember_a_file_whose_tag_could_not_be_read() -> TestResult {
        let music = tempdir()?;
        let unsupported_tag_version = [b'I', b'D', b'3', 9, 0, 0, 0, 0, 0, 0];
        fs::write(music.path().join("a.mp3"), unsupported_tag_version)?;
        let index = TrackIndex::default();

        assert!(index.scan(music.path(), &ids(&["1"]), DISPLAY).is_empty());

        assert!(index.lock().is_empty());
        Ok(())
    }

    #[test]
    fn starts_empty_from_a_corrupt_index() -> TestResult {
        let data = tempdir()?;
        fs::write(data.path().join(INDEX_FILE_NAME), "{not json")?;
        let music = music_dir_with("a.mp3", "1")?;
        assert!(TrackIndex::load(data.path()).scan(music.path(), &ids(&["1"]), DISPLAY).contains_key("1"));
        Ok(())
    }
}
