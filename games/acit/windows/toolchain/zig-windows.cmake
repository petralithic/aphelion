# Windows build with zig's bundled clang (x86_64-windows-gnu): no Visual
# Studio, no MinGW install. Works on a Windows host and as a cross-compile from
# macOS or Linux. zig comes from pip (`pip install ziglang`) or a package
# manager; point ZIG_EXE at it, or keep the default: the repository's
# tools\venv on Windows, zig on the PATH elsewhere.
#   cmake -S windows -B game/build-win -G Ninja -DCMAKE_BUILD_TYPE=Release \
#         -DCMAKE_TOOLCHAIN_FILE=windows/toolchain/zig-windows.cmake
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
if(DEFINED ENV{ZIG_EXE})
    set(ZIG_EXE "$ENV{ZIG_EXE}")
elseif(CMAKE_HOST_WIN32)
    get_filename_component(ZIG_EXE "${CMAKE_CURRENT_LIST_DIR}/../../tools/venv/Lib/site-packages/ziglang/zig.exe" ABSOLUTE)
else()
    find_program(ZIG_EXE zig)
endif()
if(NOT EXISTS "${ZIG_EXE}")
    message(FATAL_ERROR "zig not found at ${ZIG_EXE}: pip install ziglang into tools\venv, install zig, or set ZIG_EXE")
endif()
set(CMAKE_C_COMPILER   "${ZIG_EXE}" cc  -target x86_64-windows-gnu)
set(CMAKE_CXX_COMPILER "${ZIG_EXE}" c++ -target x86_64-windows-gnu)
if(CMAKE_HOST_WIN32)
    set(CMAKE_RC_COMPILER "${CMAKE_CURRENT_LIST_DIR}/zig-rc.cmd")
    set(CMAKE_AR     "${CMAKE_CURRENT_LIST_DIR}/zig-ar.cmd")
    set(CMAKE_RANLIB "${CMAKE_CURRENT_LIST_DIR}/zig-ranlib.cmd")
    # The compilers as single programs, for the cc crate (game/CMakeLists.txt).
    set(APH_ZIG_CC  "${CMAKE_CURRENT_LIST_DIR}/zig-cc.cmd")
    set(APH_ZIG_CXX "${CMAKE_CURRENT_LIST_DIR}/zig-c++.cmd")
else()
    # CMake runs one program for each of these, and zig needs its subcommand first: the
    # same one-line wrappers as the .cmd files, written for this host into the build tree
    # (the toolchain is read again for each try_compile, so each tree gets its own), plus
    # the compilers as single programs for the cc crate (game/CMakeLists.txt). Written on
    # every configure, so a changed wrapper reaches an existing build tree.
    function(_aph_zig_wrapper name body)
        file(WRITE "${CMAKE_BINARY_DIR}/${name}" "#!/bin/sh\n${body}\n")
        file(CHMOD "${CMAKE_BINARY_DIR}/${name}" PERMISSIONS OWNER_READ OWNER_WRITE OWNER_EXECUTE
            GROUP_READ GROUP_EXECUTE WORLD_READ WORLD_EXECUTE)
    endfunction()
    foreach(_aph_zig_tool ar ranlib rc)
        _aph_zig_wrapper(zig-${_aph_zig_tool} "exec \"${ZIG_EXE}\" ${_aph_zig_tool} \"$@\"")
    endforeach()
    foreach(_aph_zig_tool cc c++)
        _aph_zig_wrapper(zig-${_aph_zig_tool} "exec \"${ZIG_EXE}\" ${_aph_zig_tool} -target x86_64-windows-gnu \"$@\"")
    endforeach()
    # The linker for Rust's *-windows-gnullvm (cargo, game/CMakeLists.txt). Rust's staticlib
    # never needs one, but a dependency that is also a cdylib (iroh-relay) is linked too. It
    # is zig c++ without the module-definition (.def) files rustc passes for a cdylib (zig
    # rejects them; MinGW's drivers accept them) and with the MinGW library names zig spells
    # differently: msvcrt is already its C library, synchronization is the API set
    # api-ms-win-core-synch-l1-2-0, windows-targets' libwindows.0.52.0.a has only a static
    # name, and zig builds its libunwind only for -lunwind (not for clang's --unwindlib or a file). Not named *-ld: rustc would take it for a bare ld and pass ld options.
    _aph_zig_wrapper(zig-link "for a do shift; case \"$a\" in
  *.def|-lmsvcrt) ;;
  -lsynchronization) set -- \"$@\" -lapi-ms-win-core-synch-l1-2-0 ;;
  -l:libunwind.a|--unwindlib=libunwind) set -- \"$@\" -lunwind ;;
  -lwindows.*) set -- \"$@\" \"-l:lib\${a#-l}.a\" ;;
  *) set -- \"$@\" \"$a\" ;;
esac; done
exec \"${ZIG_EXE}\" c++ -target x86_64-windows-gnu \"$@\"")
    set(CMAKE_RC_COMPILER "${CMAKE_BINARY_DIR}/zig-rc")
    set(CMAKE_AR     "${CMAKE_BINARY_DIR}/zig-ar")
    set(CMAKE_RANLIB "${CMAKE_BINARY_DIR}/zig-ranlib")
    set(APH_ZIG_CC  "${CMAKE_BINARY_DIR}/zig-cc")
    set(APH_ZIG_CXX "${CMAKE_BINARY_DIR}/zig-c++")
    set(APH_ZIG_LINKER "${CMAKE_BINARY_DIR}/zig-link")
endif()
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
