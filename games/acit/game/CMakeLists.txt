cmake_minimum_required(VERSION 3.20)
# macOS: run on macOS 14 and later. Without a target the SDK's own version is
# the minimum, so a build made on a newer Mac would not start on an older one.
# APIs newer than the target stay in use behind @available /
# __builtin_available checks (-Werror=unguarded-availability-new below).
# Must be set before project().
if(APPLE AND NOT CMAKE_OSX_DEPLOYMENT_TARGET AND NOT DEFINED ENV{MACOSX_DEPLOYMENT_TARGET})
    set(CMAKE_OSX_DEPLOYMENT_TARGET "14.0" CACHE STRING "Minimum macOS version" FORCE)
endif()
project(acit
    VERSION 0.1.0
    LANGUAGES C CXX
    DESCRIPTION "Recompiled PS3 game project (ps3recomp)"
)
# CMake before 3.31 doesn't set this, and the Android SDK's is 3.22. The tools this build and the
# runtime's run are the host's.
if(NOT DEFINED CMAKE_HOST_EXECUTABLE_SUFFIX AND CMAKE_HOST_WIN32)
    set(CMAKE_HOST_EXECUTABLE_SUFFIX ".exe")
endif()
# The game to build: its folder under games/. Everything A Crack in Time's addresses are in (its
# hooks and the check for them, the hot code lists, the engine's own part) stays out of another
# game's build, whose lift acit-lift's `pipeline --game` makes.
set(APH_GAME "acit" CACHE STRING "The game to build: a folder under games/")
if(APH_GAME STREQUAL "acit")
    set(APH_ACIT ON)
    set(APH_EXE_NAME ACIT)
else()
    set(APH_ACIT OFF)
    string(TOUPPER "${APH_GAME}" APH_EXE_NAME)
endif()

# ---------------------------------------------------------------------------
# Standards
# ---------------------------------------------------------------------------
set(CMAKE_C_STANDARD 17)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
if(APPLE)
    # A call to an API newer than the deployment target must be guarded.
    add_compile_options(-Werror=unguarded-availability-new)
    # Release builds link with ThinLTO, the runtime and the lifted code
    # together, so calls between them can inline. On 1.20 unlocked (M1 Pro) it
    # was ahead in three pairs out of three, 62.5 -> 64.4 FPS on average, 1%
    # lows up in each pair. The link takes longer; the cache keeps rebuilds of
    # unchanged files cheap. APH_MAC_THINLTO=OFF builds without it.
    option(APH_MAC_THINLTO "Link macOS Release builds with ThinLTO" ON)
    # APH_LTO_CACHE: the ThinLTO cache, by default in the build tree. A directory shared by
    # several build trees reuses the backend's work for modules whose bitcode is identical
    # (the same path, or objects sccache served from another worktree).
    # Relative: links run in the build tree, and libLTO takes a "%" in the path for its own
    # placeholder and then finds no such folder.
    set(APH_LTO_CACHE "lto-cache" CACHE STRING "ThinLTO cache directory")
    # A build tree from before 1.1.0 remembers the whole path.
    if(APH_LTO_CACHE STREQUAL "${CMAKE_BINARY_DIR}/lto-cache")
        set(APH_LTO_CACHE "lto-cache")
    endif()
    if(APH_MAC_THINLTO AND CMAKE_BUILD_TYPE STREQUAL "Release")
        add_compile_options(-flto=thin)
        # Pruned to entries used in the last two days and at most 5% of the free disk space:
        # each lift's modules are about 235 MB of cache.
        add_link_options(-flto=thin "LINKER:-cache_path_lto,${APH_LTO_CACHE}"
                         "LINKER:-prune_after_lto,172800" "LINKER:-max_relative_cache_size_lto,5")
        # APH_LTO_THREADS: the LTO backend's threads (libLTO -threads; 0 = one per core). The
        # link is the build's largest process: on 1.20 with an empty cache (M1 Pro) 6 threads
        # peaked at 2.8 GB footprint against 3.9 GB for the default 10, the same binary, the
        # link 177 s against 161 s (averages of 3 and 4 links). Links from the cache don't
        # run the backend.
        set(APH_LTO_THREADS 6 CACHE STRING "ThinLTO backend threads (0 = one per core)")
        if(APH_LTO_THREADS GREATER 0)
            add_link_options("LINKER:-mllvm,-threads=${APH_LTO_THREADS}")
        endif()
        # The LTO backend optimizes the lifted code again: the same capture-tracking
        # limit as its compile (APH_CTX_FLAGS below).
        add_link_options("LINKER:-mllvm,-capture-tracking-max-uses-to-explore=2000"
                         "LINKER:-mllvm,-dse-memoryssa-scanlimit=2000"
                         "LINKER:-mllvm,-dse-memoryssa-walklimit=2000"
                         "LINKER:-mllvm,-inline-threshold=500")
    endif()
