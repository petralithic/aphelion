package dev.aphelion.acit

import java.io.IOException

/**
 * The game's own file formats, read in Rust (crates/game-files, libaphelion_files.so): ISO images
 * with the disc key, zips of the game or its update, PSARC archives, the EBOOT, the font's button icons, the weapon icons and the
 * level maps. Errors arrive as IOException with the message to show; an ISO that needs its disc
 * key throws [KeyRequired].
 */
internal object GameFiles {
    init { System.loadLibrary("aphelion_files") }

    class KeyRequired(message: String) : IOException(message)

    /** A long copy's progress; return false to cancel. */
    fun interface Progress { fun update(path: String, done: Long, total: Long): Boolean }

    /** Takes ownership of [fd] (ParcelFileDescriptor.detachFd); a handle for the other iso calls. */
    @JvmStatic external fun isoOpen(fd: Int): Long
    @JvmStatic external fun isoClose(handle: Long)
    @JvmStatic external fun isoSetDiscKey(handle: Long, key: String)
    /** PARAM.SFO's APP_VER ("01.00" on the disc), readable before the disc key; "" when unknown. */
    @JvmStatic external fun isoAppVersion(handle: Long): String
    /** Checks the image and copies its game into a staging folder in [base]; returns that folder. [game]: GamesTable's id. */
    @JvmStatic external fun isoStage(handle: Long, game: String, base: String, freeBytes: Long, progress: Progress): String
    /** Swaps a validated staged copy in as the app's game. */
    @JvmStatic external fun isoCommit(base: String, stage: String)
    @JvmStatic external fun recoverIsoImport(base: String)

    /** Reads a zip's directory and finds the game or update 1.20 in it; takes ownership of [fd] (seekable). */
    @JvmStatic external fun zipOpen(fd: Int): Long
    @JvmStatic external fun zipClose(handle: Long)
    /** True: the zip holds update 1.20 (PARAM.SFO and USRDIR); false: the disc's game. */
    @JvmStatic external fun zipIsUpdate(handle: Long): Boolean
    /** Checks a disc zip and copies its game into a staging folder in [base]; commit it with [isoCommit]. */
    @JvmStatic external fun zipStage(handle: Long, game: String, base: String, freeBytes: Long, progress: Progress): String
    /** Checks an update zip and extracts it, validated, into [incoming]; returns the bytes written. */
    @JvmStatic external fun zipStageUpdate(handle: Long, incoming: String, freeBytes: Long, progress: Progress): Long

    @JvmStatic external fun ebootValidate(path: String)
    /** Checks an update 1.20 folder (PARAM.SFO of BCUS98124 01.20, USRDIR); throws what is wrong. */
    @JvmStatic external fun updateValidate(path: String)
    /** Builds the update 1.20 VFS in [out] (app-internal storage: it needs symbolic links). */
    @JvmStatic external fun updateVfs(gameRoot: String, hdd0: String, out: String)
    /** Reads the level archives [record] doesn't list yet, whole; a line for each that isn't the disc's ([LevelCheck]). */
    @JvmStatic external fun levelsVerify(gameRoot: String, record: String, progress: Progress): String
    /** The SHA-256 of the program that [game] (GamesTable's id) is built from. */
    @JvmStatic external fun programSha256(game: String): String
    /** Copies the program from [fd] (owned) into [directory]: "path\nsha256". */
    @JvmStatic external fun ebootStage(fd: Int, directory: String): String

    /** [count, then per glyph: code point, w, h, ARGB pixels]. */
    @JvmStatic external fun fontGlyphs(gameRoot: String): IntArray
    /** Per row: w, h, ARGB pixels (0, 0 when the pack has no such row). */
    @JvmStatic external fun weaponIcons(gameRoot: String, pack: String, rows: IntArray): IntArray
    /** [x0, z0, scale, width, height, then per circle: x, y, radius, colour bits]. */
    @JvmStatic external fun levelMap(gameRoot: String, folder: String): FloatArray
}

/** An open ISO image (Rust); one thread at a time, closed once. */
internal class IsoImage private constructor(private var handle: Long) : AutoCloseable {
    @Synchronized fun setDiscKey(text: String) = GameFiles.isoSetDiscKey(live(), text)

    /** The game's version on this image ("01.00" for the disc), or null; needs no disc key. */
    @Synchronized fun appVersion(): String? = GameFiles.isoAppVersion(live()).ifEmpty { null }

    @Synchronized fun stage(game: GamesTable.Game, base: java.io.File, progress: GameFiles.Progress): java.io.File =
        java.io.File(GameFiles.isoStage(live(), game.id, base.path, base.usableSpace, progress))

    private fun live(): Long = if (handle != 0L) handle else throw IOException("The ISO is closed.")

    @Synchronized override fun close() {
        val h = handle
        handle = 0
        if (h != 0L) GameFiles.isoClose(h)
    }

    companion object {
        /** Reads the image's directory tree; takes ownership of [fd]. */
        fun open(fd: Int) = IsoImage(GameFiles.isoOpen(fd))
    }
}

/** An open zip of the game or update 1.20 (Rust); one thread at a time, closed once. */
internal class GameZip private constructor(private var handle: Long) : AutoCloseable {
    @Synchronized fun isUpdate(): Boolean = GameFiles.zipIsUpdate(live())

    @Synchronized fun stage(game: GamesTable.Game, base: java.io.File, progress: GameFiles.Progress): java.io.File =
        java.io.File(GameFiles.zipStage(live(), game.id, base.path, base.usableSpace, progress))

    @Synchronized fun stageUpdate(incoming: java.io.File, progress: GameFiles.Progress): Long =
        GameFiles.zipStageUpdate(live(), incoming.path, incoming.parentFile?.usableSpace ?: 0L, progress)

    private fun live(): Long = if (handle != 0L) handle else throw IOException("The zip is closed.")

    @Synchronized override fun close() {
        val h = handle
        handle = 0
        if (h != 0L) GameFiles.zipClose(h)
    }

    companion object {
        /** Reads the zip's directory; takes ownership of [fd]. */
        fun open(fd: Int) = GameZip(GameFiles.zipOpen(fd))
    }
}
