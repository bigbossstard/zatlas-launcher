//! The Workshop mods on this PC, for the Mods tab and the server panel. They're read from Steam's own record of DayZ's
//! Workshop items (appworkshop_221100.acf) and the public Workshop API, so no Steam connection is needed. Updating and
//! unsubscribing go through the Steam helper (steam.rs).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use steamworks::ItemState;

use serde::Serialize;

use crate::{api, dayz, join, steam, vdf};

/// The app's record of its links, `@<name>` → Workshop id, kept in the links folder. DayZ's logs name a mod by its link
/// (`!zatlas\@<name>`), so this says which mod that was after the link itself is gone (unsubscribed, or removed by
/// another launcher).
const LINKS_RECORD: &str = "zatlas-links.json";

pub fn read_links_record(dayz: &Path) -> HashMap<String, u64> {
    fs::read_to_string(dayz.join(join::LINKS).join(LINKS_RECORD))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn write_links_record(dayz: &Path, record: &HashMap<String, u64>) {
    let _ = fs::write(
        dayz.join(join::LINKS).join(LINKS_RECORD),
        serde_json::to_string_pretty(record).unwrap(),
    );
}

/// What Steam's file on this PC says about a Workshop item.
struct LocalMod {
    /// on disk, in bytes
    size: u64,
    /// when the version on this PC was published (unix seconds)
    updated: u64,
    /// when the newest version was published, as far as Steam knows
    latest: u64,
    installed: bool,
    subscribed: bool,
}

/// Steam's record of DayZ's Workshop items: id → what it says. `WorkshopItemDetails` lists the subscribed items,
/// `WorkshopItemsInstalled` the downloaded ones.
fn local(dayz: &Path) -> HashMap<u64, LocalMod> {
    // <library>\steamapps\common\DayZ → <library>\steamapps\workshop
    let Some(dir) = dayz
        .parent()
        .and_then(Path::parent)
        .map(|steamapps| steamapps.join("workshop"))
    else {
        return HashMap::new();
    };
    let Ok(text) = fs::read_to_string(dir.join("appworkshop_221100.acf")) else {
        return HashMap::new();
    };
    let content = dir.join("content/221100");
    let acf = vdf::parse(&text);
    let Some(workshop) = acf.get("AppWorkshop") else {
        return HashMap::new();
    };
    let num = |item: &vdf::Vdf, key: &str| {
        item.get(key)
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let mut out: HashMap<u64, LocalMod> = HashMap::new();
    for (id, item) in workshop
        .get("WorkshopItemDetails")
        .map(|d| d.entries())
        .unwrap_or_default()
    {
        let Ok(id) = id.parse() else { continue };
        out.insert(
            id,
            LocalMod {
                size: 0,
                updated: num(item, "timeupdated"),
                latest: num(item, "latest_timeupdated"),
                installed: false,
                subscribed: num(item, "subscribedby") != 0,
            },
        );
    }
    for (id, item) in workshop
        .get("WorkshopItemsInstalled")
        .map(|d| d.entries())
        .unwrap_or_default()
    {
        let Ok(id) = id.parse::<u64>() else { continue };
        let entry = out.entry(id).or_insert(LocalMod {
            size: 0,
            updated: 0,
            latest: 0,
            installed: false,
            subscribed: false,
        });
        entry.size = num(item, "size");
        entry.updated = entry.updated.max(num(item, "timeupdated"));
        entry.installed = content.join(id.to_string()).is_dir();
    }
    out
}

/// Sizes recorded by Steam's appworkshop manifest for installed items.
/// Missing or malformed manifest data is an error, not evidence that every mod is corrupt.
pub fn installed_manifest_sizes(dayz: &Path) -> Result<HashMap<u64, u64>, String> {
    let workshop_dir = dayz
        .parent()
        .and_then(Path::parent)
        .map(|steamapps| steamapps.join("workshop"))
        .ok_or("Couldn't resolve the Steam Workshop directory.")?;
    let manifest = workshop_dir.join("appworkshop_221100.acf");
    let text = fs::read_to_string(&manifest)
        .map_err(|error| format!("Couldn't read Steam's Workshop manifest {}: {error}", manifest.display()))?;
    let acf = vdf::parse(&text);
    let workshop = acf
        .get("AppWorkshop")
        .ok_or("Steam's Workshop manifest has no AppWorkshop section; no mods were changed.")?;
    let mut sizes = HashMap::new();
    for (id, item) in workshop
        .get("WorkshopItemsInstalled")
        .map(|section| section.entries())
        .unwrap_or_default()
    {
        let Ok(id) = id.parse::<u64>() else { continue };
        let size = item
            .get("size")
            .and_then(|value| value.as_str())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if size > 0 {
            sizes.insert(id, size);
        }
    }
    Ok(sizes)
}

/// One of the server's Workshop mods that can be removed or must be kept during a server cleanup.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ServerCleanupMod {
    pub id: u64,
    pub name: String,
    pub size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCleanupPlan {
    pub server_name: String,
    pub server_mods: usize,
    /// Subscribed mods not referenced by another uncleaned server in Zatlas' local history.
    pub removable: Vec<ServerCleanupMod>,
    /// Subscribed mods also referenced by another uncleaned server in Zatlas' local history.
    pub shared: Vec<ServerCleanupMod>,
    /// Server entries that are not subscribed on this PC; these are left alone.
    pub not_subscribed: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCleanupFailure {
    pub id: u64,
    pub name: String,
    pub error: String,
    pub steam_subscribed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCleanupResult {
    pub removed: Vec<ServerCleanupMod>,
    pub kept_shared: Vec<ServerCleanupMod>,
    pub failed: Vec<ServerCleanupFailure>,
    pub verification: Vec<WorkshopRemovalOutcome>,
}


/// A file-removal result is successful only when Steam's live UGC state confirms the item is unsubscribed
/// and the exact numeric Workshop directory is verified absent on disk.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopRemovalOutcome {
    pub id: u64,
    pub name: String,
    /// removed | already_absent | still_subscribed | download_busy | game_running |
    /// unsubscribe_failed | verification_failed | unsafe_path | file_delete_failed
    pub status: String,
    pub path: String,
    pub size: u64,
    pub steam_subscribed: Option<bool>,
    pub steam_downloading: Option<bool>,
    pub folder_exists: bool,
    pub detail: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopRemovalBatch {
    pub outcomes: Vec<WorkshopRemovalOutcome>,
}

/// A server's mod, as far as this PC is concerned (the server panel and the join dialog).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModState {
    pub id: u64,
    pub title: Option<String>,
    /// the download size from the Workshop
    pub size: u64,
    pub installed: bool,
    pub subscribed: bool,
    /// installed, but the Workshop has a newer version
    pub outdated: bool,
    /// public on the Workshop (also true when the Workshop couldn't be reached); a join skips the others
    pub on_workshop: bool,
}

pub fn states(ids: &[u64]) -> Vec<ModState> {
    let local = dayz::dayz_dir().map(|d| local(&d)).unwrap_or_default();
    let workshop = api::workshop(ids).ok();
    ids.iter()
        .map(|id| {
            let installed = local.get(id).filter(|l| l.installed);
            let w = workshop.as_ref().and_then(|w| w.get(id));
            ModState {
                id: *id,
                title: w.map(|w| w.title.clone()),
                size: w.map_or(0, |w| w.size),
                installed: installed.is_some(),
                subscribed: local.get(id).is_some_and(|item| item.subscribed),
                outdated: matches!((installed, w), (Some(l), Some(w)) if w.updated > l.updated),
                on_workshop: workshop.is_none() || w.is_some(),
            }
        })
        .collect()
}

/// Splits a server's mods into removable subscriptions, subscriptions also referenced by another retained Zatlas
/// server, and entries that are not subscribed on this PC.
fn partition_cleanup_mods(
    server_mods: &[api::ModRef],
    local: &HashMap<u64, LocalMod>,
    protected: &HashSet<u64>,
) -> (Vec<ServerCleanupMod>, Vec<ServerCleanupMod>, usize) {
    let mut removable = Vec::new();
    let mut shared = Vec::new();
    let mut not_subscribed = 0;
    let mut seen = HashSet::new();

    for server_mod in server_mods {
        if !seen.insert(server_mod.id) {
            continue;
        }
        let Some(installed) = local.get(&server_mod.id).filter(|item| item.subscribed) else {
            not_subscribed += 1;
            continue;
        };
        let item = ServerCleanupMod {
            id: server_mod.id,
            name: server_mod.name.clone(),
            size: installed.size,
        };
        if protected.contains(&server_mod.id) {
            shared.push(item);
        } else {
            removable.push(item);
        }
    }

    (removable, shared, not_subscribed)
}

/// Creates a fresh cleanup preview from the current server API, its last successful Zatlas join, and Steam's local
/// Workshop manifest. The history IDs cover mods the server may have removed since the last join.
pub fn server_cleanup_plan(
    id: &str,
    historical_ids: &[u64],
    protected_ids: &[u64],
) -> Result<ServerCleanupPlan, String> {
    let detail = api::detail(id)?;
    let server_name = detail.server.name.clone();
    let mut names: HashMap<u64, String> = detail.mods.into_iter().map(|m| (m.id, m.name)).collect();
    let known: HashSet<u64> = names.keys().copied().collect();
    let historical: HashSet<u64> = historical_ids.iter().copied().collect();
    let missing: Vec<u64> = historical.difference(&known).copied().collect();
    let workshop = api::workshop(&missing).ok();

    for id in missing {
        let name = workshop
            .as_ref()
            .and_then(|items| items.get(&id))
            .map(|item| item.title.clone())
            .unwrap_or_else(|| format!("Workshop item {id}"));
        names.insert(id, name);
    }

    let mut server_mods: Vec<api::ModRef> = names
        .into_iter()
        .map(|(id, name)| api::ModRef { id, name })
        .collect();
    server_mods.sort_by_key(|item| item.id);
    let dayz_dir = dayz::dayz_dir()
        .ok_or("DayZ isn't installed (Steam's library has no DayZ_x64.exe).")?;
    let installed = local(&dayz_dir);
    let protected: HashSet<u64> = protected_ids.iter().copied().collect();
    let (removable, shared, not_subscribed) =
        partition_cleanup_mods(&server_mods, &installed, &protected);

    Ok(ServerCleanupPlan {
        server_name,
        server_mods: server_mods.len(),
        removable,
        shared,
        not_subscribed,
    })
}


/// The DayZ Workshop content directory in the same Steam library as the detected DayZ install.
fn workshop_content_dir(dayz_dir: &Path) -> Result<PathBuf, String> {
    let steamapps = dayz_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("Couldn't resolve the Steam library containing DayZ.")?;
    Ok(steamapps.join("workshop").join("content").join(steam::DAYZ.to_string()))
}

fn item_state(client: &steam::Steam, id: u64) -> Result<steam::Item, String> {
    let mut items: Vec<steam::Item> = client.call(&steam::Request::Items { ids: vec![id] })?;
    if items.len() != 1 {
        return Err(format!("Steam returned no state for Workshop item {id}."));
    }
    Ok(items.remove(0))
}

fn safe_to_remove(state: ItemState) -> bool {
    !state.contains(ItemState::SUBSCRIBED)
        && !state.intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING)
}


fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT: don't recurse through a junction or other reparse point.
        metadata.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Unsubscribes if needed, waits for Steam's live item state to clear subscription/download flags,
/// deletes only the numeric Workshop item folder, then verifies absence.
/// It never edits Steam's ACF manifest and never deletes a subscribed or actively downloading item.
pub fn unsubscribe_and_remove(
    client: &Arc<steam::Steam>,
    ids: &[u64],
) -> Result<WorkshopRemovalBatch, String> {
    let status = dayz::StatusReader::default().read();
    if !status.steam_running || !status.steam_signed_in {
        return Err("Steam isn't running or isn't signed in. Start Steam and try again.".into());
    }
    if dayz::game_in_use() {
        return Err("Close both DayZ and BattlEye before deleting Workshop files.".into());
    }
    let dayz_dir = dayz::dayz_dir()
        .ok_or("DayZ isn't installed (Steam's library has no DayZ_x64.exe).")?;
    let content = workshop_content_dir(&dayz_dir);
    let unique = ids.iter().copied().filter(|id| *id > 0).collect::<BTreeSet<_>>();
    if unique.is_empty() {
        return Ok(WorkshopRemovalBatch { outcomes: Vec::new() });
    }

    let ids = unique.iter().copied().collect::<Vec<_>>();
    let workshop_names = api::workshop(&ids).unwrap_or_default();
    let names = ids.iter().map(|id| {
        let name = workshop_names.get(id).map(|w| w.title.clone()).unwrap_or_else(|| format!("Workshop item {id}"));
        (*id, name)
    }).collect::<HashMap<_, _>>();
    let local_before = local(&dayz_dir);
    let _hold = client.hold();
    let mut outcomes = Vec::with_capacity(ids.len());

    for id in ids {
        let name = names.get(&id).cloned().unwrap_or_else(|| format!("Workshop item {id}"));
        let expected = content.as_ref().map(|p| p.join(id.to_string())).unwrap_or_default();
        let path_text = if expected.as_os_str().is_empty() { String::new() } else { expected.display().to_string() };
        let initial_folder_exists = !path_text.is_empty() && fs::symlink_metadata(&expected).is_ok();
        let initial_state = match item_state(client, id) {
            Ok(item) => item,
            Err(error) => {
                outcomes.push(WorkshopRemovalOutcome {
                    id, name, status: "verification_failed".into(), path: path_text, size: 0,
                    steam_subscribed: None, steam_downloading: None,
                    folder_exists: initial_folder_exists,
                    detail: format!("Couldn't verify the live Steam Workshop state: {error}. No files were touched."),
                });
                continue;
            }
        };

        if initial_state.state().contains(ItemState::SUBSCRIBED) {
            if let Err(error) = client.call::<()>(&steam::Request::Unsubscribe { id }) {
                outcomes.push(WorkshopRemovalOutcome {
                    id, name, status: "unsubscribe_failed".into(), path: path_text, size: 0,
                    steam_subscribed: Some(true),
                    steam_downloading: Some(initial_state.state().intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING)),
                    folder_exists: initial_folder_exists,
                    detail: format!("Steam did not confirm the unsubscribe request: {error}. The folder was left untouched."),
                });
                continue;
            }
        }

        // Steam's unsubscribe callback can arrive before its live item flags have changed.
        // Wait for the authoritative state, but never delete while subscribed or downloading.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut current = initial_state;
        let mut emitted = false;
        loop {
            if dayz::game_in_use() {
                break;
            }
            match item_state(client, id) {
                Ok(item) => current = item,
                Err(error) => {
                    outcomes.push(WorkshopRemovalOutcome {
                        id, name: name.clone(), status: "verification_failed".into(), path: path_text.clone(), size: 0,
                        steam_subscribed: None, steam_downloading: None,
                        folder_exists: !path_text.is_empty() && fs::symlink_metadata(&expected).is_ok(),
                        detail: format!("Steam's post-unsubscribe state could not be verified: {error}. The folder was left untouched."),
                    });
                    emitted = true;
                    break;
                }
            }
            let subscribed = current.state().contains(ItemState::SUBSCRIBED);
            let busy = current.state().intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING);
            if !subscribed && !busy {
                break;
            }
            if Instant::now() >= deadline {
                let folder_exists = !path_text.is_empty() && fs::symlink_metadata(&expected).is_ok();
                let (status, detail) = if subscribed {
                    ("still_subscribed", "Steam still reports this item as subscribed after 20 seconds. Its folder was left untouched.")
                } else {
                    ("download_busy", "Steam still reports an active or pending download after 20 seconds. Its folder was left untouched.")
                };
                outcomes.push(WorkshopRemovalOutcome {
                    id, name: name.clone(), status: status.into(), path: path_text.clone(), size: 0,
                    steam_subscribed: Some(subscribed), steam_downloading: Some(busy),
                    folder_exists, detail: detail.into(),
                });
                emitted = true;
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        if emitted {
            continue;
        }

        let subscribed = current.state().contains(ItemState::SUBSCRIBED);
        let busy = current.state().intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING);
        if !safe_to_remove(current.state()) {
            outcomes.push(WorkshopRemovalOutcome {
                id, name, status: if subscribed { "still_subscribed" } else { "download_busy" }.into(),
                path: path_text, size: 0, steam_subscribed: Some(subscribed), steam_downloading: Some(busy),
                folder_exists: !expected.as_os_str().is_empty() && fs::symlink_metadata(&expected).is_ok(),
                detail: "Steam has not reached a safe, idle, unsubscribed state. The folder was left untouched.".into(),
            });
            continue;
        }
        if dayz::game_in_use() {
            outcomes.push(WorkshopRemovalOutcome {
                id, name, status: "game_running".into(), path: path_text, size: 0,
                steam_subscribed: Some(false), steam_downloading: Some(false),
                folder_exists: !expected.as_os_str().is_empty() && fs::symlink_metadata(&expected).is_ok(),
                detail: "DayZ or BattlEye started during cleanup. The folder was left untouched.".into(),
            });
            continue;
        }

        let content_root = match &content {
            Ok(root) => root,
            Err(error) => {
                outcomes.push(WorkshopRemovalOutcome {
                    id, name, status: "verification_failed".into(), path: path_text.clone(), size: 0,
                    steam_subscribed: Some(false), steam_downloading: Some(false),
                    folder_exists: initial_folder_exists, detail: format!("Couldn't resolve the Steam Workshop content path: {error}. No files were touched."),
                });
                continue;
            }
        };
        let path = content_root.join(id.to_string());
        let size = local_before.get(&id).map_or(0, |item| item.size);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                unlink(&[id]);
                outcomes.push(WorkshopRemovalOutcome {
                    id, name, status: "already_absent".into(), path: path.display().to_string(), size,
                    steam_subscribed: Some(false), steam_downloading: Some(false),
                    folder_exists: false, detail: "Steam reports no subscription and the Workshop folder is already absent.".into(),
                });
                continue;
            }
            Err(error) => {
                outcomes.push(WorkshopRemovalOutcome {
                    id, name, status: "file_delete_failed".into(), path: path.display().to_string(), size,
                    steam_subscribed: Some(false), steam_downloading: Some(false),
                    folder_exists: true, detail: format!("Couldn't inspect the Workshop folder: {error}."),
                });
                continue;
            }
        };
        if is_reparse_point(&metadata) || !metadata.is_dir() {
            outcomes.push(WorkshopRemovalOutcome {
                id, name, status: "unsafe_path".into(), path: path.display().to_string(), size,
                steam_subscribed: Some(false), steam_downloading: Some(false),
                folder_exists: true, detail: "The item path is not a plain directory (it is a link/reparse point or an unexpected file). It was not followed or deleted.".into(),
            });
            continue;
        }
        let id_component = id.to_string();
        if path.file_name().and_then(|part| part.to_str()) != Some(id_component.as_str())
            || path.parent().and_then(|parent| parent.canonicalize().ok()) != content_root.canonicalize().ok()
        {
            outcomes.push(WorkshopRemovalOutcome {
                id, name, status: "unsafe_path".into(), path: path.display().to_string(), size,
                steam_subscribed: Some(false), steam_downloading: Some(false),
                folder_exists: true, detail: "The resolved folder is outside the expected numeric Workshop item path. It was not deleted.".into(),
            });
            continue;
        }

        match fs::remove_dir_all(&path) {
            Ok(()) => {
                match fs::symlink_metadata(&path) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        unlink(&[id]);
                        let verified_state = item_state(client, id).ok();
                        let verified_subscribed = verified_state.as_ref().map(|item| item.state().contains(ItemState::SUBSCRIBED));
                        let verified_busy = verified_state.as_ref().map(|item| item.state().intersects(ItemState::DOWNLOADING | ItemState::DOWNLOAD_PENDING));
                        let detail = match (verified_subscribed, verified_busy) {
                            (Some(false), Some(false)) => "Verified: Steam live state is unsubscribed and idle; the numeric Workshop folder is absent.".to_string(),
                            _ => "The numeric Workshop folder is absent on disk. A final Steam-state recheck failed or changed; refresh Steam before treating this as fully settled.".to_string(),
                        };
                        let status = if verified_subscribed == Some(false) && verified_busy == Some(false) { "removed" } else { "verification_failed" };
                        outcomes.push(WorkshopRemovalOutcome {
                            id, name, status: status.into(), path: path.display().to_string(), size,
                            steam_subscribed: verified_subscribed, steam_downloading: verified_busy,
                            folder_exists: false, detail,
                        });
                    }
                    Ok(_) => outcomes.push(WorkshopRemovalOutcome {
                        id, name, status: "file_delete_failed".into(), path: path.display().to_string(), size,
                        steam_subscribed: Some(false), steam_downloading: Some(false),
                        folder_exists: true, detail: "Windows reported success, but the Workshop folder still exists.".into(),
                    }),
                    Err(error) => outcomes.push(WorkshopRemovalOutcome {
                        id, name, status: "file_delete_failed".into(), path: path.display().to_string(), size,
                        steam_subscribed: Some(false), steam_downloading: Some(false),
                        folder_exists: true, detail: format!("Couldn't verify whether the Workshop folder was removed: {error}."),
                    }),
                }
            }
            Err(error) => outcomes.push(WorkshopRemovalOutcome {
                id, name, status: "file_delete_failed".into(), path: path.display().to_string(), size,
                steam_subscribed: Some(false), steam_downloading: Some(false),
                folder_exists: true, detail: format!("Steam confirms the item is unsubscribed, but Windows couldn't remove its folder: {error}."),
            }),
        }
    }

    Ok(WorkshopRemovalBatch { outcomes })
}

