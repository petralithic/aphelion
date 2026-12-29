/* The C functions the iPhone and iPad shell (main.swift) calls: declarations only.
 * Swift reads C functions from a header, so this one stays. aph_game_main is the game's entry
 * (crates/engine/src/boot/entry.rs); SDL_UIKitRunApp is SDL's (sdl2-compat over SDL3); the others are
 * Rust, linked through the engine library: aph_files_* and aph_pick_* are crates/game-files (src/ios_api.rs,
 * src/ios_game.rs), aph_touch_* is crates/touch, aph_update_* is crates/get-update/src/ios_api.rs. */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

int aph_game_main(int argc, char** argv);
typedef int (*aph_main_func)(int argc, char** argv);
int SDL_UIKitRunApp(int argc, char** argv, aph_main_func main_function);
/* The camera cutout at each side of the screen, for the touch controls (crates/touch/src/sdl.rs): how far
 * in it reaches (0 for none), its top and its bottom, as fractions of the screen. */
void aph_touch_cutouts(float left, float left_top, float left_bottom, float right, float right_top, float right_bottom);
int aph_files_prepare(const char* documents, const char* vfs, char* out, size_t out_len);

/* Update 1.20. Paths are UTF-8. A function that writes words into a buffer returns minus the bytes
 * they need when they don't fit. Times are seconds since 1970. */

/* The connection, as the app answers. */
enum { APH_NETWORK_NONE = 0, APH_NETWORK_COSTLY = 1, APH_NETWORK_FREE = 2 };

/* number is how far along it is (0 to 1) while GOING, and until when while WAITING (GitHub asked for a
 * pause). FAILED: trying again can help. BY_HAND: only adding the files can. */
enum {
    APH_UPDATE_OFF = 0,
    APH_UPDATE_GOING = 1,
    APH_UPDATE_WAITING = 2,
    APH_UPDATE_STOPPED = 3,
    APH_UPDATE_FAILED = 4,
    APH_UPDATE_BY_HAND = 5,
    APH_UPDATE_DONE = 6
};

/* What the job asks and tells the app, from its own threads: never touch the screen in there. network
 * is asked often, so it answers what the app already knows, and has to know it before the start. The
 * words are gone when the call returns. ended comes once, last. */
typedef struct {
    void* context;
    int (*network)(void* context);
    uint64_t (*free_bytes)(void* context);
    void (*progress)(void* context, const char* line, double part);
    void (*ended)(void* context, int state, const char* said, double number);
} aph_update_app;

/* At the app's start, before aph_files_prepare: puts the update the app carries in place, if one is
 * needed. 0, or 1 and what is wrong. */
int aph_update_place(const char* from, const char* documents, char* out, size_t out_len);
/* The .pkg in a pick is checked and kept for the job, which then downloads nothing. 0, or 1 and what is wrong.
 * Not for the main thread, nor while the job is at work. */
int aph_update_give(const char* const* paths, size_t count, const char* documents, const char* support, char* out, size_t out_len);
/* The button. 1: started. 0: under way already, or can't be. The app struct is copied. */
int aph_update_start(const char* documents, const char* support, bool any_network, const aph_update_app* app);
/* The app was opened or is on screen again. 0: nothing to do. 1: started. 2: call again at *until. */
int aph_update_carry_on(const char* documents, const char* support, const aph_update_app* app, double* until);
void aph_update_cancel(void);
int aph_update_state(char* line, size_t line_len, double* number);
/* The files came another way: what was downloaded isn't needed any more. */
void aph_update_tidy(const char* support);

/* The player's own files (crates/game-files/src/ios_game.rs). These run on the calling thread, one at a
 * time, and not while the update's job is GOING. The words in said are gone when it returns. */
typedef struct {
    void* context;
    bool (*progress)(void* context, uint64_t done, uint64_t total); /* false stops */
    void (*said)(void* context, const char* words);                 /* what is wrong */
} aph_pick_told;

/* bytes is the game's size, left what is still to copy: a stopped copy carries on, and one that shares
 * its storage with the player's own takes nothing. */
typedef struct {
    uint64_t bytes;
    uint64_t left;
    bool game;
    bool update;
    bool package; /* the update as Sony sends it, a .pkg: for aph_update_give */
} aph_pick_holds;

enum { APH_FILES_UPDATE = 0, APH_FILES_GAME = 1 };
enum { APH_FILES_HERE = 0, APH_FILES_NOT_YET = 1, APH_FILES_WRONG = 2 };
int aph_files_check(int part, const char* documents, const aph_pick_told* told);

/* KEY: an encrypted disc image without its key; pick both together. STOPPED: the same pick carries on,
 * and so it does after BROKE_OFF: a read or a write failed on the way (said tells). */
enum { APH_PICK_FINE = 0, APH_PICK_WRONG = 1, APH_PICK_KEY = 2, APH_PICK_STOPPED = 3, APH_PICK_BROKE_OFF = 4 };
int aph_pick_look(const char* const* paths, size_t count, const char* documents, const aph_pick_told* told, aph_pick_holds* holds);
/* Takes minutes: on a thread of the app's own. */
int aph_pick_bring(const char* const* paths, size_t count, const char* documents, uint64_t free_bytes, const aph_pick_told* told);
/* 1: a copy that was stopped or cut short can carry on. The file it came from has to be open to the app.
   done and total are filled for any half copy there is, also when its file can't be reached. */
int aph_pick_pending(const char* documents, uint64_t* done, uint64_t* total);
