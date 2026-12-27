package io.github.ruirun0916.folio

import android.content.ContentResolver
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import androidx.core.content.IntentCompat
import androidx.documentfile.provider.DocumentFile
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStream
import java.util.Locale
import java.util.UUID

/**
 * Streaming file staging for `ACTION_VIEW`, `ACTION_SEND`, `ACTION_SEND_MULTIPLE`,
 * and SAF `ACTION_OPEN_DOCUMENT_TREE` folder imports.
 *
 * Copies files into `<cacheDir>/imports/` using 64 KB buffered I/O (zero full-file RAM buffering)
 * and registers single-use Rust Vault tokens so WebView streams files directly off disk.
 */
object FileStaging {
    private const val TAG = "FolioFileStaging"
    private const val IO_BUFFER_BYTES = 64 * 1024
    private const val MAX_FOLDER_DEPTH = 16
    private const val MAX_FOLDER_FILES = 2000

    private val MIME_FALLBACK_EXTENSIONS = mapOf(
        "application/pdf" to ".pdf",
        "application/epub+zip" to ".epub",
        "text/plain" to ".txt",
        "text/markdown" to ".md",
        "text/x-markdown" to ".md",
        "text/xml" to ".xml",
        "application/xml" to ".xml",
        "application/tei+xml" to ".xml",
        "application/json" to ".json",
        "application/gzip" to ".gz",
        "application/x-gzip" to ".gz",
        "application/zip" to ".zip",
        "application/x-zip-compressed" to ".zip",
    )

    fun stageIntentUris(context: Context, cacheDir: File, intent: Intent): List<StagedFileEntry> {
        val uris = extractIntentUris(intent)
        if (uris.isEmpty()) return emptyList()

        val resolver = context.contentResolver
        val staged = ArrayList<StagedFileEntry>(uris.size)
        for (uri in uris) {
            val entry = when (uri.scheme?.lowercase(Locale.ROOT)) {
                ContentResolver.SCHEME_CONTENT -> stageContentUri(resolver, cacheDir, uri, "")
                ContentResolver.SCHEME_FILE -> stageFileUri(cacheDir, uri)
                else -> null
            }
            if (entry != null) {
                staged.add(entry)
            }
        }
        return staged
    }

    fun stageDocumentTree(context: Context, cacheDir: File, treeUri: Uri): List<StagedFileEntry> {
        val rootDoc = DocumentFile.fromTreeUri(context, treeUri) ?: return emptyList()
        val rootName = sanitizeSegment(rootDoc.name ?: "Folder").ifBlank { "Folder" }
        val resolver = context.contentResolver
        val staged = ArrayList<StagedFileEntry>()
        val visitedUris = HashSet<String>()

        fun walk(dir: DocumentFile, relativePrefix: String, depth: Int) {
            if (depth > MAX_FOLDER_DEPTH || staged.size >= MAX_FOLDER_FILES) return
            val dirKey = dir.uri.toString()
            if (!visitedUris.add(dirKey)) return

            val children = try {
                dir.listFiles()
            } catch (err: Exception) {
                Log.w(TAG, "Failed listing directory $relativePrefix", err)
                return
            }

            // Deterministic alphabetical traversal for clean shelf ordering.
            children.sortBy { (it.name ?: "").lowercase(Locale.ROOT) }

            for (child in children) {
                if (staged.size >= MAX_FOLDER_FILES) break
                val rawName = child.name?.trim() ?: continue
                if (rawName.isEmpty() || rawName.startsWith('.')) continue

                if (child.isDirectory) {
                    val safeSub = sanitizeSegment(rawName)
                    if (safeSub.isNotEmpty()) {
                        walk(child, "$relativePrefix/$safeSub", depth + 1)
                    }
                } else if (child.isFile) {
                    if (!NativeCore.nativeIsSupportedFile(rawName)) continue
                    val relativePath = "$relativePrefix/$rawName"
                    val entry = stageContentUri(
                        contentResolver = resolver,
                        cacheDir = cacheDir,
                        uri = child.uri,
                        relativePath = relativePath,
                        explicitDisplayName = rawName,
                    )
                    if (entry != null) {
                        staged.add(entry)
                    }
                }
            }
        }

        walk(rootDoc, rootName, 0)
        return staged
    }

    fun stageContentUri(
        contentResolver: ContentResolver,
        cacheDir: File,
        uri: Uri,
        relativePath: String = "",
        explicitDisplayName: String? = null,
    ): StagedFileEntry? {
        val displayName = explicitDisplayName?.takeIf { it.isNotBlank() }
            ?: resolveDisplayName(contentResolver, uri)

        return try {
            val input = contentResolver.openInputStream(uri) ?: return null
            input.use { stream ->
                copyAndRegister(stream, cacheDir, displayName, relativePath)
            }
        } catch (err: Exception) {
            Log.w(TAG, "Failed staging content URI: $uri", err)
            null
        }
    }

