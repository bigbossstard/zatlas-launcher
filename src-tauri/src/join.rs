//! Joining a server: subscribe to its mods through Steam and wait for the downloads, link each mod's folder under
//! `<DayZ>\!zatlas`, and start DayZ straight into the server, the same way DZSA Launcher does:
//!
//! `DayZ_BE.exe 0 1 1 -exe DayZ_x64.exe "-mod=<links>" -connect=<ip>:<game port>:<query port>`
//!
//! A join to a full server can wait for a free slot first. A join runs on its own thread and reports its progress to
//! the window as `join` events.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use steamworks::ItemState;
use tauri::{AppHandle, Emitter, Manager, UserAttentionType};

use crate::a2s::{self, Slots};
use crate::api::{self, ModRef};
use crate::dayz::{self, BE_EXE, GAME_EXE};
use crate::mods;
use crate::settings::Settings;
use crate::steam::{InstallInfo, Item, Request as SteamRequest, Steam};

/// How often the downloads are checked.
const TICK: Duration = Duration::from_millis(500);
/// A download that Steam hasn't started after this long is asked for again.
const ASK_AGAIN: Duration = Duration::from_secs(15);
/// How often a full server is asked for its player count while a join waits for a free slot.
const ROOM_CHECK: Duration = Duration::from_secs(5);
/// The folder inside DayZ's folder that holds the links to the mods.
pub const LINKS: &str = "!zatlas";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    /// the server's IP and game port
    pub id: String,
    pub password: Option<String>,
    /// close DayZ first if it's running
    pub close_running: bool,
    /// when the server is full, wait for a free slot before starting DayZ
    #[serde(default)]
    pub wait_for_room: bool,
}

/// A join's progress, as the window gets it.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub id: String,
    pub name: String,
    /// "mods", "waiting" (for a free slot), "starting", "started", "failed" or "cancelled"
    pub phase: &'static str,
    /// why it failed
    pub message: Option<String>,
    pub mods: Vec<ModProgress>,
    /// while waiting: the server's players and slots, or none when it didn't answer
    pub slots: Option<Slots>,
}

#[derive(Serialize, Clone)]
pub struct ModProgress {
    pub id: u64,
    pub name: String,
    /// "ready", "subscribing", "waiting", "downloading", "verifying", or "repairing".
    pub state: &'static str,
    /// bytes downloaded, and in all
    pub done: u64,
    pub total: u64,
}

