# Modding Aphelion

A mod is a folder in the launcher's `mods\` folder (or a `.zip` installed from the Mods page). It can do any mix of three things:

| Part | What it does |
|---|---|
| `files\` | Replaces game files. Laid out like the game folder (`files\PS3_GAME\USRDIR\packed\...`); the game reads a mod's copy instead of its own. |
| `"settings"` in mod.json | Sets game settings (the names in settings.txt) while the mod is on. |
| `"code"` in mod.json | Turns on a code mod built into the game: it can hook game functions, read and write game memory, and react to frames and level changes. |

```json
{
  "name": "My mod",
  "version": "1.0",
  "author": "you",
  "description": "What it does.",
  "code": "my_mod",
  "settings": { "SOME_SETTING": "1" }
}
```

**Priority.** The Mods page lists the mods that are on, highest priority first. For files, the higher mod's copy wins. For code, the higher mod's hooks run first: they wrap the hooks of the mods below.

## Code mods

Code mods are Rust crates built into the game. The game never loads a library or script at run time, so a code mod reaches players only through a game build that includes it. A mod folder turns one on: its mod.json `"code"` names a mod built into the game, and the game starts that mod when the folder's mod is on.

To write one:

1. Make a crate next to [`crates/mod-level-gift`](../../../crates/mod-level-gift), the example to start from ([`crates/mod-lua-errors`](../../../crates/mod-lua-errors) shows a hook). It depends on [`aphelion-mod-api`](../../../crates/mod-api), which is the whole API.
2. Export one `Mod`:

   ```rust
   use aphelion_mod_api::{Host, Mod};

   pub const MOD: Mod = Mod { name: "my_mod", init };

   fn init(host: &'static dyn Host) -> Result<(), String> {
       host.log("loaded");
       Ok(()) // Err(...): the mod is taken out again and the game goes on
   }
   ```

3. In `crates/engine/Cargo.toml`, add the crate as an optional dependency and a `mod-my-mod` feature. Then add `MOD` to `BUILT_IN` in `crates/engine/src/acit/mods.rs` behind that feature.
4. Build the game with the feature on: `-DAPH_ENGINE_FEATURES=mod-my-mod` (comma-separated for several).
5. Ship a mod folder whose mod.json has `"code": "my_mod"`, plus any files and settings it needs.

`init` runs once, on the main thread. At that point the game's code and data are in memory, but none of the game's code has run yet. The `Host` it gets is the mod's own for the whole run, so keep it in a static. [`examples/mods/lua_errors`](../examples/mods/lua_errors) is the mod folder for the example.

### The player

These name what they do, not where it is, so they work on every platform and with every version of the game. Use them before a hook.

- `host.add_bolts(n)` and `host.heal()` do what the game's own scripts do. Call them from anywhere. They happen between two frames, or at the start of the next level if none is running.
- `host.weapon_in_hand()` is the id of the weapon the player holds.
- `host.weapon(id)` has the level, experience and ammo of one they own.
- `host.on_weapon(cb)` calls `cb(old, new)` when they switch.

[`crates/mod-level-gift`](../../../crates/mod-level-gift) uses most of these.

### Hooking a function

The game is PS3 code recompiled to native code, with one native function per guest function. Guest functions are identified by their PS3 address: `func_0050A83C` in the recompiled source is the function at `0x0050A83C`.

```rust
use aphelion_mod_api::{Original, Ppu};

static ORIGINAL: Original = Original::new();

unsafe extern "C" fn my_hook(ctx: *mut Ppu) {
    // arguments: (*ctx).gpr[3], gpr[4], ... (floats: fpr[1], ...)
    unsafe { ORIGINAL.call(ctx) } // the game's own behaviour (or the next mod's hook)
    // result: (*ctx).gpr[3] (or fpr[1]): change it here to change what the caller gets
}

host.hook(0x0050_A83C, my_hook, &ORIGINAL)?;
```

- If you skip `ORIGINAL.call`, the hook replaces the function. In that case, set `gpr[3]` to the result the caller expects.
- The game fills `ORIGINAL` before the hook goes live.
- `hook` fails with one of these:
  - `NoFunction`: no function starts at that address.
  - `NotHookable`: the function has no hook pad. Only Windows x86-64 builds have them.
  - `AlreadyHooked`: this hook is already on that function.
- `unhook` removes yours, as long as no later mod's hook wraps it.
- `find_function(addr)` returns the game's own code for a function. You can call it from inside a hook to run another guest function on the hook's registers. It changes those registers, so save the ones you need first.
- Panics never reach the game. A mod whose `init` panics is taken out, and a frame or level callback that panics skips that frame's remaining callbacks. A hook is called straight from game code, so a panic there stops the game: don't panic in hooks.

**Calls that skip a hook.** The compiler folds some small functions into their callers, and the calls it folded don't pass through the function's entry. On arm64 a hook on any function not on the list below is refused, since its callers may leave old values in registers it does not read. To make a function fully hookable, add it to the list of the game's version, [`versions/BCUS98124-1.20-mod-hookable.txt`](../versions/BCUS98124-1.20-mod-hookable.txt) for update 1.20. The next build then never folds that function, so every call is seen. Functions already on that list:

| Update 1.20 | USA disc | What it is |
|---|---|---|
| `0x0050B0DC` | `0x0050A83C` | `luaD_throw`: a Lua error is raised |
| `0x0029A57C` | `0x0029A4F4` | Stores the current level id |

### Memory

PS3 memory is big-endian. `host.read32(addr)`, `read8/16`, `read_f32` and `write8/16/32`, `write_f32` read and write it, and `host.guest_base()` is guest address 0. Before you touch an address you didn't get from the game itself, check `host.guest_valid(addr, len)`.

### Events

- `host.on_frame(cb)` calls `cb(frame)` once per frame.
- `host.on_level(cb)` calls `cb(old, new)` when the level changes. Level `0` means loading and `22` means the menus.
- `host.current_level()` returns the current level.

Both callbacks run on the game's main thread at its frame end. Read and write memory there, but don't call game functions.

### Other calls

- `host.log(line)` writes a line to `log.txt`, prefixed with `[mod <id>]`.
- `host.mod_dir()` returns the mod's folder, so the mod can load its own files.
- `host.setting("NAME")` reads a game setting, including the mod's own `"settings"`.
- `host.game_version()` is the game's version string.

## Safety and troubleshooting

- A code mod runs inside the game, with the same access to the PC as the game. It is compiled into the build, so it comes from whoever built the game. The launcher marks these mods **runs code**.
- **Safe mode** (Mods page → Code mods) starts the game without any mod's code. Those mods' files and settings still apply.
- `log.txt` records:
  - every mod that starts;
  - every hook installed, with the mod's id and the function's address;
  - every mod refused, and why (for example, a `"code"` this build doesn't include).
- If the game crashes, the crash report lists the code mods that were loaded and the functions they hooked.
