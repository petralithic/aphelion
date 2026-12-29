package dev.aphelion.acit

/**
 * The companion screen's link to the running game (game/android_companion.cpp,
 * in libmain.so -- loaded by SDLActivity before the companion appears).
 * Button masks are the pad's: CELL_PAD_CTRL_* as DIGITAL1 | DIGITAL2 << 8.
 * The natives are static (@JvmStatic) so their JNI names stay Java_dev_aphelion_acit_NativeBridge_*.
 */
internal object NativeBridge {
    const val SELECT = 0x0001; const val L3 = 0x0002; const val R3 = 0x0004; const val START = 0x0008
    const val UP = 0x0010; const val RIGHT = 0x0020; const val DOWN = 0x0040; const val LEFT = 0x0080
    const val L2 = 0x0100; const val R2 = 0x0200; const val L1 = 0x0400; const val R1 = 0x0800
    const val TRIANGLE = 0x1000; const val CIRCLE = 0x2000; const val CROSS = 0x4000; const val SQUARE = 0x8000

    const val OK = 0; const val NOT_READY = -1; const val BUSY = -2; const val CONTEXT = -3; const val INVALID = -4; const val STALLED = -5
    const val FLIPS = 0; const val PRESENTED = 1; const val NOW_US = 2; const val WEAPON_ID = 3; const val FLAGS = 4
    const val LEVEL_ID = 5; const val PHASE = 6; const val STATUS = 7; const val GENERATION = 8; const val SNAPSHOT_AGE_US = 9
    const val TRANSACTION_FRAMES = 10; const val GUEST_WHEEL_PAGE = 11; const val GUEST_WHEEL_SLOT = 12
    const val QUICK_SLOTS = 13; const val QUICK_SLOT_COUNT = 24
    /** 1 when the player was found, then the float bits of x, y (up), z, and the facing's x and z */
    const val HERO = QUICK_SLOTS + QUICK_SLOT_COUNT
    /** the PPU main thread's time in its SPU job waits (us, running total), then its thread id */
    const val MAIN_WAIT_US = HERO + 6; const val MAIN_TID = HERO + 7
    /** the core swap A/B (APH_AB): on, current mode (1 = swap on), then phases counted and
     *  fps x100 with the swap off, then the same with it on */
    const val AB = HERO + 8
    const val FLAG_ACTIVE = 1; const val FLAG_FRESH = 2; const val FLAG_HOST_MODAL = 4
    const val FLAG_RATCHET_LEVEL = 8; const val FLAG_PHYSICAL_INPUT = 16; const val FLAG_MOVIE = 32; const val FLAG_GUEST_READY = 64
    const val PHASE_IDLE = 0; const val PHASE_PRESS = 1; const val PHASE_OPENING = 2
    const val PHASE_SELECTING = 3; const val PHASE_COMMITTING = 4; const val PHASE_RELEASING = 5; const val PHASE_CANCELLING = 6
    const val STATUS_IDLE = 0; const val STATUS_ACTIVE = 1; const val STATUS_COMPLETE = 2
    const val STATUS_CANCELLED = 3; const val STATUS_TIMEOUT = 4; const val STATUS_CONTEXT_LOST = 5; const val STATUS_PHYSICAL_TAKEOVER = 6

    /** The screen's safe area, left and top edges as fractions of it: the FPS counter is drawn that far in. */
    @JvmStatic external fun setSafeInset(x: Float, y: Float)

    /** The camera cutouts at the screen's sides, which the touch controls keep clear of: how far each reaches
     *  in (0 for none), its top and its bottom, as fractions of the screen. */
    @JvmStatic external fun setCutouts(left: Float, leftTop: Float, leftBottom: Float, right: Float, rightTop: Float, rightBottom: Float)

    /** One atomic input transaction. Frames are guest flips, never pad polls. */
    @JvmStatic external fun press(mask: Int, frames: Int): Int

    /** A gameplay button (the d-pad or R2) down or up: held while the finger is, merged with the
     *  controller rather than refused while it is in use. A tap reaches the game for a few flips. */
    @JvmStatic external fun hold(mask: Int, down: Boolean): Int

    /** Accessible directional input, clockwise from top; does not claim inventory/equipment knowledge. */
    @JvmStatic external fun quickSelect(slot: Int): Int
    @JvmStatic external fun beginQuickSelect(): Int
    /** Normalized stick direction; also refreshes the gesture watchdog. */
    @JvmStatic external fun updateQuickSelect(x: Float, y: Float): Int
    /** Completes minimum opening/selection frames; false centres before releasing. */
    @JvmStatic external fun endQuickSelect(commit: Boolean): Int
    /** Real L1/R1 pulse during an active quick-select gesture; no invented page number. */
    @JvmStatic external fun pageQuickSelect(direction: Int): Int
    @JvmStatic external fun cancel()
    /** Equips a weapon that is on the quick select, by the game's own hero_equip.
     *  OK means the request was taken; the snapshot's WEAPON_ID shows the result. */
    @JvmStatic external fun equip(weapon: Int): Int
    /** False discards pending actions. An emitted wheel request may retain only
     *  a bounded neutral close while its original game context remains safe. */
    @JvmStatic external fun setActive(active: Boolean)

    /** Open or close the in-game Settings menu (as F1, or L3+R3 on a controller). */
    @JvmStatic external fun openMenu()

    /** Coherent pad-thread snapshot. Unknown weapon/level/page/slot are -1, and so
     *  is an empty quick select slot (from QUICK_SLOTS: 3 rings of 8 weapon ids).
     *  PHASE describes injected input only, never asserted guest wheel state.
     *  STATUS_COMPLETE means input finished, not that the game equipped an item. */
    @JvmStatic external fun stats(): LongArray?

    /** The shader prepare (APH_PREPARE=1): {state 0 starting/1 reading/2 building/3 done/4 failed,
     *  handled, total, failed, without programs}. */
    @JvmStatic external fun prepareProgress(): IntArray?

    fun ready(): Boolean = try { stats(); true } catch (_: UnsatisfiedLinkError) { false }
}
