# Windows build (personal use): the same game project as Linux/Android, with
# SDL2's API (sdl2-compat on SDL3) for window/input/audio and the Vulkan RSX backend. Cross-compiled from
# Linux with tools/zig-win/toolchain.cmake, or built natively with clang.
cmake_minimum_required(VERSION 3.22)
project(acit_windows C CXX)

get_filename_component(APH_ROOT "${CMAKE_CURRENT_LIST_DIR}/.." ABSOLUTE)

# zig cc keeps a frame pointer in every function by default, a register the lifted
# code could use; and on this target clang assumes math calls may set errno, so sqrt()
# stayed a real call (to zig's software square root) even with AVX2 on. Neither changes
# a result: x86's square root is correctly rounded, as the software one was.
if(NOT MSVC)
    add_compile_options("$<$<COMPILE_LANGUAGE:C,CXX>:-fomit-frame-pointer;-fno-math-errno>")
endif()

# ---- SDL2 API: sdl2-compat in tools/sdl2-win, SDL3 in tools/sdl3-win ---------
# (both built by acit-lift's setup (Windows); their DLLs are copied next to the exe below)
list(APPEND CMAKE_PREFIX_PATH "${APH_ROOT}/tools/sdl2-win")
find_package(SDL2 REQUIRED CONFIG)

# ---- glslang (vendored): HLSL -> SPIR-V ------------------------------------
set(ENABLE_OPT              OFF CACHE BOOL "" FORCE)
set(ENABLE_HLSL             ON  CACHE BOOL "" FORCE)
set(ENABLE_GLSLANG_BINARIES OFF CACHE BOOL "" FORCE)
set(GLSLANG_TESTS           OFF CACHE BOOL "" FORCE)
set(GLSLANG_ENABLE_INSTALL  OFF CACHE BOOL "" FORCE)
set(BUILD_EXTERNAL          OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS       OFF CACHE BOOL "" FORCE)
add_subdirectory("${APH_ROOT}/tools/glslang-src" "${CMAKE_BINARY_DIR}/glslang" EXCLUDE_FROM_ALL)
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

# ---- the game ----------------------------------------------------------------
set(PS3RECOMP_RSX_VULKAN   ON  CACHE BOOL "" FORCE)
set(PS3RECOMP_WIN_USE_SDL2 ON  CACHE BOOL "" FORCE)
set(PS3RECOMP_BUILD_TESTS  OFF CACHE BOOL "" FORCE)
set(PS3RECOMP_DIR "${APH_ROOT}/tools/perihelion/ps3recomp")
set(APH_GAME_PROFILE "" CACHE STRING "Game profile used by the generated lift")
set(APH_GAME "acit" CACHE STRING "The game to build: a folder under games/")
if(NOT APH_GAME STREQUAL "acit")
    get_filename_component(_generated "${APH_ROOT}/../${APH_GAME}/out/${APH_GAME_PROFILE}" ABSOLUTE)
    set(_ppu "${_generated}/recomp")
    set(_host "${_generated}/host")
elseif(APH_GAME_PROFILE STREQUAL "BCUS98124-1.20")
    set(_generated "${APH_ROOT}/out/${APH_GAME_PROFILE}")
    set(_ppu "${_generated}/recomp")
    set(_host "${_generated}/host")
else()
    set(_generated "${APH_ROOT}/game")
    set(_ppu "${_generated}/src/recomp")
    set(_host "${_generated}")
endif()
set(RECOMP_DIR "${_ppu}"           CACHE PATH "Lifted PPU sources")
set(SPU_DIR    "${_generated}/spu" CACHE PATH "Lifted SPU sources")
set(PRX_DIR    "${_generated}/prx" CACHE PATH "Firmware-derived PPU sources")
set(HOST_DIR   "${_host}"          CACHE PATH "Version-selected host sources")
set(PS3RECOMP_VULKAN_INCLUDE_DIR "${APH_ROOT}/tools/Vulkan-Headers/include" CACHE PATH "" FORCE)
add_subdirectory("${APH_ROOT}/game" "${CMAKE_BINARY_DIR}/game")

# SDL2.dll (sdl2-compat) loads SDL3.dll from the exe's folder; the runtime's Rust uses the same one.
# A target of its own: a POST_BUILD step can only be added where acit is created (game/).
add_custom_target(aph_sdl_dlls ALL
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
        "${APH_ROOT}/tools/sdl2-win/lib/x64/SDL2.dll" "${APH_ROOT}/tools/sdl3-win/bin/SDL3.dll"
        "$<TARGET_FILE_DIR:acit>"
    VERBATIM)
add_dependencies(aph_sdl_dlls acit)
