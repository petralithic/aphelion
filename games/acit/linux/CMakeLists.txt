# Linux build from a release kit (`aphelion build`): the same game project, with glslang and
# the Vulkan headers built from the kit's pinned sources (tools/glslang-src,
# tools/Vulkan-Headers) instead of the distribution's packages. SDL2's API (SDL2 or
# sdl2-compat), SDL3 and the Vulkan loader come from the system: they are what the player's
# desktop, input and GPU driver work with. A checkout built by acit-lift's pipeline
# configures game/ directly and finds glslang installed.
cmake_minimum_required(VERSION 3.22)
project(acit_linux C CXX)

# zig adds debug information unless told not to: the game came out at 1.3 GB instead of 250 MB.
add_compile_options(-g0)
add_link_options("LINKER:--strip-debug")

get_filename_component(APH_ROOT "${CMAKE_CURRENT_LIST_DIR}/.." ABSOLUTE)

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

# ---- SDL2's API from the system ----------------------------------------------
# Debian and Ubuntu keep their libraries, and SDL2's CMake package, in lib/x86_64-linux-gnu.
# CMake reads that folder's name from the compiler's own search paths, and zig doesn't list any.
if(NOT CMAKE_LIBRARY_ARCHITECTURE
   AND IS_DIRECTORY "/usr/lib/${CMAKE_SYSTEM_PROCESSOR}-linux-gnu")
    set(CMAKE_LIBRARY_ARCHITECTURE "${CMAKE_SYSTEM_PROCESSOR}-linux-gnu")
endif()
find_package(SDL2 CONFIG QUIET)
if(NOT SDL2_FOUND)
    message(FATAL_ERROR "SDL2's development files aren't installed. Install them and run "
        "aphelion build again: Debian and Ubuntu: sudo apt install libsdl2-dev; Fedora: "
        "sudo dnf install sdl2-compat-devel; Arch: sudo pacman -S sdl2-compat.")
endif()

# ---- the game ----------------------------------------------------------------
set(PS3RECOMP_RSX_VULKAN  ON  CACHE BOOL "" FORCE)
set(PS3RECOMP_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(PS3RECOMP_VULKAN_INCLUDE_DIR "${APH_ROOT}/tools/Vulkan-Headers/include" CACHE PATH "" FORCE)
add_subdirectory("${APH_ROOT}/game" "${CMAKE_BINARY_DIR}/game")
