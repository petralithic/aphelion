# What a log says

A log should be enough to say why a run was slow, hot or stuck. `cargo run -q --release -p aphelion-frame-profile --bin read-log -- LOG` prints the short version: device and settings, the frame limit, frame rate by place, heat and power, the busiest threads, the worst frames.

| Line | When | What |
|---|---|---|
| `[about]` | at the start | Device, chip, system, build; cores and memory; each setting that is not at its default; what Battery saver changed. About 5 s later the screen's rate, the graphics chip and its driver. |
| `[limit]` | at the start and at each change | The frame limit and why. |
| `[place]` | when the level changes | The level, the one before, and the seconds spent there. |
| `[perf]` | every 10 s | Frame times, then `level`, `level_id`, `doing` (seconds of each: load, movie, settings, main-menu, cutscene, menu, hoverboots, space, play), `camera` (its position, which follows the hero or the ship), `checkpoint` (as the game last saved it), `limit`, `why`, `render` (the scene's size). |
| `[heat]` | every 10 s | See below. |

`unknown` means the system does not give the value to an app. Nothing is worked out in its place.

## `[heat]`

- `battery_c`, `battery` (percent), `plugged`, `volts`.
- `ma` and `watts`: below 0 the battery drains. Android asks for that sign, but some phones give it the other way round, and some in milliamperes. An unplugged reading while the game runs can only be a drain, so it shows which: `current_sign=android` or `reversed`. A phone on its charger since the start gives `ma=unknown` and the reading as it came, `current_raw`. A phone with two battery cells may give one cell's current, so half the watts.
- `thermal_status` (0 none to 6 shutdown) and `thermal_headroom` (1.0 is where Android slows the phone down; 0.00 is a cool phone, not a missing value).
- `mhz`: for each group of cores, the mean clock, the most it may run at now, and the most it can. The middle one going down is the phone cooling itself.
- `gpu_mhz` and `gpu_busy`: most phones keep these from apps.
- `cpu` (percent of one core, all threads), `rss_mb`, `busy` (`name:thread:percent of a core`).

On a computer only `thermal`, `cpu` and, on Linux, `rss_mb` are there.

## Size and privacy

These lines add about 0.3 MB an hour. On a phone each run has its own file, cut to its start and its newest 4 MB when it passes 8 MB. The new lines hold no names, accounts, folders or addresses: a setting with a folder in it reads `(set)`.
