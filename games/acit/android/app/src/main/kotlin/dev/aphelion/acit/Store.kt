package dev.aphelion.acit

import android.content.Context
import android.system.Os
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.zip.ZipEntry
import java.util.zip.ZipInputStream
import java.util.zip.ZipOutputStream
import kotlin.math.max

/**
 * Everything the launcher keeps for [game], under the app's external files folder
 * (Android/data/<application-id>/files -- reachable over USB): A Crack in Time's in that folder
 * itself, where players already have it, and any other game's in its GamesTable folder there:
 *
 *   PS3_GAME/              the imported game (your own copy; never bundled)
 *   settings/settings.txt  settings, NAME=value lines as on Windows; edit freely
 *   mods/<id>/mod.json     a mod: {"id","name","version","author","description"}
 *   mods/<id>/files/       ...and the files it replaces, laid out like the game
 *                          folder (PS3_GAME/USRDIR/packed/...)
 *   dev_hdd0/              the PS3 hard drive: saves under home/00000001/savedata
 *   backups/               save backups (one zip per launch, the last 8 kept)
 *   assets/glyphs/         button icons taken from the game's own font at import
 *   launch.env             written before each launch (enabled mods, game folder)
 *   debug/                 present = write log.txt
 */
internal class Store(c: Context, val game: GamesTable.Game = Games.chosen(c)) {
    val base: File = under(c.getExternalFilesDir(null) ?: c.filesDir)
    /** App-internal storage: symbolic links work here (the update VFS), not in [base]. */
    private val internal: File = under(c.filesDir)
    init { EbootFile.kept = File(c.filesDir, "eboot-check") }
    private fun under(root: File) = if (game.folder.isEmpty()) root else File(root, game.folder)
    private val titleId get() = game.titleIds.first()

    fun gameRoot(): File { val g = settings()["GAME"]; return if (!g.isNullOrEmpty()) File(g) else base }
    fun settingsFile() = File(base, "settings/settings.txt")
    fun modsDir() = File(base, "mods")
    fun hdd() = File(base, "dev_hdd0")
    fun saves() = File(base, "dev_hdd0/home/00000001/savedata")
    fun backups() = File(base, "backups")
    fun glyphs() = File(base, "assets/glyphs")
    fun privateEboot() = File(base, "program/EBOOT.elf")
    /** Update 1.20 as the PS3 installs it: PARAM.SFO and USRDIR. */
    fun update() = File(hdd(), "game/" + (game.update?.titleId ?: titleId))
    /** The game's VFS: the disc linked, PARAM.SFO from the update (GameFiles.updateVfs). */
    fun vfs() = File(internal, "vfs")
    /** Update 1.20's decrypted program: the one added with Add EBOOT.elf, else one kept in the
     *  update's USRDIR. The disc's own EBOOT (1.00) is never used. A game without an update has
     *  only the one added. */
    fun eboot(): File {
        if (game.update == null || privateEboot().isFile) return privateEboot()
        val u = File(update(), "USRDIR/EBOOT.elf")
        return if (u.exists()) u else File(update(), "USRDIR/EBOOT.ELF")
    }
    fun debugFlag() = File(base, "debug")
    fun log() = File(base, "log.txt")

    /** The game copy's version (PARAM.SFO's APP_VER: "01.00" for the disc, "01.20" for a copy
     *  with the update merged in), or null when there is no game. */
    fun gameVersion(): String? = sfoField(File(gameRoot(), "PS3_GAME/PARAM.SFO"), "APP_VER")

    fun updateInstalled(): Boolean = try { GameFiles.updateValidate(update().path); true } catch (_: IOException) { false }

    /**
     * A game copy with update 1.20 merged into it (its PARAM.SFO says 01.20) carries the update's
     * PARAM.SFO, which is all the game needs of the update (the program is the decrypted
     * EBOOT.elf). Installs that as the update. False when the copy is not 1.20 of BCUS98124.
     */
    @Throws(IOException::class)
    @Synchronized fun adoptMergedUpdate(): Boolean {
        val sfo = File(gameRoot(), "PS3_GAME/PARAM.SFO")
        val wanted = game.update ?: return false
        if (sfoField(sfo, "APP_VER") != wanted.appVer || titleId(sfo) != wanted.titleId) return false
        val dest = update()
        val incoming = Importer.updateIncoming(dest)
        deleteTree(incoming)
        try {
            if (!File(incoming, "USRDIR").mkdirs()) throw IOException("cannot create $incoming")
            sfo.copyTo(File(incoming, "PARAM.SFO"))
            GameFiles.updateValidate(incoming.path)
        } catch (e: Exception) { deleteTree(incoming); throw e as? IOException ?: IOException(e.message, e) }
        Importer.installUpdate(incoming, dest)
        return true
    }

