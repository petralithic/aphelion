# Replay benchmarks

Playing a level to measure a change takes minutes and varies from run to run. These benchmarks record real work from the game once, replay it outside the game in seconds, and check every result against what the game produced. Use them to compare versions of the code, then confirm a gain in the game.

Recordings hold game data. Keep them out of the repository and never share them.

| Bench | What it replays | Crate |
| --- | --- | --- |
| SPU jobs | Runs of co-processor jobs, through the Rust version and the lifted code | `crates/engine` (`replay`), `crates/lifted-replay` |
| PPU functions | Calls of the main thread's hottest lifted functions | `crates/ppu-replay` |
| GPU frames | Whole frames through the renderer | Perihelion's `rsx-gpu-replay` |

## SPU jobs

**Record.** Start the game with `APH_RECORD=all` and `APH_RECORD_DIR=DIR`, and turn off the Rust versions (`APH_NATIVE_BOUNDS=0`, `APH_NATIVE_XFORM=0`, `APH_NATIVE_COLLIDE=0`) so the results come from the original code. `APH_RECORD` also takes job names joined with `+`: `bounds`, `xform`, `collide`, `tie`, `prerender`, `vtx`, `vtx-xf`, `vtx-cull`.

| Switch | What it limits | Default |
| --- | --- | --- |
| `APH_RECORD_RUNS` | Runs kept per job | 3000 |
| `APH_RECORD_MB` | Megabytes per file | 400 |
| `APH_RECORD_GAP_MS` | Time between two kept runs of a job | 20 |

Each run holds the registers and local store at entry and exit and every transfer in between. The file format is at the top of `crates/engine/src/replay.rs`.

**Run.**

```sh
export APH_REPLAY_DIR=DIR
cargo bench -p aphelion-engine --bench replay            # the Rust versions
cargo bench -p aphelion-lifted-replay --bench lifted     # the lifted code against Rust
```

By default 64 runs per job are replayed, checked and timed. `APH_REPLAY_FULL=1` uses every run: give that number in a pull request. `APH_REPLAY_COLD=1` empties the caches before each run. Without recordings the benches say what they skipped and pass.

The second bench compiles the lifted jobs from a game build in the same checkout (`games/acit/out/BCUS98124-1.20/spu`); `APH_LIFTED_SPU` and `APH_PS3RECOMP` point elsewhere.

**The tests** (`cargo test --release -p aphelion-lifted-replay --lib`) need a lift of their own, as the game runs the physics job in Rust and its lift lacks some modules the tests compare with. `cargo run --release --manifest-path games/acit/rust/acit-lift/Cargo.toml --bin lift-spu-jobs -- --replay DIR LIFT` copies the lift (`LIFT`, a build's `out/BCUS98124-1.20`) and adds them; then build and run the tests with `APH_LIFTED_SPU=DIR/spu`. The physics tests fail on a lift without them. With `APH_REPLAY_DIR` set, a test whose job has no recording there fails; without it, those tests are skipped. Each says how many recorded runs it had.

**Add a job.** A new Rust version takes one line in `aphelion_engine::replay::rust_kernel`. A new job to record takes a line in the lifter's `RECORDED`, a `Job` in `replay.rs` and an entry in `JOBS` in `crates/lifted-replay/build.rs`.

**A difference is a fault until shown otherwise.** The only bytes that may differ are the job's own dead stack (`Job::dead`) and registers its callers don't keep. What a job sends to main memory has to match in every byte, and that includes bytes that look unused. Replaying a command only from its own recorded store isn't enough where the game runs many on one copy: run them one after another as well. The one-lane contact tests (#922) differed in leftovers that a check had been written to accept, and the game read them (#935).

**Left out:** the runtime's own transfer cost, and the cache contents of a real frame.

## PPU functions

**Record.** Build the game with `APH_PPU_RECORDER=1` in the environment of the lift (update 1.20 only), then start it with `APH_PPU_RECORD=all` and `APH_PPU_RECORD_DIR=DIR`. For each kept call the game forks, and the child records the memory pages the call touched. A call that waits on another thread is dropped after 2 seconds. Ordinary builds carry none of this.

**Pick functions.** `ppu-profile SAMPLE [RECOMP]` ranks lifted functions by time from a macOS `sample` report. `ppu-closure RECOMP FUNC...` says what a function can reach and whether it can be replayed. The recorded list is `PPU_RECORDED_120` in acit-lift.

**Run.**

```sh
export APH_PPU_REPLAY_DIR=DIR
cargo build --release -p aphelion-ppu-replay
target/release/ppu-replay --reps 20        # check and time every call
cargo bench -p aphelion-ppu-replay
```

It exits 1 when a call's registers or memory differ. `--subtree` checks only what a caller can see, for a Rust version of a whole subtree. The total is weighted by how often the game makes each call.

To compare a variant, build into another `CARGO_TARGET_DIR` with `APH_PPU_HEADER` (another `ppu_recomp.h`), `APH_PPU_CFLAGS` or `APH_PPU_LTO=off`. `APH_PPU_RECOMP` names the lift (default `games/acit/out/BCUS98124-1.20/recomp`).

**Left out:** the runtime, waits on jobs, the renderer, and cache misses on a full frame's data.

## GPU frames

**Record.** Start the game with `RSX_CAPTURE=DIR`. From `RSX_CAPTURE_AT_S` seconds after the first frame (60) it records `RSX_CAPTURE_FRAMES` frames (150), at a few frames a second. Record again when the renderer's state variables change: the replay refuses a capture that doesn't match.

**Build.** In a Perihelion checkout, configure `ps3recomp` with `-DPS3RECOMP_RSX_VULKAN=ON -DPS3RECOMP_GPU_REPLAY=ON` and build the `rsx-gpu-replay` target.

**Run.** The renderer isn't repeatable to the last pixel, so compare with a baseline from an unchanged build and allow a few pixels:

```sh
rsx-gpu-replay DIR --scale 1 --loops 0 --png base          # the unchanged build
rsx-gpu-replay DIR --scale 1 --ref base --ref-pixels 200   # your build
```

Timed loops report GPU time a frame, the walker's CPU time, render passes and the most expensive passes. `--scale 2` renders at twice the resolution. Compare medians, and leave out the first loop, which compiles the shaders.

**Left out:** how the game's threads and the GPU wait on each other in play.

## Shader keys

The first time an area comes into view, its shaders and pipelines have to be compiled. `games/acit/shaders/keys.skeys` lists them, so a new profile compiles them ahead of time (`crates/engine/src/shader_keys.rs`). The list holds hashes, lengths and pipeline state, no shader programs.

To extend it, play the area with a warm cache, then build the list from that run's cache files in a Perihelion checkout:

```sh
cargo run --release -p perihelion-dev --bin shader-keys -- build -o keys.skeys \
  --programs CACHE/program-list.bin --pipelines CACHE/pipeline-list.bin
```

`program-list.bin` holds the game's own shader code: never commit it. Rebuild the list when the runtime's record sizes change, because it ignores a list made for others.
