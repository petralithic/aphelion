# Save sync

How saves move between a player's devices, and the rules that keep a save from being lost or broken. Every device plays update 1.20. Saves from 1.00 have the same title id and format.

## What a save is

A save slot is one directory under `dev_hdd0/home/00000001/savedata`, for example `BCUS98124_SAVE_3`. It holds `GAME.SAV` (about 140 KB), `PARAM.SFO`, `PARAM.PFD` and `ICON0.PNG`. `PARAM.SFO` says where the save was made (`SUB_TITLE`, for example Zolar Forest) and how long the game has been played (`DETAIL`, for example `35:23 Time Played`). Older runtimes wrote it as `KEY=value` text, newer ones as the console's binary PSF. `crates/savesync` reads both.

## Rules

- **A slot is one unit.** Its hash is SHA-256 over the sorted file names and every byte. A slot is never assembled from files of two versions.
- **Replacing is atomic.** A slot is copied into a hidden `.incoming-<name>` directory beside its place and checked against the hash it was listed with. Then the current slot is renamed into the backups and the copy is renamed into place. A reader sees the old slot or the new one, never half of each. If the copy doesn't match, it is thrown away and the slot is left as it was.
- **A slot that is missing deletes nothing.** A slot only one side has is added to the other. Only a delete the player made deletes it elsewhere; see "Deleting a save".
- **What changed on one side only is taken whole.** The savedata folder remembers which version of each slot both sides last had (`.savesync.<store>`, `one_game::Memory`). When only one side's copy changed since, it replaces the other; nothing is merged. The next rules are for slots both sides changed, and for slots nothing is remembered about.
- **A Crack in Time slots merge field by field** (docs/save-merge.md, layout in docs/save-format.md): a copy that goes on from the other replaces it whole. When both were played on, the one played last is the base and the other copy's bolts, stats, weapons, skill points and collectibles come in (highest or union). The merged slot replaces ours and ours goes to the backups. A slot whose layout doesn't validate falls back to the next rule.
- **Otherwise newer play time wins** (for games that write one; see "Games that write no play time" below). When both sides have a slot with different contents, the other side's copy replaces ours only when its play time is newer. When ours is newer, ours stays. When the times are equal or unknown, ours stays and the other copy is kept in the backups, and the report says so.
- **Every replaced slot is kept.** It goes to the backups folder of that run. Before a one-shot import the whole savedata folder is copied there too.
- **Never while the game writes.** Saves are pulled before the game starts and pushed after it exits. During play the game process pushes each slot the game finishes saving, from a snapshot copy taken once the slot has been quiet for 3 s and checked unchanged and valid (`Watcher`, docs/save-merge.md "Sync during play"). Sync now in the in-game menu follows the same rule both ways: it pushes only quiet slots and pulls into none of ours that changed in the last 3 s (`pull_quiet`; those wait for the next sync). A slot is never sent or replaced while it is being written: a directory being written is the main way to break a slot.

## Deleting a save

A delete the player makes leaves a mark (`crates/savesync/src/deleted.rs`): the slot, the hash and saved time of the version deleted, and when. The mark goes to the other devices and deletes the save there. There is one mark for a slot, and of two the later counts.

- **Who makes one.** The launchers' Delete saves (`host::delete`), and the save list in the game. The console runtime moves a save deleted there to `savedata_deleted`, beside `savedata`; each sync looks for folders in it that weren't there before. What was in it when this version first looked, or came with a folder brought over from another launcher, makes no mark. Nothing else does: a slot missing after a new install, a wiped folder or a failed read comes back from the other side.
- **What it takes.** The version it names, and an older version of the same save, one this device last had in common with the store. A save made or played on later stays, also when that was before this device heard of the delete, and so does another save in that slot that never synced.
- **A slot used again, put back or imported stays.** Once a mark was dealt with on a device, a save in that slot is a new one, whatever its date. Undo a sync and Import say so themselves (`host::came_back`), for a mark that hasn't arrived yet. When such a save is sent, the mark is replaced by one that says the slot is in use.
- **Backups.** The save goes to `deleted/` in that run's backups on every device, and Undo a sync lists it. The launchers also back all saves up first.
- **While a game runs** its device deletes nothing: the mark is dealt with at the next sync without the game. Until then the save isn't sent.
- **Where marks are.** `.savesync.deleted` in the savedata folder has what was done here, whether or not a store knows. A meld store has an item `deleted:SLOT` for each, and a folder store (the mirror too) has the file `.deleted-saves`.
- **Versions that know no marks** (up to 1.0.4) keep the save and go on as before: `deleted:SLOT` isn't a slot name, so they pass the item on and never read it as a save. The deleted slot's own item stays in the store for them, and versions that know marks don't show it. A save played on there comes back everywhere.
- **Marks don't expire.** The store still has the deleted save, and a device can be off for a year. They don't pile up either: one line of about 110 bytes for a slot, however often it is deleted.