    /** "ok", or what is wrong with the game folder. */
    fun gameDataStatus(): String {
        try { GameFiles.recoverIsoImport(base.path); Importer.recover(base) } catch (e: IOException) { return e.message ?: "recovery failed" }
        val root = gameRoot()
        val sfo = File(root, "PS3_GAME/PARAM.SFO")
        if (!sfo.exists()) return NO_GAME
        val id = titleId(sfo)
        if (id != null && id !in game.titleIds) return "This is another disc ($id). Aphelion 1.0 plays the ${game.region} disc ($titleId)."
        if (!File(root, "PS3_GAME/USRDIR/packed").isDirectory) return "PS3_GAME/USRDIR/packed is missing."
        return "ok"
    }

    fun gameStatus(): String {
        val data = gameDataStatus()
        if (data != "ok") return data
        if (game.update != null) try { GameFiles.updateValidate(update().path) }
        catch (problem: IOException) {
            val adopted = try { adoptMergedUpdate() } catch (_: IOException) { false }
            if (!adopted) return updateMissing(problem.message)
        }
        val e = eboot()
        if (!e.exists()) return if (game.update == null) EBOOT_MISSING_DISC else EBOOT_MISSING
        try { EbootFile.validate(e) } catch (problem: IOException) { return ebootInvalid(problem.message) }
        if (!EbootFile.isKnown(e, game)) return if (game.update == null) EBOOT_NOT_THE_DISCS else EBOOT_NOT_120
        return "ok"
    }

    /* ---- settings.txt: NAME=value, comments and unknown keys kept ---------- */

    /** Keys saved before renames (`RACACIT_...` -> `APH_...`, `APH_TOUCH_AIM_ASSIST` ->
     *  `APH_AIM_ASSIST`) are updated in the file once, so the launcher and the game find them. */
    @Synchronized private fun migrateLegacyKeys(f: File) {
        val old = try { String(readAll(f, 1 shl 20), Charsets.UTF_8) } catch (_: IOException) { return }
        val hasRacacit = old.contains("RACACIT_")
        val hasOldAim = old.contains("APH_TOUCH_AIM_ASSIST=")
        if (!hasRacacit && !hasOldAim) return
        val hasNewAim = old.split("\n").any { val t = it.replace("\r", "").trimStart(); t.startsWith("APH_AIM_ASSIST=") || t.startsWith("RACACIT_AIM_ASSIST=") }
        val new = old.split("\n").joinToString("\n") { raw ->
            val l = if (raw.startsWith("RACACIT_")) "APH_" + raw.substring(8) else raw
            if (!hasNewAim && l.startsWith("APH_TOUCH_AIM_ASSIST=")) "APH_AIM_ASSIST=" + l.substring("APH_TOUCH_AIM_ASSIST=".length) else l
        }
        if (new != old) try { writeText(f, new) } catch (_: IOException) { /* read as before */ }
    }

    fun settings(): MutableMap<String, String> {
        val m = LinkedHashMap<String, String>()
        val f = settingsFile()
        if (!f.exists()) return m
        migrateLegacyKeys(f)
        try {
            for (raw in String(readAll(f, 1 shl 20), Charsets.UTF_8).split("\n")) {
                val line = raw.replace("\r", "")
                val eq = line.indexOf('=')
                if (line.startsWith("#") || eq <= 0) continue
                m[line.substring(0, eq).trim()] = line.substring(eq + 1)
            }
        } catch (_: IOException) { /* empty */ }
        if (!m.containsKey("APH_AIM_ASSIST") && m.containsKey("APH_TOUCH_AIM_ASSIST")) {
            m["APH_AIM_ASSIST"] = m["APH_TOUCH_AIM_ASSIST"]!!
        }
        return m
    }

    fun setting(key: String, def: String): String = settings()[key] ?: def

