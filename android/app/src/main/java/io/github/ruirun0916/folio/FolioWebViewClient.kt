package io.github.ruirun0916.folio

import android.util.Log
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.File
import java.io.FileInputStream
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Intercepts all requests on `https://appassets.androidplatform.net`:
 * - `/.open/<token>`: consumes a single-use Rust Vault token and streams directly off disk
 *   via [DeletingFileInputStream] with zero RAM buffering.
 * - All other app-origin requests: delegated to Rust `NativeCore.nativeHandleRequest`.
 */
class FolioWebViewClient(
    private val onExternalUrl: (String) -> Unit,
    private val onRenderProcessGone: () -> Unit,
) : WebViewClient() {

    override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
    ): WebResourceResponse? {
        val uri = request.url ?: return null
        if (!FolioOrigin.isAppOrigin(uri.scheme, uri.host)) {
            return null
        }

        val path = uri.path ?: "/"
        if (path.startsWith(FolioOrigin.OPEN_PATH_PREFIX)) {
            return handleOpenTokenRequest(request.method ?: "GET", path)
        }

        val result = try {
            NativeCore.nativeHandleRequest(request.method ?: "GET", uri.toString())
        } catch (err: Throwable) {
            Log.e(TAG, "nativeHandleRequest failed for $uri", err)
            return errorResponse(500, "Internal Server Error")
        }

        if (result == null || result.size < 5) {
            return errorResponse(500, "Internal Server Error")
        }

        val status = (result[0] as? Number)?.toInt() ?: 500
        val mimeType = (result[1] as? String)?.ifBlank { "application/octet-stream" }
            ?: "application/octet-stream"
        val encoding = (result[2] as? String)?.takeIf { it.isNotEmpty() }
        val rawHeaders = result[3] as? Array<*>
        val body = (result[4] as? ByteArray) ?: ByteArray(0)

        val headers = LinkedHashMap<String, String>()
        if (rawHeaders != null) {
            var i = 0
            while (i + 1 < rawHeaders.size) {
                val key = rawHeaders[i]?.toString()
                val value = rawHeaders[i + 1]?.toString()
                if (!key.isNullOrBlank() && value != null) {
                    headers[key] = value
                }
                i += 2
            }
        }

        return WebResourceResponse(
            mimeType,
            encoding,
            status,
            reasonPhraseFor(status),
            headers,
            ByteArrayInputStream(body),
        )
    }

    private fun handleOpenTokenRequest(method: String, path: String): WebResourceResponse {
        if (method.equals("OPTIONS", ignoreCase = true)) {
            return WebResourceResponse(
                "text/plain",
                "utf-8",
                204,
                "No Content",
                mapOf("Cache-Control" to "no-store"),
                ByteArrayInputStream(ByteArray(0)),
            )
        }

        if (!method.equals("GET", ignoreCase = true)) {
            return errorResponse(405, "Method Not Allowed")
        }

        val token = FolioOrigin.extractOpenToken(path)
            ?: return errorResponse(400, "Bad Request")

        val metaJson = try {
            NativeCore.nativeConsumeFileToken(token)
        } catch (err: Throwable) {
            Log.e(TAG, "nativeConsumeFileToken failed", err)
            return errorResponse(500, "Internal Server Error")
        }

        if (metaJson.isNullOrBlank()) {
            return errorResponse(404, "Not Found")
        }

        return try {
            val meta = JSONObject(metaJson)
            val filePath = meta.optString("path", "")
            val mimeType = meta.optString("mimeType", "application/octet-stream")
                .ifBlank { "application/octet-stream" }
            val file = File(filePath)
            if (filePath.isBlank() || !file.isFile || !file.canRead()) {
                return errorResponse(404, "Not Found")
            }

            val headers = LinkedHashMap<String, String>()
            headers["Content-Length"] = file.length().toString()
            headers["Cache-Control"] = "no-store"
            headers["X-Content-Type-Options"] = "nosniff"

            WebResourceResponse(
                mimeType,
                null,
                200,
                "OK",
                headers,
                DeletingFileInputStream(file),
            )
        } catch (err: Throwable) {
            Log.e(TAG, "Failed opening staged vault file", err)
            errorResponse(500, "Internal Server Error")
        }
    }

    override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
    ): Boolean {
        val uri = request.url ?: return true
        val url = uri.toString()

        if (FolioOrigin.isAppOrigin(uri.scheme, uri.host)) {
            return false
        }
        if ("about".equals(uri.scheme, ignoreCase = true)) {
            return false
        }

        if (FolioOrigin.isSafeExternalUrl(url)) {
            onExternalUrl(url)
        } else {
            Log.w(TAG, "Blocked navigation to unsupported URL scheme: ${uri.scheme}")
        }
        return true
    }

    override fun onRenderProcessGone(
        view: WebView,
        detail: RenderProcessGoneDetail,
    ): Boolean {
        Log.e(
            TAG,
            "WebView render process gone (didCrash=${detail.didCrash()}, priority=${detail.rendererPriorityAtExit()})",
        )
        onRenderProcessGone()
        return true
    }

    private fun errorResponse(status: Int, reason: String): WebResourceResponse =
        WebResourceResponse(
            "text/plain",
            "utf-8",
            status,
            reason,
            mapOf(
                "Cache-Control" to "no-store",
                "X-Content-Type-Options" to "nosniff",
            ),
            ByteArrayInputStream(reason.toByteArray(Charsets.UTF_8)),
        )

    private fun reasonPhraseFor(status: Int): String = when (status) {
        200 -> "OK"
        204 -> "No Content"
        206 -> "Partial Content"
        304 -> "Not Modified"
        400 -> "Bad Request"
        403 -> "Forbidden"
        404 -> "Not Found"
        405 -> "Method Not Allowed"
        500 -> "Internal Server Error"
        else -> "OK"
    }

    /**
     * Streams a staged temporary file off disk and deletes it automatically once closed.
     */
    private class DeletingFileInputStream(private val file: File) : FileInputStream(file) {
        private val deleted = AtomicBoolean(false)

        override fun close() {
            try {
                super.close()
            } finally {
                if (deleted.compareAndSet(false, true)) {
                    if (!file.delete() && file.exists()) {
                        Log.w(TAG, "Could not delete staged temp file: ${file.name}")
                    }
                }
            }
        }
    }

    companion object {
        private const val TAG = "FolioWebViewClient"
    }
}
