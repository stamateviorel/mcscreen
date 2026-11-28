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
  $('#empty').hidden = state.current !== null;
  $('#empty-text').textContent = state.sessions.length
    ? 'Tap a session above to open it.'
    : 'There are no screen sessions yet.';
  $('#keys').style.visibility = state.current ? 'visible' : 'hidden';
}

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
    scrollback: 0, // screen keeps the history (Ctrl-a Esc)
    allowProposedApi: false,
    theme: { background: '#000000', foreground: '#d6dde3', cursor: '#2ec4c4' },
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(el);
  const view = { id, el, term, fit, ws: null, tries: 0, closing: false, blocked: null, retry: null };
  term.onData((text) => typed(view, text));
  term.onBinary((text) => {
    const frame = new Uint8Array(text.length + 1);
    for (let i = 0; i < text.length; i++) frame[i + 1] = text.charCodeAt(i) & 255;
    send(view, frame);
  });
  term.onResize(() => sendSize(view));
  state.open.set(id, view);
  return view;
}

function connect(view) {
  clearTimeout(view.retry);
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
      view.term.write(new Uint8Array(ev.data));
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
  renderChips();
  layout();
  view.term.focus();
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
  }
  const view = state.open.get(state.current);
  if (view) {
    try { view.fit.fit(); } catch (_) { /* not laid out yet */ }
  }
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
  }[name];
}

// pointerdown + preventDefault: the terminal keeps the focus, so the phone's
// keyboard stays open while the bar is used.
$('#keys').addEventListener('pointerdown', (ev) => {
  const btn = ev.target.closest('button');
  if (!btn) return;
  ev.preventDefault();
  const view = state.open.get(state.current);
  if (!view) return;
  if (btn.dataset.mod) {
    setMod(btn.dataset.mod, !state[btn.dataset.mod]);
  } else if (btn.dataset.seq) {
    typed(view, keySequence(btn.dataset.seq, view.term));
  } else if (btn.dataset.tab) {
    tabAction(btn.dataset.tab);
  }
});
// Keyboard users reach the same buttons with Enter / Space.
$('#keys').addEventListener('click', (ev) => {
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
  $('#menu-title').textContent = has ? `Session: ${sessionName(state.current)}` : 'mcscreen';
  for (const b of document.querySelectorAll('#menu [data-act]')) {
    const needs = ['newtab', 'rename', 'close', 'kill', 'copy', 'paste'].includes(b.dataset.act);
    b.hidden = needs && !has;
  }
  $('#multi').checked = state.multi;
  $('#cert-link').hidden = location.protocol !== 'https:';
  $('#menu').showModal();
});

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
      let text = null;
      try { text = await navigator.clipboard.readText(); } catch (_) { /* ask instead */ }
      if (text === null) text = await ask('Paste here, then press OK', { okLabel: 'Send' });
      if (text) view.term.paste(text);
    } else if (act === 'logout') {
      await api('/api/logout', {});
      showLogin();
      return;
    }
  } catch (e) {
    if (e.message !== 'Signed out') await alertBox(e.message);
  }
  refocus();
});

// ───────────── start ─────────────

async function startApp() {
  api('/api/me').then((me) => { $('#version').textContent = `mcscreen ${me.version}`; }).catch(() => {});
  $('#login').hidden = true;
  $('#app').hidden = false;
  layout();
  await refresh();
  clearInterval(state.timer);
  state.timer = setInterval(() => { if (!document.hidden) refresh(); }, 3000);
  // Straight into the session when there is only one.
  if (state.sessions.length === 1 && !state.current) openSession(state.sessions[0].id);
}

(async () => {
  if ('serviceWorker' in navigator) {
    // Fails on a certificate the device does not trust; the page works anyway.
    navigator.serviceWorker.register('/sw.js').catch(() => {});
  }
  try {
    const me = await fetch('/api/me');
    if (me.ok) return startApp();
  } catch (_) { /* offline */ }
  showLogin();
})();
