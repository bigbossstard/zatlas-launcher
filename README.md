<p align="center">
  <img src="brand/zatlas-wordmark.svg" alt="Zatlas" width="320">
</p>

# Zatlas app

A small Windows app for DayZ players, to go with [zatlas.app](https://zatlas.app):

- **Servers:** the same list as zatlas.app/servers, with search, filters and favourites. Pressing a player count asks the server for its count right now. A server's panel shows its player count over time, its mods, and which of them you already have. It can also clean up that server's Workshop subscriptions while keeping mods known to be shared with other servers retained in Zatlas' and DZSA's local history.
- **Join:** subscribes to the server's missing mods through Steam, waits for the downloads, and starts DayZ straight into the server with the mods loaded. While DayZ starts, it shows each step, and why when it fails.
- **Mods:** the Workshop mods on your PC, their size, updates and when you last used them. Update, unsubscribe, and explicitly finish removal of leftover files with a per-item verification report.
- **Friends:** your Steam friends who are online, which game they're in, and for DayZ, which server when Steam knows it, with Join.
- **Invites:** "Copy invite link" on a server, in its panel or its right-click menu, gives a zatlas.app link for Discord or a friend. It opens the server in Zatlas (`zatlas://join/<ip:port>`), or offers the app.

## DZSA history and cleanup protection

When DZSA Launcher is installed, Zatlas reads `%LOCALAPPDATA%\\DZSALauncher\\data\\settings.json` and `dayz-servers.json` without changing either file. It imports servers from DZSA's current `latestjoined` list and favourites, resolves them to DayZ game ports and Workshop IDs, then persists those associations in Zatlas' own local history. That means a server can remain part of cleanup protection even after it rotates out of DZSA's short recent-join list. A newly recorded visit reactivates its protection after a previous cleanup.

This is not a complete archive of every server ever played: Zatlas can only import servers still present in DZSA's personal recent-join or favourite data and resolvable in its server-list cache. Servers played through another launcher, missing from both lists, or no longer in the cache can still use a mod; check the cleanup warning before confirming.

## Verified Workshop file removal

Unsubscribing and deleting files are separate states. Before deleting a DayZ Workshop item, Zatlas checks Steam's live UGC state, requests unsubscribe when needed, waits for Steam to clear the subscribed and active-download flags, and refuses to proceed while DayZ or BattlEye is running. It then removes only the numeric item folder under the detected Steam library's `steamapps/workshop/content/221100` and verifies that the folder is absent. It does not edit Steam's ACF manifest. Each result reports the Workshop ID, Steam state, folder presence, path and reason when deletion is blocked. A result is marked removed only when Steam's post-check reports unsubscribed and idle and the folder is confirmed absent.

## How joining works

Like DZSA Launcher: the app connects to Steam as DayZ (app 221100) to subscribe to and download the Workshop mods, links each mod's Workshop folder under `<DayZ>\!zatlas\@<mod name>` (NTFS junctions, nothing is copied), and runs

```
DayZ_BE.exe 0 1 1 -exe DayZ_x64.exe "-mod=<the links>" -connect=<ip>:<game port>:<query port>
```

The server's mods and query port come from zatlas.app's servers API. Mod sizes and updates come from Steam's public Workshop API and Steam's own files, so browsing needs no Steam connection. While the app is connected to Steam (during a join's downloads, while the Friends tab is open, and while mods update), Steam shows you as playing DayZ.

## Build

Needs Rust, Node with pnpm, and Windows with WebView2 (built into Windows 11).

```
pnpm install
pnpm tauri dev      # run it
pnpm tauri build    # an installer in src-tauri/target/release/bundle/nsis/
```

Checks: `cargo test`, `cargo clippy` and `cargo fmt` in `src-tauri/`, and `pnpm check` for the window's code.

## Releasing

Raise `version` in `src-tauri/Cargo.toml` (the app takes its version from there), push, then run the **Release** workflow from the Actions tab. It builds the Windows installer and publishes it as the release `v<version>`.

## Localization

The interface language is detected from the system on first launch and can be changed in Settings. Locale dictionaries live in `src/lib/locales/` as JSON files. English source strings are the fallback, so a new language can be added by supplying another dictionary and registering it in `src/lib/i18n.svelte.ts`.

## The code

The window is Svelte (`src/`); everything that touches Steam, DayZ or the network is Rust (`src-tauri/src/`).

| File | What it does |
| --- | --- |
| `main.rs` | The commands the window calls |
| `join.rs` | A join: download the mods, link them, start DayZ |
| `launch.rs` | Follows DayZ as it starts, from its processes and logs |
| `steam.rs` | The Steam connection, in a helper process so Steam stops showing DayZ as running when it's done |
| `mods.rs` | The Workshop mods on this PC, from Steam's files and the Workshop API |
| `friends.rs` | Steam friends and the games and servers they're on |
| `ping.rs` | Each server's ping from this PC |
| `a2s.rs` | Asks a server how full it is, for waiting for a free slot |
| `invite.rs` | Invite links: `zatlas://join/<ip:port>` |
| `dayz.rs` | Finds DayZ and Steam, and whether they're running |
| `api.rs` | zatlas.app's servers API and Steam's web APIs |
| `vdf.rs` | Reads Steam's text files (.vdf, .acf) |
| `settings.rs` | The launch settings |
