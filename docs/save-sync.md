# Save sync

How saves move between a player's devices, and the rules that keep a save from being lost or broken. Every device plays update 1.20. Saves from 1.00 have the same title id and format.

## What a save is

A save slot is one directory under `dev_hdd0/home/00000001/savedata`, for example `BCUS98124_SAVE_3`. It holds `GAME.SAV` (about 140 KB), `PARAM.SFO`, `PARAM.PFD` and `ICON0.PNG`. `PARAM.SFO` says where the save was made (`SUB_TITLE`, for example Zolar Forest) and how long the game has been played (`DETAIL`, for example `35:23 Time Played`). Older runtimes wrote it as `KEY=value` text, newer ones as the console's binary PSF. `crates/savesync` reads both.

## Rules

- **A slot is one unit.** Its hash is SHA-256 over the sorted file names and every byte. A slot is never assembled from files of two versions.
- **Replacing is atomic.** A slot is copied into a hidden `.incoming-<name>` directory beside its place and checked against the hash it was listed with. Then the current slot is renamed into the backups and the copy is renamed into place. A reader sees the old slot or the new one, never half of each. If the copy doesn't match, it is thrown away and the slot is left as it was.
- **Nothing is deleted.** A slot only one side has stays. A merge only adds or replaces.
- **A Crack in Time slots merge field by field** (docs/save-merge.md, layout in docs/save-format.md): when both sides changed a slot and both `GAME.SAV` files have the known layout, the furthest story is the base and the other copy's bolts, stats, weapons, skill points and collectibles come in (highest or union). The merged slot replaces ours and ours goes to the backups. A slot whose layout doesn't validate falls back to the next rule.
- **Otherwise newer play time wins.** When both sides have a slot with different contents, the other side's copy replaces ours only when its play time is newer. When ours is newer, ours stays. When the times are equal or unknown, ours stays and the other copy is kept in the backups, and the report says so.
- **Every replaced slot is kept.** It goes to the backups folder of that run. Before a one-shot import the whole savedata folder is copied there too.
- **Never while the game writes.** Saves are pulled before the game starts and pushed after it exits. During play the game process pushes each slot the game finishes saving, from a snapshot copy taken once the slot has been quiet for 3 s and checked unchanged and valid (`Watcher`, docs/save-merge.md "Sync during play"). Sync now in the in-game menu follows the same rule both ways: it pushes only quiet slots and pulls into none of ours that changed in the last 3 s (`pull_quiet`; those wait for the next sync). A slot is never sent or replaced while it is being written: a directory being written is the main way to break a slot.

## The crate (`crates/savesync`, `aphelion-savesync`)

- `read_savedata(dir)` lists the slots with hash, play time and place.
- `plan(ours, theirs)` decides each of the other side's slots: same, add, replace, keep ours, or conflict.
- `pull(dir, backups, transport)` brings in the other side's new and newer slots. `push(dir, transport)` sends ours.
- `Transport` is the other side: `slots`, `fetch`, `store`. `DirTransport` is a folder of slots: another device's savedata copied over, or a synced folder.
- `configured(setting)` returns the transport this device is set up with, or none when sync is off. Today that is `APH_SAVESYNC_DIR`, a folder. The launchers call only `configured`, `pull` and `push`, so a new transport needs no launcher change.
- `describe(step)` is one line per step for the log and the launcher.
- The `savesync` binary: `savesync status SAVEDATA` lists slots, and `savesync merge --from OTHER --into SAVEDATA --backups DIR [--dry-run]` is the one-shot import. It backs up `--into` whole first.

## Where it runs

- **Desktop launcher** (`crates/launcher`): pull before the game starts, push after it exits (also when the profile was paired during play), and `--sync`. While the game runs the launcher keeps its store closed and the game process owns sync: the launcher passes the profile's `APH_SAVESYNC_*` settings and `APH_SAVESYNC_SAVEDATA`, and `crates/engine/src/savesync_menu.rs` runs the autosave watcher (`host::watch_start` and `watch_poll`) and registers the menu's Saves page.
- **In-game menu** (every platform): the Saves page in the F1 menu (Perihelion `saves_page.rs`, through `host::menu`) shows whether sync is on, has Sync now, and pairs a device: one on the same network by comparing three words, or any other by showing this one's code or entering the other's. It uses the game process's one store, and closes it while a pairing holds the sync home's key.
- **Android launcher** (`SaveSync.kt` and `SyncGate.kt`, through `libaphelion_files.so`): asks the other devices for their saves while the home screen is open (`host::fetch`, which touches no save). Play backs the saves up, waits at most 1 s for an answer that isn't there yet, ends whatever is still on the network (`host::hurry`), brings in what arrived (`host::apply`, no network) and starts the game; it says so when a device wasn't reached. A save that wasn't fetched is not lost: the next sync merges it. Nothing in the launcher has the sync store open once the game runs. Push when the launcher comes back from the finished game, and push each autosave from a watcher thread in the game process, as on the Mac. The watcher runs whether or not the phone is paired, and the game finds the library's Saves page table (`aph_savesync_menu_api`) in the same process, so the in-game page pairs and syncs through that one store.

## Games: what is shared and what each game adds

The sync core does not know any one game. It finds every save slot in a savedata folder (a folder named for a PS3 title id: four capital letters and five digits, such as `BCUS98124_SAVE_3`), hashes it, reads its title, place and play time, moves it whole, keeps backups and settles conflicts. What only a game knows sits behind the `Game` trait in `crates/savesync/src/games.rs`:

