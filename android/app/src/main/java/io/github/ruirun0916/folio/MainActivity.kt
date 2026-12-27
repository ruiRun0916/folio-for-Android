package io.github.ruirun0916.folio

import android.annotation.SuppressLint
import android.app.ActivityManager
import android.app.AlertDialog
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Rect
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.webkit.ValueCallback
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.FileProvider
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Single-Activity native Android host for Folio.
 *
 * Hosts a hardware-accelerated System WebView pinned to the permanent HTTPS origin
 * `https://appassets.androidplatform.net/?dev`, backed by the Rust native core (`libfolio_android.so`).
 */
class MainActivity : ComponentActivity(), AndroidBridge.Host {

    private lateinit var rootContainer: FrameLayout
    private lateinit var splashOverlay: View
    private lateinit var insetsController: WindowInsetsControllerCompat
    private lateinit var androidBridge: AndroidBridge
    private var webView: WebView? = null

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "folio-io").apply { isDaemon = true }
    }
    private val updateChecker = UpdateChecker()

    private val currentInsets = AtomicReference(InsetsDp())
    private val pendingFiles = ArrayList<StagedFileEntry>()
    private val saveSeq = AtomicInteger(0)
    private val pendingSaveRunnables = ConcurrentHashMap<Int, Runnable>()

    private var webReady = false
    private var activityResumed = false
    private var currentMode = "shelf"
    private var currentChromeHidden = false
    private var currentIsNight = false
    private var currentThemeColor = "#e6e3db"
    private var lastBackPressMs = 0L
    private var updateCheckScheduled = false

    private var keepScreenOnPref = true
    private var immersiveReadingPref = true
    private var edgeGestureExclusionPref = true
    private var autoCheckUpdatesPref = true

    private var pendingFileChooserCallback: ValueCallback<Array<Uri>>? = null
    private var pendingExportFile: File? = null
    private var pendingExportFileName: String? = null
    private var pendingPauseWebViewRunnable: Runnable? = null

    private val splashFallbackRunnable = Runnable {
        fadeOutSplash()
    }

    private val fileChooserLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val callback = pendingFileChooserCallback
        pendingFileChooserCallback = null
        if (callback == null) return@registerForActivityResult

        val uris: Array<Uri>? = if (result.resultCode == RESULT_OK) {
            extractPickerUris(result.data)
        } else {
            null
        }
        try {
            callback.onReceiveValue(uris)
        } catch (err: Exception) {
            Log.w(TAG, "File chooser callback delivery failed", err)
        }
    }

    private val folderPickerLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (result.resultCode != RESULT_OK) return@registerForActivityResult
        val treeUri = result.data?.data ?: return@registerForActivityResult

        ioExecutor.execute {
            val staged = FileStaging.stageDocumentTree(applicationContext, cacheDir, treeUri)
            mainHandler.post {
                if (staged.isEmpty()) {
                    showWebToast(getString(R.string.folder_no_books_toast), 3000)
                } else {
                    deliverFolderToWeb(staged)
                }
            }
        }
    }

    private val exportDocumentLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val srcFile = pendingExportFile
        val displayName = pendingExportFileName ?: srcFile?.name ?: "export"
        pendingExportFile = null
        pendingExportFileName = null

        if (srcFile == null || !srcFile.isFile) return@registerForActivityResult

        val destUri = if (result.resultCode == RESULT_OK) result.data?.data else null
        if (destUri == null) {
            srcFile.delete()
            return@registerForActivityResult
        }

        ioExecutor.execute {
            val copied = copyFileToUri(srcFile, destUri)
            srcFile.delete()
            mainHandler.post {
                if (copied) {
                    showWebToast(getString(R.string.export_saved_toast, displayName), 3500)
                } else {
                    showWebToast(getString(R.string.export_failed_toast), 4000)
                }
            }
        }
    }

    private val backPressedCallback = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
            val wv = webView
            if (!webReady || wv == null) {
                handleShelfBackExit()
                return
            }

            wv.evaluateJavascript(
                "window.__folioAndroid ? Boolean(window.__folioAndroid.handleBack()) : false",
            ) { raw ->
                val handled = raw?.trim() == "true"
                if (handled) {
                    lastBackPressMs = 0L
                } else {
                    handleShelfBackExit()
                }
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        configureEdgeToEdgeWindow()

        val appVersion = BuildConfig.VERSION_NAME
        val deviceAbi = Build.SUPPORTED_ABIS.firstOrNull() ?: "unknown"
        val isLowRam = detectLowRamDevice()

        val initialized = try {
            NativeCore.nativeInit(
                assetManager = assets,
                filesDir = filesDir.absolutePath,
                cacheDir = cacheDir.absolutePath,
                isLowRam = isLowRam,
            )
        } catch (err: Throwable) {
            Log.e(TAG, "NativeCore.nativeInit failed", err)
            false
        }
        if (initialized) {
            loadNativeStatePreferences()
            ioExecutor.execute {
                try {
                    NativeCore.nativeCleanupTempFiles(TEMP_CLEANUP_MAX_AGE_SECS)
                } catch (err: Throwable) {
                    Log.w(TAG, "nativeCleanupTempFiles failed", err)
                }
            }
        }

        androidBridge = AndroidBridge(
            host = this,
            appVersion = appVersion,
            deviceAbi = deviceAbi,
            lowRamDevice = isLowRam,
            insetsRef = currentInsets,
        )

        rootContainer = FrameLayout(this).apply {
            setBackgroundColor(FOLIO_PAPER_COLOR)
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        splashOverlay = View(this).apply {
            setBackgroundColor(FOLIO_PAPER_COLOR)
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
        }

        setContentView(rootContainer)
        insetsController = WindowCompat.getInsetsController(window, rootContainer)
        insetsController.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        applySystemBarAppearance(isNight = false, themeColor = "#e6e3db")

        ViewCompat.setOnApplyWindowInsetsListener(rootContainer) { _, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            val density = resources.displayMetrics.density.coerceAtLeast(1f)
            val next = InsetsDp(
                top = (bars.top / density).roundToInt(),
                bottom = (bars.bottom / density).roundToInt(),
                left = (bars.left / density).roundToInt(),
                right = (bars.right / density).roundToInt(),
            )
            val prev = currentInsets.getAndSet(next)
            if (webReady && next != prev) {
                pushInsetsToWeb(next)
            }
            insets
        }

        rootContainer.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ ->
            updateSystemGestureExclusion()
        }

        onBackPressedDispatcher.addCallback(this, backPressedCallback)

        mountFreshWebView()
        ViewCompat.requestApplyInsets(rootContainer)

        handleIncomingIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIncomingIntent(intent)
    }

    override fun onResume() {
        super.onResume()
        activityResumed = true
        pendingPauseWebViewRunnable?.let { mainHandler.removeCallbacks(it) }
        pendingPauseWebViewRunnable = null
        webView?.onResume()
        applyKeepScreenOn()
        applyImmersiveMode()
        updateSystemGestureExclusion()
    }

    override fun onPause() {
        activityResumed = false
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        requestPutAway(pauseWebViewOnComplete = true)
        super.onPause()
    }

    override fun onStop() {
        requestPutAway(pauseWebViewOnComplete = false)
        super.onStop()
    }

    override fun onDestroy() {
        mainHandler.removeCallbacksAndMessages(null)
        pendingSaveRunnables.clear()
        pendingFileChooserCallback?.let {
            try {
                it.onReceiveValue(null)
            } catch (_: Exception) {
            }
        }
        pendingFileChooserCallback = null
        pendingExportFile?.delete()
        pendingExportFile = null

        updateChecker.shutdown()
        ioExecutor.shutdownNow()

        webView?.let { wv ->
            rootContainer.removeView(wv)
            wv.stopLoading()
            wv.removeJavascriptInterface("FolioAndroid")
            wv.destroy()
        }
        webView = null
        super.onDestroy()
    }

    // ------------------------------------------------------------ AndroidBridge.Host callbacks

    override fun onWebReady() {
        mainHandler.post {
            if (isDestroyed || isFinishing) return@post
            webReady = true
            pushInsetsToWeb(currentInsets.get() ?: InsetsDp())
            fadeOutSplash()
            deliverPendingFilesToWeb()
            scheduleAutomaticUpdateCheck()
        }
    }

    override fun onModeChanged(
        mode: String,
        chromeHidden: Boolean,
        themeColor: String,
        isNight: Boolean,
    ) {
        mainHandler.post {
            if (isDestroyed || isFinishing) return@post
            currentMode = mode
            currentChromeHidden = chromeHidden
            currentThemeColor = themeColor
            currentIsNight = isNight

            applySystemBarAppearance(isNight, themeColor)
            applyImmersiveMode()
            applyKeepScreenOn()
            updateSystemGestureExclusion()

            FolioColorHelper.parseHexColorOrNull(themeColor)?.let { bgColor ->
                rootContainer.setBackgroundColor(bgColor)
                webView?.setBackgroundColor(bgColor)
            }
        }
    }

    override fun onPickFolder() {
        mainHandler.post {
            if (isDestroyed || isFinishing) return@post
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            try {
                folderPickerLauncher.launch(intent)
            } catch (err: ActivityNotFoundException) {
                Log.w(TAG, "ACTION_OPEN_DOCUMENT_TREE unavailable", err)
                showWebToast("Folder picker is unavailable on this device", 3500)
            }
        }
    }

    override fun onExportReady(file: File, fileName: String, mimeType: String, title: String) {
        mainHandler.post {
            if (isDestroyed || isFinishing) {
                file.delete()
                return@post
            }

            val dialogTitle = title.ifBlank { fileName }
            AlertDialog.Builder(this)
                .setTitle(dialogTitle)
                .setItems(
                    arrayOf(
                        getString(R.string.export_save_to_device),
                        getString(R.string.export_share),
                    ),
                ) { _, which ->
                    when (which) {
                        0 -> launchSaveExportDocument(file, fileName, mimeType)
                        1 -> launchShareExportFile(file, dialogTitle, mimeType)
                    }
                }
                .setNegativeButton(R.string.export_cancel) { _, _ ->
                    file.delete()
                }
                .setOnCancelListener {
                    file.delete()
                }
                .show()
        }
    }

    override fun onOpenExternalUrl(url: String) {
        mainHandler.post {
            if (isDestroyed || isFinishing) return@post
            if (!FolioOrigin.isSafeExternalUrl(url)) return@post
            try {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                    addCategory(Intent.CATEGORY_BROWSABLE)
                }
                startActivity(intent)
            } catch (err: Exception) {
                Log.w(TAG, "Failed opening external URL: $url", err)
            }
        }
    }

    override fun onSaveComplete(seqId: Int) {
        mainHandler.post {
            pendingSaveRunnables.remove(seqId)?.let { timeoutRunnable ->
                mainHandler.removeCallbacks(timeoutRunnable)
            }
            if (!activityResumed && pendingPauseWebViewRunnable != null) {
                pendingPauseWebViewRunnable?.let { mainHandler.removeCallbacks(it) }
                pendingPauseWebViewRunnable = null
                webView?.onPause()
            }
        }
    }

    // ------------------------------------------------------------ WebView lifecycle & recovery

    @SuppressLint("SetJavaScriptEnabled")
    private fun mountFreshWebView() {
        webReady = false
        rootContainer.removeAllViews()

        WebView.setWebContentsDebuggingEnabled(BuildConfig.DEBUG)

        val wv = WebView(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            overScrollMode = View.OVER_SCROLL_NEVER
            isVerticalScrollBarEnabled = false
            isHorizontalScrollBarEnabled = false
            setBackgroundColor(FOLIO_PAPER_COLOR)

            settings.apply {
                javaScriptEnabled = true
                domStorageEnabled = true
                databaseEnabled = true
                mediaPlaybackRequiresUserGesture = false
                allowFileAccess = false
                allowContentAccess = false
                setSupportZoom(false)
                builtInZoomControls = false
                displayZoomControls = false
                // Keep DOM UI text at 100% regardless of system font scale so bars never cover book pages.
                textZoom = 100
                setSupportMultipleWindows(true)
                useWideViewPort = true
                loadWithOverviewMode = true
                mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            }

            addJavascriptInterface(androidBridge, "FolioAndroid")
            webViewClient = FolioWebViewClient(
                onExternalUrl = { url -> onOpenExternalUrl(url) },
                onRenderProcessGone = { recoverFromRenderProcessCrash() },
            )
            webChromeClient = FolioWebChromeClient(
                onLaunchFileChooser = { intent, callback -> launchFileChooser(intent, callback) },
                onExternalUrl = { url -> onOpenExternalUrl(url) },
            )
        }

        webView = wv
        rootContainer.addView(wv)

        splashOverlay.alpha = 1f
        splashOverlay.visibility = View.VISIBLE
        rootContainer.addView(splashOverlay)

        mainHandler.removeCallbacks(splashFallbackRunnable)
        mainHandler.postDelayed(splashFallbackRunnable, SPLASH_FALLBACK_TIMEOUT_MS)

        wv.loadUrl(FolioOrigin.START_URL)
    }

    private fun recoverFromRenderProcessCrash() {
        mainHandler.post {
            if (isDestroyed || isFinishing) return@post
            Log.w(TAG, "Recovering WebView after render process termination")
            webView?.let { dead ->
                rootContainer.removeView(dead)
                try {
                    dead.removeJavascriptInterface("FolioAndroid")
                    dead.destroy()
                } catch (_: Throwable) {
                }
            }
            webView = null
            mountFreshWebView()
        }
    }

    private fun fadeOutSplash() {
        mainHandler.removeCallbacks(splashFallbackRunnable)
        if (splashOverlay.visibility != View.VISIBLE) return
        splashOverlay.animate()
            .alpha(0f)
            .setDuration(SPLASH_FADE_MS)
            .withEndAction {
                splashOverlay.visibility = View.GONE
            }
            .start()
    }

    // ------------------------------------------------------------ Intents, Pickers & Exports

    private fun handleIncomingIntent(intent: Intent?) {
        if (intent == null) return
        val action = intent.action
        if (action != Intent.ACTION_VIEW &&
            action != Intent.ACTION_SEND &&
            action != Intent.ACTION_SEND_MULTIPLE
        ) {
            return
        }

        ioExecutor.execute {
            val staged = FileStaging.stageIntentUris(applicationContext, cacheDir, intent)
            if (staged.isEmpty()) return@execute
            mainHandler.post {
                pendingFiles.addAll(staged)
                if (webReady) {
                    deliverPendingFilesToWeb()
                }
            }
        }
    }

    private fun deliverPendingFilesToWeb() {
        if (pendingFiles.isEmpty()) return
        val wv = webView ?: return
        val batch = ArrayList(pendingFiles)
        pendingFiles.clear()

        val json = JsBridgeFormatter.buildTakeFilesJson(batch)
        val literal = JsBridgeFormatter.jsStringLiteral(json)
        wv.evaluateJavascript("window.__folioAndroid?.takeFiles($literal)", null)
    }

    private fun deliverFolderToWeb(entries: List<StagedFileEntry>) {
        val wv = webView ?: return
        val json = JsBridgeFormatter.buildTakeFolderJson(entries)
        val literal = JsBridgeFormatter.jsStringLiteral(json)
        wv.evaluateJavascript("window.__folioAndroid?.takeFolder($literal)", null)
    }

    private fun launchFileChooser(
        intent: Intent,
        callback: ValueCallback<Array<Uri>>,
    ): Boolean {
        pendingFileChooserCallback?.let { stale ->
            try {
                stale.onReceiveValue(null)
            } catch (_: Exception) {
            }
        }
        pendingFileChooserCallback = callback

        return try {
            fileChooserLauncher.launch(intent)
            true
        } catch (_: ActivityNotFoundException) {
            // Fallback for stripped devices lacking DocumentsUI ACTION_OPEN_DOCUMENT.
            val fallback = Intent(Intent.ACTION_GET_CONTENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = intent.type ?: "*/*"
                if (intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false)) {
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                }
            }
            try {
                fileChooserLauncher.launch(fallback)
                true
            } catch (err: Exception) {
                Log.e(TAG, "No file picker available", err)
                pendingFileChooserCallback = null
                false
            }
        }
    }

    private fun extractPickerUris(data: Intent?): Array<Uri>? {
        if (data == null) return null
        val uris = LinkedHashSet<Uri>()
        data.clipData?.let { clip ->
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i)?.uri?.let { uris.add(it) }
            }
        }
        data.data?.let { uris.add(it) }
        return if (uris.isEmpty()) null else uris.toTypedArray()
    }

    private fun launchSaveExportDocument(file: File, fileName: String, mimeType: String) {
        pendingExportFile?.delete()
        pendingExportFile = file
        pendingExportFileName = fileName

        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mimeType.ifBlank { "application/octet-stream" }
            putExtra(Intent.EXTRA_TITLE, fileName)
        }
        try {
            exportDocumentLauncher.launch(intent)
        } catch (err: ActivityNotFoundException) {
            Log.w(TAG, "ACTION_CREATE_DOCUMENT unavailable, falling back to share", err)
            pendingExportFile = null
            pendingExportFileName = null
            launchShareExportFile(file, fileName, mimeType)
        }
    }

    private fun launchShareExportFile(file: File, title: String, mimeType: String) {
        try {
            val contentUri = FileProvider.getUriForFile(
                this,
                "${BuildConfig.APPLICATION_ID}.fileprovider",
                file,
            )
            val sendIntent = Intent(Intent.ACTION_SEND).apply {
                type = mimeType.ifBlank { "application/octet-stream" }
                putExtra(Intent.EXTRA_STREAM, contentUri)
                putExtra(Intent.EXTRA_SUBJECT, title)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(sendIntent, title))
        } catch (err: Exception) {
            Log.e(TAG, "Failed launching share sheet", err)
            showWebToast(getString(R.string.export_failed_toast), 4000)
            file.delete()
        }
    }

    private fun copyFileToUri(source: File, destination: Uri): Boolean {
        return try {
            val output = contentResolver.openOutputStream(destination) ?: return false
            output.use { out ->
                FileInputStream(source).use { input ->
                    val buffer = ByteArray(EXPORT_COPY_BUFFER_BYTES)
                    while (true) {
                        val read = input.read(buffer)
                        if (read < 0) break
                        if (read > 0) out.write(buffer, 0, read)
                    }
                    out.flush()
                }
            }
            true
        } catch (err: Exception) {
            Log.e(TAG, "Failed copying export to SAF destination", err)
            false
        }
    }

    // ------------------------------------------------------------ JS Bridge & Window UI helpers

    private fun pushInsetsToWeb(insets: InsetsDp) {
        webView?.evaluateJavascript(
            "window.__folioAndroid?.applyInsets(${insets.top}, ${insets.bottom}, ${insets.left}, ${insets.right})",
            null,
        )
    }

    private fun showWebToast(message: String, durationMs: Int) {
        val msgJson = JsBridgeFormatter.jsStringLiteral(message)
        webView?.evaluateJavascript(
            "window.__folioAndroid?.showToast($msgJson, $durationMs)",
            null,
        )
    }

    private fun showUpdateToast(version: String, releaseUrl: String) {
        val verJson = JsBridgeFormatter.jsStringLiteral(version)
        val urlJson = JsBridgeFormatter.jsStringLiteral(releaseUrl)
        webView?.evaluateJavascript(
            "window.__folioAndroid?.showUpdateToast($verJson, $urlJson)",
            null,
        )
    }

    private fun requestPutAway(pauseWebViewOnComplete: Boolean) {
        val wv = webView ?: return
        if (!webReady) {
            if (pauseWebViewOnComplete) wv.onPause()
            return
        }

        val seqId = saveSeq.incrementAndGet()
        val timeoutRunnable = Runnable {
            pendingSaveRunnables.remove(seqId)
        }
        pendingSaveRunnables[seqId] = timeoutRunnable
        mainHandler.postDelayed(timeoutRunnable, SAVE_BARRIER_TIMEOUT_MS)

        if (pauseWebViewOnComplete) {
            pendingPauseWebViewRunnable?.let { mainHandler.removeCallbacks(it) }
            val pauseFallback = Runnable {
                pendingPauseWebViewRunnable = null
                if (!activityResumed) {
                    webView?.onPause()
                }
            }
            pendingPauseWebViewRunnable = pauseFallback
            mainHandler.postDelayed(pauseFallback, PAUSE_GRACE_MS)
        }

        wv.evaluateJavascript("window.__folioAndroid?.putAway($seqId)", null)
    }

    private fun handleShelfBackExit() {
        val now = SystemClock.elapsedRealtime()
        if (now - lastBackPressMs <= DOUBLE_BACK_EXIT_MS) {
            backPressedCallback.isEnabled = false
            finish()
        } else {
            lastBackPressMs = now
            showWebToast(getString(R.string.back_exit_toast), DOUBLE_BACK_EXIT_MS.toInt())
        }
    }

    private fun scheduleAutomaticUpdateCheck() {
        if (updateCheckScheduled || !autoCheckUpdatesPref) return
        updateCheckScheduled = true
        mainHandler.postDelayed({
            if (isDestroyed || isFinishing) return@postDelayed
            val deviceAbi = Build.SUPPORTED_ABIS.firstOrNull() ?: "unknown"
            updateChecker.checkAsync(
                appVersion = BuildConfig.VERSION_NAME,
                deviceAbi = deviceAbi,
                force = false,
                onUpdateAvailable = { version, url ->
                    mainHandler.post {
                        if (!isDestroyed && !isFinishing && webReady) {
                            showUpdateToast(version, url)
                        }
                    }
                },
            )
        }, UPDATE_CHECK_DELAY_MS)
    }

    @Suppress("DEPRECATION")
    private fun configureEdgeToEdgeWindow() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                } else {
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isStatusBarContrastEnforced = false
            window.isNavigationBarContrastEnforced = false
        }
    }

    private fun applySystemBarAppearance(isNight: Boolean, themeColor: String) {
        val darkBackground = isNight || FolioColorHelper.isDarkHexColor(themeColor)
        insetsController.isAppearanceLightStatusBars = !darkBackground
        insetsController.isAppearanceLightNavigationBars = !darkBackground
    }

    private fun applyImmersiveMode() {
        if (currentMode == MODE_READING && currentChromeHidden && immersiveReadingPref) {
            insetsController.hide(WindowInsetsCompat.Type.systemBars())
        } else {
            insetsController.show(WindowInsetsCompat.Type.systemBars())
        }
    }

    private fun applyKeepScreenOn() {
        if (activityResumed && currentMode == MODE_READING && keepScreenOnPref) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    private fun updateSystemGestureExclusion() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val width = rootContainer.width
        val height = rootContainer.height
        if (width <= 0 || height <= 0) return

        if (currentMode != MODE_READING || !edgeGestureExclusionPref) {
            rootContainer.systemGestureExclusionRects = emptyList()
            return
        }

        val density = resources.displayMetrics.density.coerceAtLeast(1f)
        val bandHeightPx = min(height, (GESTURE_EXCLUSION_HEIGHT_DP * density).roundToInt())
        val bandWidthPx = min(width / 4, (GESTURE_EXCLUSION_WIDTH_DP * density).roundToInt())
        val top = (height - bandHeightPx) / 2
        val bottom = top + bandHeightPx

        val leftEdge = Rect(0, top, bandWidthPx, bottom)
        val rightEdge = Rect(width - bandWidthPx, top, width, bottom)
        rootContainer.systemGestureExclusionRects = listOf(leftEdge, rightEdge)
    }

    private fun detectLowRamDevice(): Boolean {
        val am = getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return false
        if (am.isLowRamDevice) return true
        val memInfo = ActivityManager.MemoryInfo()
        am.getMemoryInfo(memInfo)
        return memInfo.totalMem in 1L..LOW_RAM_THRESHOLD_BYTES
    }

    private fun loadNativeStatePreferences() {
        try {
            val raw = NativeCore.nativeGetStateJson()
            if (raw.isBlank()) return
            val obj = JSONObject(raw)
            keepScreenOnPref = obj.optBoolean("keep_screen_on", true)
            immersiveReadingPref = obj.optBoolean("immersive_reading", true)
            edgeGestureExclusionPref = obj.optBoolean("edge_gesture_exclusion", true)
            autoCheckUpdatesPref = obj.optBoolean("auto_check_updates", true)
        } catch (err: Throwable) {
            Log.w(TAG, "Failed reading native state JSON", err)
        }
    }

    companion object {
        private const val TAG = "FolioMainActivity"
        private const val FOLIO_PAPER_COLOR = 0xFFE6E3DB.toInt()
        private const val MODE_READING = "reading"
        private const val DOUBLE_BACK_EXIT_MS = 2000L
        private const val SPLASH_FADE_MS = 220L
        private const val SPLASH_FALLBACK_TIMEOUT_MS = 5000L
        private const val SAVE_BARRIER_TIMEOUT_MS = 2600L
        private const val PAUSE_GRACE_MS = 450L
        private const val UPDATE_CHECK_DELAY_MS = 3000L
        private const val EXPORT_COPY_BUFFER_BYTES = 64 * 1024
        private const val GESTURE_EXCLUSION_HEIGHT_DP = 200f
        private const val GESTURE_EXCLUSION_WIDTH_DP = 44f
        private const val LOW_RAM_THRESHOLD_BYTES = 3L * 1024L * 1024L * 1024L
        private const val TEMP_CLEANUP_MAX_AGE_SECS = 3600L
    }
}
