// mcscreen web interface: screen sessions as terminals in the browser.
'use strict';

const $ = (sel) => document.querySelector(sel);
const enc = new TextEncoder();

const state = {
  sessions: [],          // from the server: {id, name, attached, tabs}
  open: new Map(),       // session id -> view {id, el, term, fit, ws, ...}
  current: null,         // id of the view on screen
  multi: localStorage.getItem('multi') !== '0',
  font: Number(localStorage.getItem('font')) || 14,
  ctrl: false,
  alt: false,
  timer: null,
  info: { name: 'mcscreen', color: '#2ec4c4' }, // this server's name and colour
  fullHeight: 0,         // tallest visible area seen (no on-screen keyboard)
  fullWidth: 0,
  kbd: false,            // does the user want the on-screen keyboard?
  kbdWas: false,         // was it showing at the last look?
  upload: 0,             // largest file the server takes (0 = uploads are off)
};

// ───────────── server calls ─────────────

async function api(path, body) {
  const opts = body
    ? { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }
    : {};
  const res = await fetch(path, opts);
  if (res.status === 401 && path !== '/api/login') {
    showLogin();
    throw new Error('Signed out');
  }
  let data = {};
  try { data = await res.json(); } catch (_) { /* no body */ }
  if (!res.ok) throw new Error(data.error || `Request failed (${res.status})`);
  return data;
}

// ───────────── sign in ─────────────

function showLogin() {
  clearInterval(state.timer);
  for (const id of [...state.open.keys()]) closeView(id);
  $('#app').hidden = true;
  document.title = state.info.name;
  $('#login').hidden = false;
  $('#password').value = '';
  $('#password').focus();
}

$('#login').addEventListener('submit', async (ev) => {
  ev.preventDefault();
  $('#login-error').textContent = '';
  try {
    await api('/api/login', { password: $('#password').value });
    startApp();
  } catch (e) {
    $('#login-error').textContent = e.message;
  }
});

// ───────────── sessions ─────────────

function sessionName(id) {
  const s = state.sessions.find((x) => x.id === id);
  return s ? s.name : id.replace(/^\d+\./, '');
}

async function refresh() {
  let list;
  try {
    list = await api('/api/sessions');
  } catch (_) {
    return; // offline or signed out; the next round tries again
  }
  state.sessions = list;
  // Views of sessions that no longer exist.
  for (const id of [...state.open.keys()]) {
    if (!list.some((s) => s.id === id)) closeView(id, true);
  }
  renderChips();
}

// Arrows at the ends of the session row tell that more sessions lie that way.
function chipArrows() {
  const box = $('#chips');
  $('#chips-left').hidden = box.scrollLeft <= 2;
  $('#chips-right').hidden = box.scrollLeft + box.clientWidth >= box.scrollWidth - 2;
}
$('#chips').addEventListener('scroll', chipArrows, { passive: true });
for (const [id, dir] of [['#chips-left', -1], ['#chips-right', 1]]) {
  $(id).addEventListener('pointerdown', (ev) => ev.preventDefault()); // the terminal keeps the focus
  $(id).addEventListener('click', () => {
    const box = $('#chips');
    box.scrollBy({ left: dir * box.clientWidth * 0.7 });
  });
}

function renderChips() {
  const box = $('#chips');
  box.replaceChildren();
  for (const s of state.sessions) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'chip';
    b.setAttribute('role', 'tab');
    if (state.open.has(s.id)) b.classList.add('open');
    if (s.id === state.current) {
      b.classList.add('current');
      b.setAttribute('aria-selected', 'true');
    }
    b.textContent = s.name;
    if (s.tabs.length > 1) {
      const small = document.createElement('small');
      small.textContent = ` (${s.tabs.length})`;
      small.title = s.tabs.join(', ');
      b.append(small);
    }
    b.addEventListener('click', () => openSession(s.id));
    box.append(b);
  }
  const current = box.querySelector('.current');
  if (current) current.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  chipArrows();
  // Page title: the session on screen and the programs in its tabs.
  const shown = state.sessions.find((s) => s.id === state.current);
  document.title = shown
    ? `${shown.name}${shown.tabs.length ? ` (${shown.tabs.join(', ')})` : ''} - ${state.info.name}`
    : state.info.name;
  $('#empty').hidden = state.current !== null;
  $('#empty-text').textContent = state.sessions.length
    ? 'Tap a session above to open it.'
    : 'There are no screen sessions yet.';
  $('#keys').style.visibility = state.current ? 'visible' : 'hidden';
}

// ───────────── copy and paste ─────────────

let toastTimer = 0;
function toast(text) {
  const t = $('#toast');
  t.textContent = text;
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.hidden = true; }, 1300);
}

async function copyText(text) {
  if (!text) return false;
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch (_) {
    // Older browsers, or no permission: the classic way.
    const had = document.activeElement;
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.cssText = 'position:fixed;top:0;left:0;opacity:0';
    document.body.append(ta);
    ta.select();
    let ok = false;
    try { ok = document.execCommand('copy'); } catch (_e) { /* not allowed */ }
    ta.remove();
    if (had && had.focus) had.focus();
    return ok;
  }
}

async function copySelection(view) {
  const text = view.term.getSelection();
  if (await copyText(text)) toast('Copied');
  return text;
}

async function pasteInto(view) {
  let text = null;
  try { text = await navigator.clipboard.readText(); } catch (_) { /* ask instead */ }
  if (text === null) text = await ask('Paste here, then press OK', { okLabel: 'Send' });
  if (text) view.term.paste(text);
  view.term.focus();
}

function hideSelBar() {
  $('#selbar').hidden = true;
  hideHandles();
}

// Handles at both ends of a selection made by touch: drag one to move that
// end a character at a time. They hang below the line, so the finger does
// not cover the text it is choosing.
function hideHandles() {
  $('#h-start').hidden = true;
  $('#h-end').hidden = true;
}

function placeHandles(view) {
  const sel = view && view.sel;
  if (!sel || !view.term.hasSelection()) { hideHandles(); return; }
  const box = $('#terms').getBoundingClientRect();
  const put = (node, cell, atEnd) => {
    const r = view.cellBox(cell);
    node.hidden = !r; // scrolled out of view
    if (!r) return;
    node.style.left = `${(atEnd ? r.right : r.left) - box.left}px`;
    node.style.top = `${r.bottom - box.top}px`;
  };
  put($('#h-start'), sel.s, false);
  put($('#h-end'), sel.e, true);
}

