use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use notify::{
    event::{ModifyKind, RenameMode},
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use webp_guard_core::logger::BoundedLogger;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

use crate::encoder::{convert_and_replace_file, PostCommitDeleteError};

const EVENT_DEBOUNCE: Duration = Duration::from_millis(350);
const LOCK_WAIT_MAX: Duration = Duration::from_secs(10);
const LOCK_WAIT_INITIAL: Duration = Duration::from_millis(25);
const LOCK_WAIT_CAP: Duration = Duration::from_millis(200);

const IGNORED_EXTENSIONS: &[&str] = &[
    "webp",
    "tmp",
    "temp",
    "crdownload",
    "part",
    "partial",
    "opdownload",
    "download",
    "webpguard-tmp",
];

/// Stable file identity key used to recognize pre-existing and paused-era files
/// across in-folder renames and moves.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FileIdKey {
    VolumeIndex { volume: u64, index: u64 },
    Canonical(PathBuf),
}

#[cfg(windows)]
struct OwnedHandle(HANDLE);

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open Win32 handle owned exclusively by this wrapper.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn open_metadata_handle(path: &Path) -> anyhow::Result<OwnedHandle> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        anyhow::bail!("path contains interior NUL byte: {}", path.display());
    }
    wide.push(0);

    // Request `0` desired access so metadata queries avoid sharing conflicts with active writers.
    // SAFETY: `wide` is NUL-terminated UTF-16 and lives for the duration of `CreateFileW`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .with_context(|| format!("CreateFileW failed for {}", path.display()))?;

    if handle.is_invalid() {
        anyhow::bail!("CreateFileW returned invalid handle for {}", path.display());
    }
    Ok(OwnedHandle(handle))
}

