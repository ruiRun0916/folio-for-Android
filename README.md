# Folio for Android

**Folio for Android** 是开源 3D 实体书架与阅读器 [`proclus381/folio`](https://github.com/proclus381/folio) 的 **Rust 驱动轻量级 Android 移植版**。

支持完全离线阅读 **PDF、EPUB、TXT、Markdown、TEI XML** 等格式，提供逼真 3D 翻页与纸张光影、手写笔/手指批注（钢笔、铅笔、荧光笔、橡皮擦）、内置专业排版引擎（多语言断字、竖排中文、古籍样式）及免服务器公共领域书库。

## 核心特点

- **Rust 原生核心（轻量快速）**：核心运行时采用 Rust (`android/rust/` -> `libfolio_android.so`) 编写，开启 LTO + `opt-level = "z"` + Strip + 16 KB 页对齐，单个 ABI 动态库不足 500 KB；使用 Android 系统硬件加速 WebView，无需打包臃肿的 Electron / Chromium 内核。
- **完整原生体验**：
  - 支持直接从文件管理器或其它应用“打开方式 / 分享”导入 `.pdf` / `.epub` / `.txt` / `.md` / `.xml` / `.zip` 书籍与备份（通过 Rust 单次随机令牌保险库零拷贝流式读取）。
  - 支持“将整个文件夹导入为书架”（Android SAF `ACTION_OPEN_DOCUMENT_TREE`）。
  - 支持通过 Rust 分块流式导出批注 PDF 和全库 ZIP64 备份（低内存占用，不 OOM），支持保存到设备或分享。
  - 支持全面屏沉浸式阅读、安全区自适应、状态栏明暗跟随主题、阅读时屏幕常亮、手写笔压感与倾斜、侧边防误触排除区、物理/手势返回键逐层退出以及退出前 IndexedDB 安全落盘。
  - 低内存设备自动保护，内置 GitHub Releases 新版本检查。
- **自动同步上游更新**：
  - 上游核心前端代码保持零修改，避免合并冲突。
  - 内置 GitHub Actions（`.github/workflows/upstream-sync.yml`）每 6 小时自动检测并同步 `proclus381/folio` 最新提交，校验桥接兼容性，自动编译并发布最新 Android APK。

## 下载安装

前往 [Releases](https://github.com/ruiRun0916/folio-for-Android/releases) 下载对应架构的 APK：

- **现代 64 位 Android 手机/平板（推荐）**：`Folio-*-android-arm64-v8a.apk`
- **旧款 32 位 ARM 设备**：`Folio-*-android-armeabi-v7a.apk`
- **x86_64 模拟器 / Chromebook**：`Folio-*-android-x86_64.apk`
- **通用版（全架构）**：`Folio-*-android-universal.apk`

## 开发与构建

详细架构、本地构建、测试与签名配置请参阅 [`android/README.md`](android/README.md)。

## 许可证

遵循上游项目许可证 **GNU General Public License v3.0 (GPL-3.0)**，详见 [`LICENSE`](LICENSE) 与 [`COPYRIGHT`](COPYRIGHT)。