for (const [id, end] of [['#h-start', 's'], ['#h-end', 'e']]) {
  const node = $(id);
  let grab = null;
  const aim = () => {
    grab.view.selectBetween(grab.fixed, grab.view.cellAt(grab.x, grab.y));
    placeHandles(grab.view);
  };
  const stop = () => { if (grab) clearInterval(grab.timer); grab = null; };
  node.addEventListener('touchstart', (ev) => {
    const view = state.open.get(state.current);
    if (!view || !view.sel || ev.touches.length !== 1) return;
    ev.preventDefault(); // keep the keyboard as it is
    const t = ev.touches[0];
    const r = view.cellBox(view.sel[end]);
    if (!r) return;
    // The end follows the finger at the distance it was grabbed at.
    grab = { view, fixed: view.sel[end === 's' ? 'e' : 's'], timer: 0, dir: 0,
      dx: t.clientX - (r.left + r.right) / 2, dy: t.clientY - (r.top + r.bottom) / 2,
      x: t.clientX, y: t.clientY };
    $('#selbar').hidden = true;
  }, { passive: false });
  node.addEventListener('touchmove', (ev) => {
    if (!grab) return;
    ev.preventDefault();
    const t = ev.touches[0];
    grab.x = t.clientX - grab.dx;
    grab.y = t.clientY - grab.dy;
    aim();
    // Past the top or bottom edge the output scrolls along.
    const box = $('#terms').getBoundingClientRect();
    const dir = grab.y < box.top ? -1 : grab.y > box.bottom ? 1 : 0;
    if (dir !== grab.dir) {
      clearInterval(grab.timer);
      grab.dir = dir;
      if (dir) grab.timer = setInterval(() => { grab.view.term.scrollLines(dir); aim(); }, 70);
    }
  }, { passive: false });
  node.addEventListener('touchend', (ev) => {
    if (!grab) return;
    ev.preventDefault();
    const { view } = grab;
    const t = ev.changedTouches[0];
    stop();
    copySelection(view);
    showSelBar(view, t.clientX, t.clientY);
  }, { passive: false });
  node.addEventListener('touchcancel', stop);
}

// Show the Copy / Paste bar next to the finger (x, y in page coordinates).
function showSelBar(view, x, y) {
  const bar = $('#selbar');
  bar.querySelector('[data-sel=copy]').hidden = !view.term.hasSelection();
  bar.hidden = false;
  const box = $('#terms').getBoundingClientRect();
  const w = bar.offsetWidth, h = bar.offsetHeight;
  const left = Math.max(4, Math.min(box.width - w - 4, x - box.left - w / 2));
  let top = y - box.top - h - 28;          // above the finger...
  if (top < 4) top = Math.min(box.height - h - 4, y - box.top + 28); // ...or below
  const sel = view.term.hasSelection() && view.sel;
  if (sel) {
    // Clear of the selected text and of the handles hanging below it.
    const first = view.cellBox(sel.s), last = view.cellBox(sel.e);
    top = first ? first.top - box.top - h - 8 : -1;
    if (top < 4) top = last ? last.bottom - box.top + 48 : 4;
    top = Math.max(4, Math.min(box.height - h - 4, top));
  }
  bar.style.left = `${left}px`;
  bar.style.top = `${top}px`;
}

$('#selbar').addEventListener('pointerdown', (ev) => ev.preventDefault()); // keep the keyboard up
$('#selbar').addEventListener('click', async (ev) => {
  const btn = ev.target.closest('button');
  const view = state.open.get(state.current);
  if (!btn || !view) return;
  const act = btn.dataset.sel;
  if (act === 'all') {
    view.sel = null;
    hideHandles();
    view.term.selectAll();
    btn.parentElement.querySelector('[data-sel=copy]').hidden = false;
    return;
  }
  hideSelBar();
  if (act === 'copy') {
    await copySelection(view);
    view.term.clearSelection();
  } else if (act === 'paste') {
    view.term.clearSelection();
    await pasteInto(view);
  } else if (act === 'menu') {
    view.term.clearSelection();
    $('#more').click();
  }
});

// ───────────── terminal views ─────────────

function send(view, bytes) {
  if (view.ws && view.ws.readyState === WebSocket.OPEN) view.ws.send(bytes);
}

function sendKeys(view, text) {
  const data = enc.encode(text);
  const frame = new Uint8Array(data.length + 1);
  frame.set(data, 1);
  send(view, frame);
}

function sendSize(view) {
  const { cols, rows } = view.term;
  send(view, new Uint8Array([1, cols >> 8, cols & 255, rows >> 8, rows & 255]));
}

function setMod(name, on) {
  state[name] = on;
  const btn = document.querySelector(`#keys [data-mod="${name}"]`);
  btn.classList.toggle('on', on);
  btn.setAttribute('aria-pressed', String(on));
}

// Typed text, with the sticky Ctrl / Alt keys of the key bar applied.
function typed(view, text) {
  if (view.stopRoll) view.stopRoll();
  hideSelBar();
  if (text === '\r') {
    noteCommand(view);
    hist.muted = false;
  }
  view.lastKey = performance.now();
  if (state.ctrl && text.length === 1) {
    const c = text.toUpperCase().charCodeAt(0);
    if (c >= 64 && c <= 95) text = String.fromCharCode(c - 64);
    else if (text === ' ') text = '\x00';
    else if (text === '?') text = '\x7f';
  }
  if (state.alt) text = '\x1b' + text;
  if (state.ctrl) setMod('ctrl', false);
  if (state.alt) setMod('alt', false);
  sendKeys(view, text);
}

