// Comprehensive E2E & compatibility test suite for Folio for Android runtime bridges
// (android/bridge/early.js and android/bridge/bridge.js) running against the real Folio web app.
//
// Usage:
//   node --test android/test/bridge.test.mjs
//   FOLIO_TEST_URL=http://127.0.0.1:8080 node --test android/test/bridge.test.mjs

import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import test from 'node:test';
import { launchBrowser } from './driver.mjs';
import { startTestServer } from './server.mjs';

const MOBILE_VIEWPORT = { width: 390, height: 844, hasTouch: true };

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(label, check, timeoutMs = 45000, intervalMs = 150) {
  const deadline = Date.now() + timeoutMs;
  let lastErr = null;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value;
    } catch (err) {
      lastErr = err;
    }
    await sleep(intervalMs);
  }
  throw new Error(`Timed out waiting for ${label}${lastErr ? `: ${lastErr.message}` : ''}`);
}

/** Build a valid, minimal multi-page PDF in memory (same structure as desktop/test/app.test.cjs). */
function makePdf(text, pageCount = 4) {
  const draw = `BT /F1 24 Tf 72 700 Td (${text.replace(/[()\\]/g, '')}) Tj ET`;
  const kids = Array.from({ length: pageCount }, () => '3 0 R').join(' ');
  const parts = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    `<< /Type /Pages /Kids [${kids}] /Count ${pageCount} >>`,
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>',
    `<< /Length ${draw.length} >>\nstream\n${draw}\nendstream`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
  ];
  let out = '%PDF-1.4\n';
  const offsets = parts.map((p, i) => {
    const off = out.length;
    out += `${i + 1} 0 obj\n${p}\nendobj\n`;
    return off;
  });
  const xref = out.length;
  out += `xref\n0 ${parts.length + 1}\n0000000000 65535 f \n${offsets
    .map((o) => `${String(o).padStart(10, '0')} 00000 n \n`)
    .join('')}trailer\n<< /Size ${parts.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'utf8');
}

/**
 * Injected into the browser before any page script executes to emulate Kotlin's
 * WebView.addJavascriptInterface(bridge, "FolioAndroid").
 */
function installMockFolioAndroid(config) {
  const log = {
    readyCount: 0,
    modes: [],
    pickFolderCount: 0,
    externalUrls: [],
    saveCompletes: [],
    exports: {},
    abortedExports: [],
    failOnChunkIndex: config.failOnChunkIndex ?? -1,
  };
  let nextExportId = 1;
  window.__androidMockLog = log;

  window.FolioAndroid = {
    onReady() {
      log.readyCount += 1;
    },
    onModeChanged(mode, chromeHidden, themeColor, isNight) {
      log.modes.push({ mode, chromeHidden, themeColor, isNight });
    },
    pickFolder() {
      log.pickFolderCount += 1;
    },
    exportBegin(fileName, mimeType, totalBytes) {
      const id = `exp-${nextExportId++}`;
      log.exports[id] = {
        id,
        fileName,
        mimeType,
        totalBytes,
        chunks: [],
        finished: false,
        title: null,
      };
      return id;
    },
    exportChunk(exportId, base64Chunk) {
      const rec = log.exports[exportId];
      if (!rec) return false;
      if (log.failOnChunkIndex >= 0 && rec.chunks.length === log.failOnChunkIndex) {
        return false;
      }
      rec.chunks.push(base64Chunk);
      return true;
    },
    exportFinish(exportId, title) {
      const rec = log.exports[exportId];
      if (!rec) return false;
      rec.finished = true;
      rec.title = title;
      return true;
    },
    exportAbort(exportId) {
      log.abortedExports.push(exportId);
      delete log.exports[exportId];
    },
    openExternalUrl(url) {
      log.externalUrls.push(url);
    },
    isLowRam() {
      return Boolean(config.isLowRam);
    },
    getPlatformInfo() {
      return JSON.stringify({
        version: '1.0.0-test',
        abi: 'arm64-v8a',
        isLowRam: Boolean(config.isLowRam),
        insets: config.insets || { top: 0, bottom: 0, left: 0, right: 0 },
      });
    },
    onSaveComplete(seqId) {
      log.saveCompletes.push(seqId);
    },
  };
}

function filterUnexpectedErrors(errors) {
  // Ignore expected test-triggered CSP / 404 messages, intentional abort test log, and empty SwiftShader shader warnings.
  const gaveWay = /VALIDATE_STATUS false[\s\S]*Program Info Log:\s*$/;
  return errors.filter(
    (e) =>
      !/ranInline|inline script|Content Security Policy|404|Failed to load resource|Could not write export chunk/.test(e) &&
      !gaveWay.test(e),
  );
}

test('Folio for Android runtime bridge & compatibility E2E suite', { timeout: 240000 }, async (t) => {
  const externalUrl = process.env.FOLIO_TEST_URL;
  const server = externalUrl ? null : await startTestServer();
  const baseUrl = (externalUrl || server.baseUrl).replace(/\/+$/, '');
  const browser = await launchBrowser({ viewport: MOBILE_VIEWPORT });

  t.after(async () => {
    await browser.close().catch(() => {});
    if (server) await server.close().catch(() => {});
  });

  /** Lend a synthetic file to the page (one-time /.open/<token> vault when using built-in server). */
  function lend(data, name) {
    if (server) return server.lendBuffer(data, name);
    const buf = Buffer.isBuffer(data) ? data : Buffer.from(data);
    return {
      url: `data:application/octet-stream;base64,${buf.toString('base64')}`,
      path: null,
      name,
    };
  }

  async function openFreshPage(mockConfig = {}) {
    const page = await browser.newPage(MOBILE_VIEWPORT);
    const errors = [];
    page.on('console', (m) => {
      if (m.type() === 'error') errors.push(m.text());
    });
    page.on('pageerror', (e) => errors.push(String(e)));

    await page.addInitScript(installMockFolioAndroid, mockConfig);
    await page.goto(`${baseUrl}/?dev`);

    await until('Folio WebGL first render & FolioAndroid.onReady()', () =>
      page.evaluate(
        () =>
          Boolean(
            window.folio &&
              window.folio.lastRenderT > 0 &&
              window.__androidMockLog &&
              window.__androidMockLog.readyCount >= 1,
          ),
      ),
    );
    // Speed up 3D shelf & reader animations under software rendering
    await page.evaluate(() => {
      window.folio.timeScale = 4;
    });
    return { page, errors };
  }

  // ------------------------------------------------------------------ 1. Low-RAM OOM guard
  await t.test('early.js caps hardwareConcurrency to 2 on low-RAM Android devices and reports persisted storage', async () => {
    const { page, errors } = await openFreshPage({
      isLowRam: true,
      insets: { top: 28, bottom: 16, left: 0, right: 0 },
    });
    try {
      const info = await page.evaluate(async () => {
        const persisted = await navigator.storage.persisted();
        const persist = await navigator.storage.persist();
        const est = navigator.storage.estimate ? await navigator.storage.estimate() : null;
        return {
          hc: navigator.hardwareConcurrency,
          persisted,
          persist,
          hasEstimate: Boolean(est && typeof est.usage === 'number'),
          topInset: document.documentElement.style.getPropertyValue('--t'),
          bottomInset: document.documentElement.style.getPropertyValue('--b'),
          readyCount: window.__androidMockLog.readyCount,
        };
      });

      assert.equal(info.hc, 2, 'low-RAM devices must cap navigator.hardwareConcurrency to 2');
      assert.equal(info.persisted, true, 'navigator.storage.persisted() must return true');
      assert.equal(info.persist, true, 'navigator.storage.persist() must return true');
      assert.equal(info.hasEstimate, true, 'navigator.storage.estimate() must remain intact');
      assert.equal(info.topInset, '28px', 'initial top inset must be applied before paint');
      assert.equal(info.bottomInset, '16px', 'initial bottom inset must be applied before paint');
      assert.equal(info.readyCount, 1, 'FolioAndroid.onReady() must fire exactly once');
      assert.deepEqual(filterUnexpectedErrors(errors), []);
    } finally {
      await page.close();
    }
  });

  // ------------------------------------------------------------------ 2-9. Full lifecycle on mobile viewport
  await t.test('full mobile runtime bridge lifecycle, imports, back cascade, export, save, insets & security', async () => {
    const { page, errors } = await openFreshPage({
      isLowRam: false,
      insets: { top: 24, bottom: 12, left: 0, right: 0 },
    });

    try {
      // 1) Boot, mobile viewport, WebGL render, onReady, persisted storage, Settings warning hidden, pickFolder & external link hooks
      const boot = await page.evaluate(async () => {
        const canvas = document.getElementById('stage');
        const styleEl = document.getElementById('folio-android-style');
        const persisted = await navigator.storage.persisted();

        // Open Settings and verify the web-only Home Screen warning stays hidden
        window.folio.ui.openSettings();
        await new Promise((r) => setTimeout(r, 80));
        const keepHidden = document.getElementById('st-keep')?.hidden ?? null;
        window.folio.ui.closePanel();

        // Trigger pickFolder hook
        window.folio.pickFolder();

        // Test external link interception
        const a = document.createElement('a');
        a.href = 'https://example.com/folio-release';
        a.target = '_blank';
        a.textContent = 'Release';
        document.body.appendChild(a);
        a.click();
        a.remove();

        // Test toast and update toast
        window.__folioAndroid.showToast('Android bridge active', 1500);
        const toastText = document.querySelector('#toast span')?.textContent;

        window.__folioAndroid.showUpdateToast('2.1.0', 'https://github.com/ruiRun0916/folio-for-Android/releases/tag/v2.1.0');
        const updateText = document.querySelector('#toast span')?.textContent;
        const updateBtn = document.querySelector('#toast button.btn');
        if (updateBtn) updateBtn.click();

        return {
          width: window.innerWidth,
          height: window.innerHeight,
          lastRenderT: window.folio.lastRenderT,
          canvasW: canvas.width,
          canvasH: canvas.height,
          hasStyle: Boolean(styleEl),
          persisted,
          keepHidden,
          readyCount: window.__androidMockLog.readyCount,
          pickFolderCount: window.__androidMockLog.pickFolderCount,
          externalUrls: [...window.__androidMockLog.externalUrls],
          initialModes: [...window.__androidMockLog.modes],
          toastText,
          updateText,
        };
      });

      assert.equal(boot.width, 390);
      assert.equal(boot.height, 844);
      assert.ok(boot.lastRenderT > 0, 'WebGL canvas must have rendered');
      assert.ok(boot.canvasW > 0 && boot.canvasH > 0);
      assert.equal(boot.hasStyle, true, '#folio-android-style must be injected');
      assert.equal(boot.persisted, true);
      assert.equal(boot.keepHidden, true, '#st-keep Home Screen warning must remain hidden on Android');
      assert.equal(boot.readyCount, 1);
      assert.equal(boot.pickFolderCount, 1, 'folio.pickFolder() must route to FolioAndroid.pickFolder()');
      assert.deepEqual(boot.externalUrls, [
        'https://example.com/folio-release',
        'https://github.com/ruiRun0916/folio-for-Android/releases/tag/v2.1.0',
      ]);
      assert.equal(boot.toastText, 'Android bridge active');
      assert.equal(boot.updateText, 'Folio 2.1.0 is available');
      assert.ok(
        boot.initialModes.some((m) => m.mode === 'shelf' && m.chromeHidden === false),
        'onModeChanged must report initial shelf state',
      );

      // 2) Open a PDF and then a TXT via window.__folioAndroid.takeFiles(...)
      const pdfToken = lend(makePdf('Folio Android Test PDF', 4), 'A first book, 100% & ünïcode #1.pdf');
      await page.evaluate(
        (payload) => window.__folioAndroid.takeFiles(JSON.stringify(payload)),
        [{ url: pdfToken.url, name: pdfToken.name }],
      );

      const firstBookId = await until('first PDF book to open in reader', () =>
        page.evaluate(
          () => window.folio.reader.isOpen && window.folio.reader.phase === 'reading' && window.folio.reader.meta.id,
        ),
      );

      if (pdfToken.path) {
        const reuseStatus = await page.evaluate(
          async (p) => (await fetch(p)).status,
          pdfToken.path,
        );
        assert.equal(reuseStatus, 404, 'one-time /.open/<token> must return 404 after consumption');
      }

      const txtToken = lend(
        Buffer.from('Chapter 1\n\n' + 'It was a quiet evening, and the lamp was lit. '.repeat(400), 'utf8'),
        'second.txt',
      );
      await page.evaluate(
        (payload) => window.__folioAndroid.takeFiles(JSON.stringify(payload)),
        [{ url: txtToken.url, name: txtToken.name }],
      );

      const secondBookId = await until('second TXT book to open in reader', () =>
        page.evaluate(
          (prevId) =>
            window.folio.reader.isOpen &&
            window.folio.reader.phase === 'reading' &&
            window.folio.reader.meta.id !== prevId &&
            window.folio.reader.meta.id,
          firstBookId,
        ),
      );

      const afterTakeFiles = await page.evaluate(() => ({
        count: window.folio.metas.length,
        modes: [...window.__androidMockLog.modes],
      }));
      assert.equal(afterTakeFiles.count, 2, 'folio.metas.length must be 2 after importing PDF and TXT');
      assert.ok(
        afterTakeFiles.modes.some((m) => m.mode === 'reading'),
        'FolioAndroid.onModeChanged must be notified with mode="reading"',
      );

      // 3) Safe save (window.__folioAndroid.putAway(42)) flushes pending ink mark to IndexedDB
      const saveResult = await page.evaluate(async (bookId) => {
        const ink = window.folio.reader.ink;
        const pageNum = 1;
        const stroke = { tool: 'pen', pts: [0.15, 0.2, 0.45, 0.35], w: 0.003 };
        ink.marks.set(pageNum, [stroke]);
        ink.save(pageNum);
        const pendingBefore = ink.saveTimers.size;

        await window.__folioAndroid.putAway(42);

        const store = await import('/js/store.js');
        const savedMarks = await store.getMarks(bookId);
        return {
          pendingBefore,
          pendingAfter: ink.saveTimers.size,
          savedCount: savedMarks.get(pageNum)?.length || 0,
          saveCompletes: [...window.__androidMockLog.saveCompletes],
        };
      }, secondBookId);

      assert.equal(saveResult.pendingBefore, 1, 'ink mark should initially be queued on debounce timer');
      assert.equal(saveResult.pendingAfter, 0, 'putAway must flush all pending ink save timers');
      assert.equal(saveResult.savedCount, 1, 'flushed ink mark must be persisted in IndexedDB');
      assert.deepEqual(saveResult.saveCompletes, [42], 'FolioAndroid.onSaveComplete(42) must be called');

      // 4) Back button cascade: popover -> panel -> magnifier -> tool -> close book -> false on shelf
      const cascade = await page.evaluate(() => {
        const f = window.folio;
        f.reader.setTool('pen');
        f.toggleMagnifier();
        f.ui.openSettings();
        f.ui.toggleLightPop(true);

        const before = {
          popped: Boolean(f.ui.popped),
          panelMode: f.ui.panelMode,
          magnifier: f.magnifier.enabled,
          tool: f.reader.tool,
          isOpen: f.reader.isOpen,
        };

        const r1 = window.__folioAndroid.handleBack();
        const after1 = { popped: Boolean(f.ui.popped), panelMode: f.ui.panelMode, magnifier: f.magnifier.enabled, tool: f.reader.tool };

        const r2 = window.__folioAndroid.handleBack();
        const after2 = { popped: Boolean(f.ui.popped), panelMode: f.ui.panelMode, magnifier: f.magnifier.enabled, tool: f.reader.tool };

        const r3 = window.__folioAndroid.handleBack();
        const after3 = { magnifier: f.magnifier.enabled, tool: f.reader.tool };

        const r4 = window.__folioAndroid.handleBack();
        const after4 = { tool: f.reader.tool, isOpen: f.reader.isOpen };

        const r5 = window.__folioAndroid.handleBack();
        const after5 = { phase: f.reader.phase, isOpen: f.reader.isOpen };

        // Repeated back while closing must consume back without throwing
        const r5Again = window.__folioAndroid.handleBack();

        return { before, r1, after1, r2, after2, r3, after3, r4, after4, r5, after5, r5Again };
      });

      assert.deepEqual(cascade.before, {
        popped: true,
        panelMode: 'settings',
        magnifier: true,
        tool: 'pen',
        isOpen: true,
      });
      assert.equal(cascade.r1, true, 'back #1 closes popover');
      assert.deepEqual(cascade.after1, { popped: false, panelMode: 'settings', magnifier: true, tool: 'pen' });
      assert.equal(cascade.r2, true, 'back #2 closes panel');
      assert.deepEqual(cascade.after2, { popped: false, panelMode: null, magnifier: true, tool: 'pen' });
      assert.equal(cascade.r3, true, 'back #3 disables magnifier');
      assert.deepEqual(cascade.after3, { magnifier: false, tool: 'pen' });
      assert.equal(cascade.r4, true, 'back #4 clears active tool');
      assert.deepEqual(cascade.after4, { tool: null, isOpen: true });
      assert.equal(cascade.r5, true, 'back #5 closes open book');
      assert.equal(cascade.after5.phase, 'closing');
      assert.equal(cascade.r5Again, true, 'back while closing must still return true');

      await until('book reader to finish closing back to shelf', () =>
        page.evaluate(() => !window.folio.reader.isOpen && document.body.dataset.mode === 'shelf'),
      );

      // Verify theme change -> onModeChanged reports isNight=true on dark wall and back to false on light wall
      await page.evaluate(() => window.folio.setWall('dark'));
      await until('onModeChanged dark wall isNight=true', () =>
        page.evaluate(() => window.__androidMockLog.modes.some((m) => m.isNight === true)),
      );
      await page.evaluate(() => window.folio.setWall('light'));
      await until('onModeChanged light wall isNight=false', () =>
        page.evaluate(() => {
          const last = window.__androidMockLog.modes[window.__androidMockLog.modes.length - 1];
          return last && last.isNight === false;
        }),
      );

      const backOnShelf = await page.evaluate(() => window.__folioAndroid.handleBack());
      assert.equal(backOnShelf, false, 'handleBack() must return false when already on shelf with nothing open');

      // 5) Opening a folder via window.__folioAndroid.takeFolder(...) creates a shelf with subfolder sections
      const folderItems = [
        {
          ...lend(makePdf('Alpha Novel', 4), 'Alpha.pdf'),
          relativePath: 'My Classics/Fiction/Alpha.pdf',
        },
        {
          ...lend(
            Buffer.from('Part I\n\n' + 'A serene afternoon in the garden. '.repeat(250), 'utf8'),
            'Beta.txt',
          ),
          relativePath: 'My Classics/Fiction/Beta.txt',
        },
        {
          ...lend(makePdf('Gamma Essays', 4), 'Gamma.pdf'),
          relativePath: 'My Classics/Essays/Gamma.pdf',
        },
      ].map(({ url, name, relativePath }) => ({ url, name, relativePath }));

      await page.evaluate(
        (payload) => window.__folioAndroid.takeFolder(JSON.stringify(payload)),
        folderItems,
      );

      const folderState = await page.evaluate(() => {
        const shelf = window.folio.shelves.find((s) => s.name === 'My Classics');
        const booksOnShelf = shelf
          ? window.folio.metas
              .filter((m) => m.shelf === shelf.id)
              .map((m) => ({ fileName: m.fileName, section: m.section, shelfName: m.shelfName }))
          : [];
        return {
          group: window.folio.group,
          shelfName: shelf?.name || null,
          booksOnShelf,
          totalMetas: window.folio.metas.length,
        };
      });

      assert.equal(folderState.group, 'shelves');
      assert.equal(folderState.shelfName, 'My Classics');
      assert.equal(folderState.booksOnShelf.length, 3);
      assert.deepEqual(
        folderState.booksOnShelf.map((b) => [b.fileName, b.section]).sort(),
        [
          ['Alpha.pdf', 'Fiction'],
          ['Beta.txt', 'Fiction'],
          ['Gamma.pdf', 'Essays'],
        ],
      );
      assert.equal(folderState.totalMetas, 5);

      // 6) Streaming export: >1.2 MB across multiple 512 KB chunks with byte-for-byte fidelity
      const exportSize = 1_300_000; // > 1.2 MB -> 3 chunks (524288 + 524288 + 251424)
      const exportCheck = await page.evaluate(async (size) => {
        // Generate deterministic non-ASCII pattern covering all 256 byte values.
        const raw = new Uint8Array(size);
        let state = 0x12345678;
        for (let i = 0; i < size; i++) {
          state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
          raw[i] = (state >>> 24) & 0xff;
        }
        const file = new File([raw], 'big-annotated.pdf', { type: 'application/pdf' });
        const ok = await window.folio.giveFile(file, 'Big Annotated Book');

        const exported = Object.values(window.__androidMockLog.exports).find(
          (e) => e.fileName === 'big-annotated.pdf',
        );
        if (!exported) return { ok, found: false };

        // Reconstruct raw bytes from all base64 chunks and verify exact byte-for-byte match
        const decodedParts = exported.chunks.map((b64) => {
          const bin = atob(b64);
          const arr = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
          return arr;
        });
        const totalDecoded = decodedParts.reduce((s, p) => s + p.length, 0);
        const rebuilt = new Uint8Array(totalDecoded);
        let off = 0;
        for (const p of decodedParts) {
          rebuilt.set(p, off);
          off += p.length;
        }
        let firstMismatch = -1;
        if (rebuilt.length === raw.length) {
          for (let i = 0; i < raw.length; i++) {
            if (rebuilt[i] !== raw[i]) {
              firstMismatch = i;
              break;
            }
          }
        }
        const hashBuf = await crypto.subtle.digest('SHA-256', raw);
        const rebuiltHashBuf = await crypto.subtle.digest('SHA-256', rebuilt);
        const toHex = (b) => [...new Uint8Array(b)].map((x) => x.toString(16).padStart(2, '0')).join('');

        // Also test export error -> exportAbort called
        window.__androidMockLog.failOnChunkIndex = 1;
        const failOk = await window.folio.giveFile(file, 'Should Abort');
        window.__androidMockLog.failOnChunkIndex = -1;

        return {
          ok,
          found: true,
          fileName: exported.fileName,
          mimeType: exported.mimeType,
          totalBytes: exported.totalBytes,
          title: exported.title,
          finished: exported.finished,
          chunkCount: exported.chunks.length,
          chunkByteLengths: decodedParts.map((p) => p.length),
          totalDecoded,
          firstMismatch,
          rawSha256: toHex(hashBuf),
          rebuiltSha256: toHex(rebuiltHashBuf),
          failOk,
          abortedCount: window.__androidMockLog.abortedExports.length,
        };
      }, exportSize);

      assert.equal(exportCheck.ok, true);
      assert.equal(exportCheck.found, true);
      assert.equal(exportCheck.fileName, 'big-annotated.pdf');
      assert.equal(exportCheck.mimeType, 'application/pdf');
      assert.equal(exportCheck.totalBytes, exportSize);
      assert.equal(exportCheck.title, 'Big Annotated Book');
      assert.equal(exportCheck.finished, true);
      assert.equal(exportCheck.chunkCount, 3, '1.3 MB must stream across 3 × 512 KB chunks');
      assert.deepEqual(exportCheck.chunkByteLengths, [524288, 524288, exportSize - 2 * 524288]);
      assert.equal(exportCheck.totalDecoded, exportSize);
      assert.equal(exportCheck.firstMismatch, -1, 'reconstructed bytes must match original byte-for-byte');
      assert.equal(exportCheck.rebuiltSha256, exportCheck.rawSha256);
      assert.equal(exportCheck.failOk, false, 'failed chunk transfer must return false');
      assert.equal(exportCheck.abortedCount, 1, 'failed export must invoke FolioAndroid.exportAbort()');

      // 7) Safe-area insets (applyInsets(48, 24, 0, 0) and non-zero left/right)
      const insets = await page.evaluate(() => {
        window.__folioAndroid.applyInsets(48, 24, 0, 0);
        const s = document.documentElement.style;
        const first = {
          t: s.getPropertyValue('--t'),
          b: s.getPropertyValue('--b'),
          l: s.getPropertyValue('--l'),
          r: s.getPropertyValue('--r'),
        };
        window.__folioAndroid.applyInsets(48, 24, 16, 20);
        const trayStyle = getComputedStyle(document.getElementById('tray'));
        const second = {
          l: s.getPropertyValue('--l'),
          r: s.getPropertyValue('--r'),
          trayLeft: trayStyle.left,
          trayRight: trayStyle.right,
        };
        return { first, second };
      });

      assert.deepEqual(insets.first, { t: '48px', b: '24px', l: '0px', r: '0px' });
      assert.equal(insets.second.l, '16px');
      assert.equal(insets.second.r, '20px');
      assert.equal(insets.second.trayLeft, '16px', '#tray must respect var(--l) on mobile viewport');
      assert.equal(insets.second.trayRight, '20px', '#tray must respect var(--r) on mobile viewport');

      // 8) Security & catalogue TSV search checks
      const sec = await page.evaluate(async () => {
        const missingToken = (await fetch('/.open/none')).status;
        const traversal1 = (await fetch('/..%2f..%2fpackage.json')).status;
        const traversal2 = (await fetch('/..%2f..%2fdesktop%2fpackage.json')).status;

        const script = document.createElement('script');
        script.textContent = 'window.ranInline = 1';
        document.body.append(script);
        const ranInline = window.ranInline;
        script.remove();

        const names = ['standard', 'gutenberg', 'idealism', 'perseus', 'greeklibrary', 'eulogikon'];
        const crlfLists = [];
        for (const n of names) {
          const text = await (await fetch(`/assets/catalogue/${n}.txt`)).text();
          if (text.includes('\r')) crlfLists.push(n);
        }
        const cat = await import('/js/catalogue.js');
        const searchRes = await cat.search({ words: 'red house mystery', lib: 'standard' });
        cat.forget();

        return {
          missingToken,
          traversal1,
          traversal2,
          ranInline,
          crlfLists,
          topKey: searchRes.rows?.[0]?.key || null,
        };
      });

      assert.equal(sec.missingToken, 404, 'unknown /.open/none must return 404');
      assert.equal(sec.traversal1, 404, 'encoded path traversal must return 404');
      assert.equal(sec.traversal2, 404, 'desktop/ path traversal must return 404');
      assert.equal(sec.ranInline, undefined, 'CSP must block inline <script> execution');
      assert.deepEqual(sec.crlfLists, [], 'catalogue TSV lists must not contain CR bytes');
      assert.equal(
        sec.topKey,
        'a-a-milne_the-red-house-mystery',
        'catalogue TSV search must resolve red house mystery to a-a-milne_the-red-house-mystery',
      );

      // Verify zero unexpected runtime errors across the entire test
      assert.deepEqual(filterUnexpectedErrors(errors), []);
    } finally {
      await page.close();
    }
  });

  // ------------------------------------------------------------------ 3. Narrow phone (360dp) & browser-mode resilience
  await t.test('360dp narrow phone #bar fits without overlap and bridge degrades cleanly without FolioAndroid', async () => {
    const page = await browser.newPage({ width: 360, height: 800, hasTouch: true });
    const errors = [];
    page.on('console', (m) => {
      if (m.type() === 'error') errors.push(m.text());
    });
    page.on('pageerror', (e) => errors.push(String(e)));

    try {
      // Intentionally do NOT install window.FolioAndroid
      await page.goto(`${baseUrl}/?dev`);
      await until('Folio WebGL first render without FolioAndroid', () =>
        page.evaluate(() => Boolean(window.folio && window.folio.lastRenderT > 0)),
      );

      const result = await page.evaluate(async () => {
        // Simulate reading mode with all 8 buttons + candle timer visible on a 360px phone
        document.body.dataset.mode = 'reading';
        document.getElementById('type-btn').hidden = false;
        document.getElementById('light-time').textContent = '25′';
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));

        const caps = [...document.querySelectorAll('#bar .cap')].map((el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, right: r.right, width: r.width };
        });

        // Bridge methods must not throw even when window.FolioAndroid is absent
        window.__folioAndroid.applyInsets(36, 18, 0, 0);
        const backRes = window.__folioAndroid.handleBack();
        await window.__folioAndroid.putAway(99);

        return {
          width: window.innerWidth,
          caps,
          backRes,
          topInset: document.documentElement.style.getPropertyValue('--t'),
        };
      });

      assert.equal(result.width, 360);
      assert.equal(result.caps.length, 2);
      assert.ok(result.caps[0].left >= 0, 'left cap must stay inside viewport');
      assert.ok(result.caps[1].right <= 360.5, `right cap must not overflow 360px (got ${result.caps[1].right})`);
      assert.ok(
        result.caps[0].right <= result.caps[1].left + 0.5,
        `left cap (${result.caps[0].right}) and right cap (${result.caps[1].left}) must not overlap on 360px phone`,
      );
      assert.equal(result.backRes, false);
      assert.equal(result.topInset, '36px');
      assert.deepEqual(filterUnexpectedErrors(errors), []);
    } finally {
      await page.close();
    }
  });
});