## The crate (`crates/savesync`, `aphelion-savesync`)

- `read_savedata(dir)` lists the slots with hash, play time and place.
- `plan(ours, theirs)` decides each of the other side's slots: same, add, replace, keep ours, or conflict.
- `pull(dir, backups, transport)` brings in the other side's new and newer slots. `push(dir, transport)` sends ours.
- `pull_only`, `push_only`, `pull_quiet` and `Watcher` take one game's title ids and leave every other slot alone, in the store and in the savedata folder: a store holds every game's slots. The game process and the phone launchers sync A Crack in Time's only (`host.rs`).
- `Transport` is the other side: `slots`, `fetch`, `store`, and `marks` and `mark` for what was deleted. `DirTransport` is a folder of slots: another device's savedata copied over, or a synced folder.
- `configured(setting)` returns the transport this device is set up with, or none when sync is off. Today that is `APH_SAVESYNC_DIR`, a folder. The launchers call only `configured`, `pull` and `push`, so a new transport needs no launcher change.
- `describe(step)` is one line per step for the log and the launcher.
- The `savesync` binary: `savesync status SAVEDATA` lists slots, and `savesync merge --from OTHER --into SAVEDATA --backups DIR [--dry-run]` is the one-shot import. It backs up `--into` whole first.

## Where it runs

- **Desktop launcher** (`crates/launcher`): pull before the game starts, push after it exits (also when the profile was paired during play), and `--sync`. While the game runs the launcher keeps its store closed and the game process owns sync: the launcher passes the profile's `APH_SAVESYNC_*` settings and `APH_SAVESYNC_SAVEDATA`, and `crates/engine/src/savesync_menu.rs` runs the autosave watcher (`host::watch_start` and `watch_poll`) and registers the menu's Saves page.
- **Launcher window** (`crates/launcher-gui`): for A Crack in Time it only passes the folders, and the game syncs. For the other games it syncs itself, over the same pairing (`save_sync.rs`): the game's saves are sent after it ends, or at the launcher's next start if it was closed by then, and brought in before Play. Play waits at most 4 s for the other devices, and Skip ends that wait. What it did is in the game's `data/logs/save-sync.txt`; a slot that changed on two devices is said in a dialog. Saves, Save sync lists the paired devices and holds every choice below.
- **Save sync helper** (computers, `crates/launcher-gui/src/helper.rs`): the launcher's program with `--save-sync`, no window. While no game runs it sends new saves, asks the other devices every 10 minutes (2 after a miss) and, with the window open, looks for new ones (`crates/savesync/src/standby.rs`). It lets go of the sync home when a game or a launcher wants it and takes it back later. The window starts it. Once a device is paired it also starts with the computer (a launch agent, the Run key, an autostart file, one for each Aphelion folder) and stays when the window closes, unless "Sync in the background" is off (`sync_in_background=0` in launcher.ini). Before that it ends a few seconds after the window. It also ends when the launcher is updated or removed. Home shows where sync stands.
- **In-game menu** (every platform): the Saves page in the F1 menu (Perihelion `saves_page.rs`, through `host::menu`) shows whether sync is on, has Sync now, and pairs a device: one on the same network by comparing three words, or any other by showing this one's code or entering the other's. It uses the game process's one store, and closes it while a pairing holds the sync home's key.
- **Android launcher** (`SaveSync.kt` and `SyncGate.kt`, through `libaphelion_files.so`): asks the other devices for their saves while the home screen is open (`host::fetch`, which touches no save). Play backs the saves up, waits at most 1 s for an answer that isn't there yet, ends whatever is still on the network (`host::hurry`), brings in what arrived (`host::apply`, no network) and starts the game; it says so when a device wasn't reached. A save that wasn't fetched is not lost: the next sync merges it. Nothing in the launcher has the sync store open once the game runs. Push when the launcher comes back from the finished game, and push each autosave from a watcher thread in the game process, as on the Mac. After play a job of Android's (`SyncJob.kt`) sends the saves once there is a network, with the launcher closed, and tries again later while no device is reached. The watcher runs whether or not the phone is paired, and the game finds the library's Saves page table (`aph_savesync_menu_api`) in the same process, so the in-game page pairs and syncs through that one store.