function createView(id) {
  const el = document.createElement('div');
  el.className = 'term';
  el.hidden = true;
  $('#terms').append(el);
  const term = new Terminal({
    fontSize: state.font,
    fontFamily: 'ui-monospace, Menlo, Consolas, "DejaVu Sans Mono", monospace',
    cursorBlink: true,
    scrollback: 5000, // what scrolls off the top can be scrolled back to
    allowProposedApi: false,
    theme: { background: '#000000', foreground: '#d6dde3', cursor: state.info.color },
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(el);
  const view = { id, el, term, fit, ws: null, tries: 0, closing: false, blocked: null, retry: null,
    carry: new Uint8Array(0) };
  term.onScroll(() => { if (id === state.current) { showBottomButton(); placeHandles(view); scheduleSuggest(); } });
  term.onWriteParsed(() => {
    view.lastWrite = performance.now();
    if (id === state.current) { showBottomButton(); scheduleSuggest(); }
  });
  term.onCursorMove(() => { if (id === state.current) scheduleSuggest(); });
  // The word a phone keyboard is still composing.
  view.composing = '';
  for (const name of ['compositionstart', 'compositionupdate', 'compositionend', 'blur']) {
    term.textarea.addEventListener(name, (ev) => {
      view.composing = name === 'compositionupdate' ? (ev.data || '') : '';
      if (id === state.current) scheduleSuggest();
    });
  }
  term.onData((text) => typed(view, text));
  term.onBinary((text) => {
    const frame = new Uint8Array(text.length + 1);
    for (let i = 0; i < text.length; i++) frame[i + 1] = text.charCodeAt(i) & 255;
    send(view, frame);
  });
  term.onResize(() => sendSize(view));
  // Windows-style keys: Ctrl+C copies when something is selected (otherwise
  // it interrupts, as always), Ctrl+V pastes. Ctrl+Shift+C / V work too.
  term.attachCustomKeyEventHandler((ev) => {
    // Right arrow at the end of the command line takes the first suggestion.
    if (ev.type === 'keydown' && ev.key === 'ArrowRight' && !ev.ctrlKey && !ev.altKey && !ev.metaKey
        && !ev.shiftKey && acceptSuggestion(view)) {
      ev.preventDefault();
      return false;
    }
    if (ev.type !== 'keydown' || !ev.ctrlKey || ev.altKey || ev.metaKey) return true;
    const key = ev.key.toLowerCase();
    if (key === 'c' && (term.hasSelection() || ev.shiftKey)) {
      ev.preventDefault();
      copySelection(view).then(() => term.clearSelection());
      return false;
    }
    if (key === 'v') return false; // the browser's own paste then lands in the terminal
    return true;
  });
  // Selecting with the mouse copies, as in PuTTY.
  el.addEventListener('pointerdown', (ev) => { view.pointer = ev.pointerType; }, true);
  let selTimer = 0;
  term.onSelectionChange(() => {
    clearTimeout(selTimer);
    if (!term.hasSelection() && id === state.current) hideHandles();
    if (view.pointer !== 'mouse' || !term.hasSelection()) return;
    selTimer = setTimeout(() => { if (term.hasSelection()) copySelection(view); }, 300);
  });
  touchScroll(view);
  state.open.set(id, view);
  return view;
}

// Scroll with a finger: drag to move through the output, flick to keep it
// rolling. When the program in the session uses the mouse itself (mc, htop,
// vim with mouse on), the drag is passed to it as mouse-wheel steps instead.
function touchScroll(view) {
  const { el, term } = view;
  let lastY = 0, lastT = 0, rest = 0, speed = 0, dragging = false, spin = 0, at = { col: 1, row: 1 };
  const rowHeight = () => {
    const screen = el.querySelector('.xterm-screen');
    return Math.max(8, (screen ? screen.clientHeight : el.clientHeight) / term.rows);
  };
  const move = (px) => {
    rest += px;
    const lines = Math.trunc(rest / rowHeight());
    if (!lines) return;
    rest -= lines * rowHeight();
    if (term.modes.mouseTrackingMode === 'none') {
      term.scrollLines(-lines);
    } else {
      // Wheel up (64) when the finger moves down, wheel down (65) otherwise.
      const step = `\x1b[<${lines > 0 ? 64 : 65};${at.col};${at.row}M`;
      sendKeys(view, step.repeat(Math.min(10, Math.abs(lines))));
    }
  };
  view.stopRoll = () => cancelAnimationFrame(spin); // a flick still rolling
  let spot = { x: 0, y: 0 }, anchor = null;
  // The character cell under a point of the page (row counted in the history).
  const cellAt = (x, y) => {
    const box = el.querySelector('.xterm-screen').getBoundingClientRect();
    const clamp = (v, max) => Math.max(0, Math.min(max, v));
    return {
      col: clamp(Math.floor((x - box.left) / (box.width / term.cols)), term.cols - 1),
      row: clamp(Math.floor((y - box.top) / (box.height / term.rows)), term.rows - 1) + term.buffer.active.viewportY,
    };
  };
  // The run of non-blank characters around a cell.
  const wordAt = (cell) => {
    const line = term.buffer.active.getLine(cell.row);
    const text = line ? line.translateToString(false) : '';
    const blank = (i) => i < 0 || i >= text.length || /\s/.test(text[i]);
    let from = cell.col, to = cell.col;
    if (!blank(cell.col)) {
      while (!blank(from - 1)) from--;
      while (!blank(to + 1)) to++;
    }
    return { from: { col: from, row: cell.row }, to: { col: to, row: cell.row }, empty: blank(cell.col) };
  };
  const selectBetween = (a, b) => {
    const before = (p, q) => p.row < q.row || (p.row === q.row && p.col <= q.col);
    const [s, e] = before(a, b) ? [a, b] : [b, a];
    view.sel = { s, e };
    term.select(s.col, s.row, (e.row - s.row) * term.cols + (e.col - s.col) + 1);
  };
  // Where a cell is on the page, or null when it is scrolled out of view.
  const cellBox = (cell) => {
    const box = el.querySelector('.xterm-screen').getBoundingClientRect();
    const w = box.width / term.cols, h = box.height / term.rows;
    const row = cell.row - term.buffer.active.viewportY;
    if (row < 0 || row >= term.rows) return null;
    const left = box.left + cell.col * w, top = box.top + row * h;
    return { left, right: left + w, top, bottom: top + h };
  };
  Object.assign(view, { cellAt, cellBox, selectBetween });
  const opts = { capture: true, passive: false };
  let pinch = null, press = 0, pressed = false;
  const spread = (ev) => Math.hypot(
    ev.touches[0].clientX - ev.touches[1].clientX, ev.touches[0].clientY - ev.touches[1].clientY);
  el.addEventListener('touchstart', (ev) => {
    cancelAnimationFrame(spin);
    clearTimeout(press);
    pressed = false;
    if (ev.touches.length === 2) {
      // Two fingers: pinch to change the text size.
      pinch = { spread: spread(ev), font: state.font };
      dragging = true; // the lifting fingers must not count as a tap
      return;
    }
    if (ev.touches.length !== 1) return;
    pinch = null;
    const t = ev.touches[0];
    hideSelBar();
    term.clearSelection();
    spot = { x: t.clientX, y: t.clientY };
    // A finger held still selects the word under it; moving on extends the
    // selection, lifting copies it and shows Copy / Paste.
    press = setTimeout(() => {
      if (dragging) return;
      pressed = true;
      if (navigator.vibrate) navigator.vibrate(15);
      anchor = wordAt(cellAt(spot.x, spot.y));
      selectBetween(anchor.from, anchor.to);
    }, 500);
    lastY = t.clientY; lastT = ev.timeStamp; rest = 0; speed = 0; dragging = false;
    const box = el.getBoundingClientRect();
    at = {
      col: Math.max(1, Math.min(term.cols, Math.floor(((t.clientX - box.left) / box.width) * term.cols) + 1)),
      row: Math.max(1, Math.min(term.rows, Math.floor((t.clientY - box.top) / rowHeight()) + 1)),
    };
  }, opts);
  el.addEventListener('touchmove', (ev) => {
    if (ev.touches.length === 2 && pinch) {
      ev.preventDefault();
      ev.stopPropagation();
      const size = Math.round(pinch.font * (spread(ev) / pinch.spread));
      if (size !== state.font) setFont(size);
      return;
    }
    if (ev.touches.length !== 1 || pinch) return;
    if (pressed) {
      // Selecting: stretch from the word first touched to where the finger is.
      ev.preventDefault();
      ev.stopPropagation();
      spot = { x: ev.touches[0].clientX, y: ev.touches[0].clientY };
      const here = cellAt(spot.x, spot.y);
      const forward = here.row > anchor.from.row || (here.row === anchor.from.row && here.col >= anchor.from.col);
      selectBetween(forward ? anchor.from : anchor.to, here);
      return;
    }
    const y = ev.touches[0].clientY;
    const dy = y - lastY;
    if (!dragging && Math.abs(dy) < 6) return; // still a tap
    dragging = true;
    clearTimeout(press);
    ev.preventDefault();   // no page scroll, and no click when the finger lifts
    ev.stopPropagation();  // the terminal's own handling would scroll a second time
    const dt = Math.max(1, ev.timeStamp - lastT);
    speed = 0.6 * speed + 0.4 * (dy / dt);
    lastY = y; lastT = ev.timeStamp;
    move(dy);
  }, opts);
  el.addEventListener('touchcancel', () => { clearTimeout(press); pinch = null; }, opts);
  el.addEventListener('touchend', (ev) => {
    clearTimeout(press);
    if (!dragging && !pressed) { // a plain tap: the terminal takes the focus
      if (!state.kbd) setKeyboard(true);
      return;
    }
    ev.preventDefault();
    ev.stopPropagation();
    if (pressed) {
      // Selection made: copy it right away and offer Copy / Paste.
      if (anchor && anchor.empty && term.getSelection().trim() === '') term.clearSelection();
      else { copySelection(view); placeHandles(view); }
      showSelBar(view, spot.x, spot.y);
      return;
    }
    if (pinch) {
      if (ev.touches.length === 0) pinch = null;
      return;
    }
    if (ev.timeStamp - lastT > 80) return; // the finger rested before lifting
    let v = speed * 16; // pixels per frame
    const roll = () => {
      if (Math.abs(v) < 0.5) return;
      move(v);
      v *= 0.94;
      spin = requestAnimationFrame(roll);
    };
    if (!window.matchMedia('(prefers-reduced-motion: reduce)').matches) roll();
  }, opts);
}

// screen switches the terminal to its "alternate screen", which has no
// history. Leaving those two switches out keeps the page's terminal on the
// normal screen, so output that scrolls off the top can be scrolled back to.
// (Programs inside the session are not affected: screen handles theirs itself.)
const ALT = [0x1b, 0x5b, 0x3f, 0x31, 0x30, 0x34, 0x39]; // ESC [ ? 1 0 4 9, then h or l
function keepHistory(view, chunk) {
  let data = chunk;
  if (view.carry.length) {
    data = new Uint8Array(view.carry.length + chunk.length);
    data.set(view.carry);
    data.set(chunk, view.carry.length);
    view.carry = new Uint8Array(0);
  }
  const out = new Uint8Array(data.length);
  let n = 0;
  for (let i = 0; i < data.length; i++) {
    if (data[i] !== 0x1b) { out[n++] = data[i]; continue; }
    let k = 0;
    while (k < ALT.length && i + k < data.length && data[i + k] === ALT[k]) k++;
    if (i + k === data.length && k <= ALT.length) {
      // Possibly the start of the sequence, cut off by the end of this piece.
      view.carry = data.slice(i);
      break;
    }
    if (k === ALT.length && (data[i + k] === 0x68 || data[i + k] === 0x6c)) {
      i += k; // skip the whole sequence
      continue;
    }
    out[n++] = data[i];
  }
  return out.subarray(0, n);
}

function showBottomButton() {
  const view = state.open.get(state.current);
  const buf = view && view.term.buffer.active;
  $('#bottom').hidden = !buf || buf.viewportY >= buf.baseY;
}

function connect(view) {
  clearTimeout(view.retry);
  view.carry = new Uint8Array(0);
  view.blocked = null;
  view.exit = null;
  if (view.id === state.current) showOverlay(null);
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
  const { cols, rows } = view.term;
  const ws = new WebSocket(
    `${scheme}://${location.host}/ws?id=${encodeURIComponent(view.id)}&cols=${cols}&rows=${rows}`);
  ws.binaryType = 'arraybuffer';
  view.ws = ws;
  ws.onopen = () => {
    view.tries = 0;
    view.term.reset();
    sendSize(view);
  };
  ws.onmessage = (ev) => {
    if (typeof ev.data === 'string') {
      try { view.exit = JSON.parse(ev.data); } catch (_) { /* ignore */ }
    } else {
      const data = keepHistory(view, new Uint8Array(ev.data));
      if (data.length) view.term.write(data);
    }
  };
  ws.onclose = () => {
    if (view.closing || view.ws !== ws) return;
    view.ws = null;
    if (view.exit) return ended(view, view.exit.reason, view.exit.text);
    // The connection dropped (phone asleep, network change): try again.
    view.tries += 1;
    if (view.tries > 8) return block(view, 'Cannot reach the server.', 'Try again');
    block(view, 'Connection lost. Reconnecting…', null);
    view.retry = setTimeout(() => connect(view), Math.min(8000, 500 * 2 ** (view.tries - 1)));
  };
}

// The session let go of this view.
function ended(view, reason, text) {
  if (reason === 'ended') {
    closeView(view.id, true);
    refresh();
  } else if (reason === 'next' || reason === 'prev') {
    // F3 / F4 (or Ctrl-a , .) pressed inside the session.
    const ids = state.sessions.map((s) => s.id);
    const i = ids.indexOf(view.id);
    const to = ids[(i + (reason === 'next' ? 1 : ids.length - 1)) % ids.length];
    if (to && to !== view.id) {
      closeView(view.id);
      openSession(to);
    } else {
      connect(view);
    }
  } else if (reason === 'taken') {
    block(view, 'This session was opened on another device or tab.', 'Take it back');
  } else if (reason === 'error') {
    block(view, text || 'The session could not be opened.', 'Try again');
  } else {
    block(view, 'Detached from the session.', 'Reopen');
  }
}

function block(view, text, button) {
  view.blocked = { text, button };
  if (view.id === state.current) showOverlay(view.blocked);
}

function showOverlay(info) {
  $('#overlay').hidden = !info;
  if (!info) return;
  $('#overlay-text').textContent = info.text;
  $('#overlay-btn').hidden = !info.button;
  $('#overlay-btn').textContent = info.button || '';
}

// Jump to the newest output. Done as soon as the finger touches the button
// (like the key bar), without taking the focus: with the phone's keyboard up,
// a button that waits for the click or takes the focus can lose the tap when
// the keyboard and the page move.
let newestAt = 0;
function toNewest(how) {
  const view = state.open.get(state.current);
  if (!view) return;
  if (Date.now() - newestAt < 400) return; // the same touch, seen a second way
  newestAt = Date.now();
  const buf = view.term.buffer.active;
  const before = buf.viewportY;
  view.stopRoll();
  view.term.scrollToBottom();
  view.term.refresh(0, view.term.rows - 1);
  // Shown for now, to find out why the button fails on some phones.
  toast(`\u2193 ${before}\u2192${buf.viewportY}/${buf.baseY} ${how}`);
  // Once more after the page has settled, in case it was being resized.
  requestAnimationFrame(() => { view.term.scrollToBottom(); showBottomButton(); });
}
$('#bottom').addEventListener('pointerdown', (ev) => { ev.preventDefault(); toNewest('p'); });
$('#bottom').addEventListener('click', () => toNewest('c'));
// Also by position, should the phone hand the touch to something else.
document.addEventListener('touchstart', (ev) => {
  const btn = $('#bottom');
  if (btn.hidden || ev.touches.length !== 1) return;
  const r = btn.getBoundingClientRect(), t = ev.touches[0];
  if (t.clientX < r.left || t.clientX > r.right || t.clientY < r.top || t.clientY > r.bottom) return;
  ev.preventDefault();
  toNewest(ev.target === btn ? 't' : 'a');
}, { capture: true, passive: false });

$('#overlay-btn').addEventListener('click', () => {
  const view = state.open.get(state.current);
  if (view) {
    view.tries = 0;
    connect(view);
    view.term.focus();
  }
});

function closeView(id, gone) {
  const view = state.open.get(id);
  if (!view) return;
  view.closing = true;
  clearTimeout(view.retry);
  if (view.ws) view.ws.close();
  view.term.dispose();
  view.el.remove();
  state.open.delete(id);
  if (state.current === id) {
    state.current = null;
    showOverlay(null);
    $('#bottom').hidden = true;
    hideSelBar();
    hideSuggestions();
    const next = [...state.open.keys()].pop();
    if (next) show(next);
  }
  if (!gone) renderChips();
}

function show(id) {
  const view = state.open.get(id);
  if (!view) return;
  for (const v of state.open.values()) v.el.hidden = v !== view;
  state.current = id;
  showOverlay(view.blocked);
  hideSelBar();
  renderChips();
  layout();
  showBottomButton();
  applyKeyboard(view);
  view.term.focus();
  scheduleSuggest();
}

function openSession(id) {
  if (!state.multi) {
    for (const other of [...state.open.keys()]) if (other !== id) closeView(other);
  }
  let view = state.open.get(id);
  const fresh = !view;
  if (fresh) view = createView(id);
  show(id);
  if (fresh) connect(view);
}

// Fit the page to the visible area (the on-screen keyboard shrinks it).
function layout() {
  const vv = window.visualViewport;
  const app = $('#app');
  if (vv) {
    app.style.height = `${vv.height}px`;
    app.style.top = `${vv.offsetTop}px`;
    if (vv.width !== state.fullWidth) { // rotated: measure again
      state.fullWidth = vv.width;
      state.fullHeight = 0;
      state.kbdWas = false;
    }
    state.fullHeight = Math.max(state.fullHeight, vv.height);
    // Keyboard put away with the phone's back button: it stays away until asked for.
    const open = keyboardOpen();
    if (state.kbdWas && !open && state.kbd) setKeyboard(false);
    state.kbdWas = open;
  }
  const view = state.open.get(state.current);
  if (view) {
    try { view.fit.fit(); } catch (_) { /* not laid out yet */ }
  }
  chipArrows();
  scheduleSuggest();
}

window.addEventListener('resize', layout);
if (window.visualViewport) {
  window.visualViewport.addEventListener('resize', layout);
  window.visualViewport.addEventListener('scroll', layout);
}
if (document.fonts && document.fonts.ready) document.fonts.ready.then(layout);

// Coming back to the page: look again, and reconnect what dropped.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) return;
  refresh();
  for (const view of state.open.values()) {
    if (!view.ws && !view.exit && !view.closing) {
      view.tries = 0;
      connect(view);
    }
  }
});