/// Returns the NTFS/ReFS volume + file index identity (or POSIX `dev` + `ino`) for `path`,
/// falling back to a canonicalized path if unavailable.
pub fn file_id_for_path(path: &Path) -> anyhow::Result<FileIdKey> {
    #[cfg(windows)]
    if let Ok(handle) = open_metadata_handle(path) {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle.0` is a valid open handle and `info` is an initialized out-struct.
        let ok = unsafe { GetFileInformationByHandle(handle.0, &mut info) }.is_ok();
        if ok && (info.nFileIndexHigh != 0 || info.nFileIndexLow != 0) {
            let index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
            return Ok(FileIdKey::VolumeIndex {
                volume: u64::from(info.dwVolumeSerialNumber),
                index,
            });
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            return Ok(FileIdKey::VolumeIndex {
                volume: meta.dev(),
                index: meta.ino(),
            });
        }
    }

    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("failed to canonicalize {}", path.display()))?;
    Ok(FileIdKey::Canonical(canonical))
}

/// Returns `true` if `path`'s final filename indicates a WebP output, temp/partial
/// download, hidden/dotfile, WebPGuard staging temp, or Windows metadata file.
pub fn should_ignore_path(path: &Path) -> bool {
    let Some(name_os) = path.file_name() else {
        return true;
    };
    let name = name_os.to_string_lossy();
    should_ignore_name(&name)
}

fn should_ignore_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.starts_with("~$") {
        return true;
    }

    let lower = name.to_ascii_lowercase();
    if lower.contains(".webpguard-tmp") || lower == "thumbs.db" || lower == "desktop.ini" {
        return true;
    }

    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            let ext_lower = ext.to_ascii_lowercase();
            IGNORED_EXTENSIONS.contains(&ext_lower.as_str())
        })
}

fn should_ignore_under_root(root: &Path, path: &Path) -> bool {
    if should_ignore_path(path) {
        return true;
    }
    // Check relative components below `root` so hidden subtrees (like `.git/`) and
    // symlinks/junctions are skipped without matching dot-prefixed temp ancestors (e.g. `Temp\.tmpXYZ`).
    if let Ok(rel) = path.strip_prefix(root) {
        let mut cur = root.to_path_buf();
        for component in rel.components() {
            if let Component::Normal(seg) = component {
                if should_ignore_name(&seg.to_string_lossy()) {
                    return true;
                }
                cur.push(seg);
                if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_eligible_files(root: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if std::fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink()) {
        return files;
    }
    let mut dirs = vec![root.to_path_buf()];

    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if should_ignore_path(&path) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // Skip symlinks/junctions so directory walks cannot escape `root` or cycle.
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if recursive {
                    dirs.push(path);
                }
            } else if ft.is_file() {
                files.push(path);
            }
        }
    }

    files
}

/// Set of file IDs present when watching started or resumed, preventing conversion
/// of pre-existing and paused-era files even if renamed or moved inside the folder.
#[derive(Debug, Default)]
pub struct BaselineIndex {
    ids: HashSet<FileIdKey>,
}

impl BaselineIndex {
    /// Scans `root` (respecting `recursive` and ignore rules) without reading file contents.
    pub fn from_dir(root: &Path, recursive: bool) -> Self {
        let mut index = Self::default();
        index.refresh(root, recursive);
        index
    }

    /// Returns `true` if `id` belongs to a known pre-existing or paused-era file.
    pub fn contains_id(&self, id: &FileIdKey) -> bool {
        self.ids.contains(id)
    }

    pub(crate) fn insert_id(&mut self, id: FileIdKey) {
        self.ids.insert(id);
    }

    /// Rebuilds the baseline snapshot from `root` while ignoring ineligible files/subtrees.
    pub fn refresh(&mut self, root: &Path, recursive: bool) {
        self.ids.clear();
        for path in collect_eligible_files(root, recursive) {
            if let Ok(id) = file_id_for_path(&path) {
                self.ids.insert(id);
            }
        }
    }
}

enum WaitOutcome {
    Ready,
    TimedOut,
    Aborted,
}

fn wait_until_readable_interruptible<F>(
    path: &Path,
    max_wait: Duration,
    mut should_abort: F,
) -> WaitOutcome
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + max_wait;
    let mut delay = LOCK_WAIT_INITIAL;

    loop {
        if should_abort() {
            return WaitOutcome::Aborted;
        }

        #[cfg(windows)]
        let open_res = OpenOptions::new().read(true).share_mode(0).open(path);
        #[cfg(not(windows))]
        let open_res = OpenOptions::new().read(true).open(path);

        match open_res {
            Ok(file) => {
                if let Ok(meta) = file.metadata() {
                    if meta.is_file() && meta.len() > 0 {
                        #[cfg(not(windows))]
                        {
                            let len1 = meta.len();
                            std::thread::sleep(Duration::from_millis(30));
                            if std::fs::metadata(path).map(|m| m.len() == len1).unwrap_or(false) {
                                return WaitOutcome::Ready;
                            }
                        }
                        #[cfg(windows)]
                        return WaitOutcome::Ready;
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return WaitOutcome::TimedOut;
            }
            Err(_) => {}
        }

        let now = Instant::now();
        if now >= deadline {
            return WaitOutcome::TimedOut;
        }

        let sleep_for = delay.min(deadline - now);
        std::thread::sleep(sleep_for);
        delay = (delay * 2).min(LOCK_WAIT_CAP);
    }
}

/// Polls `path` with exponential backoff up to `max_wait` until an exclusive
/// `share_mode(0)` read-open succeeds and the file is a non-empty regular file.
#[cfg(test)]
pub fn wait_until_readable(path: &Path, max_wait: Duration) -> bool {
    matches!(
        wait_until_readable_interruptible(path, max_wait, || false),
        WaitOutcome::Ready
    )
}

enum ControlMsg {
    SetPaused {
        paused: bool,
        ack: mpsc::SyncSender<()>,
    },
    SetFolder {
        folder: PathBuf,
        recursive: bool,
        reply: mpsc::SyncSender<anyhow::Result<()>>,
    },
    Stop,
}

enum WorkerInput {
    Notify {
        gen: u64,
        res: notify::Result<Event>,
    },
    Control(ControlMsg),
}

struct WorkerState {
    folder: PathBuf,
    quality: f32,
    recursive: bool,
    watch_gen: u64,
    watcher: Option<RecommendedWatcher>,
    paused: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    folder_epoch: Arc<AtomicU64>,
    baseline: Arc<Mutex<BaselineIndex>>,
    logger: Arc<BoundedLogger>,
    pending_debounce: HashMap<PathBuf, Instant>,
    deferred_controls: VecDeque<ControlMsg>,
    tx: mpsc::Sender<WorkerInput>,
}

impl WorkerState {
    fn drain_stale_notifications(
        &mut self,
        rx: &mpsc::Receiver<WorkerInput>,
        exclude_gen: Option<u64>,
    ) -> Vec<(u64, notify::Result<Event>)> {
        let mut retained = Vec::new();
        while let Ok(item) = rx.try_recv() {
            match item {
                WorkerInput::Notify { gen, res } => {
                    if exclude_gen == Some(gen) {
                        retained.push((gen, res));
                    }
                }
                WorkerInput::Control(ctrl) => self.deferred_controls.push_back(ctrl),
            }
        }
        retained
    }

    fn handle_control(&mut self, msg: ControlMsg, rx: &mpsc::Receiver<WorkerInput>) -> bool {
        match msg {
            ControlMsg::SetPaused { paused, ack } => {
                if paused {
                    self.paused.store(true, Ordering::SeqCst);
                    self.pending_debounce.clear();
                    let _ = self.drain_stale_notifications(rx, None);
                } else {
                    // Drain stale pause-era events and refresh baseline before clearing `paused`
                    // so files added during pause are never converted even if renamed later.
                    let _ = self.drain_stale_notifications(rx, None);
                    {
                        let mut baseline = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
                        baseline.refresh(&self.folder, self.recursive);
                    }
                    self.pending_debounce.clear();
                    self.paused.store(false, Ordering::SeqCst);
                }
                let _ = ack.send(());
                true
            }
            ControlMsg::SetFolder {
                folder,
                recursive,
                reply,
            } => {
                let result = self.switch_folder(folder, recursive, rx);
                let _ = reply.send(result);
                true
            }
            ControlMsg::Stop => {
                self.stop_requested.store(true, Ordering::SeqCst);
                self.pending_debounce.clear();
                self.watcher = None;
                false
            }
        }
    }

    fn switch_folder(
        &mut self,
        new_folder: PathBuf,
        recursive: bool,
        rx: &mpsc::Receiver<WorkerInput>,
    ) -> anyhow::Result<()> {
        self.switch_folder_with(new_folder, recursive, rx, create_watcher)
    }

    fn switch_folder_with<F>(
        &mut self,
        new_folder: PathBuf,
        recursive: bool,
        rx: &mpsc::Receiver<WorkerInput>,
        watcher_factory: F,
    ) -> anyhow::Result<()>
    where
        F: FnOnce(&Path, bool, u64, mpsc::Sender<WorkerInput>) -> anyhow::Result<RecommendedWatcher>,
    {
        if !new_folder.is_dir() {
            anyhow::bail!(
                "watch folder does not exist or is not a directory: {}",
                new_folder.display()
            );
        }

        // Compute the new baseline and start the replacement OS watch BEFORE touching
        // any live state, so a watch failure leaves the previous folder fully intact.
        let next_gen = self.watch_gen.wrapping_add(1);
        let new_baseline = BaselineIndex::from_dir(&new_folder, recursive);
        let new_watcher = watcher_factory(&new_folder, recursive, next_gen, self.tx.clone())?;

        self.watcher = None;
        self.pending_debounce.clear();
        self.watch_gen = next_gen;
        let retained_notifies = self.drain_stale_notifications(rx, Some(next_gen));
        {
            let mut baseline = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            *baseline = new_baseline;
        }
        self.folder = new_folder;
        self.recursive = recursive;
        self.watcher = Some(new_watcher);
        for (gen, res) in retained_notifies {
            self.handle_notify(gen, res);
        }
        Ok(())
    }

    fn handle_notify(&mut self, gen: u64, res: notify::Result<Event>) {
        self.handle_notify_with(gen, res, |path| {
            let meta = std::fs::symlink_metadata(path).ok()?;
            let ft = meta.file_type();
            Some((ft.is_symlink(), ft.is_dir(), ft.is_file()))
        });
    }

    fn handle_notify_with<S>(&mut self, gen: u64, res: notify::Result<Event>, mut stat_fn: S)
    where
        S: FnMut(&Path) -> Option<(bool, bool, bool)>,
    {
        if gen != self.watch_gen || self.paused.load(Ordering::Acquire) {
            return;
        }

        let event = match res {
            Ok(ev) => ev,
            Err(err) => {
                self.logger
                    .log("WARN", &format!("file watcher reported error: {err}"));
                return;
            }
        };

        let is_dir_walk_event = matches!(
            event.kind,
            EventKind::Create(_)
                | EventKind::Modify(ModifyKind::Name(
                    RenameMode::To | RenameMode::Any | RenameMode::Both
                ))
        );

        let target_paths: Vec<&PathBuf> = match event.kind {
            // `notify 7` on Windows maps FILE_ACTION_MODIFIED exclusively to ModifyKind::Any.
            EventKind::Create(_) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) => {
                event.paths.iter().collect()
            }
            EventKind::Modify(ModifyKind::Name(rename_mode)) => match rename_mode {
                RenameMode::From => return,
                RenameMode::Both => event.paths.last().into_iter().collect(),
                RenameMode::To | RenameMode::Any | RenameMode::Other => {
                    event.paths.iter().collect()
                }
            },
            _ => return,
        };

        let deadline = Instant::now() + EVENT_DEBOUNCE;
        for path in target_paths {
            if should_ignore_under_root(&self.folder, path) {
                continue;
            }
            let Some((is_symlink, is_dir, is_file)) = stat_fn(path) else {
                continue;
            };
            if is_symlink {
                continue;
            }
            if is_dir {
                if is_dir_walk_event && path != &self.folder {
                    self.enqueue_moved_directory(path, deadline);
                }
                continue;
            }
            if !is_file || (!self.recursive && path.parent() != Some(self.folder.as_path())) {
                continue;
            }
            self.pending_debounce.insert(path.clone(), deadline);
        }
    }

    fn enqueue_moved_directory(&mut self, dir: &Path, deadline: Instant) {
        if !self.recursive && dir != self.folder.as_path() {
            // Non-recursive watches only convert direct children of the watched root.
            return;
        }
        let discovered = collect_eligible_files(dir, self.recursive);
        let baseline = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
        for file_path in discovered {
            if should_ignore_under_root(&self.folder, &file_path) {
                continue;
            }
            if let Ok(id) = file_id_for_path(&file_path) {
                if baseline.contains_id(&id) {
                    continue;
                }
            }
            self.pending_debounce.insert(file_path, deadline);
        }
    }

    fn is_in_baseline(&self, path: &Path) -> bool {
        let Ok(id) = file_id_for_path(path) else {
            return false;
        };
        self.baseline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_id(&id)
    }

    fn process_path(&self, path: &Path) {
        self.process_path_with(path, convert_and_replace_file);
    }

    fn process_path_with<F>(&self, path: &Path, converter: F)
    where
        F: FnOnce(&Path, f32) -> anyhow::Result<crate::encoder::ConversionOutcome>,
    {
        if self.paused.load(Ordering::Acquire) || self.stop_requested.load(Ordering::Acquire) {
            return;
        }
        if !self.recursive && path.parent() != Some(self.folder.as_path()) {
            return;
        }
        if should_ignore_under_root(&self.folder, path) {
            return;
        }

        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            return;
        }
        if self.is_in_baseline(path) {
            return;
        }

        let epoch_at_start = self.folder_epoch.load(Ordering::Acquire);
        match wait_until_readable_interruptible(path, LOCK_WAIT_MAX, || {
            self.paused.load(Ordering::Acquire)
                || self.stop_requested.load(Ordering::Acquire)
                || self.folder_epoch.load(Ordering::Acquire) != epoch_at_start
        }) {
            WaitOutcome::Ready => {}
            WaitOutcome::Aborted => return,
            WaitOutcome::TimedOut => {
                self.logger.log(
                    "WARN",
                    &format!("timed out waiting for lock release on {}", path.display()),
                );
                return;
            }
        }

        if self.paused.load(Ordering::Acquire)
            || self.stop_requested.load(Ordering::Acquire)
            || self.folder_epoch.load(Ordering::Acquire) != epoch_at_start
            || self.is_in_baseline(path)
        {
            return;
        }

        match converter(path, self.quality) {
            Ok(outcome) => {
                let outs: Vec<String> = outcome
                    .outputs
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                self.logger.log(
                    "INFO",
                    &format!(
                        "converted {} ({} bytes) -> [{}] ({} bytes)",
                        path.display(),
                        outcome.source_bytes,
                        outs.join(", "),
                        outcome.output_bytes
                    ),
                );
            }
            Err(err) => {
                if let Some(post_err) = err.downcast_ref::<PostCommitDeleteError>() {
                    if let Ok(id) = file_id_for_path(path) {
                        self.baseline
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert_id(id);
                    }
                    let outs: Vec<String> = post_err
                        .outputs
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect();
                    self.logger.log(
                        "WARN",
                        &format!(
                            "committed WebP output(s) [{}] for {}, but failed to delete source (recorded in baseline to prevent duplicates): {}",
                            outs.join(", "),
                            path.display(),
                            post_err.source_error
                        ),
                    );
                } else {
                    self.logger.log(
                        "WARN",
                        &format!("skipped/failed conversion for {}: {err:#}", path.display()),
                    );
                }
            }
        }
    }

    fn next_due_path(&mut self) -> Option<PathBuf> {
        let now = Instant::now();
        let next = self
            .pending_debounce
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .min_by_key(|(_, deadline)| *deadline)
            .map(|(path, _)| path.clone());
        if let Some(ref path) = next {
            self.pending_debounce.remove(path);
        }
        next
    }

    fn next_wait_duration(&self) -> Option<Duration> {
        let earliest = self.pending_debounce.values().min().copied()?;
        Some(earliest.saturating_duration_since(Instant::now()))
    }

    fn flush_deferred_controls(&mut self, rx: &mpsc::Receiver<WorkerInput>) -> bool {
        while let Some(ctrl) = self.deferred_controls.pop_front() {
            if !self.handle_control(ctrl, rx) {
                return false;
            }
        }
        true
    }

    fn dispatch_input(&mut self, input: WorkerInput, rx: &mpsc::Receiver<WorkerInput>) -> bool {
        match input {
            WorkerInput::Control(ctrl) => {
                if !self.handle_control(ctrl, rx) {
                    return false;
                }
            }
            WorkerInput::Notify { gen, res } => self.handle_notify(gen, res),
        }
        self.flush_deferred_controls(rx)
    }

    fn run(mut self, rx: mpsc::Receiver<WorkerInput>) {
        loop {
            if !self.flush_deferred_controls(&rx) {
                return;
            }

            while let Ok(input) = rx.try_recv() {
                if !self.dispatch_input(input, &rx) {
                    return;
                }
            }

            if let Some(path) = self.next_due_path() {
                self.process_path(&path);
                continue;
            }

            let input = match self.next_wait_duration() {
                Some(wait) => match rx.recv_timeout(wait) {
                    Ok(item) => item,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(item) => item,
                    Err(mpsc::RecvError) => break,
                },
            };

            if !self.dispatch_input(input, &rx) {
                return;
            }
        }
    }
}

fn create_watcher(
    folder: &Path,
    recursive: bool,
    watch_gen: u64,
    tx: mpsc::Sender<WorkerInput>,
) -> anyhow::Result<RecommendedWatcher> {
    let mut watcher = RecommendedWatcher::new(
        move |res| {
            let _ = tx.send(WorkerInput::Notify {
                gen: watch_gen,
                res,
            });
        },
        Config::default(),
    )
    .context("failed to initialize filesystem watcher")?;

    let mode = if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    watcher
        .watch(folder, mode)
        .with_context(|| format!("failed to watch directory {}", folder.display()))?;
    Ok(watcher)
}

/// Manages background folder monitoring, File-ID baseline protection, debounced
/// conversion, pause/resume isolation, and clean shutdown.
pub struct WatcherController {
    paused: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    folder_epoch: Arc<AtomicU64>,
    tx: mpsc::Sender<WorkerInput>,
    worker: Option<JoinHandle<()>>,
}

impl WatcherController {
    /// Captures the pre-existing `BaselineIndex`, starts watching `folder`, and
    /// spawns the single sequential worker thread.
    pub fn start(
        folder: PathBuf,
        quality: f32,
        recursive: bool,
        paused: bool,
        logger: Arc<BoundedLogger>,
    ) -> anyhow::Result<Self> {
        if !quality.is_finite() || !(0.0..=100.0).contains(&quality) {
            anyhow::bail!("WebP quality must be finite and within 0.0..=100.0, got {quality}");
        }
        if !folder.is_dir() {
            anyhow::bail!(
                "watch folder does not exist or is not a directory: {}",
                folder.display()
            );
        }

        let baseline = Arc::new(Mutex::new(BaselineIndex::from_dir(&folder, recursive)));
        let paused_flag = Arc::new(AtomicBool::new(paused));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let folder_epoch = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let watch_gen = 1u64;
        let watcher = create_watcher(&folder, recursive, watch_gen, tx.clone())?;

        let state = WorkerState {
            folder,
            quality,
            recursive,
            watch_gen,
            watcher: Some(watcher),
            paused: Arc::clone(&paused_flag),
            stop_requested: Arc::clone(&stop_flag),
            folder_epoch: Arc::clone(&folder_epoch),
            baseline,
            logger,
            pending_debounce: HashMap::new(),
            deferred_controls: VecDeque::new(),
            tx: tx.clone(),
        };

        let worker = std::thread::Builder::new()
            .name("webp-guard-watcher".to_string())
            .spawn(move || state.run(rx))
            .context("failed to spawn watcher worker thread")?;

        Ok(Self {
            paused: paused_flag,
            stop_requested: stop_flag,
            folder_epoch,
            tx,
            worker: Some(worker),
        })
    }

    /// Toggles pause state synchronously with the worker thread. Resuming refreshes
    /// the `BaselineIndex` and drains queued events so paused-era files stay untouched.
    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.paused.store(true, Ordering::SeqCst);
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(WorkerInput::Control(ControlMsg::SetPaused {
                paused,
                ack: ack_tx,
            }))
            .is_ok()
        {
            let _ = ack_rx.recv();
        }
    }

    /// Returns whether monitoring is currently paused.
    #[cfg(test)]
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Switches the watched folder synchronously, rebuilding the `BaselineIndex`
    /// and replacing the OS directory watch handle.
    pub fn set_folder(&self, folder: PathBuf, recursive: bool) -> anyhow::Result<()> {
        if !folder.is_dir() {
            anyhow::bail!(
                "watch folder does not exist or is not a directory: {}",
                folder.display()
            );
        }
        self.folder_epoch.fetch_add(1, Ordering::SeqCst);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WorkerInput::Control(ControlMsg::SetFolder {
                folder,
                recursive,
                reply: reply_tx,
            }))
            .map_err(|_| anyhow::anyhow!("watcher worker thread is no longer running"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("watcher worker stopped while switching folder"))?
    }

    /// Stops the watcher and joins the background worker thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop_requested.store(true, Ordering::SeqCst);
        let _ = self.tx.send(WorkerInput::Control(ControlMsg::Stop));
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WatcherController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::fs::OpenOptions;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Instant;
    use tempfile::TempDir;

    fn write_test_png(path: &Path) {
        let img = RgbaImage::from_pixel(16, 16, Rgba([40, 120, 220, 255]));
        DynamicImage::ImageRgba8(img)
            .save_with_format(path, ImageFormat::Png)
            .expect("write test png");
    }

    fn wait_for<F>(timeout: Duration, mut pred: F) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        pred()
    }

    fn test_logger(dir: &Path) -> Arc<BoundedLogger> {
        Arc::new(BoundedLogger::new(dir.join("watcher-test.log"), 64 * 1024))
    }

    #[test]
    fn test_should_ignore_path_filters_webp_temp_and_system_files() {
        for ignored in [
            "photo.webp",
            "PHOTO.WEBP",
            "scratch.tmp",
            "download.crdownload",
            "file.part",
            "~$photo.png",
            ".hidden.jpg",
            "desktop.ini",
            "Thumbs.db",
            ".x.webpguard-tmp",
            ".x.webpguard-tmp.0",
        ] {
            assert!(
                should_ignore_path(Path::new(ignored)),
                "expected {ignored} to be ignored"
            );
        }

        for eligible in ["product.jpg", "pic.HEIC", "banner.svg"] {
            assert!(
                !should_ignore_path(Path::new(eligible)),
                "expected {eligible} NOT to be ignored"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn test_wait_until_readable_waits_for_exclusive_lock_release_and_times_out() {
        let dir = TempDir::new().expect("temp dir");
        let path_a = dir.path().join("locked_a.png");
        write_test_png(&path_a);

        // Subcase A: exclusive share_mode(0) released after 150ms.
        let file_a = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path_a)
            .expect("open exclusive A");
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(file_a);
        });
        assert!(
            wait_until_readable(&path_a, Duration::from_secs(2)),
            "expected wait_until_readable to succeed after lock release"
        );
        handle.join().expect("join lock release thread");

        // Subcase B: exclusive lock held past timeout.
        let path_b = dir.path().join("locked_b.png");
        write_test_png(&path_b);
        let _file_b = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path_b)
            .expect("open exclusive B");
        assert!(
            !wait_until_readable(&path_b, Duration::from_millis(250)),
            "expected wait_until_readable to time out when lock stays held"
        );
    }

    #[test]
    fn test_preexisting_files_ignored_even_when_renamed_or_moved_internally() {
        let dir = TempDir::new().expect("temp dir");
        let old_path = dir.path().join("old.png");
        let renamed_path = dir.path().join("renamed.png");
        write_test_png(&old_path);

        let watcher = WatcherController::start(
            dir.path().to_path_buf(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(dir.path()),
        )
        .expect("start watcher");

        std::thread::sleep(Duration::from_millis(200));
        std::fs::rename(&old_path, &renamed_path).expect("rename pre-existing file");
        std::thread::sleep(Duration::from_millis(900));

        assert!(
            renamed_path.exists(),
            "renamed pre-existing file must remain untouched"
        );
        assert!(
            !dir.path().join("old.webp").exists(),
            "old.webp must not be created"
        );
        assert!(
            !dir.path().join("renamed.webp").exists(),
            "renamed.webp must not be created"
        );

        watcher.stop();
    }

    #[test]
    fn test_newly_saved_and_moved_in_folder_files_converted_while_temp_rename_works() {
        let root = TempDir::new().expect("temp root");
        let watch_dir = root.path().join("watched");
        let outside_sub = root.path().join("outside").join("sub");
        std::fs::create_dir_all(&watch_dir).expect("create watch_dir");
        std::fs::create_dir_all(&outside_sub).expect("create outside/sub");

        let watcher = WatcherController::start(
            watch_dir.clone(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(root.path()),
        )
        .expect("start watcher");

        // 1. Direct new PNG
        let new_png = watch_dir.join("new.png");
        write_test_png(&new_png);
        assert!(
            wait_for(Duration::from_secs(5), || {
                watch_dir.join("new.webp").exists() && !new_png.exists()
            }),
            "expected new.png to convert to new.webp and be deleted"
        );

        // 2. Ignored temp download renamed to .png
        let dl_tmp = watch_dir.join("dl.crdownload");
        let dl_png = watch_dir.join("dl.png");
        write_test_png(&dl_tmp);
        std::thread::sleep(Duration::from_millis(200));
        std::fs::rename(&dl_tmp, &dl_png).expect("rename crdownload to png");
        assert!(
            wait_for(Duration::from_secs(5), || {
                watch_dir.join("dl.webp").exists() && !dl_png.exists()
            }),
            "expected dl.png to convert to dl.webp after rename and be deleted"
        );

        // 3. External folder moved into watched folder
        let batch_png = outside_sub.join("batch.png");
        write_test_png(&batch_png);
        let moved_sub = watch_dir.join("sub");
        std::fs::rename(&outside_sub, &moved_sub).expect("move outside/sub into watched");
        assert!(
            wait_for(Duration::from_secs(5), || {
                moved_sub.join("batch.webp").exists() && !moved_sub.join("batch.png").exists()
            }),
            "expected moved folder batch.png to convert to batch.webp and be deleted"
        );

        watcher.stop();
    }

    #[test]
    fn test_pause_ignores_files_forever_even_after_resume_and_rename() {
        let dir = TempDir::new().expect("temp dir");
        let watcher = WatcherController::start(
            dir.path().to_path_buf(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(dir.path()),
        )
        .expect("start watcher");

        watcher.set_paused(true);
        assert!(watcher.is_paused());

        let paused_png = dir.path().join("paused_pic.png");
        write_test_png(&paused_png);
        std::thread::sleep(Duration::from_millis(600));

        watcher.set_paused(false);
        assert!(!watcher.is_paused());
        std::thread::sleep(Duration::from_millis(300));

        let renamed_paused = dir.path().join("paused_pic_renamed.png");
        std::fs::rename(&paused_png, &renamed_paused).expect("rename paused file");
        std::thread::sleep(Duration::from_millis(900));

        assert!(
            renamed_paused.exists(),
            "paused_pic_renamed.png must remain untouched"
        );
        assert!(
            !dir.path().join("paused_pic.webp").exists(),
            "paused_pic.webp must not be created"
        );
        assert!(
            !dir.path().join("paused_pic_renamed.webp").exists(),
            "paused_pic_renamed.webp must not be created"
        );

        watcher.stop();
    }

    #[cfg(windows)]
    #[test]
    fn test_file_id_survives_rename_and_succeeds_under_exclusive_lock() {
        let dir = TempDir::new().expect("temp dir");
        let path_a = dir.path().join("alpha.png");
        let path_b = dir.path().join("beta.png");
        write_test_png(&path_a);

        let locked = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path_a)
            .expect("open exclusive");
        let id_while_locked = file_id_for_path(&path_a).expect("file_id while locked");
        assert!(
            matches!(id_while_locked, FileIdKey::VolumeIndex { .. }),
            "expected VolumeIndex even when exclusively locked, got {id_while_locked:?}"
        );
        drop(locked);

        std::fs::rename(&path_a, &path_b).expect("rename file");
        let id_after_rename = file_id_for_path(&path_b).expect("file_id after rename");
        assert_eq!(id_while_locked, id_after_rename);
    }

    #[test]
    fn test_wait_until_readable_handles_zero_byte_file() {
        let dir = TempDir::new().expect("temp dir");
        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").expect("create empty file");
        assert!(
            !wait_until_readable(&empty, Duration::from_millis(120)),
            "0-byte file must time out as non-ready"
        );

        let delayed = dir.path().join("delayed.png");
        std::fs::write(&delayed, b"").expect("create delayed empty file");
        let delayed_clone = delayed.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            write_test_png(&delayed_clone);
        });
        assert!(
            wait_until_readable(&delayed, Duration::from_secs(2)),
            "file becoming non-empty within max_wait should become ready"
        );
        writer.join().expect("join writer");
    }

    #[test]
    fn test_set_folder_switches_baseline_and_rejects_missing_dir() {
        let root = TempDir::new().expect("temp root");
        let folder_a = root.path().join("a");
        let folder_b = root.path().join("b");
        std::fs::create_dir_all(&folder_a).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();

        let pre_b = folder_b.join("pre_in_b.png");
        write_test_png(&pre_b);

        let watcher = WatcherController::start(
            folder_a.clone(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(root.path()),
        )
        .expect("start watcher");

        watcher
            .set_folder(folder_b.clone(), true)
            .expect("switch to folder_b");

        let missing = root.path().join("does_not_exist");
        assert!(
            watcher.set_folder(missing, true).is_err(),
            "switching to nonexistent dir must return error"
        );

        let new_in_a = folder_a.join("ignored_in_old_a.png");
        write_test_png(&new_in_a);
        let new_in_b = folder_b.join("convert_in_b.png");
        write_test_png(&new_in_b);

        assert!(
            wait_for(Duration::from_secs(5), || {
                folder_b.join("convert_in_b.webp").exists() && !new_in_b.exists()
            }),
            "expected convert_in_b.png to convert in new folder"
        );
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            pre_b.exists() && !folder_b.join("pre_in_b.webp").exists(),
            "pre-existing file in new folder must stay untouched"
        );
        assert!(
            new_in_a.exists() && !folder_a.join("ignored_in_old_a.webp").exists(),
            "old folder must no longer be converted"
        );

        watcher.stop();
    }

    #[test]
    fn test_non_recursive_skips_nested_moved_folder_and_non_image_logs_warn() {
        let root = TempDir::new().expect("temp root");
        let watch_dir = root.path().join("watched");
        let outside_sub = root.path().join("outside").join("sub");
        std::fs::create_dir_all(&watch_dir).unwrap();
        std::fs::create_dir_all(&outside_sub).unwrap();

        let log_path = root.path().join("watcher-test.log");
        let logger = Arc::new(BoundedLogger::new(log_path.clone(), 64 * 1024));
        let watcher = WatcherController::start(
            watch_dir.clone(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            false,
            false,
            logger,
        )
        .expect("start non-recursive watcher");

        write_test_png(&outside_sub.join("nested.png"));
        let moved_sub = watch_dir.join("sub");
        std::fs::rename(&outside_sub, &moved_sub).expect("move sub into watched");

        let notes = watch_dir.join("notes.txt");
        std::fs::write(&notes, b"not an image").expect("write notes.txt");

        assert!(
            wait_for(Duration::from_secs(5), || {
                std::fs::read_to_string(&log_path)
                    .map(|s| s.contains("notes.txt"))
                    .unwrap_or(false)
            }),
            "expected failed non-image conversion to be logged"
        );
        assert!(notes.exists(), "non-image file must remain untouched");
        assert!(
            moved_sub.join("nested.png").exists() && !moved_sub.join("nested.webp").exists(),
            "non-recursive mode must not convert files in moved subfolder"
        );

        watcher.stop();
    }

    #[cfg(windows)]
    #[test]
    fn test_stop_interrupts_lock_wait_promptly() {
        let dir = TempDir::new().expect("temp dir");
        let watcher = WatcherController::start(
            dir.path().to_path_buf(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(dir.path()),
        )
        .expect("start watcher");

        let locked_path = dir.path().join("held.png");
        write_test_png(&locked_path);
        let _lock = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_path)
            .expect("lock held.png");

        // Wait past debounce so worker enters the 10s wait_until_readable loop.
        std::thread::sleep(Duration::from_millis(550));
        let start = Instant::now();
        watcher.stop();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "expected stop() to interrupt lock wait promptly, took {elapsed:?}"
        );
    }

    #[test]
    fn test_baseline_index_skips_ignored_subtrees_and_refreshes() {
        let dir = TempDir::new().expect("temp dir");
        let root_png = dir.path().join("root.png");
        let sub_dir = dir.path().join("sub");
        let hidden_dir = dir.path().join(".hidden");
        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::create_dir_all(&hidden_dir).unwrap();

        let sub_png = sub_dir.join("nested.png");
        let hidden_png = hidden_dir.join("secret.png");
        let ignored_webp = dir.path().join("existing.webp");
        write_test_png(&root_png);
        write_test_png(&sub_png);
        write_test_png(&hidden_png);
        std::fs::write(&ignored_webp, b"RIFF\x04\x00\x00\x00WEBP").unwrap();

        let root_id = file_id_for_path(&root_png).unwrap();
        let sub_id = file_id_for_path(&sub_png).unwrap();
        let hidden_id = file_id_for_path(&hidden_png).unwrap();
        let webp_id = file_id_for_path(&ignored_webp).unwrap();

        let non_rec = BaselineIndex::from_dir(dir.path(), false);
        assert!(non_rec.contains_id(&root_id));
        assert!(!non_rec.contains_id(&sub_id));
        assert!(!non_rec.contains_id(&hidden_id));
        assert!(!non_rec.contains_id(&webp_id));

        let mut rec = BaselineIndex::from_dir(dir.path(), true);
        assert!(rec.contains_id(&root_id));
        assert!(rec.contains_id(&sub_id));
        assert!(!rec.contains_id(&hidden_id));

        let added_png = dir.path().join("added.png");
        write_test_png(&added_png);
        let added_id = file_id_for_path(&added_png).unwrap();
        assert!(!rec.contains_id(&added_id));
        rec.refresh(dir.path(), true);
        assert!(rec.contains_id(&added_id));
    }

    #[test]
    fn test_modify_any_converts_file_overwritten_after_initial_create_failure() {
        let dir = TempDir::new().expect("temp dir");
        let log_path = dir.path().join("watcher-test.log");
        let logger = Arc::new(BoundedLogger::new(log_path.clone(), 64 * 1024));
        let watcher = WatcherController::start(
            dir.path().to_path_buf(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            logger,
        )
        .expect("start watcher");

        let rewrite_png = dir.path().join("rewrite.png");
        std::fs::write(&rewrite_png, b"not yet valid image").expect("write placeholder");
        assert!(
            wait_for(Duration::from_secs(5), || {
                std::fs::read_to_string(&log_path)
                    .map(|s| s.contains("rewrite.png"))
                    .unwrap_or(false)
            }),
            "expected initial invalid create to finish and log"
        );

        // Overwriting in place triggers FILE_ACTION_MODIFIED -> EventKind::Modify(ModifyKind::Any).
        write_test_png(&rewrite_png);
        assert!(
            wait_for(Duration::from_secs(5), || {
                dir.path().join("rewrite.webp").exists() && !rewrite_png.exists()
            }),
            "expected in-place modified PNG to convert to rewrite.webp and be deleted"
        );

        watcher.stop();
    }

    #[test]
    fn test_switch_folder_error_preserves_previous_watcher_and_baseline() {
        let root = TempDir::new().expect("temp root");
        let folder_a = root.path().join("a");
        let folder_b = root.path().join("b");
        std::fs::create_dir_all(&folder_a).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();

        let pre_a = folder_a.join("pre_a.png");
        write_test_png(&pre_a);
        let pre_a_id = file_id_for_path(&pre_a).unwrap();

        let (tx, rx) = mpsc::channel();
        let baseline = Arc::new(Mutex::new(BaselineIndex::from_dir(&folder_a, true)));
        let watcher_a = create_watcher(&folder_a, true, 1, tx.clone()).expect("watch folder_a");
        let mut state = WorkerState {
            folder: folder_a.clone(),
            quality: webp_guard_core::DEFAULT_WEBP_QUALITY,
            recursive: true,
            watch_gen: 1,
            watcher: Some(watcher_a),
            paused: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            folder_epoch: Arc::new(AtomicU64::new(0)),
            baseline: Arc::clone(&baseline),
            logger: test_logger(root.path()),
            pending_debounce: HashMap::from([(folder_a.join("queued.png"), Instant::now())]),
            deferred_controls: VecDeque::new(),
            tx,
        };

        let err = state
            .switch_folder_with(folder_b, true, &rx, |_, _, _, _| {
                anyhow::bail!("simulated watch failure")
            })
            .expect_err("expected switch_folder_with failure");
        assert!(err.to_string().contains("simulated watch failure"));
        assert_eq!(state.folder, folder_a);
        assert!(state.watcher.is_some());
        assert_eq!(state.watch_gen, 1);
        assert!(state.pending_debounce.contains_key(&folder_a.join("queued.png")));
        assert!(baseline.lock().unwrap().contains_id(&pre_a_id));

        // End-to-end check: failed set_folder keeps existing WatcherController functional.
        let controller = WatcherController::start(
            folder_a.clone(),
            webp_guard_core::DEFAULT_WEBP_QUALITY,
            true,
            false,
            test_logger(root.path()),
        )
        .expect("start controller");
        assert!(controller.set_folder(root.path().join("missing"), true).is_err());

        let pre_a_renamed = folder_a.join("pre_a_renamed.png");
        std::fs::rename(&pre_a, &pre_a_renamed).unwrap();
        let new_a = folder_a.join("after_err.png");
        write_test_png(&new_a);
        assert!(
            wait_for(Duration::from_secs(5), || {
                folder_a.join("after_err.webp").exists() && !new_a.exists()
            }),
            "expected previous folder watching to remain active after set_folder error"
        );
        assert!(pre_a_renamed.exists() && !folder_a.join("pre_a_renamed.webp").exists());
        controller.stop();
    }

    #[test]
    fn test_directory_junction_does_not_escape_watched_root() {
        let root = TempDir::new().expect("temp root");
        let watch_dir = root.path().join("watched");
        let outside_dir = root.path().join("outside_secret");
        let real_sub = watch_dir.join("real_sub");
        std::fs::create_dir_all(&watch_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::create_dir_all(&real_sub).unwrap();

        let secret_png = outside_dir.join("secret.png");
        write_test_png(&secret_png);
        let sub_png = real_sub.join("inside.png");
        write_test_png(&sub_png);

        // Verify handle_notify skips symlink/junction directories even if Create/Rename fires,
        // and does NOT re-walk real directories on Modify(ModifyKind::Any).
        let (tx, _rx) = mpsc::channel();
        let mut state = WorkerState {
            folder: watch_dir.clone(),
            quality: webp_guard_core::DEFAULT_WEBP_QUALITY,
            recursive: true,
            watch_gen: 1,
            watcher: None,
            paused: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            folder_epoch: Arc::new(AtomicU64::new(0)),
            baseline: Arc::new(Mutex::new(BaselineIndex::default())),
            logger: test_logger(root.path()),
            pending_debounce: HashMap::new(),
            deferred_controls: VecDeque::new(),
            tx,
        };

        let link_event = Event::new(EventKind::Create(notify::event::CreateKind::Folder))
            .add_path(outside_dir.clone());
        state.handle_notify_with(1, Ok(link_event), |_| Some((true, true, false)));
        assert!(
            state.pending_debounce.is_empty(),
            "symlink/junction directory must never enqueue target files"
        );

        let dir_modify_event = Event::new(EventKind::Modify(ModifyKind::Any))
            .add_path(real_sub.clone());
        state.handle_notify(1, Ok(dir_modify_event));
        assert!(
            state.pending_debounce.is_empty(),
            "Modify(ModifyKind::Any) on a directory must not re-walk subdirectories"
        );

        // Attempt live NTFS junction creation (unprivileged on normal Windows; blocked by sandbox token).
        let junction_path = watch_dir.join("escape_link");
        let output = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junction_path)
            .arg(&outside_dir)
            .output()
            .expect("invoke cmd mklink /J");
        if output.status.success() {
            assert!(
                collect_eligible_files(&junction_path, true).is_empty(),
                "collect_eligible_files must not traverse a directory junction"
            );
            let watcher = WatcherController::start(
                watch_dir.clone(),
                webp_guard_core::DEFAULT_WEBP_QUALITY,
                true,
                false,
                test_logger(root.path()),
            )
            .expect("start watcher");
            std::thread::sleep(Duration::from_millis(900));
            assert!(secret_png.exists());
            assert!(!outside_dir.join("secret.webp").exists());
            watcher.stop();
            let _ = std::fs::remove_dir(&junction_path);
        } else {
            eprintln!(
                "NOTE: live mklink /J skipped due to sandbox/privilege restriction: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }

    #[test]
    fn test_post_commit_delete_failure_records_baseline_and_prevents_duplicates() {
        let root = TempDir::new().expect("temp root");
        let watch_dir = root.path().join("watched");
        std::fs::create_dir_all(&watch_dir).unwrap();

        let log_path = root.path().join("watcher-test.log");
        let logger = Arc::new(BoundedLogger::new(log_path.clone(), 64 * 1024));
        let (tx, _rx) = mpsc::channel();
        let state = WorkerState {
            folder: watch_dir.clone(),
            quality: webp_guard_core::DEFAULT_WEBP_QUALITY,
            recursive: true,
            watch_gen: 1,
            watcher: None,
            paused: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            folder_epoch: Arc::new(AtomicU64::new(0)),
            baseline: Arc::new(Mutex::new(BaselineIndex::default())),
            logger,
            pending_debounce: HashMap::new(),
            deferred_controls: VecDeque::new(),
            tx,
        };

        let watched_ro = watch_dir.join("ro.png");
        write_test_png(&watched_ro);
        let committed_webp = watch_dir.join("ro.webp");

        state.process_path_with(&watched_ro, |_, _| {
            std::fs::write(&committed_webp, b"RIFF\x08\x00\x00\x00WEBPVP8 ").unwrap();
            Err(anyhow::Error::new(PostCommitDeleteError {
                outputs: vec![committed_webp.clone()],
                source_error: std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected delete failure",
                ),
            }))
        });

        assert!(committed_webp.exists());
        assert!(watched_ro.exists(), "source should still exist");
        let log_contents = std::fs::read_to_string(&log_path).unwrap();
        assert!(log_contents.contains("ro.webp") && log_contents.contains("WARN"));

        // Renaming the undeleted source must stay ignored because its FileId was recorded in baseline.
        let ro_renamed = watch_dir.join("ro_again.png");
        std::fs::rename(&watched_ro, &ro_renamed).expect("rename remaining source");
        let mut called_second_time = false;
        state.process_path_with(&ro_renamed, |_, _| {
            called_second_time = true;
            unreachable!("baseline-recorded file must not be re-converted")
        });
        assert!(!called_second_time);
        assert!(ro_renamed.exists());
    }

    #[test]
    fn test_switch_folder_preserves_early_next_gen_notifications() {
        let root = TempDir::new().expect("temp root");
        let folder_a = root.path().join("a");
        let folder_b = root.path().join("b");
        std::fs::create_dir_all(&folder_a).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();

        let old_a = folder_a.join("old_a.png");
        let early_b = folder_b.join("early_b.png");
        write_test_png(&old_a);

        let (tx, rx) = mpsc::channel();
        let watcher_a = create_watcher(&folder_a, true, 1, tx.clone()).expect("watch folder_a");
        let mut state = WorkerState {
            folder: folder_a.clone(),
            quality: webp_guard_core::DEFAULT_WEBP_QUALITY,
            recursive: true,
            watch_gen: 1,
            watcher: Some(watcher_a),
            paused: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            folder_epoch: Arc::new(AtomicU64::new(0)),
            baseline: Arc::new(Mutex::new(BaselineIndex::from_dir(&folder_a, true))),
            logger: test_logger(root.path()),
            pending_debounce: HashMap::new(),
            deferred_controls: VecDeque::new(),
            tx: tx.clone(),
        };

        // Queue a stale gen-1 notification before switching folders.
        let old_event = Event::new(EventKind::Create(notify::event::CreateKind::File))
            .add_path(old_a.clone());
        tx.send(WorkerInput::Notify {
            gen: 1,
            res: Ok(old_event),
        })
        .unwrap();

        let early_b_clone = early_b.clone();
        state
            .switch_folder_with(folder_b.clone(), true, &rx, |new_dir, rec, next_gen, wtx| {
                // Create a new file in folder_b and emit a gen-2 Notify BEFORE switch_folder_with drains rx.
                write_test_png(&early_b_clone);
                let new_event = Event::new(EventKind::Create(notify::event::CreateKind::File))
                    .add_path(early_b_clone);
                wtx.send(WorkerInput::Notify {
                    gen: next_gen,
                    res: Ok(new_event),
                })
                .unwrap();
                create_watcher(new_dir, rec, next_gen, wtx)
            })
            .expect("switch_folder_with succeeds");

        assert_eq!(state.watch_gen, 2);
        assert_eq!(state.folder, folder_b);
        assert!(
            !state.pending_debounce.contains_key(&old_a),
            "stale gen-1 notification must be discarded"
        );
        assert!(
            state.pending_debounce.contains_key(&early_b),
            "early next_gen notification emitted during switch_folder_with must NOT be dropped"
        );
    }

    #[test]
    fn test_drain_stale_notifications_respects_exclude_gen() {
        let root = TempDir::new().expect("temp root");
        let watch_dir = root.path().join("watched");
        std::fs::create_dir_all(&watch_dir).unwrap();

        let (tx, rx) = mpsc::channel();
        let mut state = WorkerState {
            folder: watch_dir.clone(),
            quality: webp_guard_core::DEFAULT_WEBP_QUALITY,
            recursive: true,
            watch_gen: 2,
            watcher: None,
            paused: Arc::new(AtomicBool::new(false)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            folder_epoch: Arc::new(AtomicU64::new(0)),
            baseline: Arc::new(Mutex::new(BaselineIndex::default())),
            logger: test_logger(root.path()),
            pending_debounce: HashMap::new(),
            deferred_controls: VecDeque::new(),
            tx: tx.clone(),
        };

        let p_old = watch_dir.join("old.png");
        let p_new = watch_dir.join("new.png");
        tx.send(WorkerInput::Notify {
            gen: 1,
            res: Ok(Event::new(EventKind::Create(notify::event::CreateKind::File)).add_path(p_old.clone())),
        })
        .unwrap();
        tx.send(WorkerInput::Control(ControlMsg::Stop)).unwrap();
        tx.send(WorkerInput::Notify {
            gen: 2,
            res: Ok(Event::new(EventKind::Create(notify::event::CreateKind::File)).add_path(p_new.clone())),
        })
        .unwrap();

        let retained = state.drain_stale_notifications(&rx, Some(2));
        assert_eq!(retained.len(), 1, "only gen-2 notification should be retained");
        assert_eq!(retained[0].0, 2);
        assert_eq!(
            retained[0].1.as_ref().unwrap().paths,
            vec![p_new.clone()],
            "retained notification path mismatch"
        );
        assert_eq!(
            state.deferred_controls.len(),
            1,
            "control messages must be preserved in deferred_controls"
        );

        // Passing None (used by pause/resume) must discard all Notify generations.
        tx.send(WorkerInput::Notify {
            gen: 2,
            res: Ok(Event::new(EventKind::Create(notify::event::CreateKind::File)).add_path(p_new)),
        })
        .unwrap();
        let none_retained = state.drain_stale_notifications(&rx, None);
        assert!(none_retained.is_empty(), "exclude_gen=None must drain all notifications");
    }
}
