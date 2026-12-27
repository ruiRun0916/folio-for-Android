package io.github.ruirun0916.folio

import android.content.res.AssetManager

/**
 * JNI bridge to the Rust native core (`libfolio_android.so`).
 *
 * Method names and signatures must stay 1:1 with `android/rust/src/jni_bridge.rs`
 * and are kept intact under R8 minification via `proguard-rules.pro`.
 */
object NativeCore {
    init {
        System.loadLibrary("folio_android")
    }

    @JvmStatic
    external fun nativeInit(
        assetManager: AssetManager,
        filesDir: String,
        cacheDir: String,
        isLowRam: Boolean,
    ): Boolean

    /**
     * Returns Object[5]:
     * `[0]` = Integer status, `[1]` = String mime, `[2]` = String encoding ("" for binary),
     * `[3]` = String[] alternating header key/value pairs, `[4]` = ByteArray body.
     */
    @JvmStatic
    external fun nativeHandleRequest(
        method: String,
        url: String,
    ): Array<Any?>?

    @JvmStatic
    external fun nativeConsumeFileToken(token: String): String?

    @JvmStatic
    external fun nativeIsSupportedFile(fileName: String): Boolean

    @JvmStatic
    external fun nativeRegisterFileToken(
        filePath: String,
        displayName: String,
        relativePath: String?,
    ): String?

    @JvmStatic
    external fun nativeCleanupTempFiles(maxAgeSecs: Long): Int

    @JvmStatic
    external fun nativeExportBegin(
        fileName: String,
        mimeType: String,
        totalBytes: Long,
    ): String?

    @JvmStatic
    external fun nativeExportWriteChunk(
        exportId: String,
        base64Chunk: String,
    ): Boolean

    @JvmStatic
    external fun nativeExportFinish(exportId: String): String

    @JvmStatic
    external fun nativeExportAbort(exportId: String): Boolean

    @JvmStatic
    external fun nativeCheckUpdateJson(
        releaseJson: String,
        currentVersion: String,
        deviceAbi: String,
        force: Boolean,
    ): String

    @JvmStatic
    external fun nativeShouldAutoCheckUpdate(nowMs: Long): Boolean

    @JvmStatic
    external fun nativeRecordUpdateCheck(nowMs: Long): Boolean

    @JvmStatic
    external fun nativeDismissUpdateVersion(version: String): Boolean

    @JvmStatic
    external fun nativeGetStateJson(): String

    @JvmStatic
    external fun nativeUpdateStateJson(patchJson: String): String

    @JvmStatic
    external fun nativeVersionInfo(): String
}
