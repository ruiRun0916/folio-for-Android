// Folio for Android — early runtime bridge (loaded synchronously before js/main.js).
// Keeps upstream Folio completely untouched while adapting WebView platform signals.
(() => {
  'use strict';

  const native = window.FolioAndroid;
  if (!native) return;

  // Read platform metadata once if available.
  let platformInfo = null;
  try {
    if (typeof native.getPlatformInfo === 'function') {
      const raw = native.getPlatformInfo();
      platformInfo = typeof raw === 'string' ? JSON.parse(raw) : raw;
    }
  } catch (err) {
    console.warn('[FolioAndroid] getPlatformInfo failed:', err);
  }

  // 1. Native persistent storage honesty:
  // Inside the Android app, IndexedDB lives in permanent private app storage rather
  // than ephemeral browser cache, yet WebView returns false for storage.persisted().
  // Keep navigator.storage.estimate() untouched so the Settings storage meter works.
  try {
    const storage = navigator.storage;
    if (storage) {
      const alwaysPersisted = () => Promise.resolve(true);
      try {
        Object.defineProperty(storage, 'persisted', {
          value: alwaysPersisted,
          configurable: true,
          writable: true,
        });
        Object.defineProperty(storage, 'persist', {
          value: alwaysPersisted,
          configurable: true,
          writable: true,
        });
      } catch {
        const proto = Object.getPrototypeOf(storage);
        if (proto) {
          Object.defineProperty(proto, 'persisted', {
            value: alwaysPersisted,
            configurable: true,
            writable: true,
          });
          Object.defineProperty(proto, 'persist', {
            value: alwaysPersisted,
            configurable: true,
            writable: true,
          });
        }
      }
    }
  } catch (err) {
    console.warn('[FolioAndroid] storage persistence shim failed:', err);
  }

  // 2. Low-RAM Android OOM guard:
  // js/pages.js spawns a second painter worker (duplicating PDF buffers across
  // workers) whenever navigator.hardwareConcurrency >= 4. Cap to 2 on low-RAM
  // devices (<= 3 GB) before js/main.js loads to avoid WebView renderer OOM.
  try {
    let lowRam = false;
    if (typeof native.isLowRam === 'function') {
      lowRam = Boolean(native.isLowRam());
    } else if (platformInfo && typeof platformInfo.isLowRam === 'boolean') {
      lowRam = platformInfo.isLowRam;
    }
    if (lowRam) {
      Object.defineProperty(navigator, 'hardwareConcurrency', {
        get: () => 2,
        configurable: true,
      });
    }
  } catch (err) {
    console.warn('[FolioAndroid] low-RAM guard failed:', err);
  }

  // 3. Apply initial safe-area insets before first layout paint to avoid UI jump.
  try {
    const insets = platformInfo && platformInfo.insets;
    if (insets && typeof insets === 'object') {
      const px = (v) => `${Math.max(0, Math.round(Number.isFinite(+v) ? +v : 0))}px`;
      const root = document.documentElement.style;
      root.setProperty('--t', px(insets.top));
      root.setProperty('--b', px(insets.bottom));
      root.setProperty('--l', px(insets.left));
      root.setProperty('--r', px(insets.right));
    }
  } catch (err) {
    console.warn('[FolioAndroid] initial insets failed:', err);
  }

  // 4. Nested painter-worker guard on Android WebView:
  // Upstream js/painter.js spawns painter-worker.js which in turn spawns a nested module Worker
  // (ownWorker -> pdf.worker.min.mjs), reads back 20-35 MB RGBA buffers via OffscreenCanvas, and
  // uploads via manual gl.texStorage2D(SRGB8_ALPHA8) strips. On Android System WebView this can
  // stall or fail, leaving pages stuck on the blurred standInPage placeholder. Returning null from
  // Painter.hire() cleanly falls back to renderPageToCanvas() (still using the primary pdf.js
  // worker) and Three.js's standard canvasTexture upload path with lower peak RAM.
  try {
    const OrigWorker = window.Worker;
    if (typeof OrigWorker === 'function') {
      const WrappedWorker = function (scriptURL, options) {
        if (String(scriptURL || '').includes('painter-worker.js')) {
          throw new Error('Painter worker disabled on Android WebView');
        }
        return new OrigWorker(scriptURL, options);
      };
      WrappedWorker.prototype = OrigWorker.prototype;
      Object.setPrototypeOf(WrappedWorker, OrigWorker);
      window.Worker = WrappedWorker;
    }
  } catch (err) {
    console.warn('[FolioAndroid] painter-worker guard failed:', err);
  }
})();
