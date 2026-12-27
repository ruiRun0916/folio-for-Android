package io.github.ruirun0916.folio

import android.content.Intent
import android.net.Uri
import android.os.Message
import android.util.Log
import android.webkit.ConsoleMessage
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient

/**
 * Handles HTML `<input type="file">` via Android SAF with OEM-safe MIME normalization,
 * `target="_blank"` external window interception, and debug console forwarding.
 */
class FolioWebChromeClient(
    private val onLaunchFileChooser: (Intent, ValueCallback<Array<Uri>>) -> Boolean,
    private val onExternalUrl: (String) -> Unit,
) : WebChromeClient() {

    override fun onShowFileChooser(
        webView: WebView,
        filePathCallback: ValueCallback<Array<Uri>>,
        fileChooserParams: FileChooserParams,
    ): Boolean {
        val normalized = FolioMimeHelper.normalizeAcceptTypes(fileChooserParams.acceptTypes)
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = normalized.primaryMimeType
            if (normalized.extraMimeTypes.isNotEmpty()) {
                putExtra(Intent.EXTRA_MIME_TYPES, normalized.extraMimeTypes.toTypedArray())
            }
            if (fileChooserParams.mode == FileChooserParams.MODE_OPEN_MULTIPLE) {
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            }
        }

        val launched = onLaunchFileChooser(intent, filePathCallback)
        if (!launched) {
            try {
                filePathCallback.onReceiveValue(null)
            } catch (_: Exception) {
                // Callback may already be completed.
            }
        }
        return launched
    }

    override fun onCreateWindow(
        view: WebView,
        isDialog: Boolean,
        isUserGesture: Boolean,
        resultMsg: Message?,
    ): Boolean {
        val hitUrl = view.hitTestResult?.extra
        if (FolioOrigin.isSafeExternalUrl(hitUrl)) {
            onExternalUrl(hitUrl!!)
            return false
        }

        val transport = resultMsg?.obj as? WebView.WebViewTransport ?: return false
        val tempWebView = WebView(view.context)
        tempWebView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                popupView: WebView,
                request: WebResourceRequest,
            ): Boolean {
                val target = request.url?.toString()
                if (FolioOrigin.isSafeExternalUrl(target)) {
                    onExternalUrl(target!!)
                }
                popupView.destroy()
                return true
            }
        }
        transport.webView = tempWebView
        resultMsg.sendToTarget()
        return true
    }

    override fun onConsoleMessage(consoleMessage: ConsoleMessage): Boolean {
        if (!BuildConfig.DEBUG) {
            return true
        }
        val msg = "${consoleMessage.sourceId()}:${consoleMessage.lineNumber()} ${consoleMessage.message()}"
        when (consoleMessage.messageLevel()) {
            ConsoleMessage.MessageLevel.ERROR -> Log.e(TAG, msg)
            ConsoleMessage.MessageLevel.WARNING -> Log.w(TAG, msg)
            else -> Log.d(TAG, msg)
        }
        return true
    }

    companion object {
        private const val TAG = "FolioWeb"
    }
}