// ───────────── key bar ─────────────

function keySequence(name, term) {
  const app = term.modes.applicationCursorKeysMode;
  const arrow = (c) => (app ? `\x1bO${c}` : `\x1b[${c}`);
  return {
    esc: '\x1b', tab: '\t',
    up: arrow('A'), down: arrow('B'), right: arrow('C'), left: arrow('D'),
    pgup: '\x1b[5~', pgdn: '\x1b[6~', home: '\x1b[1~', end: '\x1b[4~',
    ins: '\x1b[2~', del: '\x1b[3~',
    f1: '\x1bOP', f2: '\x1bOQ', f3: '\x1bOR', f4: '\x1bOS',
    f5: '\x1b[15~', f6: '\x1b[17~', f7: '\x1b[18~', f8: '\x1b[19~',
    f9: '\x1b[20~', f10: '\x1b[21~', f11: '\x1b[23~', f12: '\x1b[24~',
  }[name];
}

// pointerdown + preventDefault: the terminal keeps the focus, so the phone's
// keyboard stays open while the bar is used.
$('#keys').addEventListener('pointerdown', (ev) => {
  const btn = ev.target.closest('button');
  if (!btn) return;
  ev.preventDefault();
  if (btn.id === 'kbd') return; // handled on click
  if ('layer' in btn.dataset) {
    // Fn: swap the row between the usual keys and F1-F12.
    const fn = document.querySelector('#keys .layer[data-name=fn]');
    fn.hidden = !fn.hidden;
    document.querySelector('#keys .layer[data-name=main]').hidden = !fn.hidden;
    btn.classList.toggle('on', !fn.hidden);
    btn.setAttribute('aria-pressed', String(!fn.hidden));
    $('#keys').scrollLeft = 0;
    return;
  }
  const view = state.open.get(state.current);
  if (!view) return;
  if (navigator.vibrate) navigator.vibrate(8);
  if (btn.dataset.mod) {
    setMod(btn.dataset.mod, !state[btn.dataset.mod]);
  } else if (btn.dataset.seq) {
    if (btn.dataset.seq === 'right' && acceptSuggestion(view)) return;
    const press = () => typed(view, keySequence(btn.dataset.seq, view.term));
    press();
    // Held down, a key repeats like on a real keyboard.
    stopRepeat();
    repeat.wait = setTimeout(() => { repeat.every = setInterval(press, 70); }, 450);
  } else if (btn.dataset.tab) {
    tabAction(btn.dataset.tab);
  }
});
const repeat = { wait: 0, every: 0 };
function stopRepeat() {
  clearTimeout(repeat.wait);
  clearInterval(repeat.every);
}
for (const name of ['pointerup', 'pointercancel', 'pointerleave', 'scroll']) {
  $('#keys').addEventListener(name, stopRepeat, { capture: true });
}
window.addEventListener('blur', stopRepeat);
// Is the phone's keyboard showing? (It makes the visible area much shorter.)
function keyboardOpen() {
  const vv = window.visualViewport;
  return !!vv && vv.height < state.fullHeight - 120;
}