    /** Sets (or with null removes) keys, keeping every other line as written. */
    @Synchronized @Throws(IOException::class)
    fun putSettings(changes: Map<String, String?>) {
        val f = settingsFile()
        f.parentFile?.mkdirs()
        val lines = ArrayList<String>()
        if (f.exists()) lines.addAll(String(readAll(f, 1 shl 20), Charsets.UTF_8).replace("\r", "").split("\n").dropLastWhile { it.isEmpty() })
        else {
            lines.add("# Aphelion settings (Android).")
            lines.add("# NAME=value lines, the same names as the desktop's settings.txt.")
            lines.add("# The launcher's Settings screen edits these; anything else here is kept.")
        }
        val left = LinkedHashMap(changes)
        val changed = HashSet<String>()
        var i = 0
        while (i < lines.size) {
            val l = lines[i]; val eq = l.indexOf('=')
            if (l.startsWith("#") || eq <= 0) { i++; continue }
            val k = l.substring(0, eq).trim()
            if (!changes.containsKey(k)) { i++; continue }
            if (!changed.add(k)) { lines.removeAt(i); continue }
            val v = left.remove(k)
            if (v == null) lines.removeAt(i) else { lines[i] = "$k=$v"; i++ }
        }
        for ((k, v) in left) if (v != null) lines.add("$k=$v")
        while (lines.isNotEmpty() && lines.last().isEmpty()) lines.removeAt(lines.size - 1)
        writeText(f, lines.joinToString("\n") + "\n")
    }

    @Throws(IOException::class)
    fun putSetting(key: String, value: String?) = putSettings(mapOf(key to value))

    /* ---- mods --------------------------------------------------------------- */

    class Mod {
        var id = ""
        var name = ""
        var version = ""
        var author = ""
        var description = ""
        var problem: String? = null
        var dir: File? = null
        var builtin = false
        val settings = LinkedHashMap<String, String>()
    }

    @Throws(IOException::class)
    private fun recoverMods() {
        synchronized(MOD_COMMIT_LOCK) {
            val entries = modsDir().listFiles() ?: return
            for (previous in entries) {
                val name = previous.name
                if (!previous.isDirectory || !name.startsWith(".previous-")) continue
                val id = name.substring(10)
                if (!validModId(id)) continue
                val current = File(modsDir(), id)
                if (!current.exists() && !previous.renameTo(current)) throw IOException("Could not recover mod $id")
            }
        }
    }

    fun mods(): List<Mod> {
        val out = ArrayList<Mod>()
        try { recoverMods() } catch (e: IOException) {
            out.add(Mod().apply { id = ".recovery-error"; name = "Mod recovery needed"; problem = e.message })
        }
        out.add(Mod().apply {
            id = "dual-screen"; name = "Dual-Screen Companion"; version = "1.0"; author = "built in"
            description = "The second screen (AYN Thor and other dual-screen devices) becomes a Crack in Time " +
                "companion: quick select by touch, map and pause, and live performance. Applies on the next launch."
            builtin = true
        })
        val dirs = modsDir().listFiles() ?: return out
        dirs.sort()
        for (d in dirs) {
            if (!d.isDirectory || d.name.startsWith(".")) continue
            out.add(readMod(d))
        }
        return out
    }

    fun enabledMods(): MutableList<String> {
        val l = ArrayList<String>()
        for (s in setting("APH_MODS_ENABLED", "").split(",")) {
            val id = s.trim()
            if (validModId(id) && id !in l) l.add(id)
        }
        return l
    }

    fun modEnabled(m: Mod): Boolean = if (m.builtin) companionEnabled() else m.id in enabledMods()

    @Throws(IOException::class)
    fun setModEnabled(m: Mod, on: Boolean) {
        if (on && m.problem != null) throw IOException(m.problem)
        if (m.builtin) { putSetting("APH_COMPANION", if (on) "1" else "0"); return }
        val l = enabledMods(); l.remove(m.id)
        if (on) l.add(0, m.id)
        putSetting("APH_MODS_ENABLED", l.joinToString(","))
    }

    fun companionEnabled() = setting("APH_COMPANION", "1") != "0"

    /** Unpacks a mod zip (mod.json at its root or one folder down) into mods/. */
    @Synchronized @Throws(IOException::class)
    fun installModZip(zin: InputStream): String {
        recoverMods()
        if (!modsDir().isDirectory && !modsDir().mkdirs()) throw IOException("could not create mods folder")
        val tmp = Files.createTempDirectory(modsDir().toPath(), ".incoming-").toFile()
        try {
            unzip(zin, tmp, max(0, modsDir().usableSpace - (256L shl 20)), 100000)
            var root = tmp
            if (!File(root, "mod.json").exists() && !File(root, "files").isDirectory) {
                val k = tmp.listFiles()
                if (k != null && k.size == 1 && k[0].isDirectory) root = k[0]
            }
            var id = if (root == tmp) "mod" else root.name
            val j = File(root, "mod.json")
            if (j.exists()) {
                id = try { JSONObject(String(readAll(j, 65536), Charsets.UTF_8)).optString("id", id) }
                     catch (_: Exception) { throw IOException("mod.json is not valid JSON") }
            }
            id = id.replace(Regex("[^A-Za-z0-9._-]"), "_")
            if (!validModId(id) || id == "dual-screen") throw IOException("invalid or reserved mod id")
            val candidate = readMod(root)
            candidate.problem?.let { throw IOException(it) }
            publishMod(root, id)
            return id
        } finally { deleteTree(tmp) }
    }