/// Unsubscribes only the server's unique mods, then verifies Steam state and removes their numeric Workshop folders.
/// Items that cannot be proven safe remain on disk with an explicit failure result.
pub fn cleanup_server(
    client: &Arc<steam::Steam>,
    id: &str,
    historical_ids: &[u64],
    protected_ids: &[u64],
) -> Result<ServerCleanupResult, String> {
    let plan = server_cleanup_plan(id, historical_ids, protected_ids)?;
    if plan.removable.is_empty() {
        return Ok(ServerCleanupResult {
            removed: Vec::new(),
            kept_shared: plan.shared,
            failed: Vec::new(),
            verification: Vec::new(),
        });
    }
    let status = dayz::StatusReader::default().read();
    if !status.steam_running || !status.steam_signed_in {
        return Err("Steam isn't running or isn't signed in. Start Steam and try again.".into());
    }
    if status.dayz_started.is_some() {
        return Err("Close DayZ before cleaning server mods. The game may still be using their files.".into());
    }

    let ids = plan.removable.iter().map(|item| item.id).collect::<Vec<_>>();
    let batch = unsubscribe_and_remove(client, &ids)?;
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    for outcome in &batch.outcomes {
        if outcome.status == "removed" || outcome.status == "already_absent" {
            removed.push(ServerCleanupMod { id: outcome.id, name: outcome.name.clone(), size: outcome.size });
        } else {
            failed.push(ServerCleanupFailure {
                id: outcome.id,
                name: outcome.name.clone(),
                error: format!("{} ({})", outcome.detail, outcome.path),
                steam_subscribed: outcome.steam_subscribed.unwrap_or(true),
            });
        }
    }
    Ok(ServerCleanupResult { removed, kept_shared: plan.shared, failed, verification: batch.outcomes })
}