// The on-screen keyboard shows only when asked for: with the keyboard button
// or a tap on the terminal. Otherwise the terminal's input is marked as needing
// no keyboard, so scrolling, the key bar and new output never bring it up.
function applyKeyboard(view) {
  view.term.textarea.inputMode = state.kbd ? 'text' : 'none';
}

function setKeyboard(on) {
  state.kbd = on;
  $('#kbd').classList.toggle('on', on);
  $('#kbd').setAttribute('aria-pressed', String(on));
  const view = state.open.get(state.current);
  if (!view) return;
  const input = view.term.textarea;
  applyKeyboard(view);
  // Focus afresh, so the phone takes note of the change.
  if (document.activeElement === input) input.blur();
  view.term.focus();
}

function toggleKeyboard() {
  setKeyboard(!state.kbd);
}

// Keyboard users reach the same buttons with Enter / Space.
$('#keys').addEventListener('click', (ev) => {
  if (ev.target.closest('#kbd')) return toggleKeyboard();
  if (ev.detail !== 0) return; // a real pointer click was handled above
  const btn = ev.target.closest('button');
  if (btn) btn.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
});

async function tabAction(action) {
  if (!state.current) return;
  try {
    await api('/api/tab', { id: state.current, action });
    setTimeout(refresh, 300);
  } catch (e) {
    alertBox(e.message);
  }
}

// ───────────── dialogs ─────────────

// A small prompt. Resolves with the text, or null when cancelled.
function ask(title, { value = '', readonlyText = null, okLabel = 'OK', check = null } = {}) {
  return new Promise((resolve) => {
    const dlg = $('#ask');
    const input = $('#ask-input');
    const area = $('#ask-text');
    $('#ask-title').textContent = title;
    $('#ask-error').textContent = '';
    $('#ask-ok').textContent = okLabel;
    input.hidden = readonlyText !== null || value === null;
    area.hidden = readonlyText === null;
    input.value = value || '';
    area.value = readonlyText || '';
    const done = (result) => {
      dlg.removeEventListener('close', onClose);
      form.removeEventListener('submit', onSubmit);
      $('#ask-cancel').removeEventListener('click', onCancel);
      if (dlg.open) dlg.close();
      resolve(result);
    };
    const form = dlg.querySelector('form');
    const onSubmit = async (ev) => {
      ev.preventDefault();
      const text = input.hidden ? '' : input.value.trim();
      if (check) {
        try { await check(text); } catch (e) { $('#ask-error').textContent = e.message; return; }
      }
      done(text);
    };
    const onCancel = () => done(null);
    const onClose = () => done(null);
    form.addEventListener('submit', onSubmit);
    $('#ask-cancel').addEventListener('click', onCancel);
    dlg.addEventListener('close', onClose);
    dlg.showModal();
    if (!input.hidden) input.focus();
    else if (!area.hidden) area.select();
  });
}

