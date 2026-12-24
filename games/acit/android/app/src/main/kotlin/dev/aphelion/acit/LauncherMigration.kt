package dev.aphelion.acit

import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.nio.file.Files
import java.util.Locale
import java.util.zip.ZipInputStream
import java.util.zip.ZipOutputStream

/** Reads only an explicitly selected archive. No source directory discovery or executable import. */
internal object LauncherMigration {
    const val MAX_BYTES = 512L shl 20
    const val MAX_ENTRIES = 10000

    fun interface SettingFilter { fun portableValue(key: String, value: String): String? }

    class Preview(val directory: File) : AutoCloseable {
        val savesZip = File(directory, "saves.zip")
        val settings = LinkedHashMap<String, String>()
        var slots = 0
        var ignoredSettings = 0
        var ignoredFiles = 0

        override fun close() { Store.deleteTree(directory) }

        @Throws(IOException::class)
        fun importSettings(store: Store) {
            if (settings.isEmpty()) throw IOException("No supported settings in this archive.")
            val original = store.settingsFile()
            if (original.isFile) Store.writeText(File(store.base, "settings/before-migration.txt"),
                String(Store.readAll(original, 1 shl 20), Charsets.UTF_8))
            store.putSettings(settings)
        }

        @Throws(IOException::class)
        fun importSaves(store: Store) {
            if (slots == 0) throw IOException("No valid BCUS98124 saves in this archive.")
            FileInputStream(savesZip).use { store.importSaves(it) }
        }
    }

    @Throws(IOException::class)
    fun read(input: InputStream?, cache: File, filter: SettingFilter,
             maxBytes: Long = MAX_BYTES, maxEntries: Int = MAX_ENTRIES): Preview {
        if (input == null) throw IOException("The selected document cannot be opened.")
        if (!cache.isDirectory && !cache.mkdirs()) throw IOException("Cannot create import staging folder.")
        val result = Preview(Files.createTempDirectory(cache.toPath(), "migration-").toFile())
        val savedata = File(result.directory, "savedata")
        val outputs = HashSet<String>()
        val slotOrigins = HashMap<String, String>()
        var settingsSeen = false
        var total = 0L; var entries = 0
        try {
            ZipInputStream(BufferedInputStream(input)).use { zip ->
                val buffer = ByteArray(32768)
                while (true) {
                    val entry = zip.nextEntry ?: break
                    if (++entries > maxEntries) throw IOException("Archive has too many entries.")
                    val path = checkedPath(entry.name)
                    // Even directory entries must be drained through our byte counter; a hostile
                    // archive can attach a compressed payload to a directory-shaped name.
                    val settings = !entry.isDirectory && (path == "settings.txt" || path.endsWith("/settings.txt"))
                    val save = if (entry.isDirectory) null else savePath(path)
                    if (settings && settingsSeen) throw IOException("Several settings.txt files found. Select an archive containing just one launcher configuration.")
                    if (settings) settingsSeen = true
                    val text = if (settings) ByteArrayOutputStream() else null
                    val output = save?.let { File(savedata, it) }
                    if (save != null) {
                        val slot = save.substring(0, save.indexOf('/')).lowercase(Locale.ROOT)
                        val origin = path.substring(0, path.length - save.length)
                        val previous = slotOrigins.put(slot, origin)
                        if (previous != null && previous != origin) throw IOException("The same save slot appears in several source folders.")
                    }
                    if (output != null && !outputs.add(save!!.lowercase(Locale.ROOT))) throw IOException("Duplicate save files in archive; nothing imported.")
                    if (output != null && !output.parentFile!!.isDirectory && !output.parentFile!!.mkdirs()) throw IOException("Cannot stage save.")
                    if (!entry.isDirectory && !settings && output == null) result.ignoredFiles++
                    val out = output?.let { BufferedOutputStream(FileOutputStream(it)) }
                    try {
                        while (true) {
                            val count = zip.read(buffer)
                            if (count == -1) break
                            if (count == 0) continue
                            total += count
                            if (total > maxBytes) throw IOException("Archive expands beyond the 512 MB import limit. Include only settings and saves.")
                            if (text != null) {
                                if (text.size() + count > (1 shl 20)) throw IOException("Settings file is too large.")
                                text.write(buffer, 0, count)
                            }
                            out?.write(buffer, 0, count)
                        }
                    } finally { out?.close() }
                    if (text != null) parseSettings(result, text.toString("UTF-8"), filter)
                }
            }
            savedata.listFiles()?.forEach { slot ->
                if (File(slot, "GAME.SAV").isFile) result.slots++ else Store.deleteTree(slot)
            }
            if (result.slots == 0 && result.settings.isEmpty()) throw IOException("No supported settings or BCUS98124 saves found. Use settings/settings.txt and savedata/BCUS98124.../GAME.SAV.")
            if (result.slots > 0) ZipOutputStream(BufferedOutputStream(FileOutputStream(result.savesZip))).use {
                Store.zipTree(it, savedata, "savedata/")
            }
            Store.deleteTree(savedata)
            return result
        } catch (error: IOException) { result.close(); throw error }
        catch (error: RuntimeException) { result.close(); throw error }
    }

    @Throws(IOException::class)
    private fun checkedPath(input: String): String {
        val path = input.replace('\\', '/')
        if (path.length > 1024 || path.startsWith("/") || ':' in path || '\u0000' in path)
            throw IOException("Unsafe archive path.")
        for (part in path.split("/")) if (part == ".." || part == ".") throw IOException("Unsafe archive path.")
        return path
    }

    private val SAVE_FILES = setOf("GAME.SAV", "PARAM.SFO", "ICON0.PNG", "PIC0.PNG", "PIC1.PNG", "SND0.AT3")

    private fun savePath(path: String): String? {
        val parts = path.split("/").dropLastWhile { it.isEmpty() }
        if (parts.size < 2) return null
        val slot = parts[parts.size - 2]; val file = parts[parts.size - 1]
        if (!slot.matches(Regex("BCUS98124[A-Za-z0-9_-]*"))) return null
        // Save payload/metadata only: never import a DLL, script, cache, mod or launcher program.
        if (file !in SAVE_FILES) return null
        if (parts.size > 2 && parts[parts.size - 3] != "savedata") return null
        return "$slot/$file"
    }

    private fun parseSettings(preview: Preview, raw: String, filter: SettingFilter) {
        val text = raw.removePrefix("﻿")
        for (rawLine in text.split("\n")) {
            val line = rawLine.trim()
            if (line.isEmpty() || line.startsWith("#")) continue
            val eq = line.indexOf('=')
            if (eq <= 0) { preview.ignoredSettings++; continue }
            val key = line.substring(0, eq).trim(); val value = line.substring(eq + 1).trim()
            val portable = if ('\u0000' !in value && '\r' !in value) filter.portableValue(key, value) else null
            if (portable == null) preview.ignoredSettings++ else preview.settings[key] = portable
        }
    }
}