    /** Only the short publish/rollback section holds the shared lock; extraction never blocks UI recovery. */
    @Throws(IOException::class)
    fun publishMod(staged: File, id: String) {
        recoverMods()
        if (!validModId(id)) throw IOException("invalid mod id")
        val dst = File(modsDir(), id)
        if (dst.canonicalFile.parentFile != modsDir().canonicalFile) throw IOException("invalid mod destination")
        val previous = File(modsDir(), ".previous-$id")
        deleteTree(previous)
        if (previous.exists()) throw IOException("could not finish the prior mod installation")
        synchronized(MOD_COMMIT_LOCK) {
            if (dst.exists() && !dst.renameTo(previous)) throw IOException("could not preserve the current mod")
            if (!staged.renameTo(dst)) {
                if (previous.exists() && !previous.renameTo(dst)) throw IOException("mod installation interrupted; previous copy retained at $previous")
                throw IOException("could not install the mod; previous copy was kept")
            }
        }
        shareWithGroup(dst)
        deleteTree(previous)
    }

    /* ---- saves -------------------------------------------------------------- */

    fun saveSlots(): List<File> =
        saves().listFiles()?.sorted()?.filter { it.isDirectory && it.name.startsWith(titleId) } ?: emptyList()

    /** Zips the whole savedata folder. */
    @Throws(IOException::class)
    fun exportSaves(raw: OutputStream) {
        ZipOutputStream(BufferedOutputStream(raw)).use { zipTree(it, saves(), "savedata/") }
    }

    /** Backs the current saves up, then unpacks a save zip into savedata. */
    @Synchronized @Throws(IOException::class)
    fun importSaves(input: InputStream) {
        recoverSaves()
        val parent = saves().parentFile!!
        if (!parent.isDirectory && !parent.mkdirs()) throw IOException("could not create save folder")
        val tmp = Files.createTempDirectory(parent.toPath(), ".save-import-").toFile()
        var stage: File? = null
        try {
            unzip(input, tmp, 512L shl 20, 10000)
            val src = File(tmp, "savedata").takeIf { it.isDirectory } ?: tmp
            val slots = src.listFiles().orEmpty().filter {
                it.isDirectory && it.name.matches(Regex(titleId + "[A-Za-z0-9_-]*")) && File(it, "GAME.SAV").isFile
            }
            if (slots.isEmpty()) throw IOException("no valid ${game.name} save ($titleId.../GAME.SAV) in that zip; nothing was changed")
            // A save copied off a PS3 is locked, and the game couldn't open it. Its own begin with IGSD.
            for (f in slots) {
                val magic = ByteArray(4)
                val n = File(f, "GAME.SAV").inputStream().use { it.read(magic) }
                if (n != 4) throw IOException("${f.name} is damaged or not all there: its GAME.SAV can't be read. Nothing was changed")
                if (String(magic, Charsets.ISO_8859_1) != "IGSD") throw IOException("${f.name} is still locked, as a PS3 stores its saves. Aphelion can't open those yet. Saves from RPCS3 and RACiT work as they are. Nothing was changed")
            }
            // Prepare a complete replacement before touching live saves. Unrelated ZIP entries never enter savedata.
            val staging = Files.createTempDirectory(parent.toPath(), ".save-stage-").toFile().also { stage = it }
            if (saves().exists()) copyTree(saves(), staging)
            for (f in slots) { val dst = File(staging, f.name); deleteTree(dst); copyTree(f, dst) }
            backupSaves("before-import")
            val old = File(parent, ".savedata-previous")
            if (saves().exists() && !saves().renameTo(old)) throw IOException("could not preserve current saves")
            if (!staging.renameTo(saves())) {
                if (old.exists() && !old.renameTo(saves())) throw IOException("restore interrupted; original saves are retained in $old")
                throw IOException("could not install imported saves; original saves were kept")
            }
            shareWithGroup(saves())
            SaveSync.cameBack(this, slots.map { it.name })
            deleteTree(old)
        } finally { deleteTree(tmp); deleteTree(stage) }
    }

