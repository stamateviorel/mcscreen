// Browser test of the mcscreen web interface (Playwright, headless Chromium,
// phone-sized touch screen).  usage: node browsertest.js <port> <password> <shots-dir>
// Expects two sessions "aa" and "bb" in the SCREENDIR of the environment.
const { chromium } = require('playwright');
const { execSync, spawn } = require('child_process');

const [PORT, PASSWORD, SHOTS] = process.argv.slice(2);
const URL = `https://127.0.0.1:${PORT}/`;
let passed = 0, failed = 0;
const check = (name, cond, extra = '') => {
  if (cond) { passed++; console.log(`PASS  ${name}`); }
  else { failed++; console.log(`FAIL  ${name} ${extra}`); }
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const screenLs = () => { try { return execSync('screen -ls', { encoding: 'utf8' }); } catch (e) { return e.stdout || ''; } };

// Text on the visible terminal.
const text = (page) => page.evaluate(() => {
  const v = state.open.get(state.current);
  return v ? screenText(v.term) : '';
});
async function waitText(page, needle, ms = 8000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if ((await text(page)).includes(needle)) return true;
    await sleep(100);
  }
  return false;
}
async function waitFor(fn, ms = 8000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await fn()) return true;
    await sleep(100);
  }
  return false;
}
const type = async (page, s) => { await page.keyboard.type(s); await page.keyboard.press('Enter'); };
const chip = (page, name) => page.locator('#chips .chip', { hasText: new RegExp(`^${name}( \\(\\d+\\))?$`) });
const current = (page) => page.evaluate(() => state.current);

