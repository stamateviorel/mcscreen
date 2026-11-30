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
  check('sign-in page shows this server\'s name and colour', await waitFor(async () => (await page.textContent('#login h1')) === 'Test box')
    && (await page.title()) === 'Test box'
    && (await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue('--accent').trim())) === '#ff9f43');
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
  check('page title names the session and its program', await waitFor(async () => (await page.title()) === 'aa (bash) - Test box'), await page.title());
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
    const keys = [...document.querySelectorAll('#keys button')].map((b) => b.getBoundingClientRect()).filter((k) => k.width > 0);
    return { docW: document.documentElement.scrollWidth, winW: innerWidth, top: r('#top'), keys: r('#keys'),
      terms: r('#terms'), minKeyH: Math.min(...keys.map((k) => k.height)), minKeyW: Math.min(...keys.map((k) => k.width)),
      xterm: document.querySelector('.term:not([hidden]) .xterm-screen').getBoundingClientRect(), h: innerHeight };
  });
  check('page does not scroll sideways', lay.docW <= lay.winW, JSON.stringify(lay));
  check('bars sit at the very top and bottom', lay.top.top === 0 && Math.abs(lay.keys.bottom - lay.h) < 1, JSON.stringify(lay));
  check(`touch targets are big enough (${Math.round(lay.minKeyW)}x${Math.round(lay.minKeyH)})`, lay.minKeyH >= 40 && lay.minKeyW >= 44);
  check('terminal fills the space between the bars', lay.xterm.width > lay.terms.width - 24 && lay.xterm.height > lay.terms.height - 24, JSON.stringify(lay));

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
  await type(page, 'clear');
  await page.keyboard.type('ls /etc/hostn');
  await page.locator('#keys [data-seq=tab]').tap();
  check('Tab key completes', await waitText(page, '/etc/hostname'));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await type(page, 'vim -u NONE webvim.txt');
  await waitText(page, 'webvim.txt');
  await page.keyboard.type('ihello');
  await page.locator('#keys [data-seq=esc]').tap();
  await type(page, ':wq');
  check('Esc key works (vim saved the file)', await waitFor(() => { try { return execSync('cat webvim.txt', { encoding: 'utf8' }).trim() === 'hello'; } catch (_) { return false; } }));

  // ── on-screen keyboard only when asked for ──
  const kbdMode = () => page.evaluate(() => state.open.get(state.current).term.textarea.inputMode);
  const focused = () => page.evaluate(() => document.activeElement.classList.contains('xterm-helper-textarea'));
  if ((await kbdMode()) !== 'none') await page.locator('#kbd').tap();
  check('keyboard not asked for: the input wants no on-screen keyboard', (await kbdMode()) === 'none', await kbdMode());
  check('but the terminal still has the focus (real keyboards work)', await focused());
  await page.locator('#kbd').tap();
  check('keyboard button brings the keyboard up', (await kbdMode()) === 'text' && await focused());
  check('and the button shows it is on', await page.evaluate(() => document.querySelector('#kbd').classList.contains('on')));
  await page.keyboard.type('echo kbd-$((8+1))'); await page.keyboard.press('Enter');
  check('and typing works right away', await waitText(page, 'kbd-9'));
  await page.locator('#kbd').tap();
  check('pressed again, it puts the keyboard away', (await kbdMode()) === 'none');
  await page.locator('#kbd').tap();
  // keyboard showing (page much shorter), then put away with the phone's back button
  await page.setViewportSize({ width: 412, height: 430 });
  await sleep(300);
  check('(keyboard showing)', (await kbdMode()) === 'text');
  await page.setViewportSize({ width: 412, height: 780 });
  await sleep(300);
  check('keyboard put away on the phone: it stays away', (await kbdMode()) === 'none', await kbdMode());
  await page.locator('#keys [data-seq=up]').tap();
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  check('using the key bar does not bring it back', (await kbdMode()) === 'none' && await focused());
  await page.locator('.term:not([hidden])').tap({ position: { x: 150, y: 200 } });
  check('a tap on the terminal brings it up', (await kbdMode()) === 'text' && await focused());
  await page.locator('#kbd').tap();

  // ── function keys ──
  await type(page, 'clear; cat -v');
  await sleep(300);
  await page.locator('#fn').tap();
  check('Fn shows the F-key row', await page.locator('#keys [data-seq=f1]').isVisible() && !(await page.locator('#keys [data-seq=esc]').isVisible()));
  await page.screenshot({ path: `${SHOTS}/7-fn-row.png` });
  await page.locator('#keys [data-seq=f1]').tap();
  await page.locator('#keys [data-seq=f8]').tap();
  await page.locator('#keys [data-seq=f10]').tap();
  await page.locator('#keys [data-seq=del]').tap();
  check('F1, F8, F10 and Del reach the program', await waitText(page, '^[OP^[[19~^[[21~^[[3~'), JSON.stringify(await text(page)));
  check('Fn row keeps the terminal focused', await page.evaluate(() => document.activeElement.classList.contains('xterm-helper-textarea')));
  await page.locator('#fn').tap();
  check('Fn again brings the usual keys back', await page.locator('#keys [data-seq=esc]').isVisible() && !(await page.locator('#keys [data-seq=f1]').isVisible()));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('c');

  // ── scrolling back ──
  await type(page, 'clear; seq 1 300');
  await waitText(page, '300');
  const hist = () => page.evaluate(() => { const b = state.open.get(state.current).term.buffer.active; return { top: b.viewportY, base: b.baseY }; });
  let h = await hist();
  check(`output that scrolled off is kept (${h.base} lines)`, h.base >= 250 && h.top === h.base, JSON.stringify(h));
  check('no "newest" button while at the bottom', !(await page.locator('#bottom').isVisible()));
  // A finger dragged down the screen, as real touch events.
  const cdp = await ctx.newCDPSession(page);
  const swipe = async (fromY, toY) => {
    const pt = (y) => [{ x: 200, y, id: 1 }];
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: pt(fromY) });
    for (let i = 1; i <= 10; i++) {
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: pt(fromY + ((toY - fromY) * i) / 10) });
      await sleep(16);
    }
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await sleep(700);
  };
  await swipe(250, 600);
  const up = await hist();
  check(`swiping down with a finger scrolls back (${up.base - up.top} lines)`, up.top < up.base - 5, JSON.stringify(up));
  const seen = await text(page);
  check('earlier output is on screen', /\b2[0-9][0-9]\b/.test(seen) && !seen.includes('300'), JSON.stringify(seen.slice(0, 80)));
  check('"newest" button appears', await page.locator('#bottom').isVisible());
  await page.screenshot({ path: `${SHOTS}/8-scrolled-back.png` });
  await swipe(300, 150);
  const down = await hist();
  check('swiping up scrolls forward again', down.top > up.top, JSON.stringify(down));
  await swipe(250, 600);
  await page.locator('#bottom').tap();
  h = await hist();
  check('"newest" button jumps to the bottom and hides', h.top === h.base && !(await page.locator('#bottom').isVisible()));
  check('it leaves the focus alone (the keyboard stays as it was)', await focused());
  check('scrolling with a finger does not ask for the keyboard', (await kbdMode()) === 'none', await kbdMode());
  await swipe(250, 600);
  await page.keyboard.type('echo typed-after-scroll');
  await page.keyboard.press('Enter');
  h = await hist();
  check('typing jumps back to the bottom', await waitText(page, 'typed-after-scroll') && h.top === h.base);
  // The same with the phone's keyboard up (page much shorter).
  await page.locator('#kbd').tap();
  await page.setViewportSize({ width: 412, height: 430 });
  await sleep(400);
  await swipe(120, 300);
  h = await hist();
  check('keyboard up: a finger still scrolls back', h.top < h.base, JSON.stringify(h));
  check('keyboard up: "newest" button shows', await page.locator('#bottom').isVisible());
  await page.screenshot({ path: `${SHOTS}/10-keyboard-scrolled.png` });
  const nb = await page.locator('#bottom').boundingBox();
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: nb.x + nb.width / 2, y: nb.y + nb.height / 2, id: 1 }] });
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
  await sleep(400);
  h = await hist();
  check('keyboard up: "newest" button jumps to the bottom', h.top === h.base && !(await page.locator('#bottom').isVisible()), JSON.stringify(h));
  check('keyboard up: the keyboard stays', (await kbdMode()) === 'text' && await focused());
  await page.setViewportSize({ width: 412, height: 780 });
  await sleep(400);
  await page.mouse.move(200, 300);
  await page.mouse.wheel(0, -600);
  await sleep(400);
  h = await hist();
  check('mouse wheel scrolls back too', h.top < h.base, JSON.stringify(h));
  await page.locator('#bottom').tap();
  await type(page, 'clear');
  await sleep(300);

  // ── held keys, pinch, long press ──
  await type(page, 'clear; cat -v');
  await sleep(300);
  await page.locator('#fn').tap();
  const f7 = await page.locator('#keys [data-seq=f1]').boundingBox();
  const hold = (type, pts) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: pts });
  await hold('touchStart', [{ x: f7.x + f7.width / 2, y: f7.y + f7.height / 2, id: 1 }]);
  await sleep(900);
  await hold('touchEnd', []);
  await sleep(300);
  const reps = ((await text(page)).match(/\^\[OP/g) || []).length;
  check(`a held key repeats (${reps} times in 0.9 s)`, reps >= 4 && reps <= 12);
  await sleep(400);
  const after = ((await text(page)).match(/\^\[OP/g) || []).length;
  check('and stops when the finger lifts', after === reps);
  await page.locator('#fn').tap();
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('c');
  const fontBefore = await page.evaluate(() => state.font);
  const two = (d) => [{ x: 206 - d, y: 300, id: 1 }, { x: 206 + d, y: 300, id: 2 }];
  await hold('touchStart', two(40));
  for (const d of [45, 50, 55, 60]) { await hold('touchMove', two(d)); await sleep(20); }
  await hold('touchEnd', []);
  await sleep(300);
  const fontBig = await page.evaluate(() => state.font);
  check(`pinching out makes the text bigger (${fontBefore} -> ${fontBig})`, fontBig > fontBefore);
  const zoomSize = await page.evaluate(() => { const t = state.open.get(state.current).term; return `${t.rows} ${t.cols}`; });
  await type(page, 'clear; stty size');
  check(`the session follows the new size (${zoomSize})`, await waitText(page, zoomSize), JSON.stringify(await text(page)));
  check('pinching does not zoom the page itself', (await page.evaluate(() => window.visualViewport.scale)) === 1);
  await hold('touchStart', two(60));
  for (const d of [55, 50, 45, 40]) { await hold('touchMove', two(d)); await sleep(20); }
  await hold('touchEnd', []);
  await sleep(300);
  check('pinching in makes it smaller again', (await page.evaluate(() => state.font)) === fontBefore);
  // ── copy and paste by touch ──
  await type(page, 'clear; echo COPYME-123 and more words');
  await waitText(page, 'COPYME-123 and');
  // Page position of a piece of text on the terminal (its last occurrence).
  const where = (needle, offset = 2) => page.evaluate(([needle, offset]) => {
    const t = state.open.get(state.current).term;
    const b = t.buffer.active;
    const box = document.querySelector('.term:not([hidden]) .xterm-screen').getBoundingClientRect();
    for (let y = t.rows - 1; y >= 0; y--) {
      const x = b.getLine(b.viewportY + y).translateToString(false).lastIndexOf(needle);
      if (x >= 0) return { x: box.left + (x + offset + 0.5) * (box.width / t.cols), y: box.top + (y + 0.5) * (box.height / t.rows) };
    }
    return null;
  }, [needle, offset]);
  const selection = () => page.evaluate(() => state.open.get(state.current).term.getSelection());
  const clip = () => page.evaluate(() => navigator.clipboard.readText());
  await page.evaluate(() => navigator.clipboard.writeText('nothing yet'));
  let at = await where('COPYME-123 and');
  await hold('touchStart', [{ x: at.x, y: at.y, id: 1 }]);
  await sleep(750);
  check('holding a finger on a word selects it', (await selection()) === 'COPYME-123', await selection());
  await hold('touchEnd', []);
  await sleep(300);
  check('lifting the finger copies it', (await clip()) === 'COPYME-123', await clip());
  check('and shows Copy / Paste next to it', await page.locator('#selbar').isVisible() && await page.locator('#selbar [data-sel=copy]').isVisible());
  // Handles at both ends move each end one character at a time.
  const handle = (id) => page.evaluate((id) => {
    const n = document.querySelector(id), r = n.getBoundingClientRect();
    const t = state.open.get(state.current).term;
    const cw = document.querySelector('.term:not([hidden]) .xterm-screen').getBoundingClientRect().width / t.cols;
    return { shown: !n.hidden, x: r.left + r.width / 2, y: r.top + r.height / 2, cw };
  }, id);
  const dragHandle = async (id, cells) => {
    const h = await handle(id);
    await hold('touchStart', [{ x: h.x, y: h.y, id: 1 }]);
    for (let i = 1; i <= 4; i++) { await hold('touchMove', [{ x: h.x + (cells * h.cw * i) / 4, y: h.y, id: 1 }]); await sleep(20); }
    await hold('touchEnd', []);
    await sleep(300);
  };
  check('a handle appears at each end of the selection', (await handle('#h-start')).shown && (await handle('#h-end')).shown);
  await dragHandle('#h-end', -4);
  check('dragging the end handle moves the end by characters', (await selection()) === 'COPYME', await selection());
  await dragHandle('#h-start', 4);
  check('dragging the start handle moves the start by characters', (await selection()) === 'ME', await selection());
  check('the exact piece is copied', (await clip()) === 'ME', await clip());
  await dragHandle('#h-end', 8);
  check('a handle can also make the selection longer', (await selection()) === 'ME-123 and', await selection());
  check('the bar is back after moving a handle', await page.locator('#selbar [data-sel=copy]').isVisible());
  await page.screenshot({ path: `${SHOTS}/9-selection.png` });
  const end = await where('more words', 5);
  await hold('touchStart', [{ x: at.x, y: at.y, id: 1 }]);
  await sleep(750);
  for (let i = 1; i <= 5; i++) { await hold('touchMove', [{ x: at.x + ((end.x - at.x) * i) / 5, y: at.y + ((end.y - at.y) * i) / 5, id: 1 }]); await sleep(20); }
  check('dragging on extends the selection', (await selection()) === 'COPYME-123 and more w', await selection());
  await hold('touchEnd', []);
  await sleep(300);
  check('the longer text is copied', (await clip()) === 'COPYME-123 and more w', await clip());
  check('the session did not scroll or get typed into meanwhile', !(await text(page)).includes('COPYME-123 and more wordsCOPY'));
  // Paste from the bar.
  await page.evaluate(() => navigator.clipboard.writeText('echo bar-paste-$((6+6))'));
  await page.locator('#selbar [data-sel=paste]').tap();
  await waitText(page, 'echo bar-paste-');
  await page.keyboard.press('Enter');
  check('Paste in the bar pastes', await waitText(page, 'bar-paste-12'));
  check('the bar goes away and the selection is cleared', !(await page.locator('#selbar').isVisible()) && (await selection()) === '');
  check('and so do the handles', !(await handle('#h-start')).shown && !(await handle('#h-end')).shown);
  // Holding on empty space offers Paste (nothing to copy).
  await hold('touchStart', [{ x: 300, y: 560, id: 1 }]);
  await sleep(750);
  await hold('touchEnd', []);
  await sleep(300);
  check('holding on empty space offers Paste only', await page.locator('#selbar [data-sel=paste]').isVisible() && !(await page.locator('#selbar [data-sel=copy]').isVisible()));
  await page.locator('#selbar [data-sel=all]').tap();
  check('Select all selects the whole output', (await selection()).includes('bar-paste-12') && (await selection()).includes('COPYME-123'));
  await page.locator('#selbar [data-sel=copy]').tap();
  await sleep(300);
  check('and Copy copies it', (await clip()).includes('bar-paste-12') && (await clip()).includes('COPYME-123'));
  await hold('touchStart', [{ x: 300, y: 560, id: 1 }]);
  await sleep(750);
  await hold('touchEnd', []);
  await page.locator('#selbar [data-sel=menu]').tap();
  check('the bar also leads to the menu', await waitFor(() => page.locator('#menu').isVisible(), 2000));
  await page.locator('#menu [data-act=dismiss]').tap();
  await swipe(250, 400);
  check('a swipe still scrolls and does not select', (await selection()) === '' && !(await page.locator('#selbar').isVisible()));
  await page.locator('#bottom').tap().catch(() => {});
  await page.locator('.term:not([hidden])').tap({ position: { x: 150, y: 200 } });
  check('a plain tap focuses the terminal', await page.evaluate(() => document.activeElement.classList.contains('xterm-helper-textarea')));
  // ── upload a file to the server ──
  const fs = require('fs');
  const UP = `${process.env.HOME}/uploads`;
  const onDisk = (name) => { try { return fs.readFileSync(`${UP}/${name}`, 'utf8'); } catch (_) { return null; } };
  await page.locator('#more').tap();
  check('the menu offers Upload', await page.locator('#upload-btn').isVisible());
  await page.locator('#menu [data-act=dismiss]').tap();
  await type(page, 'clear');
  await page.keyboard.type('cat ');
  await page.setInputFiles('#file', { name: 'web note (1).txt', mimeType: 'text/plain', buffer: Buffer.from('upload-works-41\n') });
  check('a picked file is stored on the server', await waitFor(() => onDisk('web_note__1_.txt') === 'upload-works-41\n', 5000));
  check('its path is put on the command line', await waitText(page, 'web_note__1_.txt'));
  await page.keyboard.press('Enter');
  check('and can be used right away (cat shows the file)', await waitText(page, 'upload-works-41'));
  check('the progress bar is gone afterwards', !(await page.locator('#upbar').isVisible()));
  await page.keyboard.type('cat ');
  await page.setInputFiles('#file', [
    { name: 'one.txt', mimeType: 'text/plain', buffer: Buffer.from('first-of-two\n') },
    { name: 'two.txt', mimeType: 'text/plain', buffer: Buffer.from('second-of-two\n') }]);
  await waitText(page, 'two.txt');
  await page.keyboard.press('Enter');
  check('several files at once: all paths arrive', await waitText(page, 'first-of-two') && await waitText(page, 'second-of-two'));
  await page.setInputFiles('#file', { name: 'one.txt', mimeType: 'text/plain', buffer: Buffer.from('newer\n') });
  check('the same name again does not overwrite', await waitFor(() => onDisk('one-1.txt') === 'newer\n', 5000) && onDisk('one.txt') === 'first-of-two\n');
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  // too large: refused in the page, nothing is sent
  await page.evaluate(() => { state.realUpload = state.upload; state.upload = 5; });
  await page.setInputFiles('#file', { name: 'huge.txt', mimeType: 'text/plain', buffer: Buffer.from('more than five bytes') });
  check('a file over the limit is refused with a message', await waitFor(async () => (await page.locator('#ask-title').textContent()).includes('huge.txt: larger than'), 3000));
  await page.locator('#ask-ok').tap();
  await page.evaluate(() => { state.upload = state.realUpload; });
  check('and is not stored', onDisk('huge.txt') === null);
  // slow connection: progress shows, Cancel stops it and leaves nothing behind
  await cdp.send('Network.enable');
  await cdp.send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: 150 * 1024 });
  await page.setInputFiles('#file', { name: 'slow.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(3 * 1024 * 1024, 7) });
  check('a running upload shows its progress', await waitFor(async () => (await page.locator('#upbar').isVisible()) && (await page.locator('#upbar-text').textContent()).includes('Uploading slow.bin'), 3000));
  await page.screenshot({ path: `${SHOTS}/11-uploading.png` });
  await page.locator('#upbar-cancel').tap();
  check('Cancel stops it', await waitFor(async () => !(await page.locator('#upbar').isVisible()), 3000));
  await cdp.send('Network.emulateNetworkConditions', { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
  await sleep(1500);
  const leftovers = fs.readdirSync(UP).filter((f) => f.startsWith('slow') || f.endsWith('.part'));
  check('and nothing of it stays on the server', leftovers.length === 0, JSON.stringify(leftovers));
  check('the command line was left alone', !(await text(page)).includes('slow.bin'));
  check('the terminal has the focus again', await focused());
  // ── commands from the history, suggested while typing ──
  fs.writeFileSync(`${process.env.HOME}/.bash_history`, 'ls -la /tmp\necho history-beta-$((50+5))\necho history-alpha-$((40+2))\ndate +%s\n');
  await page.evaluate(() => { hist.own = []; return loadHistory(); }); // without the commands of the tests above
  const sugg = () => page.evaluate(() => (document.querySelector('#sugg').hidden ? null : [...document.querySelectorAll('#sugg .sugg-item')].map((b) => b.textContent)));
  const waitSugg = (fn, ms = 3000) => waitFor(async () => fn(await sugg()), ms);
  await type(page, 'clear');
  await sleep(300);
  check('empty command line: no suggestions', (await sugg()) === null);
  await page.keyboard.type('echo hi');
  check('typing at the prompt offers matching commands, newest first',
    await waitSugg((l) => l && l.length === 2 && l[0] === 'echo history-alpha-$((40+2))' && l[1] === 'echo history-beta-$((50+5))'), JSON.stringify(await sugg()));
  await page.screenshot({ path: `${SHOTS}/13-suggestions.png` });
  const fitsIn = await page.evaluate(() => { const r = document.querySelector('#sugg').getBoundingClientRect(), t = document.querySelector('#terms').getBoundingClientRect(); return r.top >= t.top && r.bottom <= t.bottom && r.left >= t.left && r.right <= t.right; });
  check('the list stays inside the terminal area', fitsIn);
  await page.keyboard.type('story-b');
  check('typing on narrows the list', await waitSugg((l) => l && l.length === 1 && l[0].includes('beta')), JSON.stringify(await sugg()));
  await page.locator('#sugg .sugg-item').first().tap();
  const cmdLine = () => page.evaluate(() => { const p = promptLine(state.open.get(state.current)); return p ? p.typed + p.rest : null; });
  check('tapping a suggestion puts it on the command line', await waitFor(async () => (await cmdLine()) === 'echo history-beta-$((50+5))', 3000), JSON.stringify(await cmdLine()));
  check('the terminal keeps the focus', await focused());
  await page.keyboard.press('Enter');
  check('and it runs as typed (Enter is left to you)', await waitText(page, 'history-beta-55'));
  await page.keyboard.type('echo history-a');
  await waitSugg((l) => l && l.length === 1);
  await page.keyboard.press('ArrowRight');
  await waitFor(async () => (await cmdLine()) === 'echo history-alpha-$((40+2))', 3000);
  await page.keyboard.press('Enter');
  check('right arrow at the end of the line takes the first suggestion', await waitText(page, 'history-alpha-42'));
  await page.keyboard.type('tmp');
  check('a word from the middle of a command finds it too', await waitSugg((l) => l && l.includes('ls -la /tmp')), JSON.stringify(await sugg()));
  await page.locator('#sugg-close').tap();
  await page.keyboard.type('x');
  await sleep(400);
  check('the cross hides the list for this command line', (await sugg()) === null);
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await type(page, 'echo own-command-$((3+4))'); // Enter right behind the last letter, before its echo
  await waitText(page, 'own-command-7');
  await sleep(500);
  check('the whole command is kept, not a half-echoed one', (await page.evaluate(() => hist.own[0])) === 'echo own-command-$((3+4))', JSON.stringify(await page.evaluate(() => hist.own.slice(0, 3))));
  await page.keyboard.type('echo own');
  check('a command entered in the page is offered next time', await waitSugg((l) => l && l[0] === 'echo own-command-$((3+4))'), JSON.stringify(await sugg()));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await type(page, 'cat');
  await sleep(500);
  await page.keyboard.type('echo hi');
  await sleep(500);
  check('inside a program (no shell prompt): no suggestions', (await sugg()) === null, JSON.stringify(await sugg()));
  await page.keyboard.press('Enter');
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('c');
  await sleep(300);
  check('what is typed inside a program is not kept', !(await page.evaluate(() => hist.own.includes('echo hi'))));
  // a phone keyboard holds the word back while it is typed (composition)
  const compose = (type, data) => page.evaluate(([type, data]) => {
    const ta = state.open.get(state.current).term.textarea;
    ta.dispatchEvent(new CompositionEvent(type, { data, bubbles: true }));
  }, [type, data]);
  await compose('compositionstart', '');
  await compose('compositionupdate', 'ech');
  await compose('compositionupdate', 'echo');
  check('a word still held by the phone keyboard already brings suggestions', await waitSugg((l) => l && l.length >= 2 && l.every((c) => c.startsWith('echo'))), JSON.stringify(await sugg()));
  await page.locator('#sugg .sugg-item').first().tap();
  await compose('compositionend', '');
  check('tapping one then puts the command on the command line', await waitFor(async () => /^echo (own|history)/.test((await cmdLine()) || ''), 3000), JSON.stringify(await cmdLine()));
  check('and the terminal has the focus again', await waitFor(() => focused(), 2000));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await sleep(300);
  // the whole history, with a filter
  await page.locator('#more').tap();
  await page.locator('#menu [data-act=history]').tap();
  check('the menu opens the command history', await waitFor(async () => (await page.locator('#hist-list .sugg-item').count()) >= 5, 3000));
  await page.locator('#hist-q').fill('DATE');
  check('the filter narrows it (any case)', await waitFor(async () => (await page.locator('#hist-list .sugg-item').allTextContents()).join('|') === 'date +%s', 3000));
  await page.locator('#hist-list .sugg-item').first().tap();
  check('picking one puts it on the command line', await waitFor(async () => (await cmdLine()) === 'date +%s', 3000) && !(await page.locator('#hist').isVisible()));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  // switched off in the menu
  await page.locator('#more').tap();
  await page.locator('#hist-on').uncheck();
  await page.locator('#menu [data-act=dismiss]').tap();
  await page.keyboard.type('echo hi');
  await sleep(500);
  check('switched off in the menu: no suggestions', (await sugg()) === null);
  await page.locator('#more').tap();
  await page.locator('#hist-on').check();
  await page.locator('#menu [data-act=dismiss]').tap();
  check('switched on again: they are back', await waitSugg((l) => l && l.length >= 2));
  await page.locator('#keys [data-mod=ctrl]').tap(); await page.keyboard.type('u');
  await sleep(300);

  // ── more sessions than fit in the top row ──
  const arrows = () => page.evaluate(() => ({ left: !document.querySelector('#chips-left').hidden, right: !document.querySelector('#chips-right').hidden }));
  let ar = await arrows();
  check('few sessions: no arrows on the session row', !ar.left && !ar.right, JSON.stringify(ar));
  const extra = ['one-long-session', 'two-long-session', 'three-long-session', 'four-long-session', 'five-long-session'];
  for (const n of extra) execSync(`screen -dmS ${n}`);
  await waitFor(async () => (await page.locator('#chips .chip').count()) >= 7, 8000);
  await page.evaluate(() => { document.querySelector('#chips').scrollLeft = 0; });
  await sleep(300);
  ar = await arrows();
  check('many sessions: an arrow shows there are more to the right', ar.right && !ar.left, JSON.stringify(ar));
  await page.screenshot({ path: `${SHOTS}/12-more-sessions.png` });
  await page.locator('#chips-right').tap();
  await sleep(700);
  ar = await arrows();
  check('tapping it scrolls the row, and an arrow to the left appears', ar.left && (await page.evaluate(() => document.querySelector('#chips').scrollLeft)) > 50, JSON.stringify(ar));
  await page.evaluate(() => { const c = document.querySelector('#chips'); c.scrollLeft = c.scrollWidth; });
  await sleep(400);
  ar = await arrows();
  check('at the far end only the left arrow is left', ar.left && !ar.right, JSON.stringify(ar));
  check('the arrows leave the focus with the terminal', await focused());
  await waitFor(async () => {
    for (const n of extra) { try { execSync(`screen -S ${n} -X quit`, { stdio: 'ignore' }); } catch (_) { /* gone, or busy: again */ } }
    return !extra.some((n) => screenLs().includes(`.${n}\t`));
  }, 10000);
  await waitFor(async () => (await page.locator('#chips .chip').count()) <= 2, 8000);
  ar = await arrows();
  check('sessions gone: the arrows go too', !ar.left && !ar.right, JSON.stringify(ar));
  await type(page, 'clear; echo first-tab-mark');
  await waitText(page, 'first-tab-mark');

  // ── tabs inside a session ──
  await page.locator('#keys [data-tab=new]').tap();
  check('+Tab adds a tab (count shown on the session)', await waitFor(async () => (await chip(page, 'aa').textContent()).includes('(2)')));
  await type(page, 'echo second-tab');
  await waitText(page, 'second-tab');
  await page.locator('#keys [data-tab=prev]').tap();
  const prevOk = await waitFor(async () => { const t = await text(page); return t.includes('first-tab-mark') && !t.includes('second-tab'); });
  check('‹Tab goes to the other tab', prevOk, JSON.stringify(await text(page)));
  await page.locator('#keys [data-tab=next]').tap();
  check('Tab› comes back', await waitText(page, 'second-tab'));

  // ── several sessions ──
  await chip(page, 'bb').tap();
  await waitFor(async () => (await current(page) || '').endsWith('.bb'));
  await sleep(600);
  await type(page, 'echo in-bb');
  check('page title follows the session on screen', await waitFor(async () => (await page.title()).startsWith('bb (')), await page.title());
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

  // ── copy and paste with mouse and keyboard (Windows style) ──
  {
    const dctx = await browser.newContext({ viewport: { width: 1100, height: 700 }, ignoreHTTPSErrors: true, permissions: ['clipboard-read', 'clipboard-write'] });
    const d = await dctx.newPage();
    const derr = [];
    d.on('pageerror', (e) => derr.push(e.message));
    await d.goto(URL);
    await d.fill('#password', PASSWORD);
    await d.click('#login button');
    await waitFor(() => d.locator('#app').isVisible());
    await execSync('screen -dmS desk');
    await waitFor(async () => (await chip(d, 'desk').count()) === 1);
    await chip(d, 'desk').click();
    await sleep(900);
    await type(d, 'clear; echo MOUSE-SELECT-77 tail');
    await waitText(d, 'MOUSE-SELECT-77 tail');
    const pos = (needle, offset) => d.evaluate(([needle, offset]) => {
      const t = state.open.get(state.current).term; const b = t.buffer.active;
      const box = document.querySelector('.term:not([hidden]) .xterm-screen').getBoundingClientRect();
      for (let y = t.rows - 1; y >= 0; y--) {
        const x = b.getLine(b.viewportY + y).translateToString(false).lastIndexOf(needle);
        if (x >= 0) return { x: box.left + (x + offset) * (box.width / t.cols), y: box.top + (y + 0.5) * (box.height / t.rows) };
      }
    }, [needle, offset]);
    await d.evaluate(() => navigator.clipboard.writeText('old'));
    const a = await pos('MOUSE-SELECT-77 tail', 0.1), b2 = await pos('MOUSE-SELECT-77 tail', 14.9);
    await d.mouse.move(a.x, a.y); await d.mouse.down(); await d.mouse.move((a.x + b2.x) / 2, a.y, { steps: 4 }); await d.mouse.move(b2.x, b2.y, { steps: 4 }); await d.mouse.up();
    check('desktop: dragging the mouse selects', (await d.evaluate(() => state.open.get(state.current).term.getSelection())) === 'MOUSE-SELECT-77');
    check('desktop: selecting copies', await waitFor(async () => (await d.evaluate(() => navigator.clipboard.readText())) === 'MOUSE-SELECT-77', 3000));
    await d.evaluate(() => navigator.clipboard.writeText('old'));
    await type(d, 'sleep 300');
    await sleep(300);
    await d.mouse.move(a.x, a.y); await d.mouse.down(); await d.mouse.move(b2.x, b2.y, { steps: 6 }); await d.mouse.up();
    await sleep(500);
    await d.evaluate(() => navigator.clipboard.writeText('old'));
    await d.keyboard.press('Control+c');
    check('desktop: Ctrl+C with a selection copies', await waitFor(async () => (await d.evaluate(() => navigator.clipboard.readText())) === 'MOUSE-SELECT-77', 3000));
    await d.keyboard.type('echo not-interrupted'); await d.keyboard.press('Enter');
    await sleep(500);
    check('...and does not interrupt the running program', !(await text(d)).includes('^C'));
    await d.keyboard.press('Control+c');
    check('desktop: Ctrl+C without a selection interrupts as usual', await waitText(d, '^C', 3000));
    await d.evaluate(() => navigator.clipboard.writeText('echo ctrl-v-$((7+7))'));
    await d.keyboard.press('Control+v');
    await waitText(d, 'echo ctrl-v-');
    await d.keyboard.press('Enter');
    check('desktop: Ctrl+V pastes', await waitText(d, 'ctrl-v-14'));
    // files dragged onto the page, and a pasted screenshot
    const dfs = require('fs');
    const DUP = `${process.env.HOME}/uploads`;
    await d.keyboard.type('cat ');
    const shown = await d.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File(['dropped-77\n'], 'dropped.txt', { type: 'text/plain' }));
      const fire = (type) => document.dispatchEvent(new DragEvent(type, { dataTransfer: dt, bubbles: true, cancelable: true }));
      fire('dragenter');
      const during = !document.querySelector('#drop').hidden;
      const taken = !fire('dragover'); // prevented: the browser must not open the file
      fire('drop');
      return { during, taken, after: !document.querySelector('#drop').hidden };
    });
    check('desktop: dragging a file over the page shows where to drop', shown.during && shown.taken && !shown.after, JSON.stringify(shown));
    await waitText(d, 'dropped.txt');
    await d.keyboard.press('Enter');
    check('desktop: a dropped file is uploaded and usable', await waitText(d, 'dropped-77'));
    await d.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array([137, 80, 78, 71])], 'image.png', { type: 'image/png' }));
      document.querySelector('.xterm-helper-textarea').dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    check('desktop: a pasted screenshot is uploaded under a dated name', await waitFor(() => dfs.readdirSync(DUP).some((f) => /^screenshot-\d{8}-\d{6}\.png$/.test(f)), 5000), JSON.stringify(dfs.readdirSync(DUP)));
    check('desktop: its path is on the command line', await waitText(d, 'screenshot-'));
    await d.keyboard.press('Control+u');
    check('desktop: no JavaScript errors', derr.length === 0, JSON.stringify(derr));
    await d.evaluate(() => api('/api/kill', { id: state.current }));
    await dctx.close();
    await waitFor(async () => (await chip(page, 'desk').count()) === 0);
  }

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
  check('manifest: standalone app with icons', manifest.display === 'standalone' && manifest.icons.length >= 2 && manifest.start_url === '/' && manifest.name === 'Test box');
  await page.tap('#more');
  const hint = await page.textContent('#install-info');
  check('with a trusted certificate the menu explains how to install', /Install app|Add to Home/.test(hint) && !/does not trust/.test(hint) && !(await page.locator('#cert-link').isVisible()), hint);
  await page.locator('#menu [data-act=dismiss]').tap();
  // A device that has not installed the certificate (the warning was clicked through).
  const plain = await chromium.launch();
  const pctx = await plain.newContext({ ...phone, permissions: [] });
  const ppage = await pctx.newPage();
  await ppage.goto(URL);
  await ppage.fill('#password', PASSWORD);
  await ppage.tap('#login button');
  await waitFor(() => ppage.locator('#app').isVisible());
  await sleep(1500);
  await ppage.tap('#more');
  const why = await ppage.textContent('#install-info');
  check('without it the menu says so and offers the certificate', /does not trust/.test(why) && await ppage.locator('#cert-link').isVisible(), why);
  check('the page itself still works without it', (await ppage.locator('#chips .chip').count()) >= 1);
  await plain.close();
  await page.reload();
  check('reload stays signed in and lists sessions', await waitFor(async () => (await page.locator('#chips .chip').count()) >= 2));

  // ── sign out ──
  await page.tap('#more');
  await page.locator('#menu [data-act=logout]').tap();
  check('sign out returns to the sign-in form', await waitFor(() => page.locator('#login').isVisible()));
  check('title is the server name again', (await page.title()) === 'Test box');
  await page.reload();
  check('and stays signed out', await waitFor(() => page.locator('#login').isVisible()));
  check('sessions were released', await waitFor(() => !/Attached/.test(screenLs())));

  const real = errors.filter((e) => !/Failed to load resource.*(401|400|net::ERR_CONNECTION_REFUSED)|WebSocket connection to .* failed|ERR_CONNECTION_REFUSED|Failed to fetch/.test(e));
  check('no JavaScript errors', real.length === 0, JSON.stringify(real));

  await browser.close();
  console.log(`\nRESULT: ${passed} passed, ${failed} failed`);
  process.exit(failed ? 1 : 0);
})().catch((e) => { console.error('TEST CRASHED:', e); process.exit(2); });
