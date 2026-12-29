# The game for iPhone and iPad (and the iOS Simulator): SDL3 and sdl2-compat from source,
# glslang, MoltenVK's headers, then the game project with the update 1.20 lift and the Swift
# shell (shell/*.swift) linked in. `aphelion build --ios` (crates/launcher/src/build/ios.rs)
# configures it with CMake's iOS support and puts the result in an app bundle:
#
#   cmake -S games/acit/ios -B BUILD -G Ninja -DCMAKE_SYSTEM_NAME=iOS \
#     -DCMAKE_OSX_SYSROOT=iphoneos|iphonesimulator -DCMAKE_OSX_ARCHITECTURES=arm64 \
#     -DCMAKE_OSX_DEPLOYMENT_TARGET=17.0 -DAPH_IOS_SDL3=... -DAPH_IOS_SDL2COMPAT=... \
#     -DAPH_IOS_MOLTENVK_INCLUDE=... -DAPH_IOS_VULKAN_LOADER=... -DAPH_IOS_VULKAN_HEADERS=... -DAPH_LIFT=.../BCUS98124-1.20
cmake_minimum_required(VERSION 3.22)
# OBJC: SDL3 and the runtime have Objective-C sources, and the language must be on at the top.
project(acit_ios C CXX OBJC)

if(NOT CMAKE_SYSTEM_NAME STREQUAL "iOS")
    message(FATAL_ERROR "games/acit/ios builds for iOS: configure with -DCMAKE_SYSTEM_NAME=iOS")
endif()
get_filename_component(APH_ROOT "${CMAKE_CURRENT_LIST_DIR}/.." ABSOLUTE)
set(APH_IOS_SDL3 "" CACHE PATH "SDL3 source (release-3.4.22)")
set(APH_IOS_SDL2COMPAT "" CACHE PATH "sdl2-compat source (release-2.32.76)")
set(APH_IOS_MOLTENVK_INCLUDE "" CACHE PATH "MoltenVK's include directory (vulkan/vulkan.h)")
set(APH_IOS_VULKAN_LOADER "" CACHE PATH "Vulkan-Loader source (vulkan-sdk-1.4.370.0)")
set(APH_IOS_VULKAN_HEADERS "" CACHE PATH "Vulkan-Headers source (vulkan-sdk-1.4.370.0)")
set(APH_LIFT "${APH_ROOT}/out/BCUS98124-1.20" CACHE PATH "The update 1.20 lift (recomp, spu, prx, host)")
foreach(v APH_IOS_SDL3 APH_IOS_SDL2COMPAT APH_IOS_MOLTENVK_INCLUDE APH_IOS_VULKAN_LOADER APH_IOS_VULKAN_HEADERS)
    if(NOT EXISTS "${${v}}")
        message(FATAL_ERROR "${v} is not set to an existing directory (aphelion build --ios fetches them)")
    endif()
endforeach()

# Libraries and headers come from the iOS SDK and the sources above only: never the Mac's
# Homebrew (its spirv-cross and pkg-config would otherwise be picked up for an iOS link).
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)
set(CMAKE_DISABLE_FIND_PACKAGE_PkgConfig TRUE)
# A plain executable: aphelion build --ios puts it, the libraries and Info.plist in the app.
set(CMAKE_MACOSX_BUNDLE OFF)
# Everything the app loads sits in its Frameworks folder.
set(CMAKE_BUILD_WITH_INSTALL_RPATH ON)
set(CMAKE_INSTALL_RPATH "@executable_path/Frameworks")
set(CMAKE_INSTALL_NAME_DIR "@rpath")