/// A row of the Mods tab.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopMod {
    pub id: u64,
    pub title: Option<String>,
    /// on disk when downloaded, else the Workshop's download size
    pub size: u64,
    pub installed: bool,
    pub subscribed: bool,
    /// when the version on this PC was published (unix seconds); 0 if none
    pub updated: u64,
    /// when the newest version was published, as far as Steam or the Workshop know
    pub latest: u64,
    /// downloaded, and a newer version exists
    pub outdated: bool,
    /// removed or private on the Workshop
    pub gone: bool,
    /// a `!zatlas` link points at it
    pub linked: bool,
    /// when DayZ last ran with it, from DayZ's logs (unix seconds); 0 if they don't say
    pub last_used: u64,
}

pub fn list() -> Result<Vec<WorkshopMod>, String> {
    let dayz = dayz::dayz_dir().ok_or("DayZ isn't installed (Steam's library has no DayZ_x64.exe).")?;
    let local = local(&dayz);
    let ids: Vec<u64> = local.iter().filter(|(_, item)| item.subscribed || item.installed).map(|(id, _)| *id).collect::<BTreeSet<_>>().into_iter().collect();
    let web = api::workshop(&ids).ok();
    let linked = links(&dayz);
    // Link names to find a mod by in DayZ's logs when its link is gone: the app's record, then the Workshop titles (the
    // official launcher names its links after them).
    let mut names = read_links_record(&dayz);
    for (id, w) in web.iter().flatten() {
        names.entry(w.title.to_lowercase()).or_insert(*id);
        names
            .entry(join::link_name(&w.title, *id).to_lowercase())
            .or_insert(*id);
    }
    let used = used_from_logs(&dayz, &names);
    Ok(ids
        .iter()
        .map(|id| {
            let l = &local[id];
            let w = web.as_ref().and_then(|w| w.get(id));
            let latest = l.latest.max(w.map_or(0, |w| w.updated));
            WorkshopMod {
                id: *id,
                title: w.map(|w| w.title.clone()),
                size: if l.installed { l.size } else { w.map_or(0, |w| w.size) },
                installed: l.installed,
                subscribed: l.subscribed,
                updated: l.updated,
                latest,
                outdated: l.installed && latest > l.updated,
                gone: web.is_some() && w.is_none(),
                linked: linked.contains_key(id),
                last_used: used.get(id).copied().unwrap_or(0),
            }
        })
        .collect())
}

