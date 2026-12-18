import { chromium, expect } from '@playwright/test';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import assert from 'node:assert/strict';

const customRoot = await mkdtemp(path.join(tmpdir(), 'saku-cache-smoke-'));
const review = path.resolve('.impeccable/review/cache');
await mkdir(review, { recursive: true });
await writeFile(path.join(customRoot, 'dummy-1.log'), Buffer.alloc(64 * 1024, 65));
await mkdir(path.join(customRoot, 'nested'), { recursive: true });
await writeFile(path.join(customRoot, 'nested', 'dummy-2.tmp'), Buffer.alloc(32 * 1024, 66));

const app = spawn(path.resolve('src-tauri/target/debug/saku.exe'), [], {
  windowsHide: true,
  env: process.env,
  stdio: ['ignore', 'pipe', 'pipe'],
});

let browser;
let activePage;
let logs = '';
app.stderr.on('data', data => { logs += data; });
app.stdout.on('data', data => { logs += data; });
app.on('error', error => { logs += error; });

try {
  let endpoint;
  for (let attempt = 0; attempt < 100; attempt++) {
    try {
      const response = await fetch('http://127.0.0.1:19344/json/version');
      endpoint = (await response.json()).webSocketDebuggerUrl;
      break;
    } catch {
      await new Promise(resolve => setTimeout(resolve, 250));
    }
  }
  assert.ok(endpoint, `Desktop WebView2 did not start: ${logs}`);
  browser = await chromium.connectOverCDP(endpoint);
  const page = browser.contexts()[0].pages()[0];
  activePage = page;
  const errors = [];
  page.on('pageerror', error => errors.push(String(error)));

  await page.waitForSelector('#nav-cache');
  await page.setViewportSize({ width: 1240, height: 820 });
  await page.evaluate(() => document.fonts.ready);

  // Switch to Pembersih Cache -> triggers automatic initial scan
  await page.locator('#nav-cache').click();
  await expect(page).toHaveTitle('Pembersih Cache · Saku');
  await expect(page.locator('#cache-drives .drive-card').first()).toBeVisible({ timeout: 30000 });
  await expect(page.locator('#cache-reclaim-badge')).toContainText('Bisa dibersihkan:', { timeout: 30000 });

  // Verify default checkboxes are all unchecked
  const checkedCount = await page.locator('#cache-list-area input[type="checkbox"]:checked').count();
  assert.equal(checkedCount, 0, 'Checkboxes must default to unchecked after scan');
  await expect(page.locator('#cache-clean')).toBeDisabled();
  await page.screenshot({ path: path.join(review, 'overview.png'), fullPage: true });

  // Verify backend guardrail blocks C:\Windows via real IPC
  const blockedError = await page.evaluate(async () => {
    try {
      await window.__TAURI_INTERNALS__.invoke('add_custom_cache_folder', {
        name: 'Blocked',
        path: 'C:\\Windows',
        cleanable: true,
      });
      return null;
    } catch (err) {
      return String(err);
    }
  });
  assert.ok(blockedError && blockedError.includes('Windows'), `Expected Windows guardrail error, got: ${blockedError}`);

  // Add isolated custom folder via real Rust IPC, then clean it via UI
  await page.evaluate(async folderPath => {
    await window.__TAURI_INTERNALS__.invoke('add_custom_cache_folder', {
      name: 'Uji Smoke Cache',
      path: folderPath,
      cleanable: true,
    });
  }, customRoot);

  // Rescan to display the newly added custom folder cleanly
  await page.locator('#cache-rescan').click();
  const customRow = page.locator('.cache-row', { hasText: 'Uji Smoke Cache' });
  await expect(customRow).toBeVisible({ timeout: 30000 });
  await expect(customRow).toContainText('96,0 KB');

  // Check only the custom row and click Bersihkan terpilih -> confirm dialog
  await customRow.locator('input[type="checkbox"]').check();
  await expect(page.locator('#cache-clean')).toBeEnabled();
  await page.screenshot({ path: path.join(review, 'selected.png'), fullPage: true });

  await page.locator('#cache-clean').click();
  await expect(page.locator('#confirm-dialog')).toBeVisible();
  await page.locator('#confirm-accept').click();

  await expect(page.locator('#cache-message')).toContainText('96,0 KB berhasil dibebaskan', { timeout: 30000 });
  assert.deepEqual(await readdir(customRoot), [], 'Custom folder contents must be removed while root folder stays');

  // Remove the custom folder from watched list via UI
  const updatedCustomRow = page.locator('.cache-row', { hasText: 'Uji Smoke Cache' });
  await expect(updatedCustomRow).toBeVisible();
  await updatedCustomRow.locator('button[aria-label*="Hapus Uji Smoke Cache"]').click();
  await expect(page.locator('#confirm-dialog')).toBeVisible();
  await page.locator('#confirm-accept').click();
  await expect(page.locator('.cache-row', { hasText: 'Uji Smoke Cache' })).toHaveCount(0, { timeout: 30000 });

  assert.deepEqual(errors, [], `Page errors: ${errors.join('\n')}`);
  console.log('Cache Cleaner native WebView2 smoke test passed.');
} finally {
  if (activePage) await activePage.evaluate(() => window.__TAURI_INTERNALS__.invoke('plugin:window|close', { label: 'main' })).catch(() => {});
  if (browser) await browser.close().catch(() => {});
  const exited = await Promise.race([
    new Promise(resolve => app.once('exit', () => resolve(true))),
    new Promise(resolve => setTimeout(() => resolve(false), 3000)),
  ]);
  if (!exited) app.kill();
  await rm(customRoot, { recursive: true, force: true }).catch(() => {});
}