    private fun stageFileUri(cacheDir: File, uri: Uri): StagedFileEntry? {
        val path = uri.path ?: return null
        val sourceFile = File(path)
        if (!sourceFile.isFile || !sourceFile.canRead()) return null
        val displayName = sourceFile.name.ifBlank { "document" }

        return try {
            FileInputStream(sourceFile).use { stream ->
                copyAndRegister(stream, cacheDir, displayName, "")
            }
        } catch (err: Exception) {
            Log.w(TAG, "Failed staging file URI: $uri", err)
            null
        }
    }

    private fun copyAndRegister(
        input: InputStream,
        cacheDir: File,
        displayName: String,
        relativePath: String,
    ): StagedFileEntry? {
        val importsDir = File(cacheDir, "imports")
        if (!importsDir.exists() && !importsDir.mkdirs()) {
            Log.e(TAG, "Could not create imports dir: ${importsDir.absolutePath}")
            return null
        }

        val safeDiskName = sanitizeDiskFileName(displayName)
        val tempFile = File(importsDir, "${UUID.randomUUID()}_$safeDiskName")

        try {
            val buffer = ByteArray(IO_BUFFER_BYTES)
            FileOutputStream(tempFile).use { output ->
                while (true) {
                    val read = input.read(buffer)
                    if (read < 0) break
                    if (read > 0) {
                        output.write(buffer, 0, read)
                    }
                }
                output.flush()
            }
        } catch (err: Exception) {
            tempFile.delete()
            Log.w(TAG, "Streaming copy failed for $displayName", err)
            return null
        }

        val token = NativeCore.nativeRegisterFileToken(
            filePath = tempFile.absolutePath,
            displayName = displayName,
            relativePath = relativePath,
        )
        if (token.isNullOrBlank()) {
            tempFile.delete()
            return null
        }

        return StagedFileEntry(
            token = token,
            name = displayName,
            relativePath = relativePath,
        )
    }

    fun resolveDisplayName(contentResolver: ContentResolver, uri: Uri): String {
        var resolved: String? = null
        try {
            contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME),
                null,
                null,
                null,
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val colIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (colIdx >= 0) {
                        resolved = cursor.getString(colIdx)?.trim()
                    }
                }
            }
        } catch (err: Exception) {
            Log.w(TAG, "DISPLAY_NAME query failed for $uri", err)
        }

        if (resolved.isNullOrBlank()) {
            val segment = uri.lastPathSegment
                ?.substringAfterLast('/')
                ?.substringAfterLast(':')
                ?.trim()
            if (!segment.isNullOrBlank()) {
                resolved = segment
            }
        }

        var name = resolved?.takeIf { it.isNotBlank() } ?: "document"

        // Append inferred extension if provider returned a bare name without one.
        if (!name.contains('.')) {
            val mime = try {
                contentResolver.getType(uri)?.lowercase(Locale.ROOT)
            } catch (_: Exception) {
                null
            }
            val ext = MIME_FALLBACK_EXTENSIONS[mime]
            if (ext != null) {
                name += ext
            }
        }
        return name
    }

    fun extractIntentUris(intent: Intent): List<Uri> {
        val result = LinkedHashSet<Uri>()
        when (intent.action) {
            Intent.ACTION_VIEW -> {
                intent.data?.let { result.add(it) }
                val clip = intent.clipData
                if (clip != null) {
                    for (i in 0 until clip.itemCount) {
                        clip.getItemAt(i)?.uri?.let { result.add(it) }
                    }
                }
            }
            Intent.ACTION_SEND -> {
                IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                    ?.let { result.add(it) }
                val clip = intent.clipData
                if (clip != null) {
                    for (i in 0 until clip.itemCount) {
                        clip.getItemAt(i)?.uri?.let { result.add(it) }
                    }
                }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
                    ?.forEach { if (it != null) result.add(it) }
                val clip = intent.clipData
                if (clip != null) {
                    for (i in 0 until clip.itemCount) {
                        clip.getItemAt(i)?.uri?.let { result.add(it) }
                    }
                }
            }
        }
        return result.toList()
    }

    private fun sanitizeSegment(name: String): String =
        name.replace('/', '_').replace('\\', '_').trim()

    private fun sanitizeDiskFileName(name: String): String {
        val cleaned = name.replace(Regex("""[^A-Za-z0-9._-]"""), "_").trim('.')
        val capped = if (cleaned.length > 96) cleaned.takeLast(96) else cleaned
        return capped.ifBlank { "import.bin" }
    }
}