(async () => {
  const browser = await chromium.launch({ args: ['--ignore-certificate-errors'] });
  const phone = { viewport: { width: 412, height: 780 }, hasTouch: true, isMobile: true, deviceScaleFactor: 2,
    ignoreHTTPSErrors: true, permissions: ['clipboard-read', 'clipboard-write'] };
  const ctx = await browser.newContext(phone);
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(`pageerror: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') errors.push(`console: ${m.text()}`); });

  // ── sign in ──
  await page.goto(URL);
  check('sign-in form is shown first', await page.locator('#login').isVisible() && !(await page.locator('#app').isVisible()));
  await page.screenshot({ path: `${SHOTS}/1-login.png` });
  await page.fill('#password', 'not-the-password');
  await page.tap('#login button');
  check('wrong password shows a message', await waitFor(async () => (await page.textContent('#login-error')).includes('Wrong password')));
  await page.fill('#password', PASSWORD);
  await page.tap('#login button');
  check('right password opens the app', await waitFor(() => page.locator('#app').isVisible()));
  errors.length = 0; // the two 401 answers above are logged by the browser as errors

  // ── sessions ──
  check('sessions are listed as tabs', await waitFor(async () => (await page.locator('#chips .chip').count()) === 2));
  check('nothing is opened by itself when there are several', (await current(page)) === null && await page.locator('#empty').isVisible());
  await chip(page, 'aa').tap();
  check('tapping a session opens a terminal', await waitFor(async () => (await current(page) || '').endsWith('.aa')) && await waitFor(() => page.locator('.term .xterm').first().isVisible()));
  await sleep(800);
  await type(page, 'echo hi-$((40+2)); stty size');
  check('typing works and output shows', await waitText(page, 'hi-42'));
  const size = await page.evaluate(() => { const t = state.open.get(state.current).term; return `${t.rows} ${t.cols}`; });
  check(`session has the size of the page's terminal (${size})`, await waitText(page, size));
  check('session is attached', /\.aa\s.*Attached/.test(screenLs()));
  await page.screenshot({ path: `${SHOTS}/2-terminal.png` });

  // ── layout ──
  const lay = await page.evaluate(() => {
    const r = (s) => document.querySelector(s).getBoundingClientRect();
    const keys = [...document.querySelectorAll('#keys button')].map((b) => b.getBoundingClientRect());
    return { docW: document.documentElement.scrollWidth, winW: innerWidth, top: r('#top'), keys: r('#keys'),
      terms: r('#terms'), minKeyH: Math.min(...keys.map((k) => k.height)), minKeyW: Math.min(...keys.map((k) => k.width)),
      xterm: document.querySelector('.term:not([hidden]) .xterm-screen').getBoundingClientRect(), h: innerHeight };
  });
  check('page does not scroll sideways', lay.docW <= lay.winW, JSON.stringify(lay));
  check('bars sit at the very top and bottom', lay.top.top === 0 && Math.abs(lay.keys.bottom - lay.h) < 1, JSON.stringify(lay));
  check(`touch targets are big enough (${Math.round(lay.minKeyW)}x${Math.round(lay.minKeyH)})`, lay.minKeyH >= 40 && lay.minKeyW >= 44);
  check('terminal fills the space between the bars', lay.xterm.width > lay.terms.width - 16 && lay.xterm.height > lay.terms.height - 24, JSON.stringify(lay));

  // ── key bar ──
  await type(page, 'sleep 300');
  await sleep(400);
  await page.locator('#keys [data-mod=ctrl]').tap();
  check('Ctrl key lights up', await page.locator('#keys [data-mod=ctrl]').evaluate((b) => b.classList.contains('on')));
  await page.keyboard.type('c');
  await type(page, 'echo after-$((2+3))');
  check('Ctrl then c interrupts a program', await waitText(page, 'after-5', 5000));
  check('Ctrl switches itself off again', !(await page.locator('#keys [data-mod=ctrl]').evaluate((b) => b.classList.contains('on'))));
  check('key bar keeps the terminal focused (keyboard stays up)', await page.evaluate(() => document.activeElement && document.activeElement.classList.contains('xterm-helper-textarea')));
  await type(page, 'clear');
  await type(page, 'echo once-$((3+4))');
  await waitText(page, 'once-7');
  await page.locator('#keys [data-seq=up]').tap();
  await page.keyboard.press('Enter');
  check('Up key recalls the last command', await waitFor(async () => ((await text(page)).match(/once-7/g) || []).length >= 2));
  await page.keyboard.type('echo tab-comp; ls /etc/host');
  await page.locator('#keys [data-seq=tab]').tap();
  check('Tab key completes', await waitText(page, '/etc/host'));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await type(page, 'vim -u NONE webvim.txt');
  await waitText(page, 'webvim.txt');
  await page.keyboard.type('ihello');
  await page.locator('#keys [data-seq=esc]').tap();
  await type(page, ':wq');
  check('Esc key works (vim saved the file)', await waitFor(() => { try { return execSync('cat webvim.txt', { encoding: 'utf8' }).trim() === 'hello'; } catch (_) { return false; } }));

  // ── tabs inside a session ──
  await page.locator('#keys [data-tab=new]').tap();
  check('+Tab adds a tab (count shown on the session)', await waitFor(async () => (await chip(page, 'aa').textContent()).includes('(2)')));
  await type(page, 'echo second-tab');
  await waitText(page, 'second-tab');
  await page.locator('#keys [data-tab=prev]').tap();
  const prevOk = await waitFor(async () => { const t = await text(page); return t.includes('webvim.txt') && !t.includes('second-tab'); });
  check('‹Tab goes to the other tab', prevOk, JSON.stringify(await text(page)));
  await page.locator('#keys [data-tab=next]').tap();
  check('Tab› comes back', await waitText(page, 'second-tab'));

  // ── several sessions ──
  await chip(page, 'bb').tap();
  await waitFor(async () => (await current(page) || '').endsWith('.bb'));
  await sleep(600);
  await type(page, 'echo in-bb');
  check('second session opens next to the first', await waitText(page, 'in-bb') && (await page.evaluate(() => state.open.size)) === 2);
  check('both stay attached', /\.aa\s.*Attached/.test(screenLs()) && /\.bb\s.*Attached/.test(screenLs()));
  await chip(page, 'aa').tap();
  check('switching back is instant and keeps the screen', await waitText(page, 'second-tab', 1500));
  await page.screenshot({ path: `${SHOTS}/3-two-sessions.png` });

  // ── keys bound in the session: Ctrl-a . goes to the next session ──
  await page.keyboard.press('Control+a'); await page.keyboard.type('.');
  check('Ctrl-a . switches to the next session', await waitFor(async () => (await current(page) || '').endsWith('.bb')));
  await sleep(500);

  // ── menu ──
  await page.tap('#more');
  check('menu opens and shows the version', await page.locator('#menu').isVisible() && /mcscreen \d+\.\d+/.test(await page.textContent('#version')));
  await page.screenshot({ path: `${SHOTS}/4-menu.png` });
  const colsBefore = await page.evaluate(() => state.open.get(state.current).term.cols);
  await page.locator('#menu [data-act=bigger]').tap();
  await page.locator('#menu [data-act=bigger]').tap();
  const colsAfter = await page.evaluate(() => state.open.get(state.current).term.cols);
  check(`bigger text means fewer columns (${colsBefore} -> ${colsAfter})`, colsAfter < colsBefore);
  await page.locator('#menu [data-act=smaller]').tap();
  await page.locator('#menu [data-act=smaller]').tap();
  await page.locator('#menu [data-act=copy]').tap();
  check('copy shows the screen text', await waitFor(async () => (await page.inputValue('#ask-text')).includes('in-bb')));
  check('and puts it on the clipboard', (await page.evaluate(() => navigator.clipboard.readText())).includes('in-bb'));
  await page.tap('#ask-ok');
  await page.evaluate(() => navigator.clipboard.writeText('echo pasted-$((5+5))'));
  await page.tap('#more');
  await page.locator('#menu [data-act=paste]').tap();
  await waitText(page, 'echo pasted-');
  await page.keyboard.press('Enter');
  check('paste from the clipboard', await waitText(page, 'pasted-10'), JSON.stringify(await text(page)));

  // rename
  await page.tap('#more');
  await page.locator('#menu [data-act=rename]').tap();
  await page.fill('#ask-input', 'two words');
  await page.tap('#ask-ok');
  check('bad name shows the reason and keeps the dialog', await waitFor(async () => (await page.textContent('#ask-error')).length > 0) && await page.locator('#ask').isVisible());
  await page.fill('#ask-input', 'renamed');
  await page.tap('#ask-ok');
  check('rename', await waitFor(async () => (await chip(page, 'renamed').count()) === 1) && /\.renamed\s/.test(screenLs()));

  // new session
  await page.tap('#add');
  await page.fill('#ask-input', 'fresh');
  await page.tap('#ask-ok');
  check('new session is created and opened', await waitFor(async () => (await current(page) || '').endsWith('.fresh')) && /\.fresh\s/.test(screenLs()));
  await sleep(600);
  await type(page, 'echo in-fresh');
  check('new session is usable', await waitText(page, 'in-fresh'));

  // the session ends
  await type(page, 'exit');
  check('typing exit closes the view and the tab', await waitFor(async () => (await chip(page, 'fresh').count()) === 0) && !/\.fresh\s/.test(screenLs()));

  // kill
  await chip(page, 'renamed').tap();
  await sleep(500);
  await page.tap('#more');
  await page.locator('#menu [data-act=kill]').tap();
  check('kill asks first', await page.locator('#ask').isVisible() && (await page.textContent('#ask-title')).includes('renamed'));
  await page.tap('#ask-cancel');
  check('cancel keeps the session', /\.renamed\s/.test(screenLs()));
  await page.tap('#more');
  await page.locator('#menu [data-act=kill]').tap();
  await page.tap('#ask-ok');
  check('kill removes the session', await waitFor(async () => (await chip(page, 'renamed').count()) === 0 && !/\.renamed\s/.test(screenLs())));

  // ── on-screen keyboard: the page shrinks, the session follows ──
  await chip(page, 'aa').tap();
  await sleep(400);
  await page.setViewportSize({ width: 412, height: 420 });
  await sleep(600);
  const small = await page.evaluate(() => { const t = state.open.get(state.current).term; return `${t.rows} ${t.cols}`; });
  await type(page, 'clear; stty size');
  check(`smaller page (keyboard open) resizes the session (${small})`, await waitText(page, small));
  const bar = await page.evaluate(() => document.querySelector('#keys').getBoundingClientRect().bottom - innerHeight);
  check('key bar stays above the keyboard', Math.abs(bar) < 1);
  await page.screenshot({ path: `${SHOTS}/5-keyboard-open.png` });
  await page.setViewportSize({ width: 780, height: 412 });
  await sleep(600);
  const land = await page.evaluate(() => { const t = state.open.get(state.current).term; return `${t.rows} ${t.cols}`; });
  await type(page, 'clear; stty size');
  check(`landscape works (${land})`, await waitText(page, land));
  await page.setViewportSize({ width: 412, height: 780 });
  await sleep(400);

  // ── the same session on another device ──
  const ctx2 = await browser.newContext(phone);
  const page2 = await ctx2.newPage();
  await page2.goto(URL);
  await page2.fill('#password', PASSWORD);
  await page2.tap('#login button');
  await waitFor(() => page2.locator('#app').isVisible());
  await chip(page2, 'aa').tap();
  check('opening it elsewhere: first device is told', await waitFor(async () => (await page.locator('#overlay').isVisible()) && (await page.textContent('#overlay-text')).includes('another device')));
  await page.screenshot({ path: `${SHOTS}/6-taken.png` });
  await sleep(500);
  await type(page2, 'echo from-two');
  check('second device works', await waitText(page2, 'from-two'));
  await sleep(1500);
  check('the two do not fight over it', await page.locator('#overlay').isVisible() && !(await page2.locator('#overlay').isVisible()));
  await page.tap('#overlay-btn');
  check('"Take it back" works', await waitFor(async () => !(await page.locator('#overlay').isVisible())) && await waitText(page, 'from-two'));
  await ctx2.close();

  // ── only one session at a time ──
  await execSync('screen -dmS cc');
  await waitFor(async () => (await chip(page, 'cc').count()) === 1);
  await page.tap('#more');
  await page.locator('#multi').uncheck();
  await page.locator('#menu [data-act=dismiss]').tap();
  await chip(page, 'cc').tap();
  check('single mode: opening one closes the other', await waitFor(async () => (await page.evaluate(() => state.open.size)) === 1 && (await current(page)).endsWith('.cc')));
  check('the closed one was released, not killed', await waitFor(() => /\.aa\s.*Detached/.test(screenLs())));
  await page.tap('#more');
  await page.locator('#multi').check();
  await page.locator('#menu [data-act=dismiss]').tap();

  // ── connection lost and back ──
  await sleep(500);
  await type(page, 'echo before-drop');
  await waitText(page, 'before-drop');
  execSync('kill $(cat server.pid)');
  check('server gone: the page says so', await waitFor(async () => (await page.locator('#overlay').isVisible()) && (await page.textContent('#overlay-text')).includes('Reconnecting')));
  check('session survives the server stopping', /\.cc\s/.test(screenLs()));
  const srv = spawn(process.env.BIN, ['--web', 'run'], { detached: true, stdio: 'ignore' });
  require('fs').writeFileSync('server.pid', String(srv.pid));
  srv.unref();
  check('server back: the page reconnects by itself', await waitFor(async () => !(await page.locator('#overlay').isVisible()), 20000) && await waitText(page, 'before-drop'));
  await type(page, 'echo after-drop');
  check('and the terminal works again', await waitText(page, 'after-drop'));

  // ── installable app ──
  const sw = await waitFor(() => page.evaluate(async () => !!(await navigator.serviceWorker.getRegistration()) && (await caches.keys()).some((k) => k.startsWith('mcscreen-'))), 8000);
  check('service worker registered and app files cached', sw);
  const manifest = await page.evaluate(async () => (await fetch(document.querySelector('link[rel=manifest]').href)).json());
  check('manifest: standalone app with icons', manifest.display === 'standalone' && manifest.icons.length >= 2 && manifest.start_url === '/');
  await page.reload();
  check('reload stays signed in and lists sessions', await waitFor(async () => (await page.locator('#chips .chip').count()) >= 2));

  // ── sign out ──
  await page.tap('#more');
  await page.locator('#menu [data-act=logout]').tap();
  check('sign out returns to the sign-in form', await waitFor(() => page.locator('#login').isVisible()));
  await page.reload();
  check('and stays signed out', await waitFor(() => page.locator('#login').isVisible()));
  check('sessions were released', await waitFor(() => !/Attached/.test(screenLs())));

  const real = errors.filter((e) => !/Failed to load resource.*(401|400|net::ERR_CONNECTION_REFUSED)|WebSocket connection to .* failed|ERR_CONNECTION_REFUSED|Failed to fetch/.test(e));
  check('no JavaScript errors', real.length === 0, JSON.stringify(real));

  await browser.close();
  console.log(`\nRESULT: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error('TEST CRASHED:', e); process.exit(2); });