function alertBox(text) {
  return ask(text, { value: null });
}

async function newSession() {
  let id = null;
  const name = await ask('Name for the new session', {
    okLabel: 'Create',
    check: async (text) => {
      if (!text) throw new Error('Type a name.');
      id = (await api('/api/new', { name: text })).id;
    },
  });
  if (name === null) return refocus();
  await refresh();
  if (id) openSession(id);
}

function refocus() {
  const view = state.open.get(state.current);
  if (view) view.term.focus();
}

$('#add').addEventListener('click', newSession);
$('#empty-new').addEventListener('click', newSession);

$('#more').addEventListener('click', () => {
  const has = state.current !== null;
  $('#menu-title').textContent = has ? `Session: ${sessionName(state.current)}` : state.info.name;
  for (const b of document.querySelectorAll('#menu [data-act]')) {
    const needs = ['newtab', 'rename', 'close', 'kill', 'copy', 'paste'].includes(b.dataset.act);
    b.hidden = needs && !has;
  }
  $('#multi').checked = state.multi;
  $('#hist-on').checked = hist.on;
  showInstallState();
  $('#menu').showModal();
});

// ───────────── install as an app ─────────────

const install = { prompt: null, swError: null };
window.addEventListener('beforeinstallprompt', (ev) => {
  ev.preventDefault(); // offered from the menu instead of a banner
  install.prompt = ev;
});
window.addEventListener('appinstalled', () => { install.prompt = null; });

// Say in the menu whether the page can be installed, and if not, what is missing.
function showInstallState() {
  const info = $('#install-info');
  const btn = $('#install-btn');
  const cert = $('#cert-link');
  const installed = window.matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;
  const https = location.protocol === 'https:';
  btn.hidden = true;
  cert.hidden = true;
  info.textContent = '';
  if (installed) return;
  if (!https) {
    info.textContent = 'Installing as an app needs HTTPS (mcscreen --web on without --no-tls).';
  } else if (install.swError || !window.isSecureContext) {
    cert.hidden = false;
    info.textContent = 'Not installable yet: this device does not trust the server\'s certificate.\n'
      + '1. Download the certificate below.\n'
      + '2. Install it in the phone\'s settings as a "CA certificate" '
      + '(Android: Security > Encryption & credentials > Install a certificate > CA certificate).\n'
      + '3. Close the browser completely, open it again and reload this page - '
      + 'the address bar must show a lock without a warning.';
  } else if (install.prompt) {
    btn.hidden = false;
  } else if (/iPhone|iPad|iPod/.test(navigator.userAgent)) {
    info.textContent = 'To install: in Safari tap Share, then "Add to Home Screen".';
  } else {
    info.textContent = 'To install: open the browser\'s own menu and choose "Install app" or "Add to Home screen".';
  }
}

$('#multi').addEventListener('change', (ev) => {
  state.multi = ev.target.checked;
  localStorage.setItem('multi', state.multi ? '1' : '0');
  if (!state.multi) {
    for (const id of [...state.open.keys()]) if (id !== state.current) closeView(id);
  }
});

function setFont(size) {
  state.font = Math.max(8, Math.min(28, size));
  localStorage.setItem('font', String(state.font));
  for (const v of state.open.values()) v.term.options.fontSize = state.font;
  layout();
}

function screenText(term) {
  const buf = term.buffer.active;
  const lines = [];
  for (let y = 0; y < term.rows; y++) {
    const line = buf.getLine(buf.viewportY + y);
    lines.push(line ? line.translateToString(true) : '');
  }
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  return lines.join('\n');
}

$('#menu').addEventListener('click', async (ev) => {
  const btn = ev.target.closest('[data-act]');
  if (ev.target === $('#menu')) return $('#menu').close(); // tap outside
  if (!btn) return;
  const act = btn.dataset.act;
  const id = state.current;
  const view = state.open.get(id);
  if (act === 'install') {
    const prompt = install.prompt;
    install.prompt = null;
    $('#menu').close();
    if (prompt) prompt.prompt();
    return;
  }
  if (act === 'history') {
    $('#menu').close();
    openHistory();
    return;
  }
  if (act === 'upload') {
    $('#menu').close();
    $('#file').click(); // the phone's own picker: files, photos, camera
    return;
  }
  if (act === 'smaller') return setFont(state.font - 1);
  if (act === 'bigger') return setFont(state.font + 1);
  $('#menu').close();
  try {
    if (act === 'newtab') {
      await tabAction('new');
    } else if (act === 'rename') {
      await ask('New name for the session', {
        value: sessionName(id),
        okLabel: 'Rename',
        check: async (text) => {
          if (!text) throw new Error('Type a name.');
          await api('/api/rename', { id, name: text });
        },
      });
      // The id contains the name, so the view is reopened under the new one.
      closeView(id);
      await refresh();
    } else if (act === 'close') {
      closeView(id);
    } else if (act === 'kill') {
      const sure = await ask(
        `Kill session "${sessionName(id)}"? Everything running in it is stopped.`,
        { value: null, okLabel: 'Kill' });
      if (sure !== null) {
        await api('/api/kill', { id });
        closeView(id, true);
        await refresh();
      }
    } else if (act === 'copy') {
      const text = screenText(view.term);
      let copied = false;
      try { await navigator.clipboard.writeText(text); copied = true; } catch (_) { /* shown below */ }
      await ask(copied ? 'Screen text (copied)' : 'Screen text - select and copy', { readonlyText: text });
    } else if (act === 'paste') {
      await pasteInto(view);
    } else if (act === 'logout') {
      await api('/api/logout', {});
      // Signed out: the commands kept on this device go too.
      hist.own = [];
      hist.server = [];
      mergeHistory();
      localStorage.removeItem('hist-own');
      showLogin();
      return;
    }
  } catch (e) {
    if (e.message !== 'Signed out') await alertBox(e.message);
  }
  refocus();
});

// ───────────── command history ─────────────
// While a command is typed at a shell prompt, matching commands from the
// history are offered next to the cursor. They come from the server's shell
// history file plus the commands entered through this page (the file is only
// written when a shell exits, so those would be missing otherwise).

const hist = {
  on: localStorage.getItem('hist') !== '0',
  server: [],   // from the server, newest first
  own: [],      // entered through this page, newest first
  all: [],      // both, each command once
  loaded: 0,    // when the server list was fetched
  shown: [],    // what the popup offers right now
  muted: false, // closed with the cross, until the next command line
  timer: 0,
};
try {
  hist.own = JSON.parse(localStorage.getItem('hist-own') || '[]').filter((c) => typeof c === 'string');
} catch (_) { hist.own = []; }

function mergeHistory() {
  hist.all = [...new Set([...hist.own, ...hist.server])];
}
mergeHistory();

async function loadHistory() {
  hist.loaded = Date.now();
  try {
    const list = await api('/api/history');
    if (Array.isArray(list)) hist.server = list.filter((c) => typeof c === 'string');
    mergeHistory();
  } catch (_) { /* keeps what it has */ }
}

