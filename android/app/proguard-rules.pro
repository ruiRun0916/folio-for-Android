# Keep JNI bridge class and all native methods intact for Rust libfolio_android.so
-keep class io.github.ruirun0916.folio.NativeCore {
    *;
}
-keepclasseswithmembernames,includedescriptorclasses class * {
    native <methods>;
}

# Keep @JavascriptInterface methods exposed to Android WebView
-keepclassmembers class io.github.ruirun0916.folio.AndroidBridge {
    @android.webkit.JavascriptInterface <methods>;
}
-keepattributes JavascriptInterface,RuntimeVisibleAnnotations,AnnotationDefault
