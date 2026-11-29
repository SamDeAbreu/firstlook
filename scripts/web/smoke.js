// End-to-end check of the browser front end: load the page that
// `firstlook serve FILE` prints, in headless Chromium, and wait until the
// app has connected and opened FILE (which a served file does by itself).
// Fails on page errors, Rust panics, or a timeout.
//
//   node scripts/web/smoke.js URL [SCREENSHOT.png]
//
// Uses `playwright` or `playwright-core`; CHROME=/path/to/chrome picks the
// browser binary. WebGL runs on SwiftShader, so no GPU is needed.
let pw;
try { pw = require('playwright'); } catch { pw = require('playwright-core'); }

(async () => {
  const [url, shot] = process.argv.slice(2);
  if (!url) { console.error('usage: smoke.js URL [SCREENSHOT]'); process.exit(2); }
  const browser = await pw.chromium.launch({
    executablePath: process.env.CHROME || undefined,
    args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--no-sandbox'],
  });
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const problems = [];
  let opened = null;
  page.on('pageerror', (e) => problems.push('page error: ' + e.message));
  page.on('console', (m) => {
    const t = m.text();
    if (/panicked|RuntimeError|unreachable/.test(t)) problems.push('console: ' + t);
    const o = t.match(/opened (ssh:\/\/\S+)/);
    if (o) opened = o[1];
  });
  await page.goto(url);
  const t0 = Date.now();
  while (!opened && !problems.length && Date.now() - t0 < 90000) {
    await page.waitForTimeout(500);
  }
  // Let tiles arrive and draw.
  if (opened) await page.waitForTimeout(4000);
  if (shot) await page.screenshot({ path: shot });
  const status = await page.evaluate(() => {
    const s = document.getElementById('firstlook_status');
    return s ? s.textContent : null;
  });
  await browser.close();
  if (problems.length) { console.error(problems.join('\n')); process.exit(1); }
  if (!opened) { console.error('the app did not open the served file in time' + (status ? ': ' + status : '')); process.exit(1); }
  console.log('ok: the browser app connected and opened ' + opened);
})().catch((e) => { console.error(e); process.exit(1); });
