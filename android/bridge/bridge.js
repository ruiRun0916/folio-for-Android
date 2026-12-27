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
    'Add a folder':'添加文件夹','A folder, as a shelf':'将文件夹作为书架','Catalogue':'书目','Files':'文件','Group':'分组','Order':'排序',
    'Printed on this page':'本页内容','Arrange the shelf':'整理书架','Board':'板面','Bookshelf':'书架','Go to a page':'跳转页面',
    'Light and room':'光线与房间','Lights':'灯光','Page':'页','Pages and tools':'页面与工具','These words':'这些词','Tool':'工具','Tools':'工具',
    'Wall':'墙面','What was found':'搜索结果','Added':'添加时间','Antique':'古董','Author':'作者','Bamboo paper':'竹纸','Bible':'圣经纸',
    'Black':'黑色','Book wove':'书写纸','Bright':'明亮','BY AUTHOR':'按作者','BY STATUS':'按状态','Candle':'烛光','Cloth':'布面','Coated':'铜版纸',
    'Colour':'颜色','Compartments':'分格','Fireside':'炉火旁','FULL LIBRARY':'全部藏书','Glass':'玻璃','Indigo paper':'靛蓝纸','Label':'标签',
    'Laid':'laid 纸','Leather':'皮革','Letter':'字母','Lettering':'字体','Letter paper':'信纸','Most marked':'标记最多','My order':'我的排序',
    'My shelves':'我的书架','MY SHELVES':'我的书架','Newsprint':'新闻纸','None':'无','Oak':'橡木','Oil lamp':'油灯','Painted':'彩绘','Papyrus':'纸莎草',
    'Parchment':'羊皮纸','Plaster':'灰泥','Progress':'进度','Rainy window':'雨窗','Recently read':'最近阅读','Save':'保存','Size':'大小',
    'Status':'状态','Sunny window':'晴窗','The colour of the book':'书的颜色','Title':'标题'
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
