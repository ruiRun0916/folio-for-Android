package io.github.ruirun0916.folio

import org.json.JSONArray
import org.json.JSONObject
import java.util.Locale

data class InsetsDp(
    val top: Int = 0,
    val bottom: Int = 0,
    val left: Int = 0,
    val right: Int = 0,
)

data class StagedFileEntry(
    val token: String,
    val name: String,
    val relativePath: String = "",
)

/**
 * Constants and URL validation helpers for Folio's permanent Android HTTPS origin.
 */
object FolioOrigin {
    const val SCHEME = "https"
    const val HOST = "appassets.androidplatform.net"
    const val ORIGIN = "$SCHEME://$HOST"
    const val START_URL = "$ORIGIN/?dev"
    const val OPEN_PATH_PREFIX = "/.open/"

    fun isAppOrigin(scheme: String?, host: String?): Boolean =
        SCHEME.equals(scheme, ignoreCase = true) && HOST.equals(host, ignoreCase = true)

    /**
     * Extracts the single-use file token from a `/.open/<token>` path, rejecting traversal or nested segments.
     */
    fun extractOpenToken(path: String?): String? {
        if (path == null || !path.startsWith(OPEN_PATH_PREFIX)) return null
        val token = path.substring(OPEN_PATH_PREFIX.length)
        if (token.isEmpty() || token.contains('/') || token.contains('\\') || token.contains("..")) {
            return null
        }
        return token
    }

    fun openTokenUrl(token: String): String = "$ORIGIN$OPEN_PATH_PREFIX$token"

    /**
     * Permits only safe external navigation schemes (`https://`, `http://`, `mailto:`).
     */
    fun isSafeExternalUrl(url: String?): Boolean {
        val trimmed = url?.trim() ?: return false
        if (trimmed.isEmpty()) return false
        val lower = trimmed.lowercase(Locale.ROOT)
        return lower.startsWith("https://") ||
            lower.startsWith("http://") ||
            lower.startsWith("mailto:")
    }
}

/**
 * Result of normalizing WebView `FileChooserParams.acceptTypes` for Android SAF file pickers.
 */
data class NormalizedAcceptTypes(
    val primaryMimeType: String,
    val extraMimeTypes: List<String> = emptyList(),
)

/**
 * Normalizes HTML `<input type="file" accept="...">` entries for Android `ACTION_OPEN_DOCUMENT`.
 *
 * Android's SAF file picker (`EXTRA_MIME_TYPES`) only accepts strict `type/subtype` MIME strings
 * and many OEM document providers classify `.epub`, `.md`, `.tei`, `.gz`, `.json`, or `.zip`
 * inconsistently (often as `application/octet-stream`). Whenever any non-MIME extension that
 * Android does not uniformly recognize is requested, this falls back to a wildcard MIME type without a
 * restrictive `EXTRA_MIME_TYPES` list so books and backups are never greyed out.
 */
object FolioMimeHelper {
    private val MIME_REGEX = Regex("""^[a-zA-Z0-9.+-]+/(\*|[a-zA-Z0-9.+_-]+)$""")

    // Extensions with universal, reliable MIME mapping across Android OEMs.
    private val RELIABLE_EXTENSION_TO_MIME = mapOf(
        ".pdf" to "application/pdf",
        ".png" to "image/png",
        ".jpg" to "image/jpeg",
        ".jpeg" to "image/jpeg",
        ".webp" to "image/webp",
        ".gif" to "image/gif",
        ".svg" to "image/svg+xml",
    )

    fun normalizeAcceptTypes(acceptTypes: Array<String>?): NormalizedAcceptTypes {
        if (acceptTypes == null || acceptTypes.isEmpty()) {
            return NormalizedAcceptTypes("*/*")
        }

        val tokens = acceptTypes
            .flatMap { it.split(',') }
            .map { it.trim().lowercase(Locale.ROOT) }
            .filter { it.isNotEmpty() }

        if (tokens.isEmpty() || tokens.any { it == "*/*" || it == "*" }) {
            return NormalizedAcceptTypes("*/*")
        }

        val resolved = LinkedHashSet<String>()
        for (token in tokens) {
            when {
                token.contains('/') -> {
                    if (!MIME_REGEX.matches(token)) {
                        return NormalizedAcceptTypes("*/*")
                    }
                    // Document/archive MIME types often misclassified by Android providers as octet-stream.
                    if (isUnreliableAndroidMime(token)) {
                        return NormalizedAcceptTypes("*/*")
                    }
                    resolved.add(token)
                }
                else -> {
                    val normalizedExt = if (token.startsWith('.')) token else ".$token"
                    val mapped = RELIABLE_EXTENSION_TO_MIME[normalizedExt]
                        ?: return NormalizedAcceptTypes("*/*")
                    resolved.add(mapped)
                }
            }
        }

        if (resolved.isEmpty()) {
            return NormalizedAcceptTypes("*/*")
        }

        if (resolved.size == 1) {
            return NormalizedAcceptTypes(resolved.first())
        }

        // Collapse multiple image/* subtypes when all requested items are images.
        if (resolved.all { it.startsWith("image/") }) {
            return NormalizedAcceptTypes("image/*", resolved.toList())
        }

        return NormalizedAcceptTypes("*/*", resolved.toList())
    }

    private fun isUnreliableAndroidMime(mime: String): Boolean = when (mime) {
        "application/epub+zip",
        "text/markdown",
        "text/x-markdown",
        "application/gzip",
        "application/x-gzip",
        "application/zip",
        "application/x-zip-compressed",
        "application/json",
        "text/xml",
        "application/xml",
        "application/tei+xml",
        -> true
        else -> false
    }
}

