//! Android JNI bridge matching `io.github.ruirun0916.folio.NativeCore` 1:1.
//!
//! All entry points avoid panicking across FFI boundaries, clear any pending JVM
//! exception on internal failure, and log diagnostics directly to Android logcat
//! via `liblog`'s `__android_log_write`.

use std::collections::HashSet;
use std::ffi::{c_char, c_int, CString};
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use jni::objects::{JClass, JObject, JString};
use jni::signature::ReturnType;
use jni::sys::{jboolean, jlong, jobjectArray, jsize, jstring, jvalue, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

use crate::assets::ndk::{AAssetManager_fromJava, NdkAssetSource};
use crate::export::{cleanup_dir_excluding, ExportManager, ExportResult};
use crate::path::is_supported_file;
use crate::router::{handle_request, HttpResponse};
use crate::state::StateStore;
use crate::updater::{UpdateCheckResult, UpdateStore};
use crate::vault::TokenVault;

const ANDROID_LOG_INFO: c_int = 4;
const ANDROID_LOG_ERROR: c_int = 6;

/// Default startup temp file cleanup threshold (1 hour).
/// Cleans abandoned exports/imports from prior runs without touching fresh cold-start handoffs.
const STARTUP_CLEANUP_MAX_AGE_SECS: u64 = 3600;

#[link(name = "log")]
extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

fn log_android(prio: c_int, msg: &str) {
    let clean = msg.replace('\0', " ");
    if let Ok(c_msg) = CString::new(clean) {
        unsafe {
            __android_log_write(prio, c"FolioCore".as_ptr(), c_msg.as_ptr());
        }
    }
}

fn log_info(msg: &str) {
    log_android(ANDROID_LOG_INFO, msg);
}

fn log_error(msg: &str) {
    log_android(ANDROID_LOG_ERROR, msg);
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

struct Engine {
    assets: NdkAssetSource,
    cached_csp: OnceLock<String>,
    vault: TokenVault,
    exports: ExportManager,
    updates: UpdateStore,
    state: StateStore,
    cache_dir: PathBuf,
    app_version: String,
    device_abi: String,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn get_engine() -> Result<&'static Engine, String> {
    ENGINE
        .get()
        .ok_or_else(|| "NativeCore not initialized (call nativeInit first)".to_string())
}

fn jstring_to_string(env: &mut JNIEnv, s: &JString) -> Result<String, String> {
    if s.is_null() {
        return Err("unexpected null Java string".to_string());
    }
    env.get_string(s)
        .map(String::from)
        .map_err(|e| format!("failed to read Java string: {e}"))
}

fn jstring_to_opt_string(env: &mut JNIEnv, s: &JString) -> Result<String, String> {
    if s.is_null() {
        return Ok(String::new());
    }
    jstring_to_string(env, s)
}

fn string_to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(js) => js.into_raw(),
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("failed to allocate Java string: {e}"));
            ptr::null_mut()
        }
    }
}