/// The `!zatlas` links: mod id → link.
fn links(dayz: &Path) -> HashMap<u64, PathBuf> {
    let Ok(dir) = fs::read_dir(dayz.join(join::LINKS)) else {
        return HashMap::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let target = junction::get_target(e.path()).ok()?;
            Some((target.file_name()?.to_str()?.parse().ok()?, e.path()))
        })
        .collect()
}

/// When DayZ last ran with each mod: mod id → unix seconds. Each start of DayZ writes a log
/// (%LOCALAPPDATA%\DayZ\DayZ_x64_*.RPT) that begins with the command line, whose `-mod=` lists the mods, whichever
/// launcher started the game. The log's last change is when that game ended.
fn used_from_logs(dayz: &Path, names: &HashMap<String, u64>) -> HashMap<u64, u64> {
    let mut used: HashMap<u64, u64> = HashMap::new();
    let Some(dir) = crate::launch::log_dir() else {
        return used;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return used;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !(name.starts_with("DayZ_x64_") && name.ends_with(".RPT")) {
            continue;
        }
        let modified = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        let Some(at) = modified.map(|d| d.as_secs()) else {
            continue;
        };
        let Some(line) = command_line(&e.path()) else {
            continue;
        };
        for id in mod_ids(&line, dayz, names) {
            let last = used.entry(id).or_insert(0);
            *last = (*last).max(at);
        }
    }
    used
}