data class UpstreamMetadata(
    val upstreamRepo: String,
    val upstreamBranch: String,
    val upstreamCommit: String,
    val upstreamVersion: String,
    val androidRevision: Int,
) {
    val versionCode: Int
        get() = UpstreamVersion.computeVersionCode(upstreamVersion, androidRevision)

    val versionName: String
        get() = UpstreamVersion.computeVersionName(upstreamVersion, androidRevision)
}

/**
 * Parses `android/UPSTREAM.json` and computes Android `versionCode` / `versionName`
 * matching `android/app/build.gradle.kts` and `android/scripts/sync-upstream.py`.
 */
object UpstreamVersion {
    private val SEMVER_REGEX = Regex("""^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-.+)?$""")

    fun computeVersionCode(upstreamVersion: String, androidRevision: Int): Int {
        val rev = maxOf(1, androidRevision)
        val match = SEMVER_REGEX.matchEntire(upstreamVersion.trim())
            ?: throw IllegalArgumentException("Invalid semver upstream_version: '$upstreamVersion'")
        val major = match.groupValues[1].toInt()
        val minor = match.groupValues[2].toInt()
        val patch = match.groupValues[3].toInt()
        return major * 1_000_000 + minor * 10_000 + patch * 100 + rev
    }

    fun computeVersionName(upstreamVersion: String, androidRevision: Int): String {
        val trimmed = upstreamVersion.trim()
        require(SEMVER_REGEX.matches(trimmed)) { "Invalid semver upstream_version: '$upstreamVersion'" }
        return if (androidRevision > 1) "$trimmed-r$androidRevision" else trimmed
    }

    fun parseUpstreamJson(json: String): UpstreamMetadata {
        val obj = JSONObject(json)
        val version = obj.getString("upstream_version").trim()
        val revision = maxOf(1, obj.optInt("android_revision", 1))
        require(SEMVER_REGEX.matches(version)) { "Invalid semver upstream_version: '$version'" }
        return UpstreamMetadata(
            upstreamRepo = obj.optString("upstream_repo", "proclus381/folio"),
            upstreamBranch = obj.optString("upstream_branch", "main"),
            upstreamCommit = obj.optString("upstream_commit", ""),
            upstreamVersion = version,
            androidRevision = revision,
        )
    }
}

/**
 * Safe JSON & JavaScript literal formatters for WebView `evaluateJavascript` and `@JavascriptInterface`.
 */
object JsBridgeFormatter {
    /**
     * Quotes [value] as a valid JavaScript string literal, escaping line separators U+2028 and U+2029.
     */
    fun jsStringLiteral(value: String): String =
        JSONObject.quote(value)
            .replace("\u2028", "\\u2028")
            .replace("\u2029", "\\u2029")

    fun buildTakeFilesJson(entries: List<StagedFileEntry>): String {
        val array = JSONArray()
        for (entry in entries) {
            val item = JSONObject()
            item.put("url", FolioOrigin.openTokenUrl(entry.token))
            item.put("name", entry.name)
            array.put(item)
        }
        return array.toString()
    }

    fun buildTakeFolderJson(entries: List<StagedFileEntry>): String {
        val array = JSONArray()
        for (entry in entries) {
            val item = JSONObject()
            item.put("url", FolioOrigin.openTokenUrl(entry.token))
            item.put("name", entry.name)
            item.put("relativePath", entry.relativePath.ifBlank { entry.name })
            array.put(item)
        }
        return array.toString()
    }

    fun buildPlatformInfoJson(
        version: String,
        abi: String,
        isLowRam: Boolean,
        insets: InsetsDp,
    ): String {
        val insetsObj = JSONObject()
            .put("top", maxOf(0, insets.top))
            .put("bottom", maxOf(0, insets.bottom))
            .put("left", maxOf(0, insets.left))
            .put("right", maxOf(0, insets.right))

        return JSONObject()
            .put("version", version)
            .put("abi", abi)
            .put("isLowRam", isLowRam)
            .put("insets", insetsObj)
            .toString()
    }
}

/**
 * Pure-JVM color parsing & luminance helper for dynamic Android system bar contrast.
 */
object FolioColorHelper {
    /**
     * Parses `#RGB`, `#RRGGBB`, or `#AARRGGBB` into an ARGB Int, or returns `null` if invalid.
     */
    fun parseHexColorOrNull(raw: String?): Int? {
        val trimmed = raw?.trim() ?: return null
        if (!trimmed.startsWith('#')) return null
        val hex = trimmed.substring(1)
        return when (hex.length) {
            3 -> {
                val r = hex[0].digitToIntOrNull(16) ?: return null
                val g = hex[1].digitToIntOrNull(16) ?: return null
                val b = hex[2].digitToIntOrNull(16) ?: return null
                (0xFF shl 24) or ((r * 17) shl 16) or ((g * 17) shl 8) or (b * 17)
            }
            6 -> {
                val rgb = hex.toIntOrNull(16) ?: return null
                (0xFF shl 24) or rgb
            }
            8 -> {
                val argb = hex.toLongOrNull(16) ?: return null
                argb.toInt()
            }
            else -> null
        }
    }

    /**
     * Returns `true` if the parsed hex color has low relative luminance (dark background needing light bar icons).
     */
    fun isDarkHexColor(raw: String?): Boolean {
        val argb = parseHexColorOrNull(raw) ?: return false
        val r = ((argb ushr 16) and 0xFF) / 255.0
        val g = ((argb ushr 8) and 0xFF) / 255.0
        val b = (argb and 0xFF) / 255.0
        val luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b
        return luminance < 0.5
    }
}