function rememberCommand(cmd) {
  hist.own = [cmd, ...hist.own.filter((c) => c !== cmd)].slice(0, 300);
  mergeHistory();
  try { localStorage.setItem('hist-own', JSON.stringify(hist.own)); } catch (_) { /* storage full */ }
}

// The command line the cursor is on: what is typed after the shell prompt
// (`typed`, up to the cursor) and what follows the cursor (`rest`). Null when
// the line does not look like a shell prompt ("... $ " or "... # "), so no
// suggestions appear in editors and other programs.
function promptLine(view) {
  const buf = view.term.buffer.active;
  if (buf.viewportY !== buf.baseY) return null; // scrolled back
  const row = buf.baseY + buf.cursorY;
  const line = buf.getLine(row);
  if (!line) return null;
  let before = line.translateToString(false, 0, buf.cursorX);
  let rest = line.translateToString(false, buf.cursorX);
  // A long command runs over several rows of the screen.
  let top = row;
  for (let l = line; l && l.isWrapped && top > 0;) {
    top--;
    l = buf.getLine(top);
    if (l) before = l.translateToString(false) + before;
  }
  for (let r = row + 1, l = buf.getLine(r); l && l.isWrapped; r++, l = buf.getLine(r)) {
    rest += l.translateToString(false);
  }
  const prompt = /[$#%] /.exec(before);
  if (!prompt) return null;
  const cut = prompt.index + 2;
  return { prefix: before.slice(0, cut), typed: before.slice(cut), rest: rest.trimEnd(), row, top };
}

// Enter was pressed at a shell prompt: keep the command for later suggestions.
// It is read from the screen, so input that is not shown (passwords) is never
// kept. When the last keys have not been echoed yet, the line is read a moment
// later instead, from where it then stands in the output.
function noteCommand(view) {
  const p = promptLine(view);
  if (!p || p.typed.startsWith(' ')) return; // a leading space means "do not keep", as in bash
  const keep = (text) => {
    const cmd = text.trim();
    if (cmd && cmd.length <= 400) rememberCommand(cmd);
  };
  if ((view.lastWrite || 0) >= (view.lastKey || 0)) return keep(p.typed + p.rest);
  setTimeout(() => {
    if (!state.open.has(view.id)) return;
    const buf = view.term.buffer.active;
    let text = '';
    for (let r = p.top, l = buf.getLine(r); l && (r === p.top || l.isWrapped); r++, l = buf.getLine(r)) {
      text += l.translateToString(false);
    }
    if (text.startsWith(p.prefix)) keep(text.slice(p.prefix.length));
  }, 350);
}

function hideSuggestions() {
  hist.shown = [];
  $('#sugg').hidden = true;
}

function suggest() {
  const view = state.open.get(state.current);
  const p = hist.on && view && !view.blocked && $('#selbar').hidden ? promptLine(view) : null;
  if (p && !p.typed) hist.muted = false; // an empty command line: a new start
  // A phone keyboard holds a word back until it is finished (shown underlined):
  // that part is not on the command line yet, but it counts as typed.
  const q = p ? p.typed + (view.composing || '') : '';
  if (!p || !q.trim() || p.rest || hist.muted) return hideSuggestions();
  // Commands that start with what is typed first, then those that contain it.
  const starts = [], contains = [];
  for (const cmd of hist.all) {
    if (cmd === q) continue;
    if (cmd.startsWith(q)) starts.push(cmd);
    else if (q.length >= 3 && contains.length < 5 && cmd.includes(q)) contains.push(cmd);
    if (starts.length >= 5) break;
  }
  const found = [...starts, ...contains].slice(0, 5);
  if (!found.length) return hideSuggestions();
  const box = $('#sugg');
  if (found.join('\n') !== hist.shown.join('\n')) {
    hist.shown = found;
    const list = $('#sugg-list');
    list.replaceChildren();
    for (const cmd of found) {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'sugg-item';
      b.textContent = cmd;
      b.title = cmd;
      list.append(b);
    }
  }
  // Above the command line when there is room (the usual case, with the
  // prompt at the bottom), otherwise below it.
  box.hidden = false;
  const area = $('#terms').getBoundingClientRect();
  const first = view.cellBox({ col: 0, row: p.top }), last = view.cellBox({ col: 0, row: p.row });
  if (!last) return hideSuggestions();
  const h = box.offsetHeight;
  const above = (first || last).top - area.top - h - 4;
  const up = above >= 0;
  box.classList.toggle('up', up);
  box.style.top = `${up ? above : Math.min(area.height - h, last.bottom - area.top + 4)}px`;
}

function scheduleSuggest() {
  if (hist.on && Date.now() - hist.loaded > 120000) loadHistory();
  clearTimeout(hist.timer);
  hist.timer = setTimeout(suggest, 60);
}

// Put a command on the command line in place of what is typed there.
function insertCommand(view, cmd) {
  const put = () => {
    if (promptLine(view)) sendKeys(view, `\x05\x15${cmd}`); // Ctrl+E Ctrl+U: empty the line first
    else view.term.paste(cmd);
  };
  if (!view.composing) return put();
  // The keyboard still holds an unfinished word. Leaving the input makes it
  // hand the word over; once that has arrived the line is replaced.
  const input = view.term.textarea;
  view.composing = '';
  input.blur();
  setTimeout(() => {
    put();
    view.term.focus();
  }, 120);
}

// The first suggestion, taken with the right-arrow key at the end of the line.
function acceptSuggestion(view) {
  if ($('#sugg').hidden || !hist.shown.length) return false;
  insertCommand(view, hist.shown[0]);
  return true;
}

$('#sugg').addEventListener('pointerdown', (ev) => ev.preventDefault()); // the terminal keeps the focus
$('#sugg').addEventListener('click', (ev) => {
  const view = state.open.get(state.current);
  if (ev.target.closest('#sugg-close')) {
    hist.muted = true;
    return hideSuggestions();
  }
  const item = ev.target.closest('.sugg-item');
  if (item && view) insertCommand(view, item.textContent);
});

$('#hist-on').addEventListener('change', (ev) => {
  hist.on = ev.target.checked;
  localStorage.setItem('hist', hist.on ? '1' : '0');
  suggest();
});

// The whole history, with a filter.
function renderHistoryList() {
  const q = $('#hist-q').value.trim().toLowerCase();
  const list = $('#hist-list');
  list.replaceChildren();
  let n = 0;
  for (const cmd of hist.all) {
    if (q && !cmd.toLowerCase().includes(q)) continue;
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'sugg-item';
    b.textContent = cmd;
    list.append(b);
    if (++n >= 100) break;
  }
  $('#hist-empty').hidden = n > 0;
  $('#hist-empty').textContent = hist.all.length ? 'Nothing matches.' : 'No commands in the history yet.';
}

async function openHistory() {
  $('#hist-q').value = '';
  renderHistoryList();
  $('#hist').showModal();
  await loadHistory();
  if ($('#hist').open) renderHistoryList();
}
$('#hist-q').addEventListener('input', renderHistoryList);
$('#hist').addEventListener('click', (ev) => {
  const view = state.open.get(state.current);
  const item = ev.target.closest('.sugg-item');
  if (item && view) {
    $('#hist').close();
    insertCommand(view, item.textContent);
  } else if (ev.target === $('#hist') || ev.target.closest('[data-close]')) {
    $('#hist').close();
  }
});
$('#hist').addEventListener('close', refocus);

// ───────────── upload ─────────────
// A file is stored on the server (in its upload folder) and its path is then
// put on the command line of the session, ready to be used - for example as a
// file or picture for Claude Code to read.

const up = { busy: false, xhr: null, stop: false };

// A path as it can be typed into a shell.
function shellQuote(path) {
  return /^[\w@%+=:,./-]+$/.test(path) ? path : `'${path.replace(/'/g, "'\\''")}'`;
}

function megabytes(bytes) {
  return `${Math.round(bytes / 1024 / 1024)} MB`;
}

function showUpload(text, fraction) {
  $('#upbar').hidden = text === null;
  if (text === null) return;
  $('#toast').hidden = true; // it would lie over the bar
  $('#upbar-text').textContent = `${text}  ${Math.round(fraction * 100)}%`;
  $('#upbar-fill').style.width = `${Math.round(fraction * 100)}%`;
}

function sendFile(file, name, onProgress) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    up.xhr = xhr;
    xhr.open('POST', `/api/upload?name=${encodeURIComponent(name)}`);
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.upload.onprogress = (ev) => { if (ev.lengthComputable) onProgress(ev.loaded / ev.total); };
    xhr.onload = () => {
      let data = {};
      try { data = JSON.parse(xhr.responseText); } catch (_) { /* no body */ }
      if (xhr.status === 401) {
        showLogin();
        reject(new Error('Signed out'));
      } else if (xhr.status < 200 || xhr.status >= 300 || !data.path) {
        reject(new Error(data.error || `The server refused the file (${xhr.status})`));
      } else {
        resolve(data);
      }
    };
    xhr.onerror = () => reject(new Error('The connection was lost during the upload'));
    xhr.onabort = () => reject(new Error('Cancelled'));
    xhr.send(file);
  });
}

