package io.github.ruirun0916.folio

import android.util.Log
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * Lightweight background update checker querying GitHub Releases and delegating
 * SemVer comparison, dismissal tracking, and ABI APK matching to Rust `NativeCore`.
 */
class UpdateChecker {
    private val executor: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "folio-update-check").apply { isDaemon = true }
    }

    fun checkAsync(
        appVersion: String,
        deviceAbi: String,
        force: Boolean,
        onUpdateAvailable: (version: String, releaseUrl: String) -> Unit,
    ) {
        if (executor.isShutdown) return
        executor.execute {
            try {
                val nowMs = System.currentTimeMillis()
                if (!force && !NativeCore.nativeShouldAutoCheckUpdate(nowMs)) {
                    return@execute
                }

                val releaseJson = fetchLatestReleaseJson(appVersion) ?: return@execute
                NativeCore.nativeRecordUpdateCheck(System.currentTimeMillis())

                val evalJson = NativeCore.nativeCheckUpdateJson(
                    releaseJson = releaseJson,
                    currentVersion = appVersion,
                    deviceAbi = deviceAbi,
                    force = force,
                )
                if (evalJson.isBlank()) return@execute

                val result = JSONObject(evalJson)
                val ok = result.optBoolean("ok", false)
                val available = result.optBoolean("updateAvailable", false)
                if (!ok || !available) return@execute

                val latestVersion = result.optString("latestVersion", "").trim()
                val releaseUrl = result.optString("releaseUrl", "")
                    .ifBlank { result.optString("apkUrl", "") }
                    .ifBlank { FALLBACK_RELEASES_URL }

                if (latestVersion.isNotEmpty() && FolioOrigin.isSafeExternalUrl(releaseUrl)) {
                    onUpdateAvailable(latestVersion, releaseUrl)
                }
            } catch (err: Throwable) {
                // Folio is offline-first; silently ignore network failures during background checks.
                if (BuildConfig.DEBUG) {
                    Log.d(TAG, "Update check skipped/failed: ${err.message}")
                }
            }
        }
    }

    private fun fetchLatestReleaseJson(appVersion: String): String? {
        val conn = (URL(LATEST_RELEASE_API).openConnection() as HttpURLConnection).apply {
            requestMethod = "GET"
            connectTimeout = TIMEOUT_MS
            readTimeout = TIMEOUT_MS
            instanceFollowRedirects = true
            setRequestProperty("User-Agent", "Folio-Android/$appVersion")
            setRequestProperty("Accept", "application/vnd.github+json")
            setRequestProperty("X-GitHub-Api-Version", "2022-11-28")
        }

        return try {
            val status = conn.responseCode
            if (status !in 200..299) {
                if (BuildConfig.DEBUG) {
                    Log.d(TAG, "GitHub Releases API returned HTTP $status")
                }
                return null
            }

            conn.inputStream.use { input ->
                val out = ByteArrayOutputStream()
                val buf = ByteArray(8192)
                var total = 0
                while (true) {
                    val read = input.read(buf)
                    if (read < 0) break
                    total += read
                    if (total > MAX_RESPONSE_BYTES) {
                        return null
                    }
                    out.write(buf, 0, read)
                }
                out.toString(Charsets.UTF_8.name())
            }
        } finally {
            conn.disconnect()
        }
    }

    fun shutdown() {
        executor.shutdownNow()
    }

    companion object {
        private const val TAG = "FolioUpdater"
        private const val LATEST_RELEASE_API =
            "https://api.github.com/repos/ruiRun0916/folio-for-Android/releases/latest"
        private const val FALLBACK_RELEASES_URL =
            "https://github.com/ruiRun0916/folio-for-Android/releases/latest"
        private const val TIMEOUT_MS = 10_000
        private const val MAX_RESPONSE_BYTES = 512 * 1024
    }
}
