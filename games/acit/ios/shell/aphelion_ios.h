/* The C functions the iPhone and iPad shell (main.swift) calls: declarations only.
 * Swift reads C functions from a header, so this one stays. aph_game_main is the game's entry
 * (crates/engine/src/boot/entry.rs); SDL_UIKitRunApp is SDL's (sdl2-compat over SDL3); aph_files_prepare is
 * Rust (crates/game-files/src/ios_api.rs, linked through the engine library). */
#pragma once
#include <stddef.h>

int aph_game_main(int argc, char** argv);
typedef int (*aph_main_func)(int argc, char** argv);
int SDL_UIKitRunApp(int argc, char** argv, aph_main_func main_function);
int aph_files_prepare(const char* documents, const char* vfs, char* out, size_t out_len);