## Games: what is shared and what each game adds

The sync core does not know any one game. It finds every save slot in a savedata folder (a folder named for a PS3 title id: four capital letters and five digits, such as `BCUS98124_SAVE_3`), hashes it, reads its title, place and play time, moves it whole, keeps backups and settles conflicts. What only a game knows sits behind the `Game` trait in `crates/savesync/src/games.rs`:

- `name` and `owns(slot)`: which slots are this game's (A Crack in Time: names starting with `BCUS98124`).
- `meta(slot_dir)`: title, place and play time. The default reads `PARAM.SFO` (text or binary PSF), which every PS3 save has.
- `complete(slot_dir)`: whether a quiet copy taken during play is whole enough to send. The default asks for a `PARAM.SFO`; A Crack in Time checks its `GAME.SAV` layout.
- `merge(a, b)`: an optional field-level merge of two copies, returning the merged files and notes. A Crack in Time's is `acit::merge` (docs/save-merge.md).

A slot of a game nobody registered gets `Generic`: whole slots, the newer play time wins, and the copy it replaces goes to the backups.

**Games that write no play time** (`one_game.rs`). Into the Nexus and Tools of Destruction leave `DETAIL` in `PARAM.SFO` empty, so play time can't say which copy is newer. For each slot a device remembers the hashes of the store's versions it has already dealt with (`seen.txt` in the sync home):

- Only the store's copy changed: it replaces ours, which goes to the backups. Only ours changed: it is sent.
- Both changed: ours stays, the other goes to the backups as `NAME.other`, and the player is told. Ours isn't sent until the game saves to that slot again, so a copy nobody went on with doesn't replace another device's.
- A slot on both sides that the device remembers nothing about counts as changed on both, unless the copies are equal.

The store doesn't settle versions of these slots that devices saved apart: it keeps them all until a device saves the slot again. An app from before this settles them by hash, for every device; the copy it passes over is in the backups of the device that made it. The desktop launcher calls this part (`crates/launcher-gui`, `save_sync.rs`).

**Adding a game.** Write a `struct` that implements `Game` (only `name` and `owns` are required), add it to `GAMES` in games.rs, and add a test with two synthetic copies of a slot. Give it a `merge` once its save layout is mapped (a `docs/save-format.md` of its own), and a `complete` that checks that layout. Nothing else changes: the launchers, transports and the network manifest are the same for every game, and a game Perihelion runs that Aphelion has no rules for already syncs whole slots.

## Device to device

Saves sync directly between paired devices with [meld](https://github.com/petralithic/meld), over iroh: no account and no server. `crates/savesync/src/peers.rs` (feature `net`, on by default) is the transport.

**What is stored.** Each slot is one meld `Heads` item, keyed by its folder name (`BCUS98124_SAVE_3`). Its content is the slot's files. Each version carries a stamp (time and device) and the versions it replaces. Devices exchange items, and merging items is a pure join, so a device or relay that can't read the content still passes it on correctly. When two devices changed a slot between syncs, the item holds both versions until a device settles them with the slot's game merge (`Game::merge`, A Crack in Time's field merge; whole-slot newest play time for other games) and writes the result, which replaces both everywhere. Replaced local slots still go to the backups, as before.

