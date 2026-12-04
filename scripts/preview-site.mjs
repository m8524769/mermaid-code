#!/usr/bin/env node
// Local static preview server for site/ with Cloudflare Pages-style clean URLs
// (/download -> download.html, /changelog -> changelog.html).
//
// Usage:
//   pnpm preview:site
//   PORT=8080 node scripts/preview-site.mjs

import { createReadStream, existsSync, realpathSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const siteDir = realpathSync(resolve(fileURLToPath(new URL('../site', import.meta.url))));
const sitePrefix = siteDir.endsWith(sep) ? siteDir : `${siteDir}${sep}`;
const port = Number(process.env.PORT) || 4173;
const host = process.env.HOST || '127.0.0.1';

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.webp': 'image/webp',
  '.woff2': 'font/woff2',
  '.ico': 'image/x-icon',
  '.xml': 'application/xml; charset=utf-8',
  '.txt': 'text/plain; charset=utf-8'
};

const server = createServer((req, res) => {
  let urlPath;
  try {
    urlPath = decodeURIComponent((req.url || '/').split('?')[0]);
  } catch {
    res.writeHead(400, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Bad Request');
    return;
  }

  const relative = urlPath === '/' ? 'index.html' : urlPath.replace(/^\/+/, '');
  const baseResolved = resolve(siteDir, relative);
  if (baseResolved !== siteDir && !baseResolved.startsWith(sitePrefix)) {
    res.writeHead(403, { 'Content-Type': 'text/plain; charset=utf-8' });
    res.end('Forbidden');
    return;
  }

  // Clean URL resolution (e.g. /download -> /download.html, /dir -> /dir/index.html)
  const candidates = [relative, `${relative}.html`, join(relative, 'index.html')];
  for (const rel of candidates) {
    const candidate = resolve(siteDir, rel);
    if (!candidate.startsWith(sitePrefix)) continue;
    if (!existsSync(candidate)) continue;
    const realPath = realpathSync(candidate);
    if (!realPath.startsWith(sitePrefix)) continue;
    if (!statSync(realPath).isFile()) continue;

    const contentType = MIME[extname(realPath).toLowerCase()] || 'application/octet-stream';
    res.writeHead(200, { 'Content-Type': contentType, 'Cache-Control': 'no-store' });
    createReadStream(realPath).pipe(res);
    return;
  }

  res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
  res.end('404 Not Found');
});

server.listen(port, host, () => {
  const base = `http://${host}:${port}`;
  console.log(`Mermaid Code site preview running:`);
  console.log(`  Home:      ${base}/`);
  console.log(`  Download:  ${base}/download`);
  console.log(`  Changelog: ${base}/changelog`);
});
