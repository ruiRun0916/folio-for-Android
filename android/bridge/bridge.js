// Folio for Android — main runtime bridge (loaded via <script defer> before </body>).
// Bridges Android native WebView shell (window.FolioAndroid) <-> upstream Folio (window.folio)
// without modifying any upstream Folio files.
(() => {
  'use strict';

  const STYLE_ID = 'folio-android-style';
  const EXPORT_CHUNK_BYTES = 524288; // 512 KB slices
  const B64_BLOCK_BYTES = 16384; // 16 KB sub-blocks to avoid call-stack overflow
  const FOLDER_FETCH_CONCURRENCY = 4;
  const CATALOGUE_FORGET_DELAY_MS = 10000;
  const SAVE_TIMEOUT_MS = 2500;

  const ANDROID_CSS = `
#stage,
button,
a {
  -webkit-tap-highlight-color: transparent;
  -webkit-touch-callout: none;
}
@media (max-width: 640px) {
  #tray {
    left: max(8px, var(--l));
    right: max(8px, var(--r));
  }
  #toast {
    max-width: min(560px, calc(100vw - 40px - var(--l) - var(--r)));
  }
}
@media (max-width: 380px) {
  #bar {
    padding-left: calc(var(--l) + 6px);
    padding-right: calc(var(--r) + 6px);
  }
  #bar .ib {
    min-width: 38px;
    height: 42px;
  }
  #bar .ib svg {
    width: 22px;
    height: 22px;
  }
  #bar #light-time {
    font-size: 13px;
    padding: 0 8px 0 0;
  }
}
`;

  function getNative() {
    return window.FolioAndroid || null;
  }

  function injectAndroidStyle() {
    try {
      if (document.getElementById(STYLE_ID)) return;
      const style = document.createElement('style');
      style.id = STYLE_ID;
      style.textContent = ANDROID_CSS;
      (document.head || document.documentElement).appendChild(style);
    } catch (err) {
      console.warn('[FolioAndroid] style injection failed:', err);
    }
  }

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  async function waitForFolio() {
    while (!window.folio) await sleep(20);
    return window.folio;
  }

  async function waitForReady() {
    while (!(window.folio && window.folio.lastRenderT)) await sleep(50);
    return window.folio;
  }

  function parseJsonList(input) {
    if (Array.isArray(input)) return input;
    if (typeof input !== 'string' || !input.trim()) return [];
    const parsed = JSON.parse(input);
    return Array.isArray(parsed) ? parsed : [];
  }

  async function fetchFilesBounded(items, concurrency = FOLDER_FETCH_CONCURRENCY) {
    const out = new Array(items.length);
    let cursor = 0;
    const workerCount = Math.min(Math.max(1, concurrency), items.length);
    const worker = async () => {
      while (cursor < items.length) {
        const idx = cursor++;
        const item = items[idx];
        if (!item || !item.url) continue;
        try {
          const resp = await fetch(item.url);
          if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
          const blob = await resp.blob();
          const name = String(item.name || 'book');
          const file = new File([blob], name);
          out[idx] = { file, item };
        } catch (err) {
          console.error('[FolioAndroid] fetch failed for', item.name || item.url, err);
          out[idx] = { error: err, item };
        }
      }
    };
    await Promise.all(Array.from({ length: workerCount }, worker));
    return out;
  }

  function uint8ToBase64(bytes) {
    let binary = '';
    for (let i = 0; i < bytes.length; i += B64_BLOCK_BYTES) {
      const end = Math.min(i + B64_BLOCK_BYTES, bytes.length);
      binary += String.fromCharCode.apply(null, bytes.subarray(i, end));
    }
    return btoa(binary);
  }

  function inferMimeType(name) {
    const lower = String(name || '').toLowerCase();
    if (lower.endsWith('.pdf')) return 'application/pdf';
    if (lower.endsWith('.zip')) return 'application/zip';
    if (lower.endsWith('.epub')) return 'application/epub+zip';
    if (lower.endsWith('.txt') || lower.endsWith('.md')) return 'text/plain';
    if (lower.endsWith('.xml')) return 'application/xml';
    return 'application/octet-stream';
  }

  // ------------------------------------------------------------------ window.__folioAndroid API

  async function takeFiles(listJson) {
    try {
      const list = parseJsonList(listJson);
      if (!list.length) return;
      const folio = await waitForReady();
      const fetched = await fetchFilesBounded(list, FOLDER_FETCH_CONCURRENCY);
      const files = fetched.filter((r) => r && r.file).map((r) => r.file);
      if (!files.length) {
        folio.ui?.toast?.('Could not open file', 4000);
        return;
      }
      if (files.length > 1) {
        await folio.addFiles(files);
        return;
      }
      if (/\.zip$/i.test(files[0].name)) {
        await folio.bringBack(files[0]);
        return;
      }
      // Exact parity with desktop/main.cjs:takeIn for single file imports.
      let res = null;
      await folio.queueImport(1, async () => {
        const shelfId =
          folio.shelf && folio.shelf.mode === 'case' && folio.shelf.row
            ? folio.shelf.row.shelfId
            : null;
        res = await folio.takeFiles(files, shelfId);
      });
      const meta = res && (res.added[0] || (res.known[0] && res.known[0].meta));
      if (meta) folio.openBookById(meta.id);
    } catch (err) {
      console.error('[FolioAndroid] takeFiles failed:', err);
      window.folio?.ui?.toast?.('Could not open file', 4000);
    }
  }

  async function takeFolder(listJson) {
    try {
      const list = parseJsonList(listJson);
      if (!list.length) return;
      const folio = await waitForReady();
      const fetched = await fetchFilesBounded(list, FOLDER_FETCH_CONCURRENCY);
      const files = [];
      const relMap = new Map();
      for (const entry of fetched) {
        if (!entry || !entry.file) continue;
        const rel = String(entry.item.relativePath || entry.item.name || entry.file.name).replace(
          /\\/g,
          '/',
        );
        files.push(entry.file);
        relMap.set(entry.file, rel);
      }
      if (!files.length) {
        folio.ui?.toast?.('No books in that folder', 3000);
        return;
      }
      await folio.addFolder(files, (f) => relMap.get(f));
    } catch (err) {
      console.error('[FolioAndroid] takeFolder failed:', err);
      window.folio?.ui?.toast?.('Could not open folder', 4000);
    }
  }

  function handleBack() {
    const f = window.folio;
    if (!f) return false;
    try {
      if (f.ui && typeof f.ui.escape === 'function' && f.ui.escape()) return true;
      if (f.peek) {
        f.clearPeek();
        return true;
      }
      if (f.reader && f.reader.isOpen) {
        if (f.magnifier && f.magnifier.enabled) {
          f.toggleMagnifier();
          return true;
        }
        if (f.reader.tool) {
          f.reader.setTool(f.reader.tool);
          return true;
        }
        if (f.reader.picked) {
          f.reader.dropPicked();
          return true;
        }
        if (f.reader.search) {
          f.reader.endSearch();
          return true;
        }
        if (f.reader.zoomed) {
          f.reader.home();
          return true;
        }
        if (f.reader.phase !== 'closing') f.reader.close();
        return true;
      }
    } catch (err) {
      console.error('[FolioAndroid] handleBack failed:', err);
    }
    return false;
  }

  async function putAway(seqId) {
    let completed = false;
    const notifyDone = () => {
      if (completed) return;
      completed = true;
      try {
        getNative()?.onSaveComplete?.(seqId);
      } catch (err) {
        console.error('[FolioAndroid] onSaveComplete failed:', err);
      }
    };
    const safetyTimer = setTimeout(notifyDone, SAVE_TIMEOUT_MS);
    try {
      if (window.folio && window.folio.reader && typeof window.folio.saveNow === 'function') {
        window.folio.saveNow();
      }
      const drain = import('/js/store.js').then((s) =>
        Promise.all([s.listBooks(), s.countMarks()]),
      );
      await Promise.race([drain, sleep(SAVE_TIMEOUT_MS)]);
    } catch (err) {
      console.error('[FolioAndroid] putAway failed:', err);
    } finally {
      clearTimeout(safetyTimer);
      notifyDone();
    }
  }

  function applyInsets(topDp, bottomDp, leftDp, rightDp) {
    injectAndroidStyle();
    try {
      const px = (v) => `${Math.max(0, Math.round(Number.isFinite(+v) ? +v : 0))}px`;
      const root = document.documentElement.style;
      root.setProperty('--t', px(topDp));
      root.setProperty('--b', px(bottomDp));
      root.setProperty('--l', px(leftDp));
      root.setProperty('--r', px(rightDp));
      if (window.folio && window.folio.renderer && typeof window.folio.resize === 'function') {
        window.folio.resize();
      }
    } catch (err) {
      console.warn('[FolioAndroid] applyInsets failed:', err);
    }
  }

  function showToast(message, durationMs) {
    const ms = durationMs ?? 4000;
    const msg = String(message ?? '');
    const ui = window.folio && window.folio.ui;
    if (ui && typeof ui.toast === 'function') {
      try {
        ui.toast(msg, ms);
      } catch (err) {
        console.warn('[FolioAndroid] showToast failed:', err);
      }
      return;
    }
    waitForReady()
      .then((f) => f.ui?.toast?.(msg, ms))
      .catch(() => {});
  }

  function showUpdateToast(version, releaseUrl) {
    const ver = String(version || '').trim();
    const url = String(releaseUrl || '').trim();
    const msg = ver ? `Folio ${ver} is available` : 'A Folio update is available';

    const show = (folio) => {
      const ui = folio && folio.ui;
      const toastEl = document.getElementById('toast');
      if (!ui || typeof ui.toast !== 'function' || !toastEl) return;

      const durationMs = 12000;
      ui.toast(msg, durationMs);

      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'btn';
      btn.textContent = 'View';
      toastEl.append(btn);
      toastEl.classList.add('offer');

      const openRelease = () => {
        if (!/^https?:\/\//i.test(url)) return;
        try {
          const native = getNative();
          if (native && typeof native.openExternalUrl === 'function') {
            native.openExternalUrl(url);
          } else {
            window.open(url, '_blank', 'noopener');
          }
        } catch (err) {
          console.error('[FolioAndroid] openExternalUrl failed:', err);
        }
      };

      const onToastTap = (e) => {
        if (e.target === btn || btn.contains(e.target)) return;
        ui.taken && ui.taken(true);
      };

      ui.taken = (accepted) => {
        ui.taken = null;
        toastEl.removeEventListener('click', onToastTap);
        btn.remove();
        toastEl.classList.remove('offer');
        if (!accepted) return;
        ui.hideToast();
        openRelease();
      };

      btn.addEventListener('click', (e) => {
        e.stopPropagation();
        ui.taken && ui.taken(true);
      });
      toastEl.addEventListener('click', onToastTap);

      clearTimeout(ui.toastT);
      ui.toastT = setTimeout(() => ui.hideToast(), durationMs);
    };

    if (window.folio && window.folio.ui) {
      show(window.folio);
    } else {
      waitForReady()
        .then(show)
        .catch(() => {});
    }
  }

  window.__folioAndroid = {
    takeFiles,
    takeFolder,
    handleBack,
    putAway,
    applyInsets,
    showToast,
    showUpdateToast,
  };

  // ------------------------------------------------------------------ DOM observers & interceptors

  injectAndroidStyle();

  // Route external links via Android native browser instead of WebView navigation.
  document.addEventListener(
    'click',
    (e) => {
      const native = getNative();
      if (!native || typeof native.openExternalUrl !== 'function') return;
      const link = e.target && e.target.closest ? e.target.closest('a[href]') : null;
      if (!link) return;
      const rawHref = link.getAttribute('href') || '';
      if (!/^https?:\/\//i.test(rawHref)) return;
      let resolved;
      try {
        resolved = new URL(link.href, location.href);
      } catch {
        return;
      }
      if (link.target === '_blank' || resolved.origin !== location.origin) {
        e.preventDefault();
        e.stopPropagation();
        try {
          native.openExternalUrl(resolved.href);
        } catch (err) {
          console.error('[FolioAndroid] openExternalUrl failed:', err);
        }
      }
    },
    true,
  );

  // Observe mode, chrome visibility, theme, night mode, and theme-color meta tag.
  let lastModeKey = null;
  let modeFramePending = false;

  function flushModeChanged(force = false) {
    modeFramePending = false;
    const native = getNative();
    if (!native || typeof native.onModeChanged !== 'function') return;
    const body = document.body;
    if (!body) return;
    const mode = body.dataset.mode || 'shelf';
    const chromeHidden = body.dataset.chrome === 'hidden';
    const metaTheme = document.querySelector('meta[name="theme-color"]');
    const themeColor = (metaTheme && metaTheme.getAttribute('content')) || '#e6e3db';
    const theme = body.dataset.theme || 'light';
    const isNight = body.hasAttribute('data-night') || theme === 'dark' || theme === 'color';
    const key = `${mode}|${chromeHidden ? 1 : 0}|${themeColor}|${isNight ? 1 : 0}`;
    if (!force && key === lastModeKey) return;
    lastModeKey = key;
    try {
      native.onModeChanged(mode, chromeHidden, themeColor, isNight);
    } catch (err) {
      console.error('[FolioAndroid] onModeChanged failed:', err);
    }
  }

  function scheduleModeChanged() {
    if (modeFramePending) return;
    modeFramePending = true;
    if (document.hidden || typeof requestAnimationFrame !== 'function') {
      setTimeout(() => flushModeChanged(false), 0);
    } else {
      requestAnimationFrame(() => flushModeChanged(false));
    }
  }

  try {
    const modeObserver = new MutationObserver(scheduleModeChanged);
    if (document.body) {
      modeObserver.observe(document.body, {
        attributes: true,
        attributeFilter: ['data-mode', 'data-chrome', 'data-theme', 'data-night'],
      });
    }
    const metaTheme = document.querySelector('meta[name="theme-color"]');
    if (metaTheme) {
      modeObserver.observe(metaTheme, {
        attributes: true,
        attributeFilter: ['content'],
      });
    }
  } catch (err) {
    console.warn('[FolioAndroid] mode observer setup failed:', err);
  }

  // ------------------------------------------------------------------ Folio instance hooks

  function attachFolioHooks(folio) {
    const native = getNative();

    // Hook folder picker -> Android SAF ACTION_OPEN_DOCUMENT_TREE.
    if (native && typeof native.pickFolder === 'function') {
      folio.pickFolder = () => {
        try {
          getNative()?.pickFolder?.();
        } catch (err) {
          console.error('[FolioAndroid] pickFolder failed:', err);
        }
      };
    }

    // Hook file export (annotated PDF & library backup ZIP) -> chunked base64 stream.
    if (native && typeof native.exportBegin === 'function') {
      folio.giveFile = async (file, title) => {
        const n = getNative();
        if (!n || typeof n.exportBegin !== 'function') return false;
        const fileName = String((file && file.name) || (title ? `${title}.pdf` : 'export.bin'));
        const mimeType = (file && file.type) || inferMimeType(fileName);
        const totalBytes = Number(file && file.size) || 0;
        let exportId = null;
        try {
          exportId = n.exportBegin(fileName, mimeType, totalBytes);
          if (!exportId) throw new Error('Could not start export');
          for (let offset = 0; offset < totalBytes; offset += EXPORT_CHUNK_BYTES) {
            const slice = file.slice(offset, Math.min(offset + EXPORT_CHUNK_BYTES, totalBytes));
            const buf = await slice.arrayBuffer();
            const b64 = uint8ToBase64(new Uint8Array(buf));
            if (!n.exportChunk(exportId, b64)) {
              throw new Error('Could not write export chunk');
            }
          }
          const ok = n.exportFinish(exportId, String(title || fileName));
          if (!ok) {
            try {
              n.exportAbort?.(exportId);
            } catch {}
            folio.ui?.toast?.('Export failed', 4000);
            return false;
          }
          exportId = null;
          return true;
        } catch (err) {
          if (exportId) {
            try {
              n.exportAbort?.(exportId);
            } catch {}
          }
          console.error('[FolioAndroid] giveFile export failed:', err);
          folio.ui?.toast?.('Export failed: ' + (err && err.message ? err.message : err), 5000);
          return false;
        }
      };
    }

    // Catalogue RAM cleanup: free the catalogue search worker ~10s after leaving catalogue mode.
    try {
      const panel = document.getElementById('panel');
      const panelName = document.getElementById('panel-name');
      let wasCatalogue = false;
      let forgetTimer = null;

      const checkCatalogue = () => {
        const inCatalogue = Boolean(
          folio.ui && folio.ui.panelMode === 'catalogue' && panel && !panel.hidden,
        );
        if (inCatalogue) {
          wasCatalogue = true;
          if (forgetTimer) {
            clearTimeout(forgetTimer);
            forgetTimer = null;
          }
        } else if (wasCatalogue) {
          wasCatalogue = false;
          if (forgetTimer) clearTimeout(forgetTimer);
          forgetTimer = setTimeout(() => {
            forgetTimer = null;
            if (folio.ui && folio.ui.panelMode === 'catalogue' && panel && !panel.hidden) return;
            import('/js/catalogue.js')
              .then((mod) => mod && typeof mod.forget === 'function' && mod.forget())
              .catch(() => {});
          }, CATALOGUE_FORGET_DELAY_MS);
        }
      };

      const catObserver = new MutationObserver(checkCatalogue);
      if (panel) {
        catObserver.observe(panel, { attributes: true, attributeFilter: ['hidden'] });
      }
      if (panelName) {
        catObserver.observe(panelName, { childList: true, characterData: true, subtree: true });
      }
      checkCatalogue();
    } catch (err) {
      console.warn('[FolioAndroid] catalogue cleanup observer failed:', err);
    }

    flushModeChanged(true);
  }

  // High-DPI text sharpness on Android screens.
  // Upstream (js/main.js) caps WebGL pixelRatio at 2, which is fine on Retina Macs (DPR 2) and iPads,
  // but Android phones commonly run at DPR 2.75–3.5. At pixelRatio 2 on a 3x screen the compositor
  // upscales the whole 3D page ~1.5x, blurring every letter on both PDFs and typeset Markdown. It also
  // shrinks computeTexHeight()'s onScreen estimate toward its 1600px floor and delays closeup.js. Here
  // we let pixelRatio follow devicePixelRatio up to 3, bounded by a backbuffer dot budget so MSAA
  // framebuffers stay modest on large tablets; low-RAM devices keep upstream's cap of 2.
  const SHARP_MAX_BACKBUFFER_DOTS = 4.2e6;

  function installSharpRenderer(folio) {
    let lowRam = false;
    try {
      const native = getNative();
      if (native && typeof native.isLowRam === 'function') {
        lowRam = Boolean(native.isLowRam());
      } else if (Number(navigator.deviceMemory) > 0 && Number(navigator.deviceMemory) <= 3) {
        lowRam = true;
      }
    } catch {}

    const desiredRatio = () => {
      const dpr = window.devicePixelRatio || 1;
      if (lowRam) return Math.min(dpr, 2);
      const w = folio.w || folio.width || window.innerWidth || 1;
      const h = folio.h || folio.height || window.innerHeight || 1;
      const areaCap = Math.sqrt(SHARP_MAX_BACKBUFFER_DOTS / Math.max(1, w * h));
      return Math.max(1, Math.min(dpr, 3, areaCap));
    };

    let patched = null;
    const patchRenderer = () => {
      const renderer = folio.renderer;
      if (!renderer || renderer === patched) return;
      patched = renderer;
      const origSet = renderer.setPixelRatio.bind(renderer);
      renderer.setPixelRatio = () => origSet(desiredRatio());
      origSet(desiredRatio());
    };

    patchRenderer();
    if (!folio.renderer && typeof folio.initRenderer === 'function') {
      const origInitRenderer = folio.initRenderer;
      folio.initRenderer = function (...args) {
        const out = origInitRenderer.apply(this, args);
        patchRenderer();
        return out;
      };
    }
  }

  // Bootstrap lifecycle: attach hooks as soon as window.folio appears, then call onReady once rendered.
  let readyNotified = false;
  (async () => {
    try {
      const folio = await waitForFolio();
      installSharpRenderer(folio);
      attachFolioHooks(folio);
      await waitForReady();
      flushModeChanged(false);
      if (!readyNotified) {
        readyNotified = true;
        try {
          getNative()?.onReady?.();
        } catch (err) {
          console.error('[FolioAndroid] onReady failed:', err);
        }
      }
    } catch (err) {
      console.error('[FolioAndroid] bootstrap failed:', err);
    }
  })();
})();
;(function () {
  'use strict';
  var lang = (navigator.language || '').toLowerCase();
  if (lang.indexOf('zh') !== 0) return;
  var D = {
    // 顶部栏与常用
    'Add a folder':'添加文件夹','A folder, as a shelf':'将文件夹作为书架','All books':'全部书籍','Arrange the shelf':'整理书架',
    'Author':'作者','Added':'添加时间','Backup':'备份','Bin':'回收站','Board':'板面','Bookshelf':'书架','Bring back':'恢复',
    'Catalogue':'书目','Clear':'清除','Close':'关闭','Colour':'颜色','Contents':'目录','Contents and marks':'目录与标记',
    'Contents and notes':'目录与笔记','Copied':'已复制','Copy the highlighted words':'复制高亮文字','Could not copy':'无法复制',
    'Details':'详情','Files':'文件','Front cover':'封面','Go to a page':'跳转页面','Group':'分组','Keep it':'保留',
    'Keep them':'保留它们','Leave it as it is':'保持原样','Leave them':'暂不处理','Library':'书库','Minutes':'分钟',
    'Most marked':'标记最多','My order':'我的排序','My shelves':'我的书架','MY SHELVES':'我的书架','BY AUTHOR':'按作者',
    'BY STATUS':'按状态','FULL LIBRARY':'全部藏书','New books':'新书','New books too':'新书也如此','No connection':'无网络连接',
    'None':'无','Nothing found':'未找到结果','Open':'打开','Open the book':'打开此书','Order':'排序','Page':'页',
    'Pages':'页面','Pages and tools':'页面与工具','Printed on this page':'本页内容','Progress':'进度','Recently read':'最近阅读',
    'Save':'保存','Search':'搜索','Search free libraries':'搜索免费书库','Search in this book':'在书中搜索','Search your books':'搜索你的书籍',
    'Settings':'设置','Shelf':'书架','Side':'方向','Size':'大小','Status':'状态','Storage':'存储空间','Style':'样式',
    'The end':'封底','These words':'这些词','Title':'标题','Tool':'工具','Tools':'工具','What was found':'搜索结果',
    'Zoom':'缩放','How to':'使用指南',
    // 设置与回收站、书架
    'About this book':'关于本书','A picture of your own':'自定义封面图片','A section':'分组','A section\'s name':'分组名称',
    'Add Folio to the Home Screen to keep your books safe.':'将 Folio 添加到主屏幕以妥善保存书籍。',
    'Age':'陈旧度','Bind all books like this':'所有书籍都用此装帧','Binding for new books':'新书默认装帧',
    'Books wear as you read them':'随阅读产生做旧痕迹','Bound in':'装帧材质','Bring a backup back':'还原备份',
    'Delete the ticked books':'删除已选书籍','Delete them':'删除它们','Delete them for good':'永久删除',
    'Export the PDF with its marks':'导出带标注的 PDF','Its name':'名称','Its own colour':'书籍原色','Its own cover':'书籍原封面',
    'Like the others':'与其他书一致','Make the shelf':'创建书架','Name of a new shelf':'新书架名称','Name of the new shelf':'新书架名称',
    'New shelf':'新建书架','New shelf …':'新建书架…','No section':'无分组','On no shelf':'未放入书架','Onto a shelf':'放入书架',
    'Put the ticked books on a shelf':'将已选书籍放入书架','Remove the book':'移除书籍','Remove it, with its marks':'移除本书及其标注',
    'Remove the shelf':'移除书架','Remove the shelf; its books stay':'移除书架（书籍保留）','Removed books':'已移除的书籍',
    'Right to left':'从右向左','Save everything in one file':'将全部内容保存为一个文件','Section':'分组','Sections':'分组',
    'Shade':'色调','Sheen':'光泽','Stamped':'压印','The book is read from right to left':'本书从右向左阅读',
    'The book itself':'书籍本身','The other side’s print shows through more strongly':'背面文字透印更明显',
    'The shelf':'书架','The shelf\'s name':'书架名称','Tick all':'全选','Tick several':'多选','Tooth':'纸面纹理',
    'Wear':'磨损','Wears as you read':'阅读做旧','Weight':'厚重感','Strong shine-through':'强透印',
    // 使用指南（手势与快捷键）
    'Swipe, tap a side, or take the page by a corner':'滑动、点击侧边，或拖动书页一角翻页',
    'Tap the middle to show or hide the buttons':'点击中间显示或隐藏按钮',
    'Pinch, or tap the text twice':'双指捏合，或双击文字缩放',
    'Hold a word to copy, mark or look it up; draw on for more':'长按文字可复制、标注或查词；继续拖动可选择更多',
    'Touch a page in the air and it stops':'轻触翻动中的书页可使其停下',
    'Tap a flag, then once more to go there':'点击书签，再点一次跳转到该页',
    'Hold a tool for its colours and more':'长按工具可切换颜色等选项',
    'Hold a book to move it along the shelf':'长按书籍可在书架上移动位置',
    'Pen in hand, tap the paper and type':'选中钢笔后，轻点纸面即可打字做笔记',
    'Your handwriting moves along with its lines':'手写笔记会随正文行位置移动',
    'Page, or book':'翻页或切换书籍',
    'Highlighter, pen, pencil, eraser':'荧光笔、钢笔、铅笔、橡皮',
    'Bookmark':'书签','Light and room':'光线与房间','Reading glass':'放大镜','Back to where you were':'返回刚才位置',
    // 书签与笔记
    'A note on the page':'页面笔记','No bookmarks or marks yet':'暂无书签或标注','The bookmark':'书签',
    'The bookmark\'s name':'书签名称','The ones before':'历史位置','Your notes':'你的笔记',
    // 笔具与标注
    'Chisel tip':'斜头','Eraser':'橡皮','Highlighter':'荧光笔','How much it follows your pressure':'压感灵敏度',
    'Keep to the lines of text':'贴合文字行','Lead':'笔芯','Pen':'钢笔','Pencil':'铅笔','Round tip':'圆头',
    'Steadiness':'防抖稳手','Strength':'浓度','Thickness':'粗细','Tip':'笔尖',
    // 灯光与房间
    'Bright':'明亮','Brightness':'亮度','Candle':'烛光','Daylight':'日光','Dimmer':'调光','Fire':'炉火',
    'Fireside':'炉火旁','Five more minutes':'再读五分钟','Flames':'火焰','Flicker':'闪烁','Follow the clock':'跟随时间',
    'Lights':'灯光','Oil lamp':'油灯','On the left':'在左侧','On the right':'在右侧','Plaster':'灰泥','Rain':'雨声',
    'Rainy window':'雨窗','Breeze':'微风','Sun':'阳光','Sunny window':'晴窗','Time of day':'时间','Wall':'墙面',
    'Warmth':'色温','Wick':'灯芯','Glass':'玻璃','Black':'黑色','Oak':'橡木','Painted':'彩绘','Compartments':'分格',
    'The colour of the book':'书的颜色',
    // 排版、纸张与装帧
    'Antique':'古董','As it came':'保持原样','Bamboo paper':'竹纸','Bible':'圣经纸','Book wove':'书写纸','Classic':'经典',
    'Cloth':'布面','Coated':'铜版纸','Critical':'校勘体','Curiosities':'珍奇体','Divide words':'自动断字',
    'Easier to read':'易读模式','Essay':'散文','Even right edge':'两端对齐','Fine press':'精印','Go ahead':'继续',
    'Indigo paper':'靛蓝纸','It could not be set like this':'无法按此样式排版','Label':'标签','Laid':'帘纹纸',
    'Leather':'皮革','Letter':'字母','Lettering':'字体','Letter paper':'信纸','Margins':'页边距','Modern':'现代',
    'Newsprint':'新闻纸','Notes at the end':'尾注','Novel':'小说','Paper':'纸张','Papyrus':'纸莎草','Parchment':'羊皮纸',
    'Set new books like this':'新书默认使用此样式','Space between lines':'行距','Space between paragraphs':'段距',
    'The style as it came':'保持原样式','Title on every page':'每页显示书名','Type':'排版','Typeface':'字体',
    // 书目与筛选
    'Ancient Greek':'古希腊语','Fetch it':'下载','Fetching it':'下载中','Language':'语言','On the shelf':'已在书架',
    'Filters':'筛选','Subject':'主题','Period':'时期','Latin':'拉丁语',
    'This scan has pictures of its pages, but no words to search.':'该扫描件仅含页面图像，无法搜索文字。',
    // v1.0.4 词典
    'Dictionaries':'词典','Dictionary':'词典','All dictionaries':'全部词典','Another dictionary':'其他词典',
    'Look it up':'查词','Look up a word':'查词','Look words up in this one':'默认用此词典查词',
    'No dictionary for this script':'暂无适用于该文字的词典','Search in this dictionary':'在此词典中搜索',
    // 工具栏、翻页与高亮操作
    'Add books':'添加书籍','Another colour':'换一种颜色','Back':'返回','Back to the shelf':'返回书架',
    'Copy':'复制','Dark pages':'深色纸页','Desktop app':'桌面版应用','Download the desktop app':'下载桌面版应用',
    'End the search':'结束搜索','Find in this book':'在书中查找','Next page':'下一页','No tool':'无工具',
    'Previous page':'上一页','Redo':'重做','Remove the highlight':'删除高亮','The next one':'下一个',
    'The one before':'上一个','Undo':'撤销',
    // v1.0.5 / v1.1.0 书柜、桌面、分类与整理
    'All of it':'全部','Bookcase':'书柜','Folders':'文件夹','New':'新书','No.':'编号',
    'On its way':'下载中','Series':'丛书','Stop':'停止','Table':'桌面','Where you are':'当前位置',
    'Wrapped, on the shelf':'已放在书架上（待装帧）','Its number in the series':'丛书序号',
    'Keep it like this, as your own shelves':'保留当前分组，作为我的书架',
    'Hold a book, a folder’s card or a box, and carry it to its place':'长按书籍、文件夹卡片或纸箱，拖动到目标位置',
    'Hold a card, or the bare wood, and let go to write on it':'长按卡片或空木板，松手即可填写名称',
    'In the bookcase, tap with two fingers to undo':'在书柜中双指轻点即可撤销',
    'ADDED':'按添加时间','AUTHOR':'按作者','COLOUR':'按颜色','MARKED':'按标记数','MY ORDER':'我的排序',
    'PROGRESS':'按进度','RECENT':'按最近阅读','SIZE':'按大小','TITLE':'按标题',
    'BY PERIOD':'按时期','BY SERIES':'按丛书','BY SUBJECT':'按主题'
  };
  var A = ['aria-label', 'title', 'placeholder'];
  function tr(s) {
    var t = s.trim();
    if (!t || !Object.prototype.hasOwnProperty.call(D, t) || D[t] === t) return null;
    return s.replace(t, D[t]);
  }
  function node(n) {
    if (n.nodeType === 3) {
      var r = tr(n.nodeValue); if (r !== null && r !== n.nodeValue) n.nodeValue = r;
    } else if (n.nodeType === 1) {
      var tag = n.tagName; if (tag === 'SCRIPT' || tag === 'STYLE') return;
      for (var i = 0; i < A.length; i++) {
        var v = n.getAttribute(A[i]);
        if (v) { var x = tr(v); if (x !== null && x !== v) n.setAttribute(A[i], x); }
      }
      for (var c = n.firstChild; c; c = c.nextSibling) node(c);
    }
  }
  function start() {
    document.documentElement.lang = 'zh-CN';
    node(document.documentElement);
    new MutationObserver(function (ms) {
      for (var i = 0; i < ms.length; i++) {
        var m = ms[i];
        if (m.type === 'childList') for (var j = 0; j < m.addedNodes.length; j++) node(m.addedNodes[j]);
        else if (m.type === 'characterData') node(m.target);
        else if (m.type === 'attributes') node(m.target);
      }
    }).observe(document.documentElement, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: A });
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
})();