**Pairing.** A device is its ed25519 key in its sync home (`APH_SAVESYNC_HOME`: the Mac profile's `sync/` folder, the phone app's `sync/` folder). One device shows a one-time ticket (`meld1...`) and the other enters it. From then on each trusts the other's key, and a ticket works once.
- By itself: with Aphelion open on two devices on the same network they pair without a code. When only one has saves nobody is asked; when both have, each asks once whether the other is the player's, and they pair when both say yes. This happens only while Aphelion or a game is open: the helper and the phone's job after play sync with paired devices only. Each says so when a device was added, and Saves has a way to remove it and to turn this off (Pair by itself on this network). Whoever is on the network with Aphelion open and no saves can pair this way and get a copy of the saves: turn it off on a network you share with strangers.
- On the same network, in the game on both devices: F1 (or the PS button, the touchpad, L3+R3) > Saves > Pair a device on this network. Pick the other device on either one, check that both show the same three words, and say yes on both. No code to type.
- In the game, on any platform and any network: F1 > Saves > Pair a device: show a code (on screen and on the clipboard, waiting 10 minutes) or enter a code (Paste, Ctrl+V or Cmd+V, Square on a pad, or type it).
- Computer: `aphelion play --pair` shows a ticket and waits 10 minutes for it to be used; `--pair-with TICKET` uses the other device's.
- Phone: Saves, Pair a device: Show a ticket (copied to the clipboard), or Enter a ticket (pasted in when the clipboard has one).

**On the same network.** `crates/savesync/src/nearby.rs` announces the device by its name over mDNS, while that page is open or devices pair by themselves, and lists the others doing the same. For the page it uses the sync home's key on an endpoint of its own with no relays, so the game's store is closed meanwhile. The connection is encrypted to the other device's key, and the three words are drawn from both keys and a fresh random value of each side (the caller commits to its value first), so a device in between would show different words on each. Hanging up and calling again until they match is held off too: after five calls the player here didn't answer, with a longer wait after each, no more are taken until the page is opened again. Each answer names the words it is about, so a yes meant for one device can't pair another that asked meanwhile. Neither device trusts the other until both players have said yes, and nothing about the saves is sent before. A network that keeps its devices apart (guest Wi-Fi) or blocks multicast shows none: use a code there. On Android the library holds a Wi-Fi multicast lock while the page looks. Neither pairing nor the syncs after it need the internet on one network.

**Reaching each other.** iroh finds a paired device by its key through n0's public address lookup and connects directly, through NATs where it can and through n0's public relays where it can't. Traffic is end-to-end encrypted to the other device's key, so relays see only ciphertext. Each sync asks every paired device at once, for up to 8 s, and skips the ones that don't answer; when one brought something, the others that answered are told right after. `APH_SAVESYNC_RELAYS=off` keeps to direct addresses (one network, or tests).

**Devices that are never on together.** The player can keep a copy in their own cloud storage: one file, `Aphelion saves.aphsync`, in a folder that Google Drive, iCloud Drive or Dropbox syncs (computers), or a document of such an app (Android, `CloudCopy.kt`). Every sync merges it in and writes back what it lacks, so each device that uses the same file has the latest saves while the others are off (`crates/savesync/src/cloud.rs`). It holds the saves as they are, not encrypted; whoever can open the file can read them. Two launchers sync when both are on, and a sync made while the other device is off waits in the local store for the next one. An always-on machine running `meld-peer --home DIR` (meld's relay, which holds items without reading them) gives every device a meeting point. Pair each device with it like any other device. It is optional.

## Logs

A phone can send its game logs to the paired devices (Settings > Diagnostics > Send logs to my devices, off until turned on). They arrive in `logs/<device>/` in the other device's sync home, the newest 20 of each device. While a game runs its log goes along about once a minute, only what is new of it, and one cut short goes on later. Only a paired device is listened to. The code and the wire are in `crates/savesync/src/logs.rs`.

## Turning it on

1. Open Aphelion on both devices on one network: they pair by themselves. Otherwise, in the game on either one, F1 > Saves > Pair a device: show a code, and enter that code on the other (its in-game Saves page or the phone launcher's Saves, Pair a device, Enter a ticket). Or on a computer, `aphelion play --pair` or `--pair-with TICKET`.
2. That's all. Each Play pulls first, each autosave is pushed, and each launcher pushes again when the game closes. `aphelion play --sync` and the phone's Sync now sync by hand; `savesync.log` on the phone lists what moved.
3. Optional: run `meld-peer` on a machine that is always on and pair both devices with it, so a save made while the other device is off waits there.

