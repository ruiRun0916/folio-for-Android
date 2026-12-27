package io.github.ruirun0916.folio

import android.util.Log
import android.webkit.JavascriptInterface
import org.json.JSONObject
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicReference

/**
 * JavaScript interface exposed to WebView as `window.FolioAndroid`.
 *
 * All `@JavascriptInterface` methods execute on Chromium's JavaBridge thread;
 * UI-bound actions are forwarded to [Host] which dispatches on the main looper.
 */
class AndroidBridge(
    private val host: Host,
    private val appVersion: String,
    private val deviceAbi: String,
    private val lowRamDevice: Boolean,
    private val insetsRef: AtomicReference<InsetsDp>,
) {
    interface Host {
        fun onWebReady()
        fun onModeChanged(mode: String, chromeHidden: Boolean, themeColor: String, isNight: Boolean)
        fun onPickFolder()
        fun onExportReady(file: File, fileName: String, mimeType: String, title: String)
        fun onOpenExternalUrl(url: String)
        fun onSaveComplete(seqId: Int)
    }

    private data class ExportMeta(
        val fileName: String,
        val mimeType: String,
    )

    private val activeExports = ConcurrentHashMap<String, ExportMeta>()

    @JavascriptInterface
    fun onReady() {
        host.onWebReady()
    }

    @JavascriptInterface
    fun onModeChanged(mode: String, chromeHidden: Boolean, themeColor: String, isNight: Boolean) {
        host.onModeChanged(mode, chromeHidden, themeColor, isNight)
    }

    @JavascriptInterface
    fun pickFolder() {
        host.onPickFolder()
    }

    @JavascriptInterface
    fun exportBegin(fileName: String, mimeType: String, totalBytes: Long): String {
        return try {
            val exportId = NativeCore.nativeExportBegin(fileName, mimeType, totalBytes).orEmpty()
            if (exportId.isNotBlank()) {
                activeExports[exportId] = ExportMeta(
                    fileName = fileName.ifBlank { "export.bin" },
                    mimeType = mimeType.ifBlank { "application/octet-stream" },
                )
            }
            exportId
        } catch (err: Throwable) {
            Log.e(TAG, "exportBegin failed", err)
            ""
        }
    }

    @JavascriptInterface
    fun exportChunk(exportId: String, base64Chunk: String): Boolean {
        if (exportId.isBlank()) return false
        return try {
            NativeCore.nativeExportWriteChunk(exportId, base64Chunk)
        } catch (err: Throwable) {
            Log.e(TAG, "exportChunk failed for $exportId", err)
            false
        }
    }

    @JavascriptInterface
    fun exportFinish(exportId: String, title: String): Boolean {
        if (exportId.isBlank()) return false
        val fallbackMeta = activeExports.remove(exportId)
        return try {
            val rawResult = NativeCore.nativeExportFinish(exportId).trim()
            if (rawResult.isEmpty()) return false

            var resolvedPath = ""
            var resolvedFileName = fallbackMeta?.fileName ?: "export.bin"
            var resolvedMimeType = fallbackMeta?.mimeType ?: "application/octet-stream"

            if (rawResult.startsWith("{")) {
                val obj = JSONObject(rawResult)
                if (!obj.optBoolean("ok", false)) {
                    Log.w(TAG, "exportFinish reported error: ${obj.optString("error")}")
                    return false
                }
                resolvedPath = obj.optString("path", "")
                val jsonName = obj.optString("fileName", "")
                val jsonMime = obj.optString("mimeType", "")
                if (jsonName.isNotBlank()) resolvedFileName = jsonName
                if (jsonMime.isNotBlank()) resolvedMimeType = jsonMime
            } else {
                resolvedPath = rawResult
            }

            if (resolvedPath.isBlank()) return false
            val file = File(resolvedPath)
            if (!file.isFile || !file.canRead()) return false

            host.onExportReady(
                file = file,
                fileName = resolvedFileName,
                mimeType = resolvedMimeType,
                title = title.ifBlank { resolvedFileName },
            )
            true
        } catch (err: Throwable) {
            Log.e(TAG, "exportFinish failed for $exportId", err)
            false
        }
    }

    @JavascriptInterface
    fun exportAbort(exportId: String) {
        if (exportId.isBlank()) return
        activeExports.remove(exportId)
        try {
            NativeCore.nativeExportAbort(exportId)
        } catch (err: Throwable) {
            Log.w(TAG, "exportAbort failed for $exportId", err)
        }
    }

    @JavascriptInterface
    fun openExternalUrl(url: String) {
        if (FolioOrigin.isSafeExternalUrl(url)) {
            host.onOpenExternalUrl(url)
        }
    }

    @JavascriptInterface
    fun isLowRam(): Boolean = lowRamDevice

    @JavascriptInterface
    fun getPlatformInfo(): String = JsBridgeFormatter.buildPlatformInfoJson(
        version = appVersion,
        abi = deviceAbi,
        isLowRam = lowRamDevice,
        insets = insetsRef.get() ?: InsetsDp(),
    )

    @JavascriptInterface
    fun onSaveComplete(seqId: Int) {
        host.onSaveComplete(seqId)
    }

    companion object {
        private const val TAG = "FolioAndroidBridge"
    }
}