/// The command line at the start of a log (`== "C:\…\DayZ_x64.exe" -mod=…`).
fn command_line(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut buf = vec![0; 16 * 1024];
    let n = fs::File::open(path).ok()?.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]).to_string();
    text.lines().find(|l| l.contains("-mod=")).map(String::from)
}

/// The Workshop ids of the mods in a command line's `-mod=` list.
fn mod_ids(line: &str, dayz: &Path, names: &HashMap<String, u64>) -> Vec<u64> {
    let Some(at) = line.find("-mod=") else {
        return vec![];
    };
    let rest = &line[at + "-mod=".len()..];
    // the list ends at the closing quote when it's quoted, else at the first space
    let quoted = line[..at].ends_with('"');
    let list = if quoted {
        rest.split('"').next()
    } else {
        rest.split_whitespace().next()
    }
    .unwrap_or("");
    // a relative folder is in DayZ's folder (joining an absolute path gives that path)
    list.split(';')
        .filter(|p| !p.is_empty())
        .filter_map(|p| mod_id(&dayz.join(p), names))
        .collect()
}

/// A mod folder's Workshop id, found one of three ways:
/// - it's a link (`!zatlas\@…`, or the official launcher's `!Workshop\@…`) to Steam's folder for the mod, which is
///   named by the id
/// - a part of its path is the id (`mods\2545327648`, `…\content\221100\2545327648`)
/// - its name without the `@` is in `names`, lowercase (a link that has been removed since)
fn mod_id(folder: &Path, names: &HashMap<String, u64>) -> Option<u64> {
    let number = |s: &str| s.parse::<u64>().ok();
    if let Some(id) = junction::get_target(folder)
        .ok()
        .and_then(|t| t.file_name()?.to_str().and_then(number))
    {
        return Some(id);
    }
    // Workshop ids are long numbers; shorter ones are something else
    let in_path = folder
        .components()
        .rev()
        .filter_map(|c| c.as_os_str().to_str())
        .find(|s| s.len() >= 6 && number(s).is_some());
    if let Some(id) = in_path.and_then(number) {
        return Some(id);
    }
    let name = folder.file_name()?.to_str()?.trim_start_matches('@').to_lowercase();
    names.get(&name).copied()
}