/// Why a join stopped before DayZ started.
enum Stop {
    Cancelled,
    Failed(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Stop {
        Stop::Failed(e)
    }
}

impl From<&str> for Stop {
    fn from(e: &str) -> Stop {
        Stop::Failed(e.to_string())
    }
}

/// The join that is running, if any: only one runs at a time.
#[derive(Default)]
pub struct Joins {
    busy: AtomicBool,
    cancel: AtomicBool,
}

/// A reservation shared by joins and destructive Workshop operations.
pub struct OperationGuard(Arc<Joins>);

impl Drop for OperationGuard {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

impl Joins {
    pub fn try_reserve(self: &Arc<Self>) -> Option<OperationGuard> {
        (!self.busy.swap(true, Ordering::SeqCst)).then(|| OperationGuard(self.clone()))
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Starts a join on its own thread. Fails at once when another join or Workshop operation is running.
    pub fn start(
        self: &Arc<Self>,
        app: AppHandle,
        steam: Arc<Steam>,
        settings: Settings,
        req: Request,
    ) -> Result<(), String> {
        let activity = self
            .try_reserve()
            .ok_or("Another join or Workshop operation is still running.")?;
        self.cancel.store(false, Ordering::SeqCst);
        let joins = self.clone();
        thread::spawn(move || {
            let _activity = activity;
            let mut p = Progress {
                id: req.id.clone(),
                name: req.id.clone(),
                phase: "mods",
                message: None,
                mods: vec![],
                slots: None,
            };
            let result = panic::catch_unwind(AssertUnwindSafe(|| {
                run(&app, &steam, &settings, &req, &joins.cancel, &mut p)
            }))
            .unwrap_or_else(|_| {
                Err(Stop::Failed(
                    "Something went wrong in Zatlas during the join. Try again.".into(),
                ))
            });
            match result {
                Ok(()) => p.phase = "started",
                Err(Stop::Cancelled) => p.phase = "cancelled",
                Err(Stop::Failed(e)) => {
                    p.phase = "failed";
                    p.message = Some(e);
                }
            }
            emit(&app, &p);
        });
        Ok(())
    }
}

fn emit(app: &AppHandle, p: &Progress) {
    let _ = app.emit("join", p);
}

fn run(
    app: &AppHandle,
    steam: &Arc<Steam>,
    settings: &Settings,
    req: &Request,
    cancel: &AtomicBool,
    p: &mut Progress,
) -> Result<(), Stop> {
    let detail = api::detail(&req.id)?;
    let server = &detail.server;
    p.name = server.name.clone();
    let query_port = server
        .query_port
        .ok_or("zatlas.app doesn't know this server's query port yet.")?;
    let dayz_dir = dayz::dayz_dir().ok_or("DayZ isn't installed (Steam's library has no DayZ_x64.exe).")?;

    // DZSA's live query API provides the current client Workshop IDs. zatlas.app's
    // catalogue is useful for display names, but it can be stale or incomplete.
    let mut live_mods = api::dayzsa_mods(&server.ip, query_port)?;
    if live_mods.is_empty() && (server.modded || !detail.mods.is_empty()) {
        return Err(Stop::Failed(format!(
            "DZSA returned an empty live mod list, but Zatlas' catalogue lists {} mods. The sources disagree, so DayZ was not started.",
            detail.mods.len()
        )));
    }

    let catalogue: HashMap<u64, String> = detail
        .mods
        .iter()
        .map(|item| (item.id, item.name.clone()))
        .collect();
    let live_ids: HashSet<u64> = live_mods.iter().map(|item| item.id).collect();
    let catalogue_ids: HashSet<u64> = catalogue.keys().copied().collect();
    if live_ids != catalogue_ids {
        p.message = Some(format!(
            "The live DZSA list contains {} mods; Zatlas' catalogue contains {}. The live DZSA list will be used.",
            live_mods.len(),
            detail.mods.len()
        ));
    }

    // Fill display names from the cached catalogue or Steam's public metadata.
    let missing_names: Vec<u64> = live_mods
        .iter()
        .filter(|item| item.name == format!("Workshop item {}", item.id) && !catalogue.contains_key(&item.id))
        .map(|item| item.id)
        .collect();
    let workshop_names = api::workshop(&missing_names).unwrap_or_default();
    for item in &mut live_mods {
        if item.name == format!("Workshop item {}", item.id) {
            if let Some(name) = catalogue.get(&item.id) {
                item.name = name.clone();
            } else if let Some(workshop) = workshop_names.get(&item.id) {
                item.name = workshop.title.clone();
            }
        }
    }

    p.mods = live_mods
        .iter()
        .map(|item| ModProgress {
            id: item.id,
            name: item.name.clone(),
            state: "waiting",
            done: 0,
            total: 0,
        })
        .collect();
    emit(app, p);

    let mods: Vec<&ModRef> = live_mods.iter().collect();
    let mut links = Vec::new();
    if !mods.is_empty() {
        let _hold = steam.hold();
        download(app, steam, &mods, cancel, p)?;

        let incomplete = verify_mods(app, steam, &dayz_dir, &mods, cancel, p)?;
        if !incomplete.is_empty() {
            // Repair only the affected Workshop IDs. Unsubscribe/remove is deliberately used here:
            // DownloadItem alone may consider a damaged local folder current and leave it untouched.
            if dayz::game_in_use() {
                if !req.close_running {
                    return Err(Stop::Failed(
                        "Some Workshop files are incomplete, but DayZ or BattlEye is still running. Close both and join again so Zatlas can repair those mods safely.".into(),
                    ));
                }
                dayz::close_game();
                let deadline = Instant::now() + Duration::from_secs(15);
                while dayz::game_in_use() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(250));
                }
                if dayz::game_in_use() {
                    return Err(Stop::Failed(
                        "DayZ or BattlEye is still running. Zatlas left the Workshop files untouched; close both and join again.".into(),
                    ));
                }
            }

            let repair_ids: Vec<u64> = incomplete.iter().map(|(id, _)| *id).collect();
            for item in &mut p.mods {
                if repair_ids.contains(&item.id) {
                    item.state = "repairing";
                    item.done = 0;
                    item.total = 0;
                }
            }
            p.message = Some(format!(
                "Found {} incomplete mod(s). Zatlas is safely reinstalling only those Workshop items.",
                incomplete.len()
            ));
            emit(app, p);

            let removed = mods::unsubscribe_and_remove(steam, &repair_ids)?;
            let failed: Vec<String> = removed
                .outcomes
                .iter()
                .filter(|item| item.status != "removed" && item.status != "already_absent")
                .map(|item| format!("{} ({}): {}", item.name, item.id, item.detail))
                .collect();
            if !failed.is_empty() {
                return Err(Stop::Failed(format!(
                    "Zatlas found incomplete Workshop content but could not safely reset it:\n{}",
                    failed.join("\n")
                )));
            }

            download(app, steam, &mods, cancel, p)?;
            let still_incomplete = verify_mods(app, steam, &dayz_dir, &mods, cancel, p)?;
            if !still_incomplete.is_empty() {
                return Err(Stop::Failed(format!(
                    "Steam redownloaded the affected mods, but the installed files still fail verification:\n{}",
                    still_incomplete
                        .iter()
                        .map(|(id, reason)| format!("Workshop {id}: {reason}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                )));
            }
        }

        // Every live server Workshop ID must be subscribed, current, and verified before links are created.
        links = link(steam, &dayz_dir, &mods)?;
    }

    if req.wait_for_room {
        wait_for_room(app, &server.ip, query_port, cancel, p)?;
    }

    p.phase = "starting";
    p.message = None;
    emit(app, p);
    let address = format!("{}:{}:{query_port}", server.ip, server.game_port);
    start_dayz(&dayz_dir, settings, req, &links, &address)?;
    crate::launch::watch(app.clone(), req.id.clone(), server.name.clone());
    Ok(())
}

/// Steam is ready only when the user is subscribed, the item is installed and current,
/// and any explicit DownloadItem request has delivered its completion callback.
fn is_ready(item: &Item) -> bool {
    let state = item.state();
    state.contains(ItemState::SUBSCRIBED | ItemState::INSTALLED)
        && !state.intersects(ItemState::NEEDS_UPDATE | ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING)
        && !item.download_pending
        && item.download_error.is_none()
}

/// Subscribes to every item in the live server list, then waits for Steam to finish all downloads.
fn download(
    app: &AppHandle,
    steam: &Steam,
    mods: &[&ModRef],
    cancel: &AtomicBool,
    p: &mut Progress,
) -> Result<(), Stop> {
    let ids: Vec<u64> = mods.iter().map(|item| item.id).collect();
    let items = || -> Result<Vec<Item>, String> {
        let result: Vec<Item> = steam.call(&SteamRequest::Items { ids: ids.clone() })?;
        if result.len() != ids.len() {
            return Err(format!(
                "Steam returned state for {} of {} required Workshop items.",
                result.len(),
                ids.len()
            ));
        }
        Ok(result)
    };
    let cancelled = || cancel.load(Ordering::SeqCst);

    // Explicitly subscribe to every required ID; an installed-but-unsubscribed folder is not enough.
    let mut subscription_requested: HashMap<u64, Instant> = HashMap::new();
    for (item, state) in mods.iter().zip(items()?) {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        if !state.state().contains(ItemState::SUBSCRIBED) {
            if let Some(progress) = p.mods.iter_mut().find(|progress| progress.id == item.id) {
                progress.state = "subscribing";
            }
            emit(app, p);
            steam
                .call::<()>(&SteamRequest::Subscribe { id: item.id })
                .map_err(|error| {
                    format!("Steam could not subscribe to {} ({}): {error}", item.name, item.id)
                })?;
            subscription_requested.insert(item.id, Instant::now());
        }
    }

    let download_deadline = Instant::now() + Duration::from_secs(60 * 60);
    let mut asked: HashMap<u64, Instant> = HashMap::new();
    loop {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        if Instant::now() >= download_deadline {
            let pending = mods
                .iter()
                .filter(|item| {
                    p.mods
                        .iter()
                        .find(|progress| progress.id == item.id)
                        .is_some_and(|progress| progress.state != "ready")
                })
                .map(|item| format!("{} ({})", item.name, item.id))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(Stop::Failed(format!(
                "Steam did not finish the required Workshop downloads within 60 minutes: {pending}. Check Steam's Downloads page and try again."
            )));
        }

        let mut all_ready = true;
        for (item, state_info) in mods.iter().zip(items()?) {
            let Some(progress) = p.mods.iter_mut().find(|progress| progress.id == item.id) else {
                return Err(Stop::Failed(format!(
                    "The progress list lost required Workshop item {}. Nothing was launched.",
                    item.id
                )));
            };
            let state = state_info.state();

            if let Some(error) = state_info.download_error.as_deref() {
                return Err(Stop::Failed(format!(
                    "Steam failed to download {} (Workshop {}): {error}",
                    item.name, item.id
                )));
            }

            if !state.contains(ItemState::SUBSCRIBED) {
                all_ready = false;
                let since = subscription_requested.get(&item.id).copied().unwrap_or_else(Instant::now);
                if since.elapsed() > Duration::from_secs(60) {
                    return Err(Stop::Failed(format!(
                        "Steam did not confirm the subscription to {} (Workshop {}).",
                        item.name, item.id
                    )));
                }
                progress.state = "subscribing";
                continue;
            }

            if is_ready(&state_info) {
                progress.state = "ready";
                progress.done = progress.total;
                continue;
            }
            all_ready = false;

            // Do not issue duplicate requests while a download or its DownloadItemResult callback is pending.
            let active = state_info.download_pending
                || state.intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING);
            let should_ask = match asked.get(&item.id) {
                None => !active,
                Some(at) => !active && at.elapsed() > ASK_AGAIN,
            };
            if should_ask {
                let started: bool = steam.call(&SteamRequest::Download { id: item.id })?;
                if !started {
                    return Err(Stop::Failed(format!(
                        "Steam refused to start the download for {} (Workshop {}). Check that Steam is online and signed in.",
                        item.name, item.id
                    )));
                }
                asked.insert(item.id, Instant::now());
            }

            if state_info.total > 0 {
                (progress.done, progress.total) = (state_info.done, state_info.total);
            }
            progress.state = if state_info.download_pending {
                "verifying"
            } else if state.contains(ItemState::DOWNLOADING) {
                "downloading"
            } else {
                "waiting"
            };
        }
        emit(app, p);
        if all_ready {
            return Ok(());
        }
        thread::sleep(TICK);
    }
}

#[derive(Default)]
struct ContentStats {
    bytes: u64,
    files: u64,
    pbos: u64,
    empty_pbos: u64,
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Recursively totals the actual regular files in a Workshop item. Links/junctions are rejected.
fn scan_content_dir(path: &Path) -> Result<ContentStats, String> {
    fn visit(path: &Path, stats: &mut ContentStats) -> Result<(), String> {
        let entries = fs::read_dir(path)
            .map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let entry_path = entry.path();
            let metadata = fs::symlink_metadata(&entry_path)
                .map_err(|error| format!("Cannot inspect {}: {error}", entry_path.display()))?;
            if is_reparse_point(&metadata) {
                return Err(format!(
                    "Workshop content contains a symbolic link or junction: {}",
                    entry_path.display()
                ));
            }
            if metadata.is_dir() {
                visit(&entry_path, stats)?;
            } else if metadata.is_file() {
                stats.bytes = stats.bytes.checked_add(metadata.len())
                    .ok_or("Workshop content size overflowed.")?;
                stats.files = stats.files.saturating_add(1);
                if entry_path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("pbo")) {
                    stats.pbos = stats.pbos.saturating_add(1);
                    if metadata.len() == 0 {
                        stats.empty_pbos = stats.empty_pbos.saturating_add(1);
                    }
                }
            } else {
                return Err(format!(
                    "Workshop content contains an unexpected file type: {}",
                    entry_path.display()
                ));
            }
        }
        Ok(())
    }

    let mut stats = ContentStats::default();
    visit(path, &mut stats)?;
    Ok(stats)
}

fn same_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy().eq_ignore_ascii_case(&right.to_string_lossy())
}

fn workshop_content_root(dayz_dir: &Path) -> Result<PathBuf, String> {
    let steamapps = dayz_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("Couldn't resolve the Steam library containing DayZ.")?;
    Ok(steamapps.join("workshop").join("content").join("221100"))
}

/// Checks Steam's live state, GetItemInstallInfo, the local appworkshop manifest and every file
/// in each item directory. A missing or mismatched file set is queued for an exact-ID reinstall.
fn verify_mods(
    app: &AppHandle,
    steam: &Steam,
    dayz_dir: &Path,
    mods: &[&ModRef],
    cancel: &AtomicBool,
    p: &mut Progress,
) -> Result<Vec<(u64, String)>, Stop> {
    let root = workshop_content_root(dayz_dir)?;
    match fs::symlink_metadata(&root) {
        Ok(metadata) if is_reparse_point(&metadata) || !metadata.is_dir() => {
            return Err(Stop::Failed(format!(
                "The DayZ Workshop content path is not a normal directory: {}",
                root.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&root).map_err(|create_error| {
                format!("Couldn't create the missing DayZ Workshop content directory {}: {create_error}", root.display())
            })?;
        }
        Err(error) => {
            return Err(Stop::Failed(format!(
                "Couldn't inspect the DayZ Workshop directory {}: {error}",
                root.display()
            )));
        }
    }
    let canonical_root = root.canonicalize()
        .map_err(|error| format!("Couldn't resolve the DayZ Workshop content directory: {error}"))?;
    let manifest_sizes = mods::installed_manifest_sizes(dayz_dir)?;

    let mut incomplete = Vec::new();
    for item in mods {
        if cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        if let Some(progress) = p.mods.iter_mut().find(|progress| progress.id == item.id) {
            progress.state = "verifying";
        }
        emit(app, p);

        let states: Vec<Item> = steam.call(&SteamRequest::Items { ids: vec![item.id] })?;
        if states.len() != 1 {
            return Err(Stop::Failed(format!(
                "Steam did not return a verifiable state for {} (Workshop {}).",
                item.name, item.id
            )));
        }
        let state = &states[0];
        let mut reason = if !is_ready(state) {
            Some("Steam does not report this item as subscribed, installed and current.".to_string())
        } else {
            None
        };

        if reason.is_none() {
            let install: Option<InstallInfo> = steam.call(&SteamRequest::Folder { id: item.id })?;
            match install {
                None => reason = Some("Steam has no installed-content record for this item.".into()),
                Some(info) => {
                    let installed_path = PathBuf::from(&info.folder);
                    match fs::symlink_metadata(&installed_path) {
                        Err(error) => {
                            reason = Some(format!("Steam's install folder is missing or unreadable: {error}"));
                        }
                        Ok(metadata) if is_reparse_point(&metadata) || !metadata.is_dir() => {
                            reason = Some("Steam's install path is not a normal directory.".into());
                        }
                        Ok(_) => {
                            let canonical_install = installed_path.canonicalize()
                                .map_err(|error| format!("Couldn't resolve Steam's installed folder: {error}"))?;
                            let expected_dir = canonical_root.join(item.id.to_string());
                            let canonical_expected = match expected_dir.canonicalize() {
                                Ok(path) => Some(path),
                                Err(error) => {
                                    reason = Some(format!("The expected Workshop folder is missing: {error}"));
                                    None
                                }
                            };
                            if reason.is_none() {
                                if let Some(expected) = canonical_expected {
                                    if !same_path(&canonical_install, &expected) {
                                        reason = Some(format!(
                                            "Steam points to {}, not the expected DayZ Workshop folder {}.",
                                            canonical_install.display(),
                                            expected.display()
                                        ));
                                    }
                                }
                            }

                            if reason.is_none() {
                                match scan_content_dir(&canonical_install) {
                                    Err(error) => reason = Some(error),
                                    Ok(stats) => {
                                        let manifest_size = manifest_sizes.get(&item.id).copied();
                                        if stats.files == 0 {
                                            reason = Some("The Workshop folder contains no files.".into());
                                        } else if stats.pbos == 0 {
                                            reason = Some("No PBO files were found in the Workshop folder.".into());
                                        } else if stats.empty_pbos > 0 {
                                            reason = Some(format!("{} PBO file(s) are empty.", stats.empty_pbos));
                                        } else if info.size_on_disk == 0 || stats.bytes != info.size_on_disk {
                                            reason = Some(format!(
                                                "File-size mismatch: disk scan {} bytes, Steam reports {} bytes.",
                                                stats.bytes, info.size_on_disk
                                            ));
                                        } else if manifest_size != Some(info.size_on_disk) {
                                            reason = Some(format!(
                                                "Steam manifest size {:?} does not match GetItemInstallInfo size {} bytes.",
                                                manifest_size, info.size_on_disk
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let Some(reason) = reason {
            incomplete.push((item.id, reason));
            if let Some(progress) = p.mods.iter_mut().find(|progress| progress.id == item.id) {
                progress.state = "repairing";
            }
        } else if let Some(progress) = p.mods.iter_mut().find(|progress| progress.id == item.id) {
            progress.state = "ready";
            progress.done = progress.total;
        }
        emit(app, p);
    }
    Ok(incomplete)
}

/// Waits until the server has a free slot, asking it for its player count every few seconds, then flashes the app in
/// the taskbar. A server that doesn't answer is asked again.
fn wait_for_room(
    app: &AppHandle,
    ip: &str,
    query_port: u16,
    cancel: &AtomicBool,
    p: &mut Progress,
) -> Result<(), Stop> {
    p.phase = "waiting";
    loop {
        p.slots = a2s::slots(ip, query_port);
        emit(app, p);
        if p.slots.is_some_and(|s| s.free()) {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.request_user_attention(Some(UserAttentionType::Informational));
            }
            return Ok(());
        }
        // short naps, so Cancel stops the wait at once
        let asked = Instant::now();
        while asked.elapsed() < ROOM_CHECK {
            if cancel.load(Ordering::SeqCst) {
                return Err(Stop::Cancelled);
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Links each mod's Steam folder as `<DayZ>\!zatlas\@<mod name>` and returns the links, for `-mod=`. The link names are
/// also written to a record, so the Mods tab can still tell which mod a log meant after a link is gone.
fn link(steam: &Steam, dayz_dir: &Path, mods: &[&ModRef]) -> Result<Vec<String>, String> {
    let folder = dayz_dir.join(LINKS);
    fs::create_dir_all(&folder).map_err(|e| format!("Couldn't make {}: {e}", folder.display()))?;
    let mut record = mods::read_links_record(dayz_dir);
    let mut taken = HashSet::new();
    let mut links = Vec::new();
    for m in mods {
        let target: Option<InstallInfo> = steam.call(&SteamRequest::Folder { id: m.id })?;
        let target = target.ok_or_else(|| format!("Steam gave no folder for {}", m.name))?;
        let target = target.folder;
        // two mods with the same name: the second one's id goes into its name
        let mut name = link_name(&m.name, m.id);
        if !taken.insert(name.to_lowercase()) {
            name = format!("{name} {}", m.id);
        }
        let link = folder.join(format!("@{name}"));
        relink(&link, Path::new(&target))?;
        links.push(link.display().to_string());
        record.insert(name.to_lowercase(), m.id);
    }
    mods::write_links_record(dayz_dir, &record);
    Ok(links)
}

/// A mod's link name: its name with only letters, digits, spaces, `-` and `_` kept (60 characters at most), or its
/// Workshop id when nothing is left.
pub fn link_name(name: &str, id: u64) -> String {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " -_".contains(*c))
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        id.to_string()
    } else {
        clean.chars().take(60).collect::<String>().trim_end().to_string()
    }
}

/// Points the junction `link` at `target`. An older junction there is replaced (removing a junction leaves what it
/// points at alone); anything else in the way stops the join.
fn relink(link: &Path, target: &Path) -> Result<(), String> {
    if fs::symlink_metadata(link).is_ok() {
        if !junction::exists(link).unwrap_or(false) {
            return Err(format!("{} is in the way (not a link Zatlas made)", link.display()));
        }
        fs::remove_dir(link).map_err(|e| format!("Couldn't replace {}: {e}", link.display()))?;
    }
    junction::create(target, link).map_err(|e| format!("Couldn't link {}: {e}", link.display()))
}

/// Starts DayZ through BattlEye, straight into the server at `address` (IP, game port and query port).
fn start_dayz(
    dayz_dir: &Path,
    settings: &Settings,
    req: &Request,
    links: &[String],
    address: &str,
) -> Result<(), String> {
    let status = dayz::StatusReader::default().read();
    // Without Steam, DayZ restarts itself through Steam and seems to do nothing.
    if !status.steam_running || !status.steam_signed_in {
        return Err("Steam isn't running or isn't signed in. Start Steam and join again.".into());
    }
    if status.dayz_started.is_some() {
        if !req.close_running {
            return Err("DayZ is already running. Close it and join again.".into());
        }
        dayz::close_game();
        thread::sleep(Duration::from_secs(3));
    }
    // `0 1 1 -exe <game>` are BattlEye's own arguments, as DZSA Launcher passes them; the rest go to the game.
    let mut args: Vec<String> = ["0", "1", "1", "-exe", GAME_EXE].map(String::from).into();
    if !links.is_empty() {
        args.push(format!("-mod={}", links.join(";")));
    }
    if let Some(pw) = req.password.as_deref().filter(|pw| !pw.is_empty()) {
        args.push(format!("-password={pw}"));
    }
    if !settings.name.trim().is_empty() {
        args.push(format!("-name={}", settings.name.trim()));
    }
    args.extend(settings.params.split_whitespace().map(String::from));
    args.push(format!("-connect={address}"));
    Command::new(dayz_dir.join(BE_EXE))
        .args(&args)
        .current_dir(dayz_dir)
        .spawn()
        .map_err(|e| format!("Couldn't start DayZ: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{link_name, scan_content_dir};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir(label: &str) -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("zatlas-{label}-{}-{nonce}", std::process::id()))
    }

    #[test]
    fn link_names() {
        assert_eq!(link_name("DayZ-Expansion-Core", 1), "DayZ-Expansion-Core");
        assert_eq!(link_name("SkyZ - Skybox Overhaul!", 1), "SkyZ - Skybox Overhaul");
        assert_eq!(link_name("★★", 42), "42");
        assert_eq!(link_name(&format!("{} b", "a".repeat(59)), 1), "a".repeat(59));
    }

    #[test]
    fn scans_nested_workshop_files_and_counts_pbos() {
        let root = test_dir("scan");
        fs::create_dir_all(root.join("addons")).unwrap();
        fs::write(root.join("addons/core.pbo"), b"valid-pbo-data").unwrap();
        fs::write(root.join("mod.cpp"), b"name=Test").unwrap();

        let stats = scan_content_dir(&root).unwrap();
        assert_eq!(stats.files, 2);
        assert_eq!(stats.pbos, 1);
        assert_eq!(stats.empty_pbos, 0);
        assert_eq!(stats.bytes, 23);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn detects_empty_pbo_files() {
        let root = test_dir("empty-pbo");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("broken.pbo"), b"").unwrap();

        let stats = scan_content_dir(&root).unwrap();
        assert_eq!(stats.pbos, 1);
        assert_eq!(stats.empty_pbos, 1);
        assert_eq!(stats.bytes, 0);

        fs::remove_dir_all(root).unwrap();
    }
}
