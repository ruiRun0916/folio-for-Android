// Headless Chromium driver for Android bridge E2E tests.
// Uses playwright-core when installed (e.g., CI or desktop/node_modules), and falls back
// cleanly to a zero-dependency Node 22 native WebSocket CDP driver against local Chromium.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..', '..');

const COMMON_CHROME_ARGS = [
  '--enable-unsafe-swiftshader',
  '--use-gl=angle',
  '--use-angle=swiftshader-webgl',
  '--enable-webgl',
  '--ignore-gpu-blocklist',
  '--disable-dev-shm-usage',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
];

function shouldUseNoSandbox() {
  return process.platform === 'linux' && (Boolean(process.env.CI) || process.getuid?.() === 0 || true);
}

export function findChromiumExecutable() {
  if (process.env.FOLIO_CHROME_PATH && fs.existsSync(process.env.FOLIO_CHROME_PATH)) {
    return process.env.FOLIO_CHROME_PATH;
  }

  // Search /opt/ms-playwright or ~/.cache/ms-playwright first
  const pwRoots = [
    process.env.PLAYWRIGHT_BROWSERS_PATH,
    '/opt/ms-playwright',
    path.join(os.homedir(), '.cache', 'ms-playwright'),
  ].filter(Boolean);

  for (const root of pwRoots) {
    try {
      if (!fs.existsSync(root)) continue;
      const dirs = fs.readdirSync(root).sort().reverse();
      for (const dir of dirs) {
        if (!dir.startsWith('chromium-')) continue;
        for (const sub of ['chrome-linux64/chrome', 'chrome-linux/chrome']) {
          const candidate = path.join(root, dir, sub);
          if (fs.existsSync(candidate)) return candidate;
        }
      }
    } catch {
      /* continue */
    }
  }

  for (const bin of [
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
  ]) {
    if (fs.existsSync(bin)) return bin;
  }
  return null;
}

async function tryLoadPlaywrightCore() {
  try {
    return await import('playwright-core');
  } catch {
    /* try desktop/node_modules */
  }
  try {
    const req = createRequire(path.join(REPO_ROOT, 'desktop', 'package.json'));
    return req('playwright-core');
  } catch {
    return null;
  }
}

// ------------------------------------------------------------------ Zero-dep CDP driver

class CdpSession {
  constructor(ws) {
    this.ws = ws;
    this.seq = 0;
    this.pending = new Map();
    this.listeners = new Map();

    ws.addEventListener('message', (event) => {
      const msg = JSON.parse(typeof event.data === 'string' ? event.data : event.data.toString());
      if (msg.id) {
        const entry = this.pending.get(msg.id);
        if (!entry) return;
        this.pending.delete(msg.id);
        if (msg.error) entry.reject(new Error(`CDP ${entry.method}: ${msg.error.message}`));
        else entry.resolve(msg.result);
        return;
      }
      if (msg.method) {
        const set = this.listeners.get(msg.method);
        if (set) for (const fn of set) fn(msg.params);
      }
    });

    ws.addEventListener('close', () => {
      for (const { reject, method } of this.pending.values()) {
        reject(new Error(`CDP connection closed during ${method}`));
      }
      this.pending.clear();
    });
  }

  send(method, params = {}) {
    const id = ++this.seq;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  on(method, fn) {
    let set = this.listeners.get(method);
    if (!set) {
      set = new Set();
      this.listeners.set(method, set);
    }
    set.add(fn);
    return () => set.delete(fn);
  }

  once(method, timeoutMs = 30000) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        off();
        reject(new Error(`Timed out waiting for CDP event ${method}`));
      }, timeoutMs);
      const off = this.on(method, (params) => {
        clearTimeout(timer);
        off();
        resolve(params);
      });
    });
  }

  close() {
    try {
      this.ws.close();
    } catch {}
  }
}

async function openWebSocket(url) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(url);
    const onOpen = () => {
      cleanup();
      resolve(ws);
    };
    const onErr = (e) => {
      cleanup();
      reject(new Error(`WebSocket failed (${url}): ${e.message || e.type}`));
    };
    const cleanup = () => {
      ws.removeEventListener('open', onOpen);
      ws.removeEventListener('error', onErr);
    };
    ws.addEventListener('open', onOpen);
    ws.addEventListener('error', onErr);
  });
}