/// Removes the `!zatlas` links to these mods (after unsubscribing they'd point at nothing).
pub fn unlink(ids: &[u64]) {
    let Some(dayz) = dayz::dayz_dir() else { return };
    let Ok(dir) = fs::read_dir(dayz.join(join::LINKS)) else {
        return;
    };
    // every link to these mods: a mod can have more than one, as its name differs between servers
    for link in dir.flatten().map(|e| e.path()) {
        let id = junction::get_target(&link)
            .ok()
            .and_then(|target| target.file_name()?.to_str()?.parse::<u64>().ok());
        if id.is_some_and(|id| ids.contains(&id)) {
            let _ = fs::remove_dir(&link);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LocalMod, mod_ids, partition_cleanup_mods};
    use crate::api::ModRef;
    use std::collections::{HashMap, HashSet};
    use std::path::Path;

    #[test]
    fn cleanup_keeps_shared_and_ignores_unsubscribed_mods() {
        let server_mods = vec![
            ModRef { id: 1, name: "Unique".into() },
            ModRef { id: 2, name: "Shared".into() },
            ModRef { id: 3, name: "Not subscribed".into() },
        ];
        let local = HashMap::from([
            (1, LocalMod { size: 100, updated: 0, latest: 0, installed: true, subscribed: true }),
            (2, LocalMod { size: 200, updated: 0, latest: 0, installed: true, subscribed: true }),
            (3, LocalMod { size: 300, updated: 0, latest: 0, installed: true, subscribed: false }),
        ]);
        let protected = HashSet::from([2]);
        let (removable, shared, not_subscribed) =
            partition_cleanup_mods(&server_mods, &local, &protected);

        assert_eq!(removable.iter().map(|m| m.id).collect::<Vec<_>>(), vec![1]);
        assert_eq!(shared.iter().map(|m| m.id).collect::<Vec<_>>(), vec![2]);
        assert_eq!(not_subscribed, 1);
    }

    #[test]
    fn workshop_folder_is_never_deleted_while_subscribed_or_busy() {
        use steamworks::ItemState;
        use super::safe_to_remove;

        assert!(safe_to_remove(ItemState::empty()));
        assert!(!safe_to_remove(ItemState::SUBSCRIBED));
        assert!(!safe_to_remove(ItemState::DOWNLOADING));
        assert!(!safe_to_remove(ItemState::DOWNLOAD_PENDING));
        assert!(!safe_to_remove(ItemState::SUBSCRIBED | ItemState::DOWNLOADING));
    }

    #[test]
    fn ids_from_command_lines() {
        let dayz = Path::new(r"C:\nowhere\DayZ");
        let none = HashMap::new();
        // the format some launchers use: relative folders named by the Workshop id
        let line = r#"== "C:\Program Files (x86)\Steam\steamapps\common\DayZ\DayZ_x64.exe" -name Survivor -connect 1.2.3.4:2302 -password "" -mod=mods\2545327648;mods\3401182744;"#;
        assert_eq!(mod_ids(line, dayz, &none), vec![2545327648, 3401182744]);
        // quoted, with spaces; links that don't exist here and names that aren't ids give nothing
        let line = r#"== "C:\x\DayZ_x64.exe" "-mod=C:\nowhere\!zatlas\@Gauss Rifle;C:\Steam\steamapps\workshop\content\221100\1559212036" -connect=1.2.3.4:2302:2303"#;
        assert_eq!(mod_ids(line, dayz, &none), vec![1559212036]);
        assert!(
            mod_ids(
                r#"== "C:\x\DayZ_x64.exe" -mod= -connect=1.2.3.4:2302:2303"#,
                dayz,
                &none
            )
            .is_empty()
        );
        // a link that's gone, known by its name
        let names = HashMap::from([("gauss rifle".to_string(), 2307022759)]);
        assert_eq!(mod_ids(line, dayz, &names), vec![2307022759, 1559212036]);
    }
}
