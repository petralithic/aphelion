# Native build for the Android APK: SDL3 and sdl2-compat (from source), glslang (fetched),
# then the game project itself, which pulls in the ps3recomp runtime and the
# lifted PPU/SPU code and produces libmain.so.
cmake_minimum_required(VERSION 3.22)
project(acit_android C CXX)

get_filename_component(APH_ROOT "${CMAKE_CURRENT_LIST_DIR}/../../../../.." ABSOLUTE)
message(STATUS "RaC ACiT repo: ${APH_ROOT}")

# ---- SDL3, with sdl2-compat on top (window, input, audio, Vulkan surface) ----
# The runtime calls the SDL2 API; sdl2-compat (libSDL2.so) carries it to SDL3
# (libSDL3.so), as on the Mac.
set(SDL_SHARED ON  CACHE BOOL "" FORCE)
set(SDL_STATIC OFF CACHE BOOL "" FORCE)
set(SDL_TEST_LIBRARY OFF CACHE BOOL "" FORCE)
set(SDL_TESTS  OFF CACHE BOOL "" FORCE)
set(SDL_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory("${APH_ROOT}/tools/SDL3-src" "${CMAKE_BINARY_DIR}/SDL3")
set(SDL2COMPAT_TESTS   OFF CACHE BOOL "" FORCE)
set(SDL2COMPAT_INSTALL OFF CACHE BOOL "" FORCE)
set(SDL2COMPAT_X11     OFF CACHE BOOL "" FORCE)   # on by default for any UNIX, Android has none
add_subdirectory("${APH_ROOT}/tools/sdl2-compat-src" "${CMAKE_BINARY_DIR}/SDL2")

# The public app (android-build --public-app) has no game program: SDL is all of it, and no lift
# is read.
if(APH_PUBLIC_APP)
    return()
endif()

# ---- glslang: HLSL -> SPIR-V for the RSX shader decompilers ----------------
# tools/glslang-src if present, else fetched at configure time (needs git).
include(FetchContent)
set(ENABLE_OPT              OFF CACHE BOOL "" FORCE)
set(ENABLE_HLSL             ON  CACHE BOOL "" FORCE)
set(ENABLE_GLSLANG_BINARIES OFF CACHE BOOL "" FORCE)
set(GLSLANG_TESTS           OFF CACHE BOOL "" FORCE)
set(GLSLANG_ENABLE_INSTALL  OFF CACHE BOOL "" FORCE)
set(BUILD_EXTERNAL          OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS       OFF CACHE BOOL "" FORCE)
if(EXISTS "${APH_ROOT}/tools/glslang-src/CMakeLists.txt")
    # Vendored copy (the source bundle ships one): no git or network needed.
    add_subdirectory("${APH_ROOT}/tools/glslang-src" "${CMAKE_BINARY_DIR}/glslang" EXCLUDE_FROM_ALL)
else()
    FetchContent_Declare(glslang
        GIT_REPOSITORY https://github.com/KhronosGroup/glslang.git
        GIT_TAG        15.1.0
        GIT_SHALLOW    TRUE)
    FetchContent_MakeAvailable(glslang)
endif()
foreach(t glslang SPIRV glslang-default-resource-limits)
    if(TARGET ${t} AND NOT TARGET glslang::${t})
        add_library(glslang::${t} ALIAS ${t})
    endif()
endforeach()
# SPIRV/doc.cpp (glslang's opcode description tables, used only for disassembly text) at
# -O0: at -O1 and above one compile of it took over 7 GiB and was killed on an 8 GiB x86_64
# Linux build (zig 0.17.1); at -O0 it takes 188 MiB. Its PCH is built optimized, so it skips it.
foreach(t glslang SPIRV)
    if(TARGET ${t})
        get_target_property(_aph_srcs ${t} SOURCES)
        list(FILTER _aph_srcs INCLUDE REGEX "SPIRV/doc\\.cpp$")
        if(_aph_srcs)
            set_source_files_properties(${_aph_srcs} TARGET_DIRECTORY ${t} PROPERTIES
                COMPILE_OPTIONS "-O0" SKIP_PRECOMPILE_HEADERS ON)
        endif()
    endif()
endforeach()

# ---- code generation for the game and the runtime ---------------------------
# API29 provides native ELF TLS. -Bsymbolic binds internal calls and data
# directly within the game library. Keep Cortex-A53 erratum handling. NDK29 plus
# explicit 16KiB ELF alignment supports modern Android loaders; runtime page-size
# assumptions must be checked separately.
# As the Windows build: no frame pointer (a register for the lifted code), no errno
# from math calls, and no stack canary in every lifted function with a local array.
# Every 64-bit Android CPU: plain ARMv8.0, whose atomics call a helper that checks once for
# LSE, so an older CPU runs slowly rather than dying on its first LSE instruction.
# APH_MARCH=armv8.2-a+fp16+dotprod+rcpc in the environment builds for newer CPUs only.
# Code scheduled for the big cores that run the game.
if(NOT "$ENV{APH_MARCH}" STREQUAL "")
    add_compile_options(-march=$ENV{APH_MARCH})
else()
    add_compile_options(-march=armv8-a -moutline-atomics)
endif()
add_compile_options(-mtune=cortex-a715)
add_compile_options(-fomit-frame-pointer -fno-math-errno -fno-stack-protector)
# LLVM stops following a pointer's uses at 100 and then calls it captured: in a lifted function, where every
# guest register is a use of ctx, that threw away what `restrict` says, and each store and asm reloaded them.
add_compile_options("SHELL:-mllvm -capture-tracking-max-uses-to-explore=100000")
# Profile-guided build: APH_ANDROID_PGO=gen instruments, APH_ANDROID_PGO=<file>.profdata uses a merged
# run. Not APH_PGO: the desktop pipeline's (off, auto, generate, use) would reach here as a profile path.
if("$ENV{APH_ANDROID_PGO}" STREQUAL "gen")
    add_compile_options(-fprofile-generate "SHELL:-mllvm -disable-vp=true")
    add_compile_definitions(APH_PGO_GEN)
    add_link_options(-fprofile-generate)
elseif(NOT "$ENV{APH_ANDROID_PGO}" STREQUAL "")
    add_compile_options("-fprofile-use=$ENV{APH_ANDROID_PGO}" -Wno-profile-instr-unprofiled -Wno-profile-instr-out-of-date
                        -Wno-backend-plugin "SHELL:-mllvm -pgso=false")
    add_link_options("-fprofile-use=$ENV{APH_ANDROID_PGO}")
endif()
add_link_options(-Wl,-Bsymbolic -Wl,-z,max-page-size=16384)

# ---- the game ---------------------------------------------------------------
set(PS3RECOMP_RSX_VULKAN ON CACHE BOOL "" FORCE)
set(PS3RECOMP_BUILD_TESTS OFF CACHE BOOL "" FORCE)
# The Android runtime: Perihelion at the desktop pin with patches/ps3recomp-android.patch on its
# ps3recomp/ (android-build setup), kept apart from the desktop tools/perihelion.
set(PS3RECOMP_DIR "${APH_ROOT}/tools/perihelion-android/ps3recomp")
# Update 1.20 is the only version Aphelion plays: its lift lives in out/BCUS98124-1.20.
set(APH_GAME_PROFILE "BCUS98124-1.20" CACHE STRING "Game profile of the lift")
set(RECOMP_DIR "${APH_ROOT}/out/BCUS98124-1.20/recomp" CACHE PATH "Lifted PPU code")
set(SPU_DIR    "${APH_ROOT}/out/BCUS98124-1.20/spu"    CACHE PATH "Lifted SPU code")
set(PRX_DIR    "${APH_ROOT}/out/BCUS98124-1.20/prx"    CACHE PATH "Lifted firmware modules")
set(HOST_DIR   "${APH_ROOT}/out/BCUS98124-1.20/host"   CACHE PATH "Version-selected host sources")
# Pinned Vulkan headers if present (the NDK sysroot's own work too).
if(EXISTS "${APH_ROOT}/tools/Vulkan-Headers/include/vulkan/vulkan.h")
    set(PS3RECOMP_VULKAN_INCLUDE_DIR "${APH_ROOT}/tools/Vulkan-Headers/include" CACHE PATH "" FORCE)
endif()
add_subdirectory("${APH_ROOT}/game" "${CMAKE_BINARY_DIR}/game")