    /** Recover a process interruption between the two directory renames. Called before every launch backup. */
    @Throws(IOException::class)
    private fun recoverSaves() {
        val old = File(saves().parentFile, ".savedata-previous")
        if (!old.exists()) return
        if (!saves().exists()) {
            if (!old.renameTo(saves())) throw IOException("could not recover saves from $old")
        } else {
            deleteTree(old)
            if (old.exists()) throw IOException("could not finish previous save restore")
        }
    }

    /** A zip of savedata in backups/, keeping the newest 8. Null if there are no saves. */
    @Synchronized @Throws(IOException::class)
    fun backupSaves(why: String): File? {
        recoverSaves()
        if (saveSlots().isEmpty()) return null
        if (!backups().isDirectory && !backups().mkdirs()) throw IOException("could not create backups folder")
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss-SSS", Locale.US).format(Date())
        val pending = File.createTempFile(".backup-", ".tmp", backups())
        val unique = pending.name.substring(8, pending.name.length - 4)
        val out = File(backups(), "saves-$stamp-" + why.replace(Regex("[^A-Za-z0-9_-]"), "_") + "-$unique.zip")
        try {
            FileOutputStream(pending).use { exportSaves(it) }
            FileOutputStream(pending, true).use { it.fd.sync() }
            Files.move(pending.toPath(), out.toPath(), StandardCopyOption.ATOMIC_MOVE)
        } finally { pending.delete() }
        val all = backupList()
        if (all.size > 8) for (i in 0 until all.size - 8) all[i].delete()
        return out
    }

    /** The backup Play needs before the game may write a save. Made ahead while the home screen is open; Play then
     *  only finds that no save has changed since, and copies that are the same don't push older ones out. */
    @Synchronized @Throws(IOException::class)
    fun backUpForPlay() {
        recoverSaves()
        val now = savesStamp()
        val note = File(internal, "saves-backed-up")
        val last = try { note.readLines() } catch (_: IOException) { emptyList() }
        if (last.size == 2 && last[0] == now && File(backups(), last[1]).isFile) return
        val made = backupSaves("launch") ?: return
        if (savesStamp() == now) try { writeText(note, now + "\n" + made.name) } catch (_: IOException) { /* only made again next time */ }
    }

