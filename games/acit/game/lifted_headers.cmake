# The headers forced into the lifted code, made in the build folder from the address lists
# beside this file. Only declarations and section names come out of them: the lists say which
# functions, this file says how a compiler hears about it. Checkable without a build:
#   cmake -DAPH_LIFTED_HEADERS_OUT=DIR -DAPH_LIFTED_HEADERS_SECTION=.text$ -P lifted_headers.cmake

# aph_hot_headers(OUT SECTION): hot_ppu.h from hot_ppu.txt (ADDRESS TIER lines), and hot_spu0.h
# and hot_spu1.h, the pragmas for the modules in hot_spu_modules.cmake. SECTION is what the
# tier's name follows: ".text$" on COFF, where the linker sorts a section's parts by what is
# after the $, and ".text_hot_" on ELF.
function(aph_hot_headers out section)
    file(STRINGS "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/hot_ppu.txt" lines REGEX "^[0-9A-F]+ [0-9]$")
    set(text "/* Made by lifted_headers.cmake from hot_ppu.txt: where the hot lifted code sits. */\n#include \"ppu_recomp.h\"\n")
    foreach(line IN LISTS lines)
        string(REPLACE " " ";" f "${line}")
        list(GET f 0 addr)
        list(GET f 1 tier)
        string(APPEND text "void func_${addr}(ppu_context* PPU_NOALIAS ctx) __attribute__((section(\"${section}hp${tier}\")));\n")
    endforeach()
    file(CONFIGURE OUTPUT "${out}/hot_ppu.h" CONTENT "${text}" @ONLY)
    foreach(t 0 1)
        file(CONFIGURE OUTPUT "${out}/hot_spu${t}.h"
            CONTENT "#pragma clang section text=\"${section}hs${t}\"\n" @ONLY)
    endforeach()
endfunction()

# aph_hookable_header(OUT): mod_hookable.h from mod_hookable.txt. The functions code mods hook
# are never folded into a caller, so a hook on one sees every call.
function(aph_hookable_header out)
    file(STRINGS "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/mod_hookable.txt" lines REGEX "^[0-9A-F]+ ")
    set(text "/* Made by lifted_headers.cmake from mod_hookable.txt. */\n#pragma once\n#include \"ppu_recomp.h\"\n")
    foreach(line IN LISTS lines)
        string(REGEX REPLACE " .*" "" addr "${line}")
        string(APPEND text "void func_${addr}(ppu_context* PPU_NOALIAS ctx) __attribute__((noinline));\n")
    endforeach()
    file(CONFIGURE OUTPUT "${out}/mod_hookable.h" CONTENT "${text}" @ONLY)
endfunction()

if(CMAKE_SCRIPT_MODE_FILE STREQUAL CMAKE_CURRENT_LIST_FILE)
    aph_hot_headers("${APH_LIFTED_HEADERS_OUT}" "${APH_LIFTED_HEADERS_SECTION}")
    aph_hookable_header("${APH_LIFTED_HEADERS_OUT}")
else()
    # A changed list configures again, which writes only the headers that differ.
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
        "${CMAKE_CURRENT_LIST_DIR}/hot_ppu.txt" "${CMAKE_CURRENT_LIST_DIR}/mod_hookable.txt")
endif()
