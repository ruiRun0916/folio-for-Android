// Standalone local HTTP test server for Folio for Android E2E tests.
// Mirrors the Rust WebView router: strict CSP, bridge injection, one-time /.open/<token> vault,
// and path-traversal protection — with zero modifications to upstream Folio files.
import crypto from 'node:crypto';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, '..', '..');
const BRIDGE_DIR = path.join(REPO_ROOT, 'android', 'bridge');

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.txt': 'text/plain; charset=utf-8',
  '.webmanifest': 'application/manifest+json',
  '.webp': 'image/webp',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.wasm': 'application/wasm',
  '.json': 'application/json; charset=utf-8',
};

// Top-level directories/files under REPO_ROOT that should never be served to the WebView.
const BLOCKED_PREFIXES = ['.git/', '.github/', 'desktop/', 'android/'];

function buildCsp(html) {
  const inlineHashes = [
    ...html.matchAll(/<script(?![^>]*\ssrc=)[^>]*>([\s\S]*?)<\/script>/g),
  ].map((m) => `'sha256-${crypto.createHash('sha256').update(m[1]).digest('base64')}'`);

  return [
    "default-src 'self'",
    `script-src 'self' 'wasm-unsafe-eval' ${inlineHashes.join(' ')}`.trim(),
    "worker-src 'self' blob:",
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: blob: https:",
    "font-src 'self' data: blob:",
    "connect-src 'self' data: blob: https:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
  ].join('; ');
}

function injectBridgeHtml(html) {
  const withEarly = html.replace(
    '<script type="module" src="js/main.js"></script>',
    '<script src="/.android/early.js"></script>\n<script type="module" src="js/main.js"></script>',
  );
  return withEarly.replace(
    '</body>',
    '<script defer src="/.android/bridge.js"></script>\n</body>',
  );
}

export async function startTestServer() {
  const rawIndex = await fsp.readFile(path.join(REPO_ROOT, 'index.html'), 'utf8');
  const injectedIndex = Buffer.from(injectBridgeHtml(rawIndex), 'utf8');
  const csp = buildCsp(rawIndex);

  /** @type {Map<string, { data: Buffer, name: string }>} */
  const vault = new Map();

  const server = http.createServer(async (req, res) => {
    const send404 = () => {
      res.writeHead(404, {
        'content-type': 'text/plain; charset=utf-8',
        'x-content-type-options': 'nosniff',
      });
      res.end('Not found');
    };

    try {
      const rawUrl = req.url || '/';
      const parsed = new URL(rawUrl, 'http://127.0.0.1');
      const rawPath = parsed.pathname;

      // 1. One-time Vault endpoint: /.open/<token>
      if (rawPath.startsWith('/.open/')) {
        const token = rawPath.slice('/.open/'.length);
        const entry = vault.get(token);
        if (!entry) return send404();
        vault.delete(token);
        res.writeHead(200, {
          'content-type': 'application/octet-stream',
          'content-length': String(entry.data.length),
          'cache-control': 'no-store',
          'x-content-type-options': 'nosniff',
        });
        res.end(entry.data);
        return;
      }

      // 2. Android bridge scripts (matches Rust router.rs /.android/{early,bridge}.js)
      if (rawPath === '/.android/early.js' || rawPath === '/.android/bridge.js') {
        const scriptName = path.basename(rawPath);
        const data = await fsp.readFile(path.join(BRIDGE_DIR, scriptName));
        res.writeHead(200, {
          'content-type': 'text/javascript; charset=utf-8',
          'content-security-policy': csp,
          'x-content-type-options': 'nosniff',
          'cache-control': 'no-store',
        });
        res.end(data);
        return;
      }

      // 3. Index HTML with injected bridge scripts
      if (rawPath === '/' || rawPath === '/index.html') {
        res.writeHead(200, {
          'content-type': 'text/html; charset=utf-8',
          'content-security-policy': csp,
          'x-content-type-options': 'nosniff',
          'cache-control': 'no-store',
        });
        res.end(injectedIndex);
        return;
      }

      // 4. Static Folio assets with strict path traversal prevention
      let decoded;
      try {
        decoded = decodeURIComponent(rawPath);
      } catch {
        return send404();
      }
      if (decoded.includes('\0') || decoded.includes('\\')) return send404();
      const segments = decoded.split('/');
      if (segments.some((s) => s === '..')) return send404();

      const rel = decoded.replace(/^\/+/, '');
      if (BLOCKED_PREFIXES.some((prefix) => rel.startsWith(prefix))) return send404();

      const resolved = path.resolve(REPO_ROOT, rel);
      if (!resolved.startsWith(REPO_ROOT + path.sep)) return send404();

      let stat;
      try {
        stat = await fsp.stat(resolved);
      } catch {
        return send404();
      }
      if (!stat.isFile()) return send404();

      const ext = path.extname(resolved).toLowerCase();
      res.writeHead(200, {
        'content-type': MIME_TYPES[ext] || 'application/octet-stream',
        'content-length': String(stat.size),
        'content-security-policy': csp,
        'x-content-type-options': 'nosniff',
      });
      fs.createReadStream(resolved).pipe(res);
    } catch {
      send404();
    }
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}`;

  return {
    baseUrl,
    port,
    csp,
    lendBuffer(data, name) {
      const buf = Buffer.isBuffer(data) ? data : Buffer.from(data);
      const token = crypto.randomUUID();
      vault.set(token, { data: buf, name });
      return { token, url: `${baseUrl}/.open/${token}`, path: `/.open/${token}`, name };
    },
    close() {
      return new Promise((resolve) => server.close(() => resolve()));
    },
  };
}