async function uploadFiles(list, pasted) {
  const files = [...list];
  if (!files.length) return;
  if (!state.upload) return alertBox('Uploads are switched off on this server.');
  if (up.busy) return toast('An upload is already running');
  const id = state.current;
  const view = state.open.get(id);
  const problems = [];
  const good = files.filter((f) => {
    if (f.size === 0) problems.push(`${f.name}: empty (or a folder)`);
    else if (f.size > state.upload) problems.push(`${f.name}: larger than ${megabytes(state.upload)}`);
    else return true;
    return false;
  });
  up.busy = true;
  up.stop = false;
  const done = [];
  try {
    for (let i = 0; i < good.length && !up.stop; i++) {
      const file = good[i];
      let name = file.name || 'file';
      // A pasted screenshot is always called "image.png": give it the time.
      if (pasted && /^image\.\w+$/.test(name)) {
        const stamp = new Date().toISOString().replace(/[-:]/g, '').replace('T', '-').slice(0, 15);
        name = `screenshot-${stamp}${name.slice(5)}`;
      }
      const label = good.length > 1 ? `${name} (${i + 1} of ${good.length})` : name;
      showUpload(`Uploading ${label}`, 0);
      try {
        const saved = await sendFile(file, name, (part) => showUpload(`Uploading ${label}`, part));
        done.push(saved.path);
      } catch (e) {
        if (e.message === 'Signed out') return;
        if (e.message !== 'Cancelled') problems.push(`${name}: ${e.message}`);
      }
    }
  } finally {
    up.busy = false;
    up.xhr = null;
    showUpload(null);
  }
  if (done.length) {
    const text = `${done.map(shellQuote).join(' ')} `;
    const there = state.open.get(id) === view && view && view.ws && view.ws.readyState === WebSocket.OPEN;
    if (there) {
      view.term.paste(text); // on the command line of the session it was started from
      toast(done.length > 1 ? `${done.length} files uploaded` : 'Uploaded');
    } else {
      await ask('Saved on the server as', { readonlyText: done.join('\n') });
    }
  }
  if (problems.length) await alertBox(`Not uploaded:\n${problems.join('\n')}`);
  refocus(); // the file picker and the Cancel button took the focus
}

$('#file').addEventListener('change', (ev) => {
  const files = [...ev.target.files];
  ev.target.value = ''; // the same file can be picked again
  uploadFiles(files, false);
});
$('#upbar-cancel').addEventListener('pointerdown', (ev) => ev.preventDefault()); // keep the focus
$('#upbar-cancel').addEventListener('click', () => {
  up.stop = true;
  if (up.xhr) up.xhr.abort();
});

// Files dragged onto the page (laptop).
let dragDepth = 0;
const hasFiles = (ev) => !!ev.dataTransfer && [...ev.dataTransfer.types].includes('Files');
document.addEventListener('dragenter', (ev) => {
  if (!hasFiles(ev) || $('#app').hidden) return;
  ev.preventDefault();
  dragDepth++;
  $('#drop').hidden = false;
});
document.addEventListener('dragover', (ev) => {
  if (!hasFiles(ev)) return;
  ev.preventDefault(); // otherwise the browser opens the file instead
  ev.dataTransfer.dropEffect = $('#app').hidden ? 'none' : 'copy';
});
document.addEventListener('dragleave', (ev) => {
  if (!hasFiles(ev)) return;
  dragDepth = Math.max(0, dragDepth - 1);
  if (!dragDepth) $('#drop').hidden = true;
});
document.addEventListener('drop', (ev) => {
  if (!hasFiles(ev)) return;
  ev.preventDefault();
  dragDepth = 0;
  $('#drop').hidden = true;
  if (!$('#app').hidden) uploadFiles(ev.dataTransfer.files, false);
});

// A screenshot or file pasted with Ctrl+V. Pasted text is left to the terminal.
document.addEventListener('paste', (ev) => {
  const data = ev.clipboardData;
  if (!data || !data.files || !data.files.length || data.getData('text/plain')) return;
  if ($('#app').hidden || ev.target.closest('dialog')) return;
  ev.preventDefault();
  ev.stopPropagation();
  uploadFiles(data.files, true);
}, true);

// ───────────── start ─────────────

async function startApp() {
  $('#login').hidden = true;
  $('#app').hidden = false;
  layout();
  try { state.upload = (await api('/api/me')).upload || 0; } catch (_) { state.upload = 0; }
  loadHistory();
  $('#upload-btn').hidden = !state.upload;
  await refresh();
  clearInterval(state.timer);
  state.timer = setInterval(() => { if (!document.hidden) refresh(); }, 3000);
  // Straight into the session when there is only one.
  if (state.sessions.length === 1 && !state.current) openSession(state.sessions[0].id);
}

(async () => {
  if ('serviceWorker' in navigator) {
    // Fails on a certificate the device does not trust; the page works anyway.
    navigator.serviceWorker.register('/sw.js').catch((e) => { install.swError = e; });
  }
  // Each server has its own name and colour, so several can be told apart.
  try {
    const info = await (await fetch('/api/info')).json();
    state.info = info;
    document.documentElement.style.setProperty('--accent', info.color);
    document.title = info.name;
    $('#login h1').textContent = info.name;
    $('#version').textContent = `${info.name} - mcscreen ${info.version}`;
  } catch (_) { /* offline: defaults */ }
  try {
    const me = await fetch('/api/me');
    if (me.ok) return startApp();
  } catch (_) { /* offline */ }
  showLogin();
})();