    /** Every file under savedata with its size and time: another one when anything there changed. */
    private fun savesStamp(): String {
        val md = java.security.MessageDigest.getInstance("SHA-256")
        saves().walkTopDown().sorted().forEach { md.update("${it.path}|${it.lastModified()}|${if (it.isFile) it.length() else -1}\n".toByteArray()) }
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    fun backupList(): Array<File> =
        (backups().listFiles { _, n -> n.startsWith("saves-") && n.endsWith(".zip") } ?: emptyArray()).also { it.sort() }

    /* ---- launch -------------------------------------------------------------- */

    /** launch.env for the next run: the enabled mods' files folders, in priority order. */
    @Throws(IOException::class)
    fun writeLaunchEnv() {
        recoverMods()
        writeLaunchEnv(mods())
    }

    /** launch.env for the shader prepare: the game brings up Vulkan only, builds every recorded
     *  pipeline on all cores, stamps shaders.stamp with [tag] and exits. */
    @Throws(IOException::class)
    fun writeLaunchEnvPrepare(tag: String) {
        recoverMods()
        writeLaunchEnv(mods())
        val f = File(base, "launch.env")
        val s = String(readAll(f, 1 shl 20), Charsets.UTF_8)
        writeText(f, s + "APH_PREPARE=1\nAPH_PREPARE_TAG=" + tag + "\n")
    }

    /* ---- shaders: pipelinelist.bin, shaders.state (each start), shaders.stamp (each prepare) ---- */

    /** Pipelines the game has recorded (pipelinelist.bin: 16-byte header, then fixed-size records). */
    fun shaderVariants(): Int {
        val f = File(base, "pipelinelist.bin")
        if (!f.isFile || f.length() < 16) return 0
        return try {
            FileInputStream(f).use { input ->
                val h = ByteArray(16)
                if (input.read(h) != 16) return 0
                val rec = le32(h, 8)
                if (rec <= 0) 0 else ((f.length() - 16) / rec).toInt()
            }
        } catch (_: IOException) { 0 }
    }

    fun shaderStamp() = keyValues(File(base, "shaders.stamp"))
    fun shaderState() = keyValues(File(base, "shaders.state"))

    /** 0 ready, 1 nothing recorded yet, 2 never prepared, 3 driver changed, 4 other app version. */
    fun shaderStatus(version: String): Int {
        if (shaderVariants() == 0) return 1
        val stamp = shaderStamp(); val state = shaderState()
        if (stamp.isEmpty()) return 2
        val drv = state["driver"]
        if (state["cache"] == "refused" || (drv != null && drv != stamp["driver"])) return 3
        if (version != stamp["build"]) return 4
        return 0
    }

    @Throws(IOException::class)
    fun writeLaunchEnv(all: List<Mod>) {
        val mods = StringBuilder()
        val settings = LinkedHashMap<String, String>()
        val enabled = enabledMods()
        for (i in enabled.indices.reversed()) for (mod in all) {
            if (enabled[i] != mod.id || mod.problem != null || mod.builtin) continue
            for ((key, value) in mod.settings)
                if (allowedModSetting(key)) settings[key.uppercase(Locale.ROOT)] = modSettingValue(value)
        }
        for (id in enabled) for (mod in all) {
            val dir = mod.dir
            if (id != mod.id || mod.problem != null || mod.builtin || dir == null) continue
            val f = File(dir, "files")
            if (f.isDirectory) { if (mods.isNotEmpty()) mods.append(';'); mods.append(f.absolutePath) }
        }
        val userSettings = settings()
        if ("APH_BIND_R2" !in settings && "APH_BIND_R2" !in userSettings) settings["APH_BIND_R2"] = "Right Shift"
        if ("APH_BIND_L3" !in settings && "APH_BIND_L3" !in userSettings) settings["APH_BIND_L3"] = "Left Shift,V"
        val s = StringBuilder("# Written by the launcher before each launch; edits here are replaced.\n")
        // Android reads launch.env after user settings. First enabled mod wins, matching Windows; user settings are preserved.
        for ((key, value) in settings) s.append(key).append('=').append(value).append('\n')
        // Battery saver's preset is the game's own (engine boot/start.rs): it holds after any kind of start.
        s.append("APH_MODS=").append(mods).append('\n')
        // A log that is sent to be read says what the frame waited for: each thread's time on a core, and the GPU's.
        if (SaveSync.sendsLogs(this)) for (k in listOf("APH_SCHED_STATS", "RSX_GPU_TIME"))
            if (k !in userSettings) s.append(k).append("=1\n")
        s.append("APH_EBOOT=").append(eboot().absolutePath).append('\n')
        GameFiles.updateVfs(gameRoot().absolutePath, hdd().absolutePath, vfs().absolutePath)
        s.append("PS3_VFS_ROOT=").append(vfs().absolutePath).append('\n')
        writeText(File(base, "launch.env"), s.toString())
    }

    /** Opens again the folders an earlier import left private (see shareWithGroup). A few stat calls; run at launcher start. */
    fun repairFolderModes() {
        val dirs = ArrayList<File>()
        dirs.add(saves())
        modsDir().listFiles { f -> f.isDirectory }?.let { dirs.addAll(it) }
        for (d in dirs) {
            try { if ((Os.stat(d.path).st_mode and "50".toInt(8)) != "50".toInt(8)) shareWithGroup(d) } catch (_: Exception) { }
        }
    }

    /** What an import screen offers next for a [gameStatus] that isn't "ok". */
    enum class NextStep { ADD_UPDATE, ADD_EBOOT, ADD_FILE, NONE }

    companion object {
        private val MOD_COMMIT_LOCK = Any()

        fun updateMissing(why: String?) = "Update 1.20 is missing ($why)."
        const val NO_GAME = "No game added yet."
        const val EBOOT_MISSING = "EBOOT.elf, the update's program, is missing."
        fun ebootInvalid(why: String?) = "EBOOT.elf: $why"
        const val EBOOT_NOT_120 = "This EBOOT.elf isn't update 1.20's program, the only one Aphelion plays."
        /* The same two for a game without an update. */
        const val EBOOT_MISSING_DISC = "EBOOT.elf, the disc's program, is missing."
        const val EBOOT_NOT_THE_DISCS = "This EBOOT.elf isn't the disc's program, the only one Aphelion plays."

        /** The missing piece a [gameStatus] names: game data problems need a new import, so NONE. */
        fun nextStep(status: String): NextStep = when {
            status.startsWith("Update 1.20 is missing") -> NextStep.ADD_UPDATE
            status.startsWith("EBOOT.elf") || status.startsWith("This EBOOT.elf") -> NextStep.ADD_EBOOT
            status == GameProgram.NOT_ADDED || status == GameProgram.OTHER_VERSION -> NextStep.ADD_FILE
            else -> NextStep.NONE
        }

        fun isElf(f: File): Boolean = try {
            FileInputStream(f).use { input ->
                val b = ByteArray(4)
                input.read(b) == 4 && b[0].toInt() == 0x7F && b[1] == 'E'.code.toByte() && b[2] == 'L'.code.toByte() && b[3] == 'F'.code.toByte()
            }
        } catch (_: IOException) { false }

        /** TITLE_ID from a PARAM.SFO, or null. */
        fun titleId(sfo: File): String? = sfoField(sfo, "TITLE_ID")

        /** A text field of a PARAM.SFO (TITLE_ID, APP_VER), or null. */
        fun sfoField(sfo: File, key: String): String? {
            try {
                val d = readAll(sfo, 1 shl 16)
                if (d.size < 20 || d[0].toInt() != 0 || d[1] != 'P'.code.toByte() || d[2] != 'S'.code.toByte() || d[3] != 'F'.code.toByte()) return null
                val keyTab = le32(d, 8); val dataTab = le32(d, 12); val n = le32(d, 16)
                for (i in 0 until n) {
                    val e = 20 + i * 16
                    val ko = keyTab + (d[e].toInt() and 0xFF or ((d[e + 1].toInt() and 0xFF) shl 8))
                    val len = le32(d, e + 4); val off = dataTab + le32(d, e + 12)
                    var k = ko; while (k < d.size && d[k].toInt() != 0) k++
                    if (String(d, ko, k - ko, Charsets.US_ASCII) == key) {
                        var z = off; while (z < off + len && z < d.size && d[z].toInt() != 0) z++
                        return String(d, off, z - off, Charsets.US_ASCII)
                    }
                }
            } catch (_: Exception) { /* not readable */ }
            return null
        }

        fun le32(d: ByteArray, o: Int): Int =
            d[o].toInt() and 0xFF or ((d[o + 1].toInt() and 0xFF) shl 8) or ((d[o + 2].toInt() and 0xFF) shl 16) or ((d[o + 3].toInt() and 0xFF) shl 24)

        @Throws(IOException::class)
        fun readAll(f: File, max: Int): ByteArray = FileInputStream(f).use { readAll(it, max) }

        @Throws(IOException::class)
        fun readAll(input: InputStream, max: Int): ByteArray {
            val out = ByteArrayOutputStream()
            val b = ByteArray(16384)
            while (true) {
                val n = input.read(b)
                if (n <= 0) break
                out.write(b, 0, n)
                if (out.size() > max) throw IOException("file too large")
            }
            return out.toByteArray()
        }

        /** The first [n] bytes of a file of any size, or all of a shorter one. */
        @Throws(IOException::class)
        fun readHead(input: InputStream, n: Int): ByteArray {
            val b = ByteArray(n)
            var got = 0
            while (got < n) {
                val more = input.read(b, got, n - got)
                if (more <= 0) break
                got += more
            }
            return b.copyOf(got)
        }

        @Throws(IOException::class)
        fun writeText(f: File, s: String) {
            val parent = f.absoluteFile.parentFile!!
            if (!parent.isDirectory && !parent.mkdirs()) throw IOException("could not create $parent")
            val tmp = File.createTempFile(".write-", ".tmp", parent)
            try {
                FileOutputStream(tmp).use { o -> o.write(s.toByteArray(Charsets.UTF_8)); o.fd.sync() }
                Files.move(tmp.toPath(), f.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
            } finally { tmp.delete() }
        }

        fun allowedModSetting(key: String?): Boolean {
            if (key == null || !key.matches(Regex("[A-Za-z_][A-Za-z0-9_]*"))) return false
            return when (key.uppercase(Locale.ROOT)) {
                "GAME", "PS3_VFS_ROOT", "PS3_HDD0_ROOT",
                "RSX_SHADER_CACHE", "RSX_PIPELINE_CACHE", "RSX_PIPELINE_LIST",
                "APH_SETTINGS_FILE", "APH_LOG_FILE", "APH_MODS", "APH_EBOOT" -> false
                else -> true
            }
        }

        @Throws(IOException::class)
        fun modSettingValue(value: Any?): String {
            val text = when (value) {
                is String -> value
                is Boolean -> if (value) "1" else "0"
                is Number -> value.toLong().toString()
                else -> ""
            }
            if ('\n' in text || '\r' in text || '\u0000' in text) throw IOException("Mod setting values must fit on one line.")
            return text
        }

        private fun readMod(d: File): Mod {
            val m = Mod().apply { dir = d; id = d.name; name = d.name }
            val j = File(d, "mod.json")
            try {
                if (j.exists()) {
                    val o = JSONObject(String(readAll(j, 65536), Charsets.UTF_8))
                    m.name = o.optString("name", m.name); m.version = o.optString("version", "")
                    m.author = o.optString("author", ""); m.description = o.optString("description", "")
                    o.optJSONObject("settings")?.let { settings ->
                        for (key in settings.keys())
                            if (allowedModSetting(key)) m.settings[key.uppercase(Locale.ROOT)] = modSettingValue(settings.opt(key))
                    }
                }
            } catch (e: Exception) { m.problem = "mod.json could not be read: " + e.message }
            if (m.problem == null && !File(d, "files").isDirectory && m.settings.isEmpty())
                m.problem = "No files/ folder and no settings: nothing to change."
            return m
        }

        private fun validModId(id: String?) = id != null && id.matches(Regex("[A-Za-z0-9_-][A-Za-z0-9._-]*"))

        fun keyValues(f: File): Map<String, String> {
            val m = LinkedHashMap<String, String>()
            if (!f.isFile) return m
            try {
                for (line in String(readAll(f, 1 shl 16), Charsets.UTF_8).split("\n")) {
                    val eq = line.indexOf('=')
                    if (eq > 0) m[line.substring(0, eq).trim()] = line.substring(eq + 1).trim()
                }
            } catch (_: IOException) { /* empty */ }
            return m
        }

        /**
         * Files.createTempDirectory makes a folder only the app can open (mode 0700), and a staged folder renamed into
         * place keeps it: after a save import the savedata folder could no longer be read over adb (USB debugging).
         * Give such a folder the mode the app's other folders have (rwxrws---).
         */
        fun shareWithGroup(dir: File) {
            try { Os.chmod(dir.path, "2770".toInt(8)) } catch (_: Exception) { }
        }

        @JvmStatic
        fun deleteTree(f: File?) {
            if (f == null || !f.exists()) return
            f.listFiles()?.forEach { deleteTree(it) }
            f.delete()
        }

        @Throws(IOException::class)
        fun copyTree(src: File, dst: File) {
            if (src.isDirectory) {
                if (!dst.isDirectory && !dst.mkdirs()) throw IOException("could not create $dst")
                val k = src.listFiles() ?: throw IOException("could not read $src")
                for (c in k) copyTree(c, File(dst, c.name))
            } else {
                FileInputStream(src).use { i -> FileOutputStream(dst).use { o -> copy(i, o) } }
            }
        }

        @Throws(IOException::class)
        fun copy(input: InputStream, out: OutputStream): Long {
            val b = ByteArray(1 shl 20); var t = 0L
            while (true) {
                val n = input.read(b)
                if (n <= 0) break
                out.write(b, 0, n); t += n
            }
            return t
        }

        @Throws(IOException::class)
        fun zipTree(z: ZipOutputStream, dir: File, prefix: String) {
            val k = dir.listFiles() ?: return
            for (f in k) {
                if (f.isDirectory) zipTree(z, f, prefix + f.name + "/")
                else {
                    z.putNextEntry(ZipEntry(prefix + f.name))
                    BufferedInputStream(FileInputStream(f)).use { copy(it, z) }
                    z.closeEntry()
                }
            }
        }

        @Throws(IOException::class)
        fun unzip(raw: InputStream, dst: File, byteLimit: Long = Long.MAX_VALUE, entryLimit: Int = Int.MAX_VALUE) {
            val root = dst.canonicalPath + File.separator
            ZipInputStream(BufferedInputStream(raw)).use { z ->
                var total = 0L; var entries = 0
                val buffer = ByteArray(65536)
                while (true) {
                    val e = z.nextEntry ?: break
                    if (++entries > entryLimit) throw IOException("too many ZIP entries")
                    val f = File(dst, e.name)
                    if (!f.canonicalPath.startsWith(root)) throw IOException("bad path in zip: " + e.name)
                    if (e.isDirectory) { f.mkdirs(); continue }
                    f.parentFile?.mkdirs()
                    FileOutputStream(f).use { o ->
                        while (true) {
                            val n = z.read(buffer)
                            if (n == -1) break
                            total += n
                            if (total > byteLimit) throw IOException("save ZIP exceeds size limit")
                            o.write(buffer, 0, n)
                        }
                    }
                }
            }
        }

        @JvmStatic
        fun size(b: Long): String = when {
            b >= 1L shl 30 -> String.format(Locale.US, "%.1f GB", b / (1L shl 30).toDouble())
            b >= 1L shl 20 -> String.format(Locale.US, "%.0f MB", b / (1L shl 20).toDouble())
            b >= 1024 -> String.format(Locale.US, "%d KB", (b + 1023) shr 10)
            else -> "$b bytes"   /* a small update is a few hundred bytes, not "0 KB" */
        }
    }
}