# ---- SDL3, with sdl2-compat on top (window, touch, controllers, audio, Vulkan surface) ----
# The runtime calls the SDL2 API; sdl2-compat (libSDL2-2.0.0.dylib) carries it to SDL3
# (libSDL3.dylib), which it loads from beside itself. SDL3, not SDL2 itself: iOS 27 stops an
# app at launch unless it adopts the UIScene lifecycle, which SDL3 does and SDL2 never will.
set(SDL_SHARED ON  CACHE BOOL "" FORCE)
set(SDL_STATIC OFF CACHE BOOL "" FORCE)
set(SDL_TEST_LIBRARY OFF CACHE BOOL "" FORCE)
set(SDL_TESTS  OFF CACHE BOOL "" FORCE)
set(SDL_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory("${APH_IOS_SDL3}" "${CMAKE_BINARY_DIR}/SDL3")

# sdl2-compat 2.32.76 doesn't build for iOS as released: its iOS-only declarations of
# SDL_iPhoneSetAnimationCallback (a parameter and a parenthesis short) and SDL_iPhoneSetEventPump
# (the wrong macro) don't compile, and on every Apple platform it compiles a Cocoa
# (macOS-only) file for its log and error dialog and links AppKit. Build a copy with those
# spots fixed: on iOS the log and the dialog take the generic stderr paths.
set(_aph_compat "${CMAKE_BINARY_DIR}/sdl2-compat-ios")
file(REMOVE_RECURSE "${_aph_compat}")
file(COPY "${APH_IOS_SDL2COMPAT}/" DESTINATION "${_aph_compat}")
function(aph_fix_compat file from to)
    file(READ "${_aph_compat}/${file}" _text)
    string(FIND "${_text}" "${from}" _at)
    if(_at EQUAL -1)
        message(FATAL_ERROR "sdl2-compat iOS fix: ${file} no longer has: ${from}")
    endif()
    string(REPLACE "${from}" "${to}" _text "${_text}")
    file(WRITE "${_aph_compat}/${file}" "${_text}")
endfunction()
aph_fix_compat(src/sdl2_protos.h
    "iPhoneSetAnimationCallback,(SDL_Window *a, int b, void (SDLCALL *c)(void *))\n"
    "iPhoneSetAnimationCallback,(SDL_Window *a, int b, void (SDLCALL *c)(void *), void *d))\n")
aph_fix_compat(src/sdl3_syms.h
    "SDL3_SYM(void,iPhoneSetEventPump,SetiOSEventPump,(bool a),(a),)"
    "SDL3_SYM(void,SetiOSEventPump,(bool a),(a),)")
aph_fix_compat(src/sdl2_compat.c
    "#elif defined(SDL_PLATFORM_APPLE)\n    extern void SDL2Compat_NSLog"
    "#elif defined(SDL_PLATFORM_MACOS)\n    extern void SDL2Compat_NSLog")
aph_fix_compat(src/sdl2_compat.c
    "#elif defined(__APPLE__)\nextern void error_dialog"
    "#elif defined(SDL_PLATFORM_MACOS)\nextern void error_dialog")
# SDL3's SDL_opengl.h is empty on iOS, and sdl2-compat uses its GL types (its GL calls are
# never reached there): take the header's portable declarations.
aph_fix_compat(src/sdl2_compat.c
    "#include <SDL3/SDL_opengl.h>\n#include <SDL3/SDL_opengl_glext.h>\n"
    "#undef SDL_PLATFORM_IOS\n#include <SDL3/SDL_opengl.h>\n#include <SDL3/SDL_opengl_glext.h>\n#define SDL_PLATFORM_IOS 1\n")
aph_fix_compat(CMakeLists.txt "    \"src/sdl2_compat_objc.m\"\n" "")
aph_fix_compat(CMakeLists.txt "    \"-Wl,-framework,AppKit\"\n" "")
set(SDL2COMPAT_TESTS   OFF CACHE BOOL "" FORCE)
set(SDL2COMPAT_INSTALL OFF CACHE BOOL "" FORCE)
set(SDL2COMPAT_X11     OFF CACHE BOOL "" FORCE)
add_subdirectory("${_aph_compat}" "${CMAKE_BINARY_DIR}/SDL2")

# ---- The Khronos Vulkan loader, in front of MoltenVK (as on the Mac) --------
# The runtime enables the loader's VK_KHR_portability_enumeration on every Apple platform;
# MoltenVK loaded directly has no such extension. The loader finds MoltenVK through
# vulkan/icd.d/MoltenVK_icd.json in the app (aphelion build --ios writes it).
add_subdirectory("${APH_IOS_VULKAN_HEADERS}" "${CMAKE_BINARY_DIR}/vulkan-headers")
set(BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(BUILD_WERROR OFF CACHE BOOL "" FORCE)
# CMake leaves the processor empty for iOS; the loader picks its assembly by it.
if(NOT CMAKE_SYSTEM_PROCESSOR)
    set(CMAKE_SYSTEM_PROCESSOR arm64)
endif()
add_subdirectory("${APH_IOS_VULKAN_LOADER}" "${CMAKE_BINARY_DIR}/vulkan-loader")

# ---- glslang: HLSL -> SPIR-V for the RSX shader decompilers ----------------
include(FetchContent)
set(ENABLE_OPT              OFF CACHE BOOL "" FORCE)
set(ENABLE_HLSL             ON  CACHE BOOL "" FORCE)
set(ENABLE_GLSLANG_BINARIES OFF CACHE BOOL "" FORCE)
set(GLSLANG_TESTS           OFF CACHE BOOL "" FORCE)
set(GLSLANG_ENABLE_INSTALL  OFF CACHE BOOL "" FORCE)
set(BUILD_EXTERNAL          OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED_LIBS       OFF CACHE BOOL "" FORCE)
if(EXISTS "${APH_ROOT}/tools/glslang-src/CMakeLists.txt")
    add_subdirectory("${APH_ROOT}/tools/glslang-src" "${CMAKE_BINARY_DIR}/glslang" EXCLUDE_FROM_ALL)
else()
    # The Android build's pin (acit-lift android-build PINS).
    FetchContent_Declare(glslang
        GIT_REPOSITORY https://github.com/KhronosGroup/glslang.git
        GIT_TAG        2fbed5e1fb43a1c480fe020e3bb686a31010989a)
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

# ---- code generation --------------------------------------------------------
# As Android: no frame pointer (a register for the lifted code), no errno from math calls, no
# stack canary in every lifted function with a local array, and LLVM following a pointer's uses
# far enough to keep what `restrict` says in the lifted code.
add_compile_options(-fomit-frame-pointer -fno-math-errno -fno-stack-protector)
add_compile_options("SHELL:-mllvm -capture-tracking-max-uses-to-explore=100000")

# ---- the game ---------------------------------------------------------------
set(PS3RECOMP_RSX_VULKAN ON CACHE BOOL "" FORCE)
set(PS3RECOMP_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(PS3RECOMP_VULKAN_INCLUDE_DIR "${APH_IOS_MOLTENVK_INCLUDE}" CACHE PATH "" FORCE)
set(APH_GAME_PROFILE "BCUS98124-1.20" CACHE STRING "Game profile of the lift")
set(RECOMP_DIR "${APH_LIFT}/recomp" CACHE PATH "Lifted PPU code")
set(SPU_DIR    "${APH_LIFT}/spu"    CACHE PATH "Lifted SPU code")
set(PRX_DIR    "${APH_LIFT}/prx"    CACHE PATH "Lifted firmware modules")
set(HOST_DIR   "${APH_LIFT}/host"   CACHE PATH "Version-selected host sources")
add_subdirectory("${APH_ROOT}/game" "${CMAKE_BINARY_DIR}/game")

# ---- the Swift shell ---------------------------------------------------------
# Compiled with swiftc into one object and linked into the game: it owns main() and calls the
# game's entry, aph_game_main (crates/engine/src/boot/entry.rs).
execute_process(COMMAND xcrun --sdk ${CMAKE_OSX_SYSROOT} --show-sdk-path
    OUTPUT_VARIABLE _aph_sdk OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
execute_process(COMMAND xcrun --sdk ${CMAKE_OSX_SYSROOT} --find swiftc
    OUTPUT_VARIABLE _aph_swiftc OUTPUT_STRIP_TRAILING_WHITESPACE COMMAND_ERROR_IS_FATAL ANY)
get_filename_component(_aph_toolchain "${_aph_swiftc}/../.." ABSOLUTE)
if(CMAKE_OSX_SYSROOT MATCHES "[Ss]imulator")
    set(_aph_swift_target "arm64-apple-ios${CMAKE_OSX_DEPLOYMENT_TARGET}-simulator")
    set(_aph_swift_plat iphonesimulator)
else()
    set(_aph_swift_target "arm64-apple-ios${CMAKE_OSX_DEPLOYMENT_TARGET}")
    set(_aph_swift_plat iphoneos)
endif()
set(_aph_shell_src "${CMAKE_CURRENT_LIST_DIR}/shell/main.swift"
    "${CMAKE_CURRENT_LIST_DIR}/shell/Setup.swift" "${CMAKE_CURRENT_LIST_DIR}/shell/SetupScreen.swift")
set(_aph_shell_hdr "${CMAKE_CURRENT_LIST_DIR}/shell/aphelion_ios.h")
set(_aph_shell_obj "${CMAKE_BINARY_DIR}/aphelion_shell.o")
add_custom_command(OUTPUT "${_aph_shell_obj}"
    COMMAND "${_aph_swiftc}" -c -O -whole-module-optimization -swift-version 6 -module-name AphelionShell
        -target ${_aph_swift_target} -sdk "${_aph_sdk}"
        -import-objc-header "${_aph_shell_hdr}" ${_aph_shell_src} -o "${_aph_shell_obj}"
    DEPENDS ${_aph_shell_src} "${_aph_shell_hdr}"
    COMMENT "Compiling the Swift shell (ios/shell)"
    VERBATIM)
# The game target lives in game/, where this directory's custom command output isn't a known
# source: build it through a target here and link the object by path.
add_custom_target(aphelion_shell DEPENDS "${_aph_shell_obj}")
add_dependencies(acit aphelion_shell)
target_link_libraries(acit PRIVATE "${_aph_shell_obj}")
target_link_options(acit PRIVATE
    "-L${_aph_sdk}/usr/lib/swift"
    "-L${_aph_toolchain}/lib/swift/${_aph_swift_plat}"
    "LINKER:-rpath,/usr/lib/swift"
    # The renderer and SDL dlopen the executable for its vkGetInstanceProcAddr (the engine's
    # ios_gpu_gate.rs, which holds GPU work in the background): keep it in and exported.
    "LINKER:-u,_vkGetInstanceProcAddr")
# Network and libresolv: the engine's netdev (savesync's interface list) on iOS.
target_link_libraries(acit PRIVATE SDL2::SDL2 "-framework UIKit" "-framework Foundation"
    "-framework Network" resolv)