endif()
# Clang profile-guided optimization (BUILDING.md, "Profile-guided build").
# APH_PGO=generate builds an instrumented game that writes raw profiles into
# APH_PGO_DIR/raw; APH_PGO=use builds with APH_PGO_DIR/game.profdata, merged from
# them. acit-lift's pipeline picks the mode (APH_PGO=auto there). Everything compiled
# here gets it: the lifted PPU and SPU code and the runtime. The Rust engine kernels
# (crates/engine, built by cargo below) are not profiled. The profile comes from
# running the game's own code, so it lives with the lift's output (out/), never in the
# repository, and each lift needs its own.
set(APH_PGO "" CACHE STRING "Clang PGO: empty (off), generate or use")
set(APH_PGO_DIR "" CACHE PATH "Where APH_PGO keeps its raw profiles and game.profdata")
if(APH_PGO)
    if(NOT CMAKE_C_COMPILER_ID MATCHES "Clang" OR NOT CMAKE_CXX_COMPILER_ID MATCHES "Clang")
        message(FATAL_ERROR "APH_PGO needs Clang")
    endif()
    if(NOT APH_PGO_DIR)
        message(FATAL_ERROR "APH_PGO needs APH_PGO_DIR")
    endif()
    if(APH_PGO STREQUAL "generate")
        # %p: one file per process; %c: continuous mode, so the counters are in the
        # file while the game runs and survive however it exits.
        set(_aph_pgo_flag "-fprofile-instr-generate=${APH_PGO_DIR}/raw/aph-%p%c.profraw")
        add_compile_options("${_aph_pgo_flag}")
        add_link_options("${_aph_pgo_flag}")
        file(MAKE_DIRECTORY "${APH_PGO_DIR}/raw")
        # The raw profiles can only be merged by the llvm-profdata of this compiler (the
        # formats are versioned): the one beside it, or Xcode's for Apple's clang.
        # pgo-profile merge (rust/acit-lift) reads the path from here.
        get_filename_component(_aph_cc_dir "${CMAKE_CXX_COMPILER}" DIRECTORY)
        find_program(_aph_profdata llvm-profdata HINTS "${_aph_cc_dir}" NO_DEFAULT_PATH NO_CACHE)
        if(NOT _aph_profdata AND CMAKE_CXX_COMPILER_ID STREQUAL "AppleClang")
            execute_process(COMMAND xcrun --find llvm-profdata OUTPUT_VARIABLE _aph_profdata
                            OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
        endif()
        if(NOT _aph_profdata)
            message(FATAL_ERROR "APH_PGO=generate: no llvm-profdata beside ${CMAKE_CXX_COMPILER}")
        endif()
        file(WRITE "${APH_PGO_DIR}/llvm-profdata.txt" "${_aph_profdata}\n")
    elseif(APH_PGO STREQUAL "use")
        if(NOT EXISTS "${APH_PGO_DIR}/game.profdata")
            message(FATAL_ERROR "APH_PGO=use: no ${APH_PGO_DIR}/game.profdata (merge the raw profiles first)")
        endif()
        # A profile from another lift still builds (the functions that changed are built
        # unprofiled, and -Wno-profile-instr-out-of-date keeps that quiet per function),
        # so say it once here. pgo-profile merge records the lift's stamp beside it.
        set(_aph_lift_stamp "${APH_PGO_DIR}/../.lift-stamp")
        if(EXISTS "${APH_PGO_DIR}/lift-stamp" AND EXISTS "${_aph_lift_stamp}")
            file(READ "${APH_PGO_DIR}/lift-stamp" _aph_trained)
            file(READ "${_aph_lift_stamp}" _aph_current)
            if(NOT _aph_trained STREQUAL _aph_current)
                message(WARNING "APH_PGO=use: game.profdata was trained on another lift; train it again (BUILDING.md)")
            endif()
        elseif(EXISTS "${_aph_lift_stamp}" AND "${_aph_lift_stamp}" IS_NEWER_THAN "${APH_PGO_DIR}/game.profdata")
            message(WARNING "APH_PGO=use: game.profdata is older than the lift; train it again (BUILDING.md)")
        endif()
        # Functions the route never ran, or that changed since, are built as usual.
        add_compile_options("-fprofile-instr-use=${APH_PGO_DIR}/game.profdata"
                            -Wno-profile-instr-unprofiled -Wno-profile-instr-out-of-date)
        # The compiler reads the profile but make doesn't know it, so its hash goes into
        # the flags: a new profile rebuilds everything, the same one rebuilds nothing.
        file(MD5 "${APH_PGO_DIR}/game.profdata" _aph_pgo_md5)
        add_compile_definitions(APH_PGO_PROFILE=${_aph_pgo_md5})
        set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${APH_PGO_DIR}/game.profdata")
    else()
        message(FATAL_ERROR "APH_PGO is '${APH_PGO}': use generate, use or leave it empty")
    endif()
endif()

# Prefer Ninja if available
if(NOT CMAKE_GENERATOR MATCHES "Ninja" AND NOT DEFINED ENV{CMAKE_GENERATOR})
    message(STATUS "Tip: use -G Ninja for faster builds")
endif()

# ---------------------------------------------------------------------------
# The two directories this project is built from
# ---------------------------------------------------------------------------
# PS3RECOMP_DIR is the toolkit checkout: include/, runtime/, libs/, tools/.
# RECOMP_DIR is where the lifter's output for THIS game lives. They are
# separate on purpose -- a port keeps its generated code in its own tree and
# points at whatever toolkit checkout it is building against:
#
#   cmake -B build -G Ninja \
#         -DPS3RECOMP_DIR=/path/to/ps3recomp \
#         -DRECOMP_DIR=/path/to/my_game/recompiled
#
if(NOT DEFINED PS3RECOMP_DIR)
    # Default: this project is still sitting inside ps3recomp/templates/project/
    get_filename_component(PS3RECOMP_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../tools/perihelion/ps3recomp" ABSOLUTE)
endif()
get_filename_component(PS3RECOMP_DIR "${PS3RECOMP_DIR}" ABSOLUTE)

set(RECOMP_DIR "${CMAKE_CURRENT_SOURCE_DIR}/recompiled" CACHE PATH
    "Directory holding the lifter's output: ppu_recomp.h and the lifted sources")
get_filename_component(RECOMP_DIR "${RECOMP_DIR}" ABSOLUTE)

message(STATUS "ps3recomp SDK:   ${PS3RECOMP_DIR}")
message(STATUS "Lifted output:   ${RECOMP_DIR}")

if(NOT EXISTS "${RECOMP_DIR}/ppu_recomp.h")
    message(FATAL_ERROR
        "No ppu_recomp.h in ${RECOMP_DIR}.\n"
        "That header and the lifted sources beside it are what "
        "Perihelion's PPU lifter writes (the launcher's or acit-lift pipeline's lift). Run it, drop its output there, "
        "or point -DRECOMP_DIR= at wherever it already is.")
endif()

# The lifted translation units. A game's lift is hundreds of generated files,
# so they are globbed rather than listed; re-run CMake after a fresh lift.
file(GLOB RECOMP_SOURCES CONFIGURE_DEPENDS
    "${RECOMP_DIR}/*.c"
    "${RECOMP_DIR}/*.cpp"
)
if(NOT RECOMP_SOURCES)
    message(FATAL_ERROR
        "${RECOMP_DIR} has a ppu_recomp.h but no .c or .cpp beside it. The "
        "lifted functions and the function table live in those; without them "
        "there is nothing to run.")
endif()
list(LENGTH RECOMP_SOURCES RECOMP_SOURCE_COUNT)
message(STATUS "Lifted sources:  ${RECOMP_SOURCE_COUNT} file(s)")

# ---------------------------------------------------------------------------
# ps3recomp runtime library
# ---------------------------------------------------------------------------
# Built from source as a subdirectory rather than imported as a prebuilt
# archive. A static library carries none of its own link requirements, so an
# imported one arrives without SDL2, pthreads, the Metal frameworks or the
# Winsock/XInput imports -- the link then fails on every platform for a
# different reason. add_subdirectory hands all of that over with the target.
# The lifted code is built for AVX2 + FMA (main() checks the CPU); the runtime too.
# x86-64 hosts: the lifted code is built for AVX2 + FMA (hardware fma for PPC
# fmadd; main() checks the CPU), and so is the runtime. Other hosts keep the
# baseline flags.
set(APH_SIMD_FLAGS "")
# MinGW: the lifted code's extern data (the guest-memory gate, the SPU
# reservation bitmap) is in this image, never a DLL -- address it directly
# instead of through an auto-import stub (.refptr), one load less per access.
set(APH_LIFTED_FLAGS "")
if(WIN32 AND NOT MSVC)
    set(APH_LIFTED_FLAGS "-fno-auto-import")
endif()
# Nothing this game runs sets XER[SO] (compilers emit no OE=1 instruction or
# mtxer; the lifts have some only in data decoded as code, and each checks at
# run time, stopping the game with its address if one ever would), so the
# compares copy a constant 0 into CR instead of loading XER (ppu_recomp.h, PPU_SO).
if(APH_ACIT)
    list(APPEND APH_LIFTED_FLAGS "-DPPU_SO_ALWAYS_ZERO")
endif()
# Lifted PPU functions take their context restrict and noescape (PPU_NOALIAS in
# ppu_recomp.h), so guest registers stay in host registers across guest stores
# and the slow-path calls that don't take ctx. LLVM's capture tracking gives up
# on a pointer after 100 uses and then treats it as escaped, and a lifted
# function names ctx hundreds of times: without a higher limit the qualifier
# does nothing in exactly the big functions. 2000 gets nearly all of it (a
# lifted file's loads: 145.8k at the default, 117.2k at 2000, 115.4k from
# 8000 up); 100000 made the LTO link several times slower.
if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    list(APPEND APH_LIFTED_FLAGS "-mllvm" "-capture-tracking-max-uses-to-explore=2000")
    # Dead-store elimination has its own walk limits (150 and 90 memory accesses),
    # which one guest instruction's context traffic uses up quickly: at 2000 a
    # store the guest overwrites before anything reads it goes in the big functions
    # too (a lifted file: 83.0k stores against 78.3k; replay bench 1% faster).
    list(APPEND APH_LIFTED_FLAGS "-mllvm" "-dse-memoryssa-scanlimit=2000"
                                     "-mllvm" "-dse-memoryssa-walklimit=2000")
    # A higher inline threshold (500, from 225) lets the many small lifted functions be
    # inlined into their callers, guest values and flags then flow through them: replay
    # bench 2.5% faster, the lifted code 4% bigger. The LTO backend uses it too.
    list(APPEND APH_LIFTED_FLAGS "-mllvm" "-inline-threshold=500")
endif()
# Arm hosts (Mac, Android) take the FPU's NaN instead of rebuilding PPC's
# (PPU_FAST_FP in ppu_recomp.h). With FPCR.DN off, aarch64 already matches PPC
# where it counts: the default NaN is the positive 0x7FF8..., a single operand
# NaN is quieted with its sign and payload, and frsp truncates a payload the same
# way. They differ only on a signalling NaN after a quiet one, two NaN operands,
# and the sign of a NaN through the negating fmadd forms. Every recorded call on
# the PPU replay bench stays bit-exact; the bench is 3.6-6.1% faster. x86's
# default NaN is negative, so it keeps the checks.
if(CMAKE_SYSTEM_PROCESSOR MATCHES "arm64|aarch64|ARM64")
    list(APPEND APH_LIFTED_FLAGS "-DPPU_FAST_FP")
endif()
# APH_CPU_COMPAT=ON: the older-CPU build, ACIT_compat.exe, for CPUs without
# AVX2/FMA/BMI2 (Sandy/Ivy Bridge, AMD FX and older). x86-64-v2 (SSE4.2 + POPCNT,
# Intel Nehalem / AMD Bulldozer, 2008-2011 on). PPC fmadd then goes through
# libm's exact software fma(): the same results, slower. The launcher picks
# this exe on such CPUs (Settings > Performance > Game build). A build tree of
# its own: game/build-win-compat.
option(APH_CPU_COMPAT "Build for x86-64 CPUs without AVX2 (ACIT_compat.exe)" OFF)
if(NOT ANDROID AND (WIN32 OR CMAKE_SYSTEM_PROCESSOR MATCHES "AMD64|x86_64|X86_64"))
    if(APH_CPU_COMPAT)
        set(APH_SIMD_FLAGS "-msse4.2;-mpopcnt")
        set(PS3RECOMP_AVX2 OFF CACHE BOOL "" FORCE)
    else()
        set(APH_SIMD_FLAGS "-mavx2;-mfma;-mbmi2")
        set(PS3RECOMP_AVX2 ON CACHE BOOL "" FORCE)
    endif()
endif()
# The hot code lists (acit-lift hot-funcs), as headers forced into the lifted code
# (lifted_headers.cmake). The Windows linker groups COFF sections by the part before the $.
# On ELF the same code gets one output section per tier: ".text_hot_hp0" and so on. lld leaves
# those names alone, as it would not ".text.hot." without an extra flag.
include("${CMAKE_CURRENT_LIST_DIR}/lifted_headers.cmake")
set(APH_HOT_DIR "${CMAKE_BINARY_DIR}/lifted_headers")
set(APH_HOT OFF)
if(NOT APH_ACIT)
    # The lists are A Crack in Time's addresses.
elseif(WIN32 AND NOT MSVC)
    set(APH_HOT ON)
    aph_hot_headers("${APH_HOT_DIR}" ".text$")
elseif(ANDROID)
    set(APH_HOT ON)
    aph_hot_headers("${APH_HOT_DIR}" ".text_hot_")
endif()
# PPU fastmem on Android (Perihelion ppu/fastmem.rs): the lifted PPU code reads and writes guest
# memory through a second mapping of it with no range test, as on Apple arm64. Set for the runtime
# and the game alike: the memory is a memfd (crates/engine boot/guest_vm.rs), and the write watch
# protects both mappings.
if(ANDROID AND CMAKE_SYSTEM_PROCESSOR MATCHES "aarch64|arm64")
    add_compile_definitions(PPU_FASTMEM_LINUX=1)
endif()
# Aphelion's engine (crates/engine) is the game's one Rust static library. It depends
# on perihelion-runtime, whose ffi modules hold the runtime functions that moved from
# C to Rust, so ps3recomp links it (PS3RECOMP_RUST_LIB) instead of building its own:
# one copy of Rust's std in the game. Off, ps3recomp builds Perihelion's crates/ffi.
set(APHELION_ENGINE ON CACHE BOOL "Link the Rust engine kernels from crates/engine")
if(APHELION_ENGINE)
    set(PS3RECOMP_RUST_LIB aphelion_engine_rust CACHE STRING "" FORCE)
else()
    set(PS3RECOMP_RUST_LIB "" CACHE STRING "" FORCE)
endif()
add_subdirectory("${PS3RECOMP_DIR}" "${CMAKE_BINARY_DIR}/ps3recomp_sdk"
                 EXCLUDE_FROM_ALL)
# acit: cellSpurs' native Edge zlib queue needs the vendored zlib headers.
target_include_directories(ps3recomp_runtime PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../tools/zlib")

# ---------------------------------------------------------------------------
# The HLE NID table
# ---------------------------------------------------------------------------
# Maps each firmware import NID onto the handler in the runtime that answers
# it. A port may keep a hand-curated one beside its lift; otherwise generate
# the canonical every-module table, which is what the toolkit's own boot
# harness uses.
# APH_HLE_NID_TABLE: a table generated beforehand (aphelion build's kit), so the build
# needs no cargo.
set(APH_LIFT_TARGET "${CMAKE_CURRENT_BINARY_DIR}/acit-lift" CACHE PATH
    "Cargo target directory for rust/acit-lift's host tools")
set(APH_HLE_NID_TABLE "" CACHE FILEPATH "A pregenerated HLE NID table (empty: generate it)")
if(EXISTS "${RECOMP_DIR}/ppu_hle_nids.cpp")
    set(HLE_NID_TABLE "${RECOMP_DIR}/ppu_hle_nids.cpp")
    message(STATUS "HLE NID table:   ${HLE_NID_TABLE}")
elseif(APH_HLE_NID_TABLE)
    set(HLE_NID_TABLE "${APH_HLE_NID_TABLE}")
    message(STATUS "HLE NID table:   ${HLE_NID_TABLE}")
else()
    find_program(CARGO_EXECUTABLE cargo HINTS "$ENV{CARGO_HOME}/bin" "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
    if(NOT CARGO_EXECUTABLE)
        message(FATAL_ERROR "The HLE NID table needs Rust's cargo (https://rustup.rs), or -DAPH_HLE_NID_TABLE=FILE")
    endif()
    set(_hle_tool "${CMAKE_CURRENT_SOURCE_DIR}/../rust/acit-lift")
    file(GLOB_RECURSE _hle_sources CONFIGURE_DEPENDS "${PS3RECOMP_DIR}/libs/*.c")
    set(HLE_NID_TABLE "${CMAKE_CURRENT_BINARY_DIR}/ppu_hle_nids.cpp")
    add_custom_command(
        OUTPUT "${HLE_NID_TABLE}"
        COMMAND "${CARGO_EXECUTABLE}" run --release --quiet --locked
                --manifest-path "${_hle_tool}/Cargo.toml" --target-dir "${APH_LIFT_TARGET}"
                --bin hle-nids -- "${PS3RECOMP_DIR}" "${HLE_NID_TABLE}"
        DEPENDS ${_hle_sources} "${_hle_tool}/Cargo.lock" "${_hle_tool}/src/bin/hle-nids.rs"
        COMMENT "Generating the HLE NID -> handler table"
        VERBATIM)
    message(STATUS "HLE NID table:   generated (every module)")
endif()

# ---------------------------------------------------------------------------
# Lifted SPU images (optional)
# ---------------------------------------------------------------------------
# A title that runs SPU work gets its images lifted into <SPU_DIR>/<image>/ by
# tools/spu_lifter.py, with a registration TU generated by
# tools/build_spu_workloads.py. cellSpurs dispatches them by content
# fingerprint, so the generated table is keyed to the images THIS build ships:
# a table generated from another release registers signatures that can never
# match, which is worse than shipping none. Both the table and the job-module
# registry self-register from constructors and are therefore optional -- a tree
# that has not lifted its SPU images yet configures and links without them.
set(SPU_DIR "${CMAKE_CURRENT_SOURCE_DIR}/spu" CACHE PATH
    "Directory holding the lifted SPU images (<SPU_DIR>/<image>/spu_recomp.c)")
option(PORT_ENABLE_SPU "Compile and register the title's lifted SPU images" ON)

set(SPU_SOURCES "")
if(PORT_ENABLE_SPU)
    file(GLOB SPU_LIFTED CONFIGURE_DEPENDS "${SPU_DIR}/*/spu_recomp.c")
    if(SPU_LIFTED)
        list(LENGTH SPU_LIFTED SPU_IMAGE_COUNT)
        message(STATUS "Lifted SPU:      ${SPU_IMAGE_COUNT} image(s)")
        # Lifted calls through a register enter the runtime at spu_call_indirect
        # (Perihelion crates/runtime/src/spu/dispatch.rs).
        list(APPEND SPU_SOURCES ${SPU_LIFTED})
        # Generated beside the lift; each is present only once its generator
        # has been run, so each is included only if it is actually here.
        foreach(gen IN ITEMS spu_workloads.c policy_modules.c jobmods_register.c taskset_policy_bytes.c spu_jobs.c spu_extra.c spu_sub.c spu_raw.c)
            if(EXISTS "${SPU_DIR}/${gen}")
                list(APPEND SPU_SOURCES "${SPU_DIR}/${gen}")
            else()
                message(STATUS "  (no ${gen} -- not registered)")
            endif()
        endforeach()
    else()
        message(STATUS "Lifted SPU:      none found in ${SPU_DIR}")
    endif()
endif()

# Real libsre (cellSpurs) LLE -- present only after rust/acit-lift lift-libsre.
set(PRX_DIR "${CMAKE_CURRENT_SOURCE_DIR}/prx" CACHE PATH
    "Directory holding firmware-derived PPU sources for this game build")
file(GLOB LIBSRE_SOURCES CONFIGURE_DEPENDS
    "${PRX_DIR}/libsre/*.cpp"
    "${PRX_DIR}/libsre_module.c")
if(LIBSRE_SOURCES)
    message(STATUS "libsre LLE:      enabled")
endif()

# zlib (vendored) -- the Edge zlib inflate queue is done natively.
file(GLOB ZLIB_SOURCES "${CMAKE_CURRENT_SOURCE_DIR}/../tools/zlib/*.c")
list(FILTER ZLIB_SOURCES EXCLUDE REGEX "/gz[a-z]+\\.c$")

# Android: SDLActivity loads the game as libmain.so and calls SDL_main.
if(ANDROID)
    set(APH_TARGET_KIND SHARED)
    add_library(${PROJECT_NAME} SHARED)
    set_target_properties(${PROJECT_NAME} PROPERTIES OUTPUT_NAME main)
else()
    add_executable(${PROJECT_NAME})
endif()
# The game's entry and boot are Rust (crates/engine/src/boot: entry.rs, start.rs), linked in
# with the engine (the game-entry feature, below). HOST_DIR holds the version-selected
# game_version.h (rust/acit-lift prepare-game-host), which names the lift's profile.
set(HOST_DIR "${CMAKE_CURRENT_SOURCE_DIR}" CACHE PATH
    "Directory holding the version-selected game_version.h")
target_sources(${PROJECT_NAME} PRIVATE
    ${ZLIB_SOURCES}
    ${LIBSRE_SOURCES}
    ${HLE_NID_TABLE}
    ${RECOMP_SOURCES}
    ${SPU_SOURCES}
)
if(NOT APH_ACIT)
    # The game's title and memory layout, which the engine reads (crates/engine boot/game.rs):
    # one engine library serves every game but A Crack in Time.
    target_sources(${PROJECT_NAME} PRIVATE "${HOST_DIR}/game_boot.c")
endif()
# Every hook on the lift. The lift is generated once and patched by patch-lift
# (rust/acit-lift), so a lift patched before a hook was added would build without
# it. Before the game compiles, check-lift-hooks (rust/acit-lift) re-runs the
# patcher when it, a hook table under versions/ or the lift is newer than the
# last check, and stops the build if any hook in
# versions/<profile>-hook-symbols.txt is missing. The profile comes from the
# version-selected host sources (rust/acit-lift prepare-game-host writes it into
# game_version.h); APH_ELF is the executable re-patching needs for an update.
set(APH_GAME_PROFILE "" CACHE STRING "Game profile of RECOMP_DIR (empty: from HOST_DIR/game_version.h, else BCUS98124-1.00)")
set(APH_ELF "" CACHE FILEPATH "Decrypted EBOOT.ELF of RECOMP_DIR's lift (needed to re-patch an update lift)")
set(APH_CHECK_HOOKS ON CACHE BOOL "Re-patch the lift when needed and stop on missing hooks")
set(_acit_profile "${APH_GAME_PROFILE}")
if(NOT _acit_profile AND EXISTS "${HOST_DIR}/game_version.h")
    file(STRINGS "${HOST_DIR}/game_version.h" _acit_profile_line REGEX "APH_GAME_PROFILE_ID")
    string(REGEX REPLACE ".*\"([^\"]+)\".*" "\\1" _acit_profile "${_acit_profile_line}")
endif()
if(NOT _acit_profile)
    set(_acit_profile "BCUS98124-1.00")
endif()
if(APH_CHECK_HOOKS AND APH_ACIT)
    set(_acit_elf "${APH_ELF}")
    if(NOT _acit_elf AND _acit_profile STREQUAL "BCUS98124-1.00" AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/../input/EBOOT.ELF")
        set(_acit_elf "${CMAKE_CURRENT_SOURCE_DIR}/../input/EBOOT.ELF")
    endif()
    message(STATUS "Lift hooks:      ${_acit_profile} (versions/${_acit_profile}-hook-symbols.txt)")
    # APH_LIFT_TOOLS: a folder with the acit-lift tools already built (aphelion build passes
    # its kit's), so no cargo is needed.
    set(APH_LIFT_TOOLS "" CACHE PATH "Folder with prebuilt acit-lift tools (empty: build them with cargo)")
    if(NOT APH_LIFT_TOOLS)
        find_program(CARGO_EXECUTABLE cargo HINTS "$ENV{CARGO_HOME}/bin" "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
        if(NOT CARGO_EXECUTABLE)
            message(FATAL_ERROR "The lift patcher and hook check need Rust's cargo (https://rustup.rs), or configure with -DAPH_CHECK_HOOKS=OFF")
        endif()
    endif()
    set(_acit_root "${CMAKE_CURRENT_SOURCE_DIR}/..")
    file(GLOB _acit_hook_inputs
        "${_acit_root}/rust/acit-lift/Cargo.toml" "${_acit_root}/rust/acit-lift/src/*.rs"
        "${_acit_root}/rust/acit-lift/src/bin/*.rs"
        "${_acit_root}/versions/*")
    # Re-patch here, at configure time, before the build has looked at the lifted sources:
    # a source rewritten during the build would not be recompiled. A change to the patcher
    # or a hook list configures (and so re-patches) again. The tool is built for the host
    # (an Android or cross build too) into this build tree, or into APH_LIFT_TARGET, the
    # target directory acit-lift's pipeline already built it in for the host (then this
    # cargo run has nothing to do; a second copy took about 20 s).
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${_acit_hook_inputs})
    if(APH_LIFT_TOOLS)
        set(_acit_check "${APH_LIFT_TOOLS}/check-lift-hooks${CMAKE_HOST_EXECUTABLE_SUFFIX}")
    else()
        set(_acit_tools "${APH_LIFT_TARGET}")
        execute_process(
            COMMAND "${CARGO_EXECUTABLE}" build --release --quiet
                    --manifest-path "${_acit_root}/rust/acit-lift/Cargo.toml" --target-dir "${_acit_tools}"
            RESULT_VARIABLE _acit_cargo_result)
        if(NOT _acit_cargo_result EQUAL 0)
            message(FATAL_ERROR "Building rust/acit-lift failed (see above)")
        endif()
        set(_acit_check "${_acit_tools}/release/check-lift-hooks${CMAKE_HOST_EXECUTABLE_SUFFIX}")
    endif()
    execute_process(
        COMMAND "${_acit_check}" "${RECOMP_DIR}" --root "${_acit_root}"
                --profile "${_acit_profile}" --elf "${_acit_elf}" --patch
                --stamp "${CMAKE_CURRENT_BINARY_DIR}/lift-patched.ok"
        RESULT_VARIABLE _acit_patch_result)
    if(NOT _acit_patch_result EQUAL 0)
        message(FATAL_ERROR "The lift in ${RECOMP_DIR} is missing hooks (see above)")
    endif()
    # The build only checks again (it never writes a source): a lift regenerated or edited
    # since this configure, and not patched, stops the build.
    set(_acit_stamp "${CMAKE_CURRENT_BINARY_DIR}/lift-hooks.ok")
    add_custom_command(OUTPUT "${_acit_stamp}"
        COMMAND "${_acit_check}" "${RECOMP_DIR}" --root "${_acit_root}"
                --profile "${_acit_profile}" --stamp "${_acit_stamp}"
        DEPENDS ${_acit_hook_inputs} ${RECOMP_SOURCES} "${_acit_check}"
        COMMENT "Checking the lift's hooks (${_acit_profile})"
        VERBATIM)
    add_custom_target(acit_lift_hooks ALL DEPENDS "${_acit_stamp}")
    add_dependencies(${PROJECT_NAME} acit_lift_hooks)
endif()
# Android: the dual-screen companion's JNI link (android/app) is crates/companion
# (android.rs). Java finds its entry points by name and the loader runs its initializer
# (the build label, the runtime's level-archive hook), so nothing in the link references
# them: name them.
if(ANDROID)
    # The build label on the perf overlay (version and commits), refreshed every build;
    # crates/companion's build.rs reads it (APH_BUILD_LABEL_FILE, below).
    set(APH_BUILD_LABEL_FILE "${CMAKE_CURRENT_BINARY_DIR}/aph_build_label.txt")
    add_custom_target(aph_build_label
        # VERBATIM and quotes: a player's folder may hold spaces and parentheses ("Downloads (1)").
        COMMAND ${CMAKE_COMMAND} "-DROOT=${CMAKE_CURRENT_SOURCE_DIR}/.." "-DOUT=${APH_BUILD_LABEL_FILE}"
                -P "${CMAKE_CURRENT_SOURCE_DIR}/build_label.cmake"
        BYPRODUCTS "${APH_BUILD_LABEL_FILE}"
        VERBATIM)
    foreach(_aph_jni setSafeInset setCutouts prepareProgress press hold quickSelect beginQuickSelect
            updateQuickSelect endQuickSelect pageQuickSelect equip cancel setActive openMenu stats)
        target_link_options(${PROJECT_NAME} PRIVATE "LINKER:-u,Java_dev_aphelion_acit_NativeBridge_${_aph_jni}")
    endforeach()
    target_link_options(${PROJECT_NAME} PRIVATE "LINKER:-u,APH_COMPANION_INIT")
    # SDLActivity looks SDL_main up in libmain.so: nothing in the library calls it, so name it
    # or the engine archive's member stays out (crates/engine boot/entry.rs).
    target_link_options(${PROJECT_NAME} PRIVATE "LINKER:-u,SDL_main")
endif()

# The lifted SPU sources use bare #include "spu_context.h". Scope that include
# directory (and their flags) to those TUs alone: adding it to the whole target
# changes the compile command of every lifted PPU TU, and those are large enough
# that the needless rebuild is measured in tens of minutes.
#   SPU_LS_DIAG=0       -- local-store accesses without the runtime's watch and
#                          probe hooks (diagnostics; each was a possible call on
#                          every access, which spills the register file).
#   SPU_LS_IN_CONTEXT=1 -- (Apple arm64) local-store accesses at ctx->ls_store, so
#                          an SPU store is visibly not a register-file store
#                          (spu_context.h); this title creates no raw SPUs.
#   -O3                 -- the SPU job code is the main thread's critical path
#                          (it waits on the job chain every frame).
if(SPU_SOURCES)
    set_source_files_properties(${SPU_SOURCES} PROPERTIES
        INCLUDE_DIRECTORIES "${PS3RECOMP_DIR}/runtime/spu"
        COMPILE_DEFINITIONS "SPU_LS_DIAG=0")
    if(NOT MSVC OR CMAKE_CXX_COMPILER_ID MATCHES "Clang")
        # x86-64: SSE4.1 lets spu_helpers.h use its pshufb shufb (the byte-loop
        # fallback was ~60% of the audio mixer's time -- the game's music fell
        # three blocks in four behind real time). Every x86-64 CPU since 2008.
        if(CMAKE_SYSTEM_PROCESSOR MATCHES "x86_64|AMD64|amd64" AND NOT ANDROID)
            set_source_files_properties(${SPU_SOURCES} PROPERTIES COMPILE_OPTIONS "-O3;-msse4.1;-ffp-contract=off;${APH_SIMD_FLAGS};${APH_LIFTED_FLAGS}")
        else()
            set_source_files_properties(${SPU_SOURCES} PROPERTIES COMPILE_OPTIONS "-O2")
            if(APPLE)
                # -O3 as on x86-64 and Android: the broad-phase collision job
                # (B9B580) and the PPU hand commands back and forth all frame.
                set_source_files_properties(${SPU_SOURCES} PROPERTIES COMPILE_OPTIONS "-O3")
                # A raw SPU's local store is its window in guest memory.
                if(NOT EXISTS "${SPU_DIR}/spu_raw.c")
                    set_source_files_properties(${SPU_SOURCES} PROPERTIES
                        COMPILE_DEFINITIONS "SPU_LS_DIAG=0;SPU_LS_IN_CONTEXT=1")
                endif()
            endif()
        endif()
    endif()
endif()
# Android: the SPU job code at the Windows build's -O3, and without FP
# contraction (arm64 fuses a*b+c by default; the SPU rounds each step).
if(ANDROID AND SPU_SOURCES)
    set_source_files_properties(${SPU_SOURCES} PROPERTIES COMPILE_OPTIONS "-O3;-ffp-contract=off")
    # SPU float math as RPCS3's default "approximate" accuracy (spu_helpers.h, SPU_XF_APPROX):
    # no range check after each float op. APH_SPU_FLOAT=exact in the environment builds
    # the checked (bit-exact) way, as before v113-android.4.
    if(NOT "$ENV{APH_SPU_FLOAT}" STREQUAL "exact")
        set_property(SOURCE ${SPU_SOURCES} APPEND PROPERTY COMPILE_DEFINITIONS "SPU_XF_APPROX")
        message(STATUS "Aphelion: SPU float math approximate (APH_SPU_FLOAT=exact for the checked way)")
    else()
        message(STATUS "Aphelion: SPU float math checked (exact)")
    endif()
    # v113-android.50: local store accesses never touch the context's own fields (spu_context.h,
    # SPU_LS_SEPARATE): guest registers stay in host registers across LS stores. The lifted images
    # only -- the generated tables are runtime-side. APH_SPU_LS_SEPARATE=0 in
    # the environment builds without it, as before.
    if(SPU_LIFTED AND NOT "$ENV{APH_SPU_LS_SEPARATE}" STREQUAL "0")
        set_property(SOURCE ${SPU_LIFTED} APPEND PROPERTY COMPILE_DEFINITIONS "SPU_LS_SEPARATE=1")
        message(STATUS "Aphelion: SPU local store kept apart from the registers (APH_SPU_LS_SEPARATE=0 for the old way)")
    endif()
endif()
# The hot modules together in the exe (acit-lift hot-funcs).
if(SPU_SOURCES AND APH_HOT)
    include("${CMAKE_CURRENT_LIST_DIR}/hot_spu_modules.cmake")
    foreach(t 0 1)
        foreach(m ${APH_HOT_SPU${t}})
            set_property(SOURCE "${SPU_DIR}/${m}/spu_recomp.c" APPEND PROPERTY
                         COMPILE_OPTIONS "-include;${APH_HOT_DIR}/hot_spu${t}.h")
        endforeach()
    endforeach()
endif()

# The launcher hands off Unicode paths. Use UTF-8 for the game's narrow
# file APIs, command line and environment on Windows 10 1903 and later. The manifest also has
# the game draw the screen's real pixels where Windows scales it (150%, 250%).
if(WIN32)
    if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/app.rc")
        # A custom app.rc supplies its own application manifest.
        enable_language(RC)
        target_sources(${PROJECT_NAME} PRIVATE app.rc)
    elseif(MSVC)
        target_sources(${PROJECT_NAME} PRIVATE acit.manifest)
    else()
        enable_language(RC)
        target_sources(${PROJECT_NAME} PRIVATE acit.rc)
        set_property(SOURCE acit.rc APPEND PROPERTY
            OBJECT_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/acit.manifest")
    endif()
endif()

target_include_directories(${PROJECT_NAME} PRIVATE
    "${RECOMP_DIR}"                            # the generated ppu_recomp.h
    "${PS3RECOMP_DIR}/include"
    "${PS3RECOMP_DIR}/runtime/ppu"
    "${PS3RECOMP_DIR}/runtime/spu"
    "${PS3RECOMP_DIR}/runtime/memory"
    "${PS3RECOMP_DIR}/runtime/syscalls"
    "${PS3RECOMP_DIR}/runtime/prx"
    "${PS3RECOMP_DIR}/runtime/platform"        # win32_compat.h and friends
    "${PS3RECOMP_DIR}/libs/video"
    "${CMAKE_CURRENT_SOURCE_DIR}"
)

target_link_libraries(${PROJECT_NAME} PRIVATE
    ps3recomp_runtime
)

# Aphelion's engine (crates/engine): SPU job kernels in Rust that the lift routes the
# lifted job functions through (rust/acit-lift lift-spu-jobs, crates/engine bridge.rs), and the
# host code ported to Rust (the desktop mouse, crates/mouse). It is required now: off stops
# the configure. APH_NATIVE_BOUNDS=0 at run time still runs the lifted kernels instead.
# APH_ENGINE_LIB: the engine library built beforehand for this target (aphelion build's kit
# ships it), so the game builds without Rust.
set(APH_ENGINE_LIB "" CACHE FILEPATH "A prebuilt engine library (empty: build crates/engine with cargo)")
if(APHELION_ENGINE)
    find_program(CARGO_EXECUTABLE cargo HINTS "$ENV{CARGO_HOME}/bin" "$ENV{HOME}/.cargo/bin" "$ENV{USERPROFILE}/.cargo/bin")
    if(NOT CARGO_EXECUTABLE AND NOT APH_ENGINE_LIB)
        message(FATAL_ERROR "The engine kernels need Rust's cargo (https://rustup.rs), or configure with -DAPHELION_ENGINE=OFF")
    endif()
    get_filename_component(_aph_root "${CMAKE_CURRENT_SOURCE_DIR}/../../.." ABSOLUTE)
    set(_aph_dir "${CMAKE_CURRENT_BINARY_DIR}/aphelion-engine")
    # Only the library: the crate's tools (texture-pack) are host programs, and on a cross
    # build cargo would link them for the target with the host's linker.
    set(_aph_cargo_args build --release --locked --quiet -p aphelion-engine --lib
        --manifest-path "${_aph_root}/Cargo.toml" --target-dir "${_aph_dir}")
    # The process entry (boot/entry.rs): main, SDL_main on Android, aph_game_main for the iOS
    # shell, aph_entry on Windows. The older-CPU build's CPU check asks for x86-64-v2.
    list(APPEND _aph_cargo_args --features game-entry)
    if(NOT APH_ACIT)
        list(APPEND _aph_cargo_args --no-default-features)
    endif()
    if(APH_CPU_COMPAT)
        list(APPEND _aph_cargo_args --features cpu-compat)
    elseif(PS3RECOMP_AVX2)
        list(APPEND _aph_cargo_args --features avx2)
    endif()
    # The runtime's shader translation, where its CMake found glslang to link.
    get_directory_property(_aph_glslang DIRECTORY "${PS3RECOMP_DIR}" DEFINITION PS3RECOMP_SPIRV_TRANSLATION)
    if(_aph_glslang)
        list(APPEND _aph_cargo_args --features glslang)
    endif()
    # The touch controls (crates/touch/src/sdl.rs) where the runtime has SDL: not Windows.
    if(NOT WIN32)
        list(APPEND _aph_cargo_args --features touch-sdl)
    endif()
    # Android's profile-guided first stage: the launch writes the counters (boot/android).
    if(ANDROID AND "$ENV{APH_ANDROID_PGO}" STREQUAL "gen")
        list(APPEND _aph_cargo_args --features android-pgo-gen)
    endif()
    # Code mods built into the game (docs/MODDING.md), as engine features: e.g. mod-lua-errors.
    set(APH_ENGINE_FEATURES "" CACHE STRING "Extra aphelion-engine Cargo features, comma-separated (code mods: mod-<name>)")
    if(APH_ENGINE_FEATURES)
        list(APPEND _aph_cargo_args --features "${APH_ENGINE_FEATURES}")
    endif()
    # Build for the target CMake builds for, not the host: Android by ABI, Windows by
    # toolchain (MSVC, or zig's LLVM MinGW, which is Rust's *-windows-gnullvm), and an
    # explicit cross-compile by processor. A native build lets cargo pick the host.
    # The target architecture: CMAKE_SYSTEM_PROCESSOR is the host's in two cases, so check
    # what actually picks the target first. On macOS that is CMAKE_OSX_ARCHITECTURES (an
    # x86_64 build on an arm64 Mac isn't a cross-compile to CMake); with Visual Studio's
    # generator it is the platform (-A ARM64 on an x64 host), else the compiler's target.
    set(_aph_proc "${CMAKE_SYSTEM_PROCESSOR}")
    set(_aph_force_triple OFF)
    if(APPLE AND CMAKE_OSX_ARCHITECTURES)
        list(LENGTH CMAKE_OSX_ARCHITECTURES _aph_narch)
        if(_aph_narch GREATER 1)
            message(FATAL_ERROR "Universal builds (CMAKE_OSX_ARCHITECTURES=${CMAKE_OSX_ARCHITECTURES}) "
                "aren't supported yet: the engine library would need one cargo build per architecture "
                "and lipo. Build one architecture at a time.")
        endif()
        set(_aph_proc "${CMAKE_OSX_ARCHITECTURES}")
        set(_aph_force_triple ON)
    elseif(WIN32 AND CMAKE_VS_PLATFORM_NAME)
        set(_aph_proc "${CMAKE_VS_PLATFORM_NAME}")
    elseif(WIN32 AND CMAKE_C_COMPILER_ARCHITECTURE_ID)
        set(_aph_proc "${CMAKE_C_COMPILER_ARCHITECTURE_ID}")
    endif()
    string(TOLOWER "${_aph_proc}" _aph_proc)
    if(_aph_proc MATCHES "^(arm64|aarch64)$")
        set(_aph_arch aarch64)
    elseif(_aph_proc MATCHES "^(amd64|x86_64|x64)$")
        set(_aph_arch x86_64)
    else()
        set(_aph_arch "")
    endif()
    # The x86-64 level all of the Rust is built for, as APH_SIMD_FLAGS is the C and C++'s. The start-up
    # check (crates/engine/src/cpu_check.rs) asks for the same, and a new level is one more name here,
    # there and in package-pc. The target is always named then, or cargo would build its build scripts
    # for the level too.
    set(_aph_cpu "")
    if(_aph_arch STREQUAL "x86_64" AND APH_CPU_COMPAT)
        set(_aph_cpu x86-64-v2)
    elseif(_aph_arch STREQUAL "x86_64" AND PS3RECOMP_AVX2)
        set(_aph_cpu x86-64-v3)
    endif()
    if(_aph_cpu)
        set(_aph_force_triple ON)
    endif()
    set(_aph_triple "")
    if(ANDROID)
        if(ANDROID_ABI STREQUAL "arm64-v8a")
            set(_aph_triple aarch64-linux-android)
        elseif(ANDROID_ABI STREQUAL "x86_64")
            set(_aph_triple x86_64-linux-android)
        elseif(ANDROID_ABI STREQUAL "armeabi-v7a")
            set(_aph_triple armv7-linux-androideabi)
        elseif(ANDROID_ABI STREQUAL "x86")
            set(_aph_triple i686-linux-android)
        else()
            message(FATAL_ERROR "No Rust target for Android ABI ${ANDROID_ABI}")
        endif()
    elseif(WIN32)
        if(NOT _aph_arch)
            message(FATAL_ERROR "No Rust target for Windows on ${CMAKE_SYSTEM_PROCESSOR}")
        endif()
        if(MSVC)
            set(_aph_triple ${_aph_arch}-pc-windows-msvc)
        else()
            set(_aph_triple ${_aph_arch}-pc-windows-gnullvm)
        endif()
    elseif(CMAKE_SYSTEM_NAME STREQUAL "iOS" AND _aph_arch)
        # iPhone and iPad, or the iOS Simulator when the sysroot is the simulator SDK.
        if(CMAKE_OSX_SYSROOT MATCHES "[Ss]imulator")
            # Rust's x86_64-apple-ios is the Intel Simulator; only arm64 has a separate -sim.
            if(_aph_arch STREQUAL "x86_64")
                set(_aph_triple x86_64-apple-ios)
            else()
                set(_aph_triple ${_aph_arch}-apple-ios-sim)
            endif()
        else()
            set(_aph_triple ${_aph_arch}-apple-ios)
        endif()
    elseif((CMAKE_CROSSCOMPILING OR _aph_force_triple) AND _aph_arch)
        if(APPLE)
            set(_aph_triple ${_aph_arch}-apple-darwin)
        elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
            set(_aph_triple ${_aph_arch}-unknown-linux-gnu)
        endif()
    endif()
    set(_aph_out "${_aph_dir}/release")
    if(_aph_triple)
        list(APPEND _aph_cargo_args --target ${_aph_triple})
        set(_aph_out "${_aph_dir}/${_aph_triple}/release")
        message(STATUS "Engine kernels target ${_aph_triple} (rustup target add ${_aph_triple})")
    endif()
    if(_aph_triple MATCHES "-msvc$" OR (MSVC AND NOT _aph_triple))
        set(_aph_lib "${_aph_out}/aphelion_engine.lib")
    else()
        set(_aph_lib "${_aph_out}/libaphelion_engine.a")
    endif()
    # What Rust's std needs from the system in a static library, from
    # `cargo rustc --crate-type staticlib -- --print native-static-libs` on Rust 1.100
    # (gnullvm also takes libunwind, which its linker adds and zig provides).
    set(_aph_syslibs "")
    if(WIN32)
        # Save sync (iroh over QUIC, rustls with the platform verifier) adds the crypto and
        # network-interface libraries after synchronization.
        set(_aph_syslibs kernel32 ntdll userenv ws2_32 dbghelp synchronization bcrypt ncrypt crypt32 secur32 iphlpapi ole32 oleaut32 advapi32)
        if(NOT MSVC)
            list(APPEND _aph_syslibs unwind)
        endif()
        # zig's MinGW has no libsynchronization: WaitOnAddress and friends are its API set.
        if(APH_ZIG_CC)
            list(TRANSFORM _aph_syslibs REPLACE "^synchronization$" "api-ms-win-core-synch-l1-2-0")
        endif()
    elseif(ANDROID)
        set(_aph_syslibs dl log unwind m)
    elseif(UNIX AND NOT APPLE)
        find_package(Threads REQUIRED)
        set(_aph_syslibs Threads::Threads ${CMAKE_DL_LIBS} m rt util gcc_s)
    elseif(APPLE)
        # Save sync in the game process: iroh's TLS checks certificates through Security, and
        # its network watcher reads SystemConfiguration; display.rs uses CoreGraphics for best-mode
        # switching and restoration.
        set(_aph_syslibs "-framework Security" "-framework SystemConfiguration" "-framework CoreGraphics" "-framework CoreFoundation")
    endif()
    set(_aph_env "")
    if(_aph_cpu)
        # Beside the environment's (a release hides its paths that way): cargo takes one RUSTFLAGS.
        string(STRIP "$ENV{RUSTFLAGS} -Ctarget-cpu=${_aph_cpu}" _aph_rustflags)
        list(APPEND _aph_env "RUSTFLAGS=${_aph_rustflags}")
    endif()
    if(APPLE AND CMAKE_OSX_DEPLOYMENT_TARGET AND CMAKE_SYSTEM_NAME STREQUAL "iOS")
        list(APPEND _aph_env "IPHONEOS_DEPLOYMENT_TARGET=${CMAKE_OSX_DEPLOYMENT_TARGET}")
    elseif(APPLE AND CMAKE_OSX_DEPLOYMENT_TARGET)
        list(APPEND _aph_env "MACOSX_DEPLOYMENT_TARGET=${CMAKE_OSX_DEPLOYMENT_TARGET}")
    endif()
    # Crates with C or C++ inside (ring, blake3, meshopt) build it with the cc crate, which
    # looks for x86_64-w64-mingw32-clang on *-windows-gnullvm. Hand it the compilers and
    # archiver this build uses: zig's clang and zig ar, as the single programs the zig
    # toolchain file provides (the cc crate drops a compiler's own arguments when it probes
    # it). Its default flags go too: they include --target=x86_64-pc-windows-gnu, a triple
    # zig can't parse, so the optimisation level is given back explicitly.
    if(WIN32 AND NOT MSVC AND _aph_triple AND APH_ZIG_CC)
        string(REPLACE "-" "_" _aph_triple_env "${_aph_triple}")
        list(APPEND _aph_env "CC_${_aph_triple_env}=${APH_ZIG_CC}" "CXX_${_aph_triple_env}=${APH_ZIG_CXX}"
            "AR_${_aph_triple_env}=${CMAKE_AR}" "CRATE_CC_NO_DEFAULTS=1"
            "CFLAGS_${_aph_triple_env}=-O2" "CXXFLAGS_${_aph_triple_env}=-O2")
        # A dependency that is also a cdylib (iroh-relay) is linked even in this staticlib
        # build: zig c++ links it (with the libunwind Rust's gnullvm std needs) through the
        # toolchain's linker wrapper, which drops the .def file zig rejects. On a Windows host
        # that is a small program, compiled here.
        if(CMAKE_HOST_WIN32 AND NOT APH_ZIG_LINKER AND NOT APH_ENGINE_LIB)
            set(_aph_zig_link_rs "${CMAKE_CURRENT_LIST_DIR}/../windows/toolchain/zig-link.rs")
            set(APH_ZIG_LINKER "${CMAKE_BINARY_DIR}/zig-link.exe")
            set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${_aph_zig_link_rs}")
            execute_process(COMMAND ${CMAKE_COMMAND} -E env "ZIG_EXE=${ZIG_EXE}"
                rustc --edition 2024 -O "${_aph_zig_link_rs}" -o "${APH_ZIG_LINKER}"
                COMMAND_ERROR_IS_FATAL ANY)
        endif()
        if(APH_ZIG_LINKER)
            string(TOUPPER "${_aph_triple_env}" _aph_triple_upper)
            list(APPEND _aph_env "CARGO_TARGET_${_aph_triple_upper}_LINKER=${APH_ZIG_LINKER}")
        endif()
    endif()
    if(ANDROID AND APH_BUILD_LABEL_FILE)
        list(APPEND _aph_env "APH_BUILD_LABEL_FILE=${APH_BUILD_LABEL_FILE}")
    endif()
    # Cargo runs on every build and decides what is stale itself: it tracks include_str!
    # shaders, build.rs inputs and path dependencies that a CMake DEPENDS list misses. A list
    # of *.rs files let a shader-only change (round 6.8's water.hlsl) ship the old binary.
    # A no-op Cargo run takes about a second. It runs from the repository root so the
    # repository's .cargo/config.toml applies (git-fetch-with-cli: Perihelion is fetched with
    # git's own credentials); from the build tree a fresh machine failed to fetch it.
    if(APH_ENGINE_LIB)
        set(_aph_lib "${APH_ENGINE_LIB}")
        add_custom_target(aphelion_engine)
    else()
        add_custom_target(aphelion_engine
            COMMAND ${CMAKE_COMMAND} -E env ${_aph_env} "${CARGO_EXECUTABLE}" ${_aph_cargo_args}
            WORKING_DIRECTORY "${_aph_root}"
            BYPRODUCTS "${_aph_lib}"
            COMMENT "Building the Aphelion engine kernels (crates/engine)"
            VERBATIM)
    endif()
    add_dependencies(${PROJECT_NAME} aphelion_engine)
    if(TARGET aph_build_label)
        add_dependencies(aphelion_engine aph_build_label)
    endif()
    # Linked through ps3recomp_runtime as well (PS3RECOMP_RUST_LIB above).
    add_library(aphelion_engine_rust STATIC IMPORTED GLOBAL)
    set_target_properties(aphelion_engine_rust PROPERTIES IMPORTED_LOCATION "${_aph_lib}"
        INTERFACE_LINK_LIBRARIES "${_aph_syslibs}")
    add_dependencies(aphelion_engine_rust aphelion_engine)
    target_link_libraries(${PROJECT_NAME} PRIVATE aphelion_engine_rust)
    message(STATUS "Engine kernels:  ${_aph_lib}")
else()
    message(FATAL_ERROR "The game needs the engine library for the desktop mouse (crates/mouse); "
        "configure with APHELION_ENGINE=ON")
endif()
# The keyboard menu archive (on by default; APH_MENU_KEYCAPS=0 turns it off) is made by the
# engine library (crates/engine/src/menu_prepare.rs), which builds menu_keycaps.actions.bin in.
target_include_directories(${PROJECT_NAME} PRIVATE "${CMAKE_CURRENT_BINARY_DIR}")
if(ZLIB_SOURCES)
    target_include_directories(${PROJECT_NAME} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../tools/zlib")
endif()

if(APPLE OR (CMAKE_SYSTEM_NAME STREQUAL "Linux" AND NOT ZLIB_SOURCES))
    find_package(ZLIB REQUIRED)
    target_link_libraries(${PROJECT_NAME} PRIVATE ZLIB::ZLIB)
    target_link_libraries(ps3recomp_runtime PRIVATE ZLIB::ZLIB)
endif()
# The overlay font (rsx_host_ui.c): Core Text on macOS; fontconfig on Linux is
# loaded with dlopen, which needs libdl on glibc before 2.34.
if(APPLE)
    target_link_libraries(ps3recomp_runtime PRIVATE "-framework CoreText" "-framework CoreGraphics" "-framework CoreFoundation")
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux" AND NOT ANDROID)
    target_link_libraries(ps3recomp_runtime PRIVATE ${CMAKE_DL_LIBS})
endif()
if(ANDROID)
    # SDL_main / SDL_AndroidGetExternalStoragePath, and logcat.
    target_link_libraries(${PROJECT_NAME} PRIVATE SDL2::SDL2 log android)
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    # The launch's error boxes; dladdr for the crash report. The runtime finds SDL2 in its own
    # directory, where the imported target stays local, so find it here as well.
    if(NOT TARGET SDL2::SDL2)
        find_package(SDL2 REQUIRED CONFIG)
    endif()
    target_link_libraries(${PROJECT_NAME} PRIVATE SDL2::SDL2 ${CMAKE_DL_LIBS})
    # The start-up CPU check (crates/engine/src/cpu_check.rs) sits in .preinit_array and
    # nothing references it, so name it or the archive member stays out of the link.
    if(CMAKE_SYSTEM_PROCESSOR MATCHES "AMD64|x86_64|X86_64")
        target_link_options(${PROJECT_NAME} PRIVATE "LINKER:-u,APH_CPU_PREINIT")
    endif()
    # The game finds libSDL2 in its own folder first (a newer copy can be put
    # there on a distro whose SDL2 is older than 2.0.18), then the system's.
    set_target_properties(${PROJECT_NAME} PROPERTIES OUTPUT_NAME ${APH_EXE_NAME}
        BUILD_WITH_INSTALL_RPATH TRUE INSTALL_RPATH "$ORIGIN")
endif()

# The runtime is C++, and on Apple also Objective-C. Letting CMake infer the
# link language from the generated C would leave the C++ standard library out.
set_target_properties(${PROJECT_NAME} PROPERTIES LINKER_LANGUAGE CXX)

# Windows system import libraries. dbghelp symbolizes crash-handler addresses
# against the PDB, user32 and gdi32 are what the backend's window and its GDI
# present are made of, and winmm is timeBeginPeriod. None of the four names
# anything a POSIX linker can find.
if(WIN32)
    target_link_libraries(${PROJECT_NAME} PRIVATE
        dbghelp
        user32
        gdi32
        winmm
    )
    # 256 MB main-thread stack: the primary guest thread runs on it, and
    # lifted code recurses as deep as the title does (Windows defaults to
    # 1 MB; guest threads already get 256 MB from sys_ppu_thread).
    if(MINGW OR CMAKE_CXX_COMPILER_ID MATCHES "Clang|GNU")
        target_link_options(${PROJECT_NAME} PRIVATE "-Wl,--stack,268435456")
        # A windowed app: no console window behind the game (APH_CONSOLE=1
        # opens one on demand). Keep the ordinary main() entry, reached through
        # aph_entry (crates/engine boot/entry.rs): the CPU check, before any global constructor.
        target_link_options(${PROJECT_NAME} PRIVATE "-Wl,--subsystem,windows" "-Wl,-e,aph_entry")
        # zig writes ACIT.pdb beside the exe: crash offsets in log.txt
        # resolve with llvm-symbolizer --obj=ACIT.exe 0x140000000+off.
    endif()
    if(APH_CPU_COMPAT)
        set_target_properties(${PROJECT_NAME} PROPERTIES OUTPUT_NAME ${APH_EXE_NAME}_compat)
    else()
        set_target_properties(${PROJECT_NAME} PROPERTIES OUTPUT_NAME ${APH_EXE_NAME})
    endif()
endif()
if(APPLE AND NOT APH_ACIT)
    set_target_properties(${PROJECT_NAME} PROPERTIES OUTPUT_NAME ${APH_EXE_NAME})
endif()

# ---------------------------------------------------------------------------
# Compiler-specific flags
# ---------------------------------------------------------------------------
if(CMAKE_CXX_COMPILER_ID MATCHES "Clang|GNU")
    target_compile_options(${PROJECT_NAME} PRIVATE
        "$<$<COMPILE_LANGUAGE:C,CXX>:-Wall;-Wextra;-Wno-unused-parameter;-fno-strict-aliasing>"
    )
elseif(MSVC)
    target_compile_options(${PROJECT_NAME} PRIVATE
        "$<$<COMPILE_LANGUAGE:C,CXX>:/W3;/wd4100;/wd4244;/wd4267;/Zc:__cplusplus>"
        # ppu_recomp.h defines PPU_FENCE, the lowering of the guest's
        # sync/lwsync/eieio/isync, and in C that is <stdatomic.h>. The lifter
        # writes C++ by default, but --single-file writes ppu_recomp.c, and a
        # port that took it would not compile without this. The runtime's own
        # build already carries the same flag for the same reason.
        "$<$<COMPILE_LANGUAGE:C,CXX>:/experimental:c11atomics>"
    )
    target_compile_definitions(${PROJECT_NAME} PRIVATE
        _CRT_SECURE_NO_WARNINGS
    )
endif()


# The lifted translation units are machine-generated and can run to hundreds of
# thousands of lines each, so they get their own flags:
#
#   - warnings off. They are about generated code and nobody will act on them,
#     and at this volume they bury the diagnostics that matter.
#   - no floating-point contraction. arm64 fuses a multiply and an add by
#     default; a PPC fmadd is spelt as one where the lifter means one.
#   - /bigobj on MSVC. A single lifted file routinely passes the 65,536-section
#     limit of the default object format.
if(ANDROID AND LIBSRE_SOURCES)
    # Lifted firmware obeys the same separate PPC multiply/add rounding as
    # the lifted game. Explicit guest fused instructions remain explicit.
    set_property(SOURCE ${LIBSRE_SOURCES} APPEND PROPERTY COMPILE_OPTIONS -ffp-contract=off)
endif()
# The hot functions together in the exe (acit-lift hot-funcs): only where they sit changes.
set(APH_HOT_PPU "")
if(APH_HOT)
    # hot_ppu.h includes ppu_recomp.h before the lifted file says it is one (PPU_LIFTED_TU), which
    # left PPU_NOESC empty: a conflicting declaration against the menu keycap hook's (the Android
    # build failed) and no noescape in any lifted file where the hot header is used.
    set(APH_HOT_PPU "-DPPU_LIFTED_TU=1;-include;${APH_HOT_DIR}/hot_ppu.h")
endif()
# macOS: the same idea through the linker. mac/macos.order lists the functions a
# profile of the gameplay route sampled (lifted PPU and SPU code and the runtime
# they call), hottest first; ld64 places them together. Names missing from a
# build are skipped. Only where code sits changes.
if(APPLE AND APH_ACIT AND EXISTS "${CMAKE_CURRENT_LIST_DIR}/../mac/macos.order")
    target_link_options(${PROJECT_NAME} PRIVATE "LINKER:-order_file,${CMAKE_CURRENT_LIST_DIR}/../mac/macos.order")
endif()
# Code mods (crates/engine/src/acit/mods.rs, docs/MODDING.md): every lifted function gets a 16-byte hook
# pad -- 14 bytes of nop before its entry, a 2-byte nop at it -- so a mod's hook is
# two aligned stores, no instruction decoding. The entry nop costs one cycle a call.
# mod_hookable.h (from versions/<profile>-mod-hookable.txt) keeps the functions mods hook from
# being folded into their callers.
set(APH_HOOK_FLAGS "")
if(APH_ACIT AND WIN32 AND NOT MSVC AND NOT ANDROID)
    aph_hookable_header("${APH_HOT_DIR}" "${_acit_profile}")
    # As the compiler front end's two flags: zig's driver (0.17) can't parse the "16,14" form.
    set(APH_HOOK_FLAGS "-Xclang;-fpatchable-function-entry=16;-Xclang;-fpatchable-function-entry-offset=14;-include;${APH_HOT_DIR}/mod_hookable.h")
endif()
if(MSVC)
    set_source_files_properties(${RECOMP_SOURCES} PROPERTIES
        COMPILE_OPTIONS "/w;/bigobj")
else()
    set_source_files_properties(${RECOMP_SOURCES} PROPERTIES
        COMPILE_OPTIONS "-w;${APH_HOT_PPU};${APH_HOOK_FLAGS};-ffp-contract=off;${APH_SIMD_FLAGS};${APH_LIFTED_FLAGS}")
endif()
# APH_LIFTED_OPT: another optimization level for the lifted code, such as -O1 for a quick first
# build of a new game. It comes last, so it wins.
set(APH_LIFTED_OPT "" CACHE STRING "Optimization flag for the lifted code (empty: the build type's)")
if(APH_LIFTED_OPT)
    set_property(SOURCE ${RECOMP_SOURCES} ${SPU_SOURCES} APPEND PROPERTY COMPILE_OPTIONS "${APH_LIFTED_OPT}")
endif()
# Guest loads and stores of ordinary memory inlined into the lifted code
# (ppu_recomp.h); the runtime keeps calling the out-of-line accessors.
set_property(SOURCE ${RECOMP_SOURCES} APPEND PROPERTY COMPILE_DEFINITIONS PPU_RECOMP_INLINE_VM)
# ...without a per-access test for the GCM control page: main() sets
# ppu_inl_clip_hole, so ppu_run's window already ends below it.
set_property(SOURCE ${RECOMP_SOURCES} APPEND PROPERTY COMPILE_DEFINITIONS PPU_INL_NO_HOLE)

# ---------------------------------------------------------------------------
# Install
# ---------------------------------------------------------------------------
install(TARGETS ${PROJECT_NAME} RUNTIME DESTINATION bin)