fn response_to_object_array(
    env: &mut JNIEnv,
    resp: &HttpResponse,
) -> Result<jobjectArray, String> {
    let obj_class = env
        .find_class("java/lang/Object")
        .map_err(|e| format!("find_class Object: {e}"))?;
    let out = env
        .new_object_array(5, obj_class, JObject::null())
        .map_err(|e| format!("new_object_array(5): {e}"))?;

    // [0]: java.lang.Integer status code (uses unchecked call to avoid pulling signature parser)
    let int_class = env
        .find_class("java/lang/Integer")
        .map_err(|e| format!("find_class Integer: {e}"))?;
    let value_of = env
        .get_static_method_id(&int_class, "valueOf", "(I)Ljava/lang/Integer;")
        .map_err(|e| format!("get_static_method_id Integer.valueOf: {e}"))?;
    let status_obj = unsafe {
        env.call_static_method_unchecked(
            &int_class,
            value_of,
            ReturnType::Object,
            &[jvalue { i: resp.status }],
        )
    }
    .map_err(|e| format!("Integer.valueOf: {e}"))?
    .l()
    .map_err(|e| format!("Integer.valueOf result: {e}"))?;
    env.set_object_array_element(&out, 0, status_obj)
        .map_err(|e| format!("set [0]: {e}"))?;

    // [1]: java.lang.String mime type
    let mime_str = env
        .new_string(&resp.mime)
        .map_err(|e| format!("new_string mime: {e}"))?;
    env.set_object_array_element(&out, 1, mime_str)
        .map_err(|e| format!("set [1]: {e}"))?;

    // [2]: java.lang.String encoding ("" for binary)
    let enc_str = env
        .new_string(resp.encoding.as_deref().unwrap_or(""))
        .map_err(|e| format!("new_string encoding: {e}"))?;
    env.set_object_array_element(&out, 2, enc_str)
        .map_err(|e| format!("set [2]: {e}"))?;

    // [3]: String[] alternating header key/value pairs
    let str_class = env
        .find_class("java/lang/String")
        .map_err(|e| format!("find_class String: {e}"))?;
    let header_len = (resp.headers.len() * 2) as jsize;
    let headers_arr = env
        .new_object_array(header_len, str_class, JObject::null())
        .map_err(|e| format!("new_object_array headers: {e}"))?;

    for (idx, (k, v)) in resp.headers.iter().enumerate() {
        let jk = env
            .new_string(k)
            .map_err(|e| format!("new_string header key: {e}"))?;
        let jv = env
            .new_string(v)
            .map_err(|e| format!("new_string header val: {e}"))?;
        let base = (idx * 2) as jsize;
        env.set_object_array_element(&headers_arr, base, jk)
            .map_err(|e| format!("set header key: {e}"))?;
        env.set_object_array_element(&headers_arr, base + 1, jv)
            .map_err(|e| format!("set header val: {e}"))?;
    }
    env.set_object_array_element(&out, 3, headers_arr)
        .map_err(|e| format!("set [3]: {e}"))?;

    // [4]: byte[] body
    let body_arr = env
        .byte_array_from_slice(&resp.body)
        .map_err(|e| format!("byte_array_from_slice: {e}"))?;
    env.set_object_array_element(&out, 4, body_arr)
        .map_err(|e| format!("set [4]: {e}"))?;

    Ok(out.into_raw())
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeInit<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    asset_manager: JObject<'local>,
    files_dir: JString<'local>,
    cache_dir: JString<'local>,
    app_version: JString<'local>,
    device_abi: JString<'local>,
    is_low_ram: jboolean,
) -> jboolean {
    if ENGINE.get().is_some() {
        return JNI_TRUE;
    }

    let result = (|| -> Result<(), String> {
        if asset_manager.is_null() {
            return Err("assetManager must not be null".to_string());
        }
        let files_path = PathBuf::from(jstring_to_string(&mut env, &files_dir)?);
        let cache_path = PathBuf::from(jstring_to_string(&mut env, &cache_dir)?);
        let version = jstring_to_opt_string(&mut env, &app_version)?;
        let abi = jstring_to_opt_string(&mut env, &device_abi)?;

        let global_ref = env
            .new_global_ref(&asset_manager)
            .map_err(|e| format!("new_global_ref(AssetManager): {e}"))?;
        let raw_mgr = unsafe { AAssetManager_fromJava(env.get_raw(), asset_manager.as_raw()) };
        let ndk_assets = unsafe { NdkAssetSource::from_raw(raw_mgr, global_ref) }
            .ok_or_else(|| "AAssetManager_fromJava returned null".to_string())?;

        let state = StateStore::new(&files_path, is_low_ram != 0);
        let updates = UpdateStore::new(&files_path);
        let _ = updates.set_auto_check(state.get().auto_check_updates);

        let engine = Engine {
            assets: ndk_assets,
            cached_csp: OnceLock::new(),
            vault: TokenVault::new(),
            exports: ExportManager::new(&cache_path),
            updates,
            state,
            cache_dir: cache_path,
            app_version: if version.is_empty() {
                env!("CARGO_PKG_VERSION").to_string()
            } else {
                version
            },
            device_abi: abi,
        };

        let _ = ENGINE.set(engine);
        log_info("Folio Rust native core initialized");
        Ok(())
    })();

    match result {
        Ok(()) => JNI_TRUE,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeInit failed: {e}"));
            JNI_FALSE
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeHandleRequest<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    asset_manager: JObject<'local>,
    method: JString<'local>,
    url: JString<'local>,
) -> jobjectArray {
    let result = (|| -> Result<jobjectArray, String> {
        let method_s = jstring_to_string(&mut env, &method)?;
        let url_s = jstring_to_string(&mut env, &url)?;

        let resp = if let Some(engine) = ENGINE.get() {
            handle_request(&engine.assets, &method_s, &url_s, &engine.cached_csp)
        } else {
            // Defensive fallback if invoked before nativeInit: use passed AssetManager directly.
            if asset_manager.is_null() {
                return Err("NativeCore not initialized and assetManager is null".to_string());
            }
            let global_ref = env
                .new_global_ref(&asset_manager)
                .map_err(|e| format!("new_global_ref(AssetManager): {e}"))?;
            let raw_mgr = unsafe { AAssetManager_fromJava(env.get_raw(), asset_manager.as_raw()) };
            let fallback_assets = unsafe { NdkAssetSource::from_raw(raw_mgr, global_ref) }
                .ok_or_else(|| "AAssetManager_fromJava returned null".to_string())?;
            let local_csp = OnceLock::new();
            handle_request(&fallback_assets, &method_s, &url_s, &local_csp)
        };

        response_to_object_array(&mut env, &resp)
    })();

    match result {
        Ok(arr) => arr,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeHandleRequest failed: {e}"));
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeConsumeFileToken<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    token: JString<'local>,
) -> jstring {
    let result = (|| -> Result<Option<String>, String> {
        let engine = get_engine()?;
        let tok = jstring_to_string(&mut env, &token)?;
        let Some(entry) = engine.vault.consume(&tok) else {
            return Ok(None);
        };
        let info = entry.into_consumed_info();
        let json = serde_json::to_string(&info)
            .map_err(|e| format!("failed to serialize ConsumedTokenInfo: {e}"))?;
        Ok(Some(json))
    })();

    match result {
        Ok(Some(json)) => string_to_jstring(&mut env, &json),
        Ok(None) => ptr::null_mut(),
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeConsumeFileToken failed: {e}"));
            ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeIsSupportedFile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_name: JString<'local>,
) -> jboolean {
    match jstring_to_opt_string(&mut env, &file_name) {
        Ok(name) if is_supported_file(&name) => JNI_TRUE,
        Ok(_) => JNI_FALSE,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeIsSupportedFile failed: {e}"));
            JNI_FALSE
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeRegisterFileToken<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_path: JString<'local>,
    display_name: JString<'local>,
    relative_path: JString<'local>,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let engine = get_engine()?;
        let path = jstring_to_string(&mut env, &file_path)?;
        let name = jstring_to_opt_string(&mut env, &display_name)?;
        let rel = jstring_to_opt_string(&mut env, &relative_path)?;
        engine.vault.register(path, name, rel)
    })();

    match result {
        Ok(token) => string_to_jstring(&mut env, &token),
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeRegisterFileToken failed: {e}"));
            // Non-null Kotlin String return type: return "" on failure.
            string_to_jstring(&mut env, "")
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeCleanupTempFiles<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    let Ok(engine) = get_engine() else {
        return;
    };
    let age = STARTUP_CLEANUP_MAX_AGE_SECS;
    let mut removed = engine.exports.cleanup_stale_sessions(age);
    let empty = HashSet::new();
    removed += cleanup_dir_excluding(&engine.cache_dir.join("imports"), age, &empty);
    removed += cleanup_dir_excluding(&engine.cache_dir.join("open"), age, &empty);
    let _ = engine.vault.sweep_expired();
    if removed > 0 {
        log_info(&format!("Cleaned up {removed} stale temp files"));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeExportBegin<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_name: JString<'local>,
    mime_type: JString<'local>,
    total_bytes: jlong,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let engine = get_engine()?;
        let name = jstring_to_string(&mut env, &file_name)?;
        let mime = jstring_to_opt_string(&mut env, &mime_type)?;
        engine.exports.begin(&name, &mime, total_bytes)
    })();

    match result {
        Ok(id) => string_to_jstring(&mut env, &id),
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeExportBegin failed: {e}"));
            // Non-null Kotlin String return type: return "" on failure.
            string_to_jstring(&mut env, "")
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeExportWriteChunk<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    export_id: JString<'local>,
    base64_chunk: JString<'local>,
) -> jboolean {
    let result = (|| -> Result<(), String> {
        let engine = get_engine()?;
        let id = jstring_to_string(&mut env, &export_id)?;
        let chunk = jstring_to_opt_string(&mut env, &base64_chunk)?;
        engine.exports.write_chunk(&id, &chunk)
    })();

    match result {
        Ok(()) => JNI_TRUE,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeExportWriteChunk failed: {e}"));
            JNI_FALSE
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeExportFinish<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    export_id: JString<'local>,
) -> jstring {
    let res = match (|| -> Result<ExportResult, String> {
        let engine = get_engine()?;
        let id = jstring_to_string(&mut env, &export_id)?;
        Ok(engine.exports.finish(&id))
    })() {
        Ok(r) => r,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeExportFinish failed: {e}"));
            ExportResult::err(e)
        }
    };

    let json = serde_json::to_string(&res)
        .unwrap_or_else(|_| r#"{"ok":false,"error":"serialization failed"}"#.to_string());
    string_to_jstring(&mut env, &json)
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeExportAbort<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    export_id: JString<'local>,
) {
    let result = (|| -> Result<(), String> {
        let engine = get_engine()?;
        let id = jstring_to_string(&mut env, &export_id)?;
        let _ = engine.exports.abort(&id);
        Ok(())
    })();

    if let Err(e) = result {
        let _ = env.exception_clear();
        log_error(&format!("nativeExportAbort failed: {e}"));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeCheckUpdateJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    release_json: JString<'local>,
    force: jboolean,
) -> jstring {
    let res = match (|| -> Result<UpdateCheckResult, String> {
        let engine = get_engine()?;
        let raw = jstring_to_string(&mut env, &release_json)?;
        Ok(engine.updates.check_release_json(
            &raw,
            &engine.app_version,
            &engine.device_abi,
            force != 0,
        ))
    })() {
        Ok(r) => r,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeCheckUpdateJson failed: {e}"));
            UpdateCheckResult {
                ok: false,
                update_available: false,
                current_version: String::new(),
                latest_version: String::new(),
                tag_name: String::new(),
                release_url: String::new(),
                apk_url: None,
                apk_name: None,
                apk_size: None,
                release_notes: String::new(),
                dismissed: false,
                error: Some(e),
            }
        }
    };

    let json = serde_json::to_string(&res)
        .unwrap_or_else(|_| r#"{"ok":false,"updateAvailable":false}"#.to_string());
    string_to_jstring(&mut env, &json)
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeShouldAutoCheckUpdate<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jboolean {
    let now_ms = now_epoch_ms();
    match get_engine() {
        Ok(engine) if engine.updates.should_auto_check(now_ms) => JNI_TRUE,
        _ => JNI_FALSE,
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeRecordUpdateCheck<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    let now_ms = now_epoch_ms();
    if let Err(e) = get_engine().and_then(|e| e.updates.record_check(now_ms)) {
        log_error(&format!("nativeRecordUpdateCheck failed: {e}"));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeDismissUpdateVersion<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    version: JString<'local>,
) {
    let result = (|| -> Result<(), String> {
        let engine = get_engine()?;
        let ver = jstring_to_opt_string(&mut env, &version)?;
        engine.updates.dismiss_version(&ver)
    })();

    if let Err(e) = result {
        let _ = env.exception_clear();
        log_error(&format!("nativeDismissUpdateVersion failed: {e}"));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeGetStateJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let json = match get_engine() {
        Ok(engine) => engine.state.get_json(),
        Err(e) => {
            log_error(&format!("nativeGetStateJson failed: {e}"));
            "{}".to_string()
        }
    };
    string_to_jstring(&mut env, &json)
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeUpdateStateJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    patch_json: JString<'local>,
) -> jstring {
    let json = match (|| -> Result<String, String> {
        let engine = get_engine()?;
        let patch = jstring_to_string(&mut env, &patch_json)?;
        let updated = engine.state.merge_patch_json(&patch)?;
        let _ = engine
            .updates
            .set_auto_check(engine.state.get().auto_check_updates);
        Ok(updated)
    })() {
        Ok(j) => j,
        Err(e) => {
            let _ = env.exception_clear();
            log_error(&format!("nativeUpdateStateJson failed: {e}"));
            get_engine()
                .map(|eng| eng.state.get_json())
                .unwrap_or_else(|_| "{}".to_string())
        }
    };
    string_to_jstring(&mut env, &json)
}

#[no_mangle]
pub extern "system" fn Java_io_github_ruirun0916_folio_NativeCore_nativeVersionInfo<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let info = crate::version_info_json();
    string_to_jstring(&mut env, &info)
}
