# HANDOFF（交接说明，给接手开发的 AI）

目标：把 proclus381/folio（纯 Web 3D 书架阅读器）移植到 Android，用 Rust，轻量快速；传 GitHub；上游更新时自动同步。
仓库：ruiRun0916/folio-for-Android（fork 自 proclus381/folio，上游 HEAD 2b6d15f，v1.0.2，GPL-3.0）。

## 架构（已定）
上游根目录前端**不改**。Android = 系统 WebView + Rust 核心(.so) + 桥接 JS。
- 固定 HTTPS 源 `https://appassets.androidplatform.net/?dev`（?dev 让 sw.js 不注册；Rust 也对 /sw.js 返回自注销 SW）。
- Rust(`android/rust`, JNI 类 `io.github.ruirun0916.folio.NativeCore`)：NDK AAssetManager 读 `web/` 资源、路径穿越防护、MIME、按 index.html 内联脚本算 SHA-256 CSP、向 index.html 注入 `/.android/early.js` 与 `/.android/bridge.js`、一次性 token 保险库 `/.open/<token>`、分块流式导出、semver/GitHub release 更新判断、state.json。
- Kotlin 壳(`android/app`)：MainActivity、WebViewClient(拦截请求调 Rust)、WebChromeClient(文件选择)、FileStaging(SAF/ACTION_VIEW/SEND 拷到 cache)、AndroidBridge(@JavascriptInterface window.FolioAndroid)、UpdateChecker。
- 桥接 JS(`android/bridge/early.js, bridge.js`)：window.__folioAndroid.{takeFiles,takeFolder,handleBack,putAway,applyInsets,showToast,showUpdateToast}，覆盖 folio.pickFolder/giveFile，低内存限 hardwareConcurrency，persisted()=true。
- Gradle 构建时把仓库根 web 文件复制到 `app/build/generated/folioAssets/web/`（不入库），并调用 `android/scripts/build-rust.sh` 交叉编译。
- CI：`.github/workflows/android.yml`（构建/测试/发布 APK）、`upstream-sync.yml`（每6h合并 upstream/main→verify-compat→更新 android/UPSTREAM.json→触发构建发布）。脚本 `android/scripts/sync-upstream.py`。

## 进度
已写出（文件均存在，**均未经完整验证**）：
- android/rust 全部模块 + tests/integration_tests.rs + bin/folio-test-server.rs（Rust 子代理因额度耗尽中断，**不确定是否完成/能编译**）
- android/app 全部 Kotlin/资源/图标/manifest/单测，gradle 配置、wrapper(8.11.1)、build-rust.sh（Gradle 子代理中断，**未确认 assemble 是否通过**）
- android/bridge/*.js、android/test/{bridge.test.mjs,driver.mjs,server.mjs}（桥接子代理中断，**测试未确认通过**）
- sync-upstream.py（verify-compat 已本地通过）、两个 workflow、README.md、android/README.md、UPSTREAM.json
环境(原 VM)已装：rust android targets、NDK 27.3.13750724、SDK 35、JDK21。

## 下一步（按顺序，尽量省额度）
1. `cd android/rust && cargo test && cargo clippy --all-targets`，修错。
2. `android/scripts/build-rust.sh release`（需 ANDROID_NDK_HOME，ABI: arm64-v8a,armeabi-v7a,x86_64），确认 JNI 函数名/签名与 `NativeCore.kt` 完全一致（nativeHandleRequest 返回 Object[5]）。
3. `cd android && ./gradlew testDebugUnitTest assembleDebug`，修错；再 assembleRelease -PfolioSplitAbis=true。
4. `node --test android/test/bridge.test.mjs`（需 playwright-core/chromium）。
5. 检查 workflow YAML（android.yml 里 `if: ${{ secrets... }}` 不能直接用于 step if，需改用 env 判断）；确认 gradlew 可执行。
6. git add/commit/push 到 main（不要提交 target/、.gradle/、build/；android/.gitignore 已配置）。
7. 在 GitHub 触发 Android 工作流发布首个 release（tag `android-v1.0.2`）。上游同步由 cron 自动做。
8. 真机/模拟器冒烟：打开 PDF、翻页、返回键、导出备份。