- `name` and `owns(slot)`: which slots are this game's (A Crack in Time: names starting with `BCUS98124`).
- `meta(slot_dir)`: title, place and play time. The default reads `PARAM.SFO` (text or binary PSF), which every PS3 save has.
- `complete(slot_dir)`: whether a quiet copy taken during play is whole enough to send. The default asks for a `PARAM.SFO`; A Crack in Time checks its `GAME.SAV` layout.
- `merge(a, b)`: an optional field-level merge of two copies, returning the merged files and notes. A Crack in Time's is `acit::merge` (docs/save-merge.md).

A slot of a game nobody registered gets `Generic`: whole slots, the newer play time wins, and the copy it replaces goes to the backups.

**Adding a game.** Write a `struct` that implements `Game` (only `name` and `owns` are required), add it to `GAMES` in games.rs, and add a test with two synthetic copies of a slot. Give it a `merge` once its save layout is mapped (a `docs/save-format.md` of its own), and a `complete` that checks that layout. Nothing else changes: the launchers, transports and the network manifest are the same for every game, and a game Perihelion runs that Aphelion has no rules for already syncs whole slots.

## Device to device

Saves sync directly between paired devices with [meld](https://github.com/petralithic/meld), over iroh: no account and no server. `crates/savesync/src/peers.rs` (feature `net`, on by default) is the transport.

**What is stored.** Each slot is one meld `Heads` item, keyed by its folder name (`BCUS98124_SAVE_3`). Its content is the slot's files. Each version carries a stamp (time and device) and the versions it replaces. Devices exchange items, and merging items is a pure join, so a device or relay that can't read the content still passes it on correctly. When two devices changed a slot between syncs, the item holds both versions until a device settles them with the slot's game merge (`Game::merge`, A Crack in Time's field merge; whole-slot newest play time for other games) and writes the result, which replaces both everywhere. Replaced local slots still go to the backups, as before.

**Pairing.** A device is its ed25519 key in its sync home (`APH_SAVESYNC_HOME`: the Mac profile's `sync/` folder, the phone app's `sync/` folder). One device shows a one-time ticket (`meld1...`) and the other enters it. From then on each trusts the other's key, and a ticket works once.
- On the same network, in the game on both devices: F1 (or the PS button, the touchpad, L3+R3) > Saves > Pair a device on this network. Pick the other device on either one, check that both show the same three words, and say yes on both. No code to type.
- In the game, on any platform and any network: F1 > Saves > Pair a device: show a code (on screen and on the clipboard, waiting 10 minutes) or enter a code (Paste, Ctrl+V or Cmd+V, Square on a pad, or type it).
- Computer: `aphelion play --pair` shows a ticket and waits 10 minutes for it to be used; `--pair-with TICKET` uses the other device's.
- Phone: Saves, Pair a device: Show a ticket (copied to the clipboard), or Enter a ticket (pasted in when the clipboard has one).

**On the same network.** `crates/savesync/src/nearby.rs` announces the device by its name over mDNS, only while that page is open, and lists the others doing the same. It uses the sync home's key on an endpoint of its own with no relays, so the game's store is closed meanwhile. The connection is encrypted to the other device's key, and the three words are drawn from both keys and a fresh random value of each side (the caller commits to its value first), so a device in between would show different words on each. Hanging up and calling again until they match is held off too: after five calls the player here didn't answer, with a longer wait after each, no more are taken until the page is opened again. Each answer names the words it is about, so a yes meant for one device can't pair another that asked meanwhile. Neither device trusts the other until both players have said yes, and nothing about the saves is sent before. A network that keeps its devices apart (guest Wi-Fi) or blocks multicast shows none: use a code there. On Android the library holds a Wi-Fi multicast lock while the page looks. Pairing itself needs no internet, but the syncs after it do, even on one network: they find the other device through the public lookup below. So this is refused with `APH_SAVESYNC_RELAYS=off`.

**Reaching each other.** iroh finds a paired device by its key through n0's public address lookup and connects directly, through NATs where it can and through n0's public relays where it can't. Traffic is end-to-end encrypted to the other device's key, so relays see only ciphertext. Each sync tries every paired device for up to 8 s and skips the ones that don't answer. `APH_SAVESYNC_RELAYS=off` keeps to direct addresses (one network, or tests).

**Devices that are never on together.** Two launchers sync when both are open, and a sync made while the other device is off waits in the local store for the next one. An always-on machine running `meld-peer --home DIR` (meld's relay, which holds items without reading them) gives every device a meeting point. Pair each device with it like any other device. It is optional.

## Turning it on

1. Pair the two devices once. On one network: F1 > Saves > Pair a device on this network, on both. Otherwise, in the game on either one, F1 > Saves > Pair a device: show a code, and enter that code on the other (its in-game Saves page or the phone launcher's Saves, Pair a device, Enter a ticket). Or on a computer, `aphelion play --pair` or `--pair-with TICKET`.
2. That's all. Each Play pulls first, each autosave is pushed, and each launcher pushes again when the game closes. `aphelion play --sync` and the phone's Sync now sync by hand; `savesync.log` on the phone lists what moved.
3. Optional: run `meld-peer` on a machine that is always on and pair both devices with it, so a save made while the other device is off waits there.