async function launchCdpBrowser({ viewport }) {
  const exe = findChromiumExecutable();
  if (!exe) {
    throw new Error(
      'No Chromium binary found. Install playwright-core or set FOLIO_CHROME_PATH.',
    );
  }
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'folio-android-test-'));
  const args = [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${userDataDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-extensions',
    `--window-size=${viewport.width},${viewport.height}`,
    ...COMMON_CHROME_ARGS,
    ...(shouldUseNoSandbox() ? ['--no-sandbox'] : []),
    'about:blank',
  ];

  const child = spawn(exe, args, { stdio: ['ignore', 'pipe', 'pipe'] });
  let stderrBuf = '';

  const browserWsUrl = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`Chromium did not start in time. stderr:\n${stderrBuf}`));
    }, 20000);
    const onData = (chunk) => {
      stderrBuf += chunk.toString();
      const match = /DevTools listening on (ws:\/\/[^\s]+)/.exec(stderrBuf);
      if (match) {
        clearTimeout(timer);
        child.stderr.off('data', onData);
        resolve(match[1]);
      }
    };
    child.stderr.on('data', onData);
    child.once('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`Chromium exited early (${code}). stderr:\n${stderrBuf}`));
    });
  });

  const debugPort = new URL(browserWsUrl).port;
  const httpBase = `http://127.0.0.1:${debugPort}`;
  const browserWs = await openWebSocket(browserWsUrl);
  const browserCdp = new CdpSession(browserWs);

  const pages = new Set();

  async function newPage({ width = viewport.width, height = viewport.height, hasTouch = true } = {}) {
    const { browserContextId } = await browserCdp.send('Target.createBrowserContext');
    const { targetId } = await browserCdp.send('Target.createTarget', {
      url: 'about:blank',
      browserContextId,
    });
    const ws = await openWebSocket(`ws://127.0.0.1:${debugPort}/devtools/page/${targetId}`);
    const cdp = new CdpSession(ws);

    await cdp.send('Page.enable');
    await cdp.send('Runtime.enable');
    await cdp.send('Emulation.setDeviceMetricsOverride', {
      width,
      height,
      deviceScaleFactor: 2,
      mobile: hasTouch,
    });
    if (hasTouch) {
      await cdp.send('Emulation.setTouchEmulationEnabled', {
        enabled: true,
        maxTouchPoints: 5,
      });
    }

    const consoleHandlers = [];
    const errorHandlers = [];

    cdp.on('Runtime.consoleAPICalled', (ev) => {
      const text = (ev.args || [])
        .map((a) => (a.value !== undefined ? String(a.value) : a.description || a.type))
        .join(' ');
      const msg = { type: () => ev.type, text: () => text };
      for (const h of consoleHandlers) h(msg);
    });

    cdp.on('Runtime.exceptionThrown', (ev) => {
      const details = ev.exceptionDetails || {};
      const text =
        details.exception?.description || details.text || 'Uncaught exception in page';
      for (const h of errorHandlers) h(new Error(text));
    });

    const page = {
      on(event, fn) {
        if (event === 'console') consoleHandlers.push(fn);
        if (event === 'pageerror') errorHandlers.push(fn);
      },
      async addInitScript(fnOrSource, arg) {
        const source =
          typeof fnOrSource === 'function'
            ? `(${fnOrSource.toString()})(${arg === undefined ? '' : JSON.stringify(arg)});`
            : String(fnOrSource);
        await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source });
      },
      async goto(url) {
        const loaded = cdp.once('Page.loadEventFired', 30000);
        await cdp.send('Page.navigate', { url });
        await loaded;
      },
      async evaluate(fnOrExpr, ...args) {
        const expression =
          typeof fnOrExpr === 'function'
            ? `(${fnOrExpr.toString()})(${args.map((a) => JSON.stringify(a)).join(',')})`
            : String(fnOrExpr);
        const res = await cdp.send('Runtime.evaluate', {
          expression,
          awaitPromise: true,
          returnByValue: true,
        });
        if (res.exceptionDetails) {
          const msg =
            res.exceptionDetails.exception?.description ||
            res.exceptionDetails.text ||
            'Evaluation failed';
          throw new Error(msg);
        }
        return res.result ? res.result.value : undefined;
      },
      async close() {
        pages.delete(page);
        cdp.close();
        await browserCdp.send('Target.closeTarget', { targetId }).catch(() => {});
        await browserCdp.send('Target.disposeBrowserContext', { browserContextId }).catch(() => {});
      },
    };
    pages.add(page);
    return page;
  }

  return {
    backend: 'cdp',
    newPage,
    async close() {
      for (const p of [...pages]) await p.close().catch(() => {});
      browserCdp.close();
      try {
        child.kill('SIGTERM');
      } catch {}
      await new Promise((resolve) => {
        const t = setTimeout(() => {
          try {
            child.kill('SIGKILL');
          } catch {}
          resolve();
        }, 3000);
        child.once('exit', () => {
          clearTimeout(t);
          resolve();
        });
      });
      fs.rmSync(userDataDir, { recursive: true, force: true });
    },
  };
}

// ------------------------------------------------------------------ Unified launcher

export async function launchBrowser({
  viewport = { width: 390, height: 844 },
} = {}) {
  const pw = await tryLoadPlaywrightCore();
  if (pw) {
    const executablePath = findChromiumExecutable() || undefined;
    const browser = await pw.chromium.launch({
      headless: true,
      executablePath,
      args: [
        ...COMMON_CHROME_ARGS,
        ...(shouldUseNoSandbox() ? ['--no-sandbox'] : []),
      ],
    });
    const contexts = new Set();
    return {
      backend: 'playwright-core',
      async newPage({
        width = viewport.width,
        height = viewport.height,
        hasTouch = true,
      } = {}) {
        const ctx = await browser.newContext({
          viewport: { width, height },
          hasTouch,
          isMobile: hasTouch,
          deviceScaleFactor: 2,
        });
        contexts.add(ctx);
        const page = await ctx.newPage();
        const origClose = page.close.bind(page);
        page.close = async () => {
          contexts.delete(ctx);
          await origClose().catch(() => {});
          await ctx.close().catch(() => {});
        };
        return page;
      },
      async close() {
        for (const ctx of [...contexts]) await ctx.close().catch(() => {});
        await browser.close();
      },
    };
  }
  return launchCdpBrowser({ viewport });
}
