#!/usr/bin/env python3
"""Functional test of `mcscreen --web run`: HTTPS API and a terminal over WebSocket.

usage: webtest.py <port> <ca-cert.pem> <password>
The server must already be running on 127.0.0.1:<port> against a private
SCREENDIR (inherited from the environment, used here to cross-check).
"""
import base64, http.client, json, os, socket, ssl, struct, subprocess, sys, time

PORT, CA, PASSWORD = int(sys.argv[1]), sys.argv[2], sys.argv[3]
HOST = f"127.0.0.1:{PORT}"
ctx = ssl.create_default_context(cafile=CA)
passed = failed = 0


def check(name, cond, extra=""):
    global passed, failed
    if cond:
        passed += 1
        print(f"PASS  {name}")
    else:
        failed += 1
        print(f"FAIL  {name} {extra}")


def req(method, path, body=None, cookie=None, origin=None, raw=False):
    c = http.client.HTTPSConnection("127.0.0.1", PORT, context=ctx, timeout=10)
    h = {}
    if body is not None:
        body = json.dumps(body)
        h["Content-Type"] = "application/json"
    if cookie:
        h["Cookie"] = cookie
    if origin:
        h["Origin"] = origin
    c.request(method, path, body=body, headers=h)
    r = c.getresponse()
    data = r.read()
    c.close()
    return r, (data if raw else data.decode("utf-8", "replace"))


def screen_ls():
    return subprocess.run(["screen", "-ls"], capture_output=True, text=True).stdout


class WS:
    def __init__(self, path, cookie, origin=f"https://{HOST}"):
        s = socket.create_connection(("127.0.0.1", PORT), timeout=10)
        self.s = ctx.wrap_socket(s, server_hostname="127.0.0.1")
        key = base64.b64encode(os.urandom(16)).decode()
        head = f"GET {path} HTTP/1.1\r\nHost: {HOST}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" \
               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
        if origin:
            head += f"Origin: {origin}\r\n"
        if cookie:
            head += f"Cookie: {cookie}\r\n"
        self.s.sendall((head + "\r\n").encode())
        self.buf = b""
        while b"\r\n\r\n" not in self.buf:
            d = self.s.recv(4096)
            if not d:
                break
            self.buf += d
        head, _, self.buf = self.buf.partition(b"\r\n\r\n")
        self.status = int(head.split(b" ")[1])
        self.out = b""      # terminal output
        self.texts = []     # control messages
        self.closed = False

    def send(self, payload, opcode=2):
        mask = os.urandom(4)
        n = len(payload)
        head = bytes([0x80 | opcode])
        if n < 126:
            head += bytes([0x80 | n])
        elif n < 65536:
            head += bytes([0x80 | 126]) + struct.pack(">H", n)
        else:
            head += bytes([0x80 | 127]) + struct.pack(">Q", n)
        self.s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def keys(self, text):
        self.send(b"\x00" + text.encode())

    def resize(self, cols, rows):
        self.send(b"\x01" + struct.pack(">HH", cols, rows))

    def pump(self, seconds):
        end = time.time() + seconds
        while time.time() < end and not self.closed:
            self.s.settimeout(max(0.01, end - time.time()))
            try:
                d = self.s.recv(65536)
            except (socket.timeout, ssl.SSLWantReadError):
                continue
            except OSError:
                self.closed = True
                break
            if not d:
                self.closed = True
                break
            self.buf += d
            self._frames()

    def _frames(self):
        while len(self.buf) >= 2:
            op, n, at = self.buf[0] & 15, self.buf[1] & 127, 2
            if n == 126:
                if len(self.buf) < 4: return
                n, at = struct.unpack(">H", self.buf[2:4])[0], 4
            elif n == 127:
                if len(self.buf) < 10: return
                n, at = struct.unpack(">Q", self.buf[2:10])[0], 10
            if len(self.buf) < at + n: return
            payload, self.buf = self.buf[at:at + n], self.buf[at + n:]
            if op == 2: self.out += payload
            elif op == 1: self.texts.append(payload.decode())
            elif op == 9: self.send(payload, 10)
            elif op == 8: self.closed = True

    def wait_for(self, needle, seconds=8):
        end = time.time() + seconds
        while needle.encode() not in self.out and time.time() < end and not self.closed:
            self.pump(0.1)
        return needle.encode() in self.out

    def close(self):
        try:
            self.send(b"", 8)
            self.s.close()
        except OSError:
            pass


# ── static files and headers ──
r, body = req("GET", "/")
check("page is served over HTTPS with a verified certificate", r.status == 200 and "<title>mcscreen</title>" in body)
check("security headers present", "default-src 'self'" in (r.getheader("Content-Security-Policy") or "") and r.getheader("X-Frame-Options") == "DENY")
for path, marker in [("/app.js", "startApp"), ("/app.css", "--accent"), ("/vendor/xterm.js", "Terminal"),
                     ("/vendor/addon-fit.js", "FitAddon"), ("/vendor/xterm.css", ".xterm")]:
    r, body = req("GET", path)
    check(f"asset {path}", r.status == 200 and marker in body)
r, body = req("GET", "/sw.js")
check("service worker carries the version", r.status == 200 and "__VERSION__" not in body and "mcscreen-0." in body)
# name, colour and icon of this server (set by `mcscreen --web name "Test box" orange`)
r, body = req("GET", "/api/info")
info = json.loads(body)
check("server reports its own name and colour", info["name"] == "Test box" and info["color"] == "#ff9f43", body)
r, body = req("GET", "/manifest.webmanifest")
man = json.loads(body)
check("app manifest carries the server's name", man["name"] == "Test box" and man["short_name"] == "Test box"
      and man["display"] == "standalone" and len(man["icons"]) == 3, body)
import zlib
for size in (192, 512):
    r, data = req("GET", f"/icon-{size}.png", raw=True)
    ok = data[:8] == b"\x89PNG\r\n\x1a\n" and r.getheader("Content-Type") == "image/png"
    pos, chunks = 8, {}
    while ok and pos < len(data):
        n = struct.unpack(">I", data[pos:pos + 4])[0]
        kind, payload = data[pos + 4:pos + 8], data[pos + 8:pos + 8 + n]
        ok = zlib.crc32(kind + payload) == struct.unpack(">I", data[pos + 8 + n:pos + 12 + n])[0]
        chunks[kind] = payload
        pos += 12 + n
    w, h, depth, ctype = struct.unpack(">IIBB", chunks.get(b"IHDR", b"\0" * 13)[:10])
    pixels = zlib.decompress(chunks.get(b"IDAT", b""))
    check(f"icon {size} is a valid PNG in the server's colour",
          ok and (w, h) == (size, size) and len(pixels) == size * (size // 8 + 1)
          and chunks[b"PLTE"] == bytes([0, 0, 0, 0xff, 0x9f, 0x43]) and any(pixels))
r, body = req("GET", "/cert")
check("authority certificate can be downloaded (and only that)", r.status == 200 and body.count("BEGIN CERTIFICATE") == 1
      and "PRIVATE" not in body and body.strip() == open(CA).read().strip())
for secret in ("/web-ca-key.pem", "/web-key.pem", "/web"):
    r, _ = req("GET", secret)
    check(f"{secret} is not served", r.status == 404)
r, _ = req("GET", "/../../etc/passwd")
check("unknown paths give 404", r.status == 404)
r, _ = req("GET", "/web-key.pem")
check("key file is not served", r.status == 404)

# ── login ──
r, _ = req("GET", "/api/sessions")
check("sessions need a login", r.status == 401)
r, _ = req("POST", "/api/new", {"name": "hack"})
check("creating needs a login", r.status == 401 and ".hack" not in screen_ls())
r, _ = req("POST", "/api/login", {"password": "wrong"})
check("wrong password refused", r.status == 401 and not r.getheader("Set-Cookie"))
r, _ = req("POST", "/api/login", {"password": PASSWORD}, origin="https://evil.example")
check("login from another site refused", r.status == 403)
r, _ = req("POST", "/api/login", {"password": PASSWORD}, origin=f"https://{HOST}")
setc = r.getheader("Set-Cookie") or ""
check("right password accepted", r.status == 200 and setc.startswith("mcs="))
check("cookie is HttpOnly, Secure, SameSite=Strict", all(x in setc for x in ("HttpOnly", "Secure", "SameSite=Strict")))
cookie = setc.split(";")[0]
r, _ = req("GET", "/api/sessions", cookie=cookie[:-2] + "00")
check("tampered cookie refused", r.status == 401)
exp = cookie.split("=")[1].split(".")
r, _ = req("GET", "/api/sessions", cookie=f"mcs={int(exp[0]) + 1000}.{exp[1]}")
check("cookie with changed expiry refused", r.status == 401)
r, body = req("GET", "/api/me", cookie=cookie)
check("signed in", r.status == 200 and '"version"' in body)

# ── sessions ──
r, body = req("POST", "/api/new", {"name": "alpha"}, cookie=cookie, origin=f"https://{HOST}")
a = json.loads(body).get("id", "")
check("create session", r.status == 200 and a.endswith(".alpha") and a in screen_ls(), body)
r, body = req("POST", "/api/new", {"name": "beta"}, cookie=cookie)
b = json.loads(body).get("id", "")
for bad in ["", "-x", "two words", "x" * 80]:
    r, _ = req("POST", "/api/new", {"name": bad}, cookie=cookie)
    check(f"bad session name {bad[:10]!r} refused", r.status == 400)
r, _ = req("POST", "/api/new", {"name": "csrf"}, cookie=cookie, origin="https://evil.example")
check("request from another site refused even when signed in", r.status == 403 and ".csrf" not in screen_ls())
r, body = req("GET", "/api/sessions", cookie=cookie)
lst = json.loads(body)
check("session list", sorted(s["name"] for s in lst) == ["alpha", "beta"] and all(not s["attached"] for s in lst), body)
r, _ = req("POST", "/api/kill", {"id": "1.nosuch; rm -rf /"}, cookie=cookie)
check("unknown session id refused", r.status == 400)

# ── terminal ──
w = WS("/ws?id=" + a, None)
check("terminal without login refused", w.status == 403)
w = WS("/ws?id=" + a, cookie, origin="https://evil.example")
check("terminal from another site refused", w.status == 403)
w = WS("/ws?id=" + a, cookie, origin=None)
check("terminal without origin refused", w.status == 403)
w = WS("/ws?id=9999.nosuch", cookie)
check("terminal for unknown session refused", w.status == 404)

w = WS(f"/ws?id={a}&cols=90&rows=30", cookie)
check("terminal opens", w.status == 101)
w.pump(1.0)
w.keys("echo web-$((6*7)); stty size\r")
check("typing reaches the session and output comes back", w.wait_for("web-42"))
check("terminal has the requested size (30 rows x 90)", w.wait_for("30 90"))
check("session shows as attached", f"{a}\t" in screen_ls() and "Attached" in [l for l in screen_ls().splitlines() if a in l][0])
w.resize(120, 40)
w.keys("clear; stty size\r")
check("resize follows (40 x 120)", w.wait_for("40 120"))
time.sleep(1.2)
w.out = b""
w.keys("clear\r")
w.pump(1.0)
check("screen's own bars are switched off for the web view", b"F12 Menu" not in w.out and b"Sessions:" not in w.out)
r, _ = req("POST", "/api/tab", {"id": a, "action": "new"}, cookie=cookie)
time.sleep(0.6)
r2, body = req("GET", "/api/sessions", cookie=cookie)
tabs = [s["tabs"] for s in json.loads(body) if s["id"] == a][0]
check("new tab", r.status == 200 and len(tabs) == 2, body)
big = "".join(f"line-{i:04d}-abcdefghijklmnopqrstuvwxyz\n" for i in range(300))
w.keys("cat > paste.txt\r")
w.pump(0.5)
w.send(b"\x00" + big.replace("\n", "\r").encode())
w.keys("\x04")
got, end = "", time.time() + 8
while got != big and time.time() < end:   # the shell writes the file a moment later
    w.pump(0.3)
    got = open("paste.txt").read() if os.path.exists("paste.txt") else ""
diff = next((k for k in range(min(len(got), len(big))) if got[k] != big[k]), min(len(got), len(big)))
check("large paste arrives whole", got == big,
      f"{len(got)} of {len(big)} bytes; first difference at {diff}: expected {big[diff-12:diff+12]!r} got {got[diff-12:diff+12]!r}")
w.out = b""
w.keys("seq 1 60000; echo flood-$((1+1))\r")
check("large output arrives", w.wait_for("flood-2", 20) and b"59999" in w.out)

# second view of the same session takes it over
w2 = WS(f"/ws?id={a}&cols=80&rows=24", cookie)
w.pump(3.0)
check("opening the session elsewhere tells the first view", w.closed and any('"taken"' in t for t in w.texts), str(w.texts))
w2.pump(0.5)
w2.keys("echo second-view\r")
check("second view works", w2.wait_for("second-view"))
# F4 inside the session asks for the next session
w2.keys("\x01.")
w2.pump(3.0)
check("Ctrl-a . reports 'next' to the page", w2.closed and any('"next"' in t for t in w2.texts), str(w2.texts))

# two different sessions at once
wa = WS(f"/ws?id={a}&cols=80&rows=24", cookie)
wb = WS(f"/ws?id={b}&cols=80&rows=24", cookie)
wa.pump(0.5); wb.pump(0.5)
wa.keys("echo in-A\r"); wb.keys("echo in-B\r")
check("two sessions open at the same time", wa.wait_for("in-A") and wb.wait_for("in-B") and b"in-B" not in wa.out)
# closing the browser tab releases the session, which keeps running
wb.close()
time.sleep(1.5)
line = [l for l in screen_ls().splitlines() if b in l]
check("closing the view detaches, session keeps running", bool(line) and "Detached" in line[0], str(line))
# the session ends
wa.keys("exit\r"); wa.pump(0.5); wa.keys("exit\r")
wa.pump(3.0)
check("ending the session tells the page", wa.closed and any('"ended"' in t for t in wa.texts), str(wa.texts))

r, _ = req("POST", "/api/rename", {"id": b, "name": "gamma"}, cookie=cookie)
check("rename", r.status == 200 and ".gamma" in screen_ls())
g = [s["id"] for s in json.loads(req("GET", "/api/sessions", cookie=cookie)[1])][0]
r, _ = req("POST", "/api/kill", {"id": g}, cookie=cookie)
time.sleep(0.5)
check("kill", r.status == 200 and ".gamma" not in screen_ls())

# ── shell history ──
with open(os.path.join(os.environ["HOME"], ".bash_history"), "w") as f:
    f.write("ls -la\n#1700000000\ngit status\nls -la\necho \"quoted\" é\ngit status\n")
with open(os.path.join(os.environ["HOME"], ".zsh_history"), "w") as f:
    f.write(": 1700000001:0;make test\n")
r, body = req("GET", "/api/history")
check("history needs a login", r.status == 401, body[:80])
r, body = req("GET", "/api/history", cookie=cookie)
check("history: newest first, each command once, no time stamps",
      r.status == 200 and json.loads(body) == ["git status", 'echo "quoted" é', "ls -la", "make test"], body[:200])
os.remove(os.path.join(os.environ["HOME"], ".bash_history"))
os.remove(os.path.join(os.environ["HOME"], ".zsh_history"))
r, body = req("GET", "/api/history", cookie=cookie)
check("no history file: an empty list", r.status == 200 and json.loads(body) == [], body[:80])

# ── file upload ──
import hashlib, stat
UP = os.path.join(os.environ["HOME"], "uploads")


def upload(name, data, cookie=cookie, origin=f"https://{HOST}", conn=None):
    c = conn or http.client.HTTPSConnection("127.0.0.1", PORT, context=ctx, timeout=30)
    h = {"Content-Type": "application/octet-stream"}
    if cookie:
        h["Cookie"] = cookie
    if origin:
        h["Origin"] = origin
    from urllib.parse import quote
    c.request("POST", "/api/upload?name=" + quote(name, safe=""), body=data, headers=h)
    r = c.getresponse()
    body = r.read().decode("utf-8", "replace")
    if not conn:
        c.close()
    try:
        return r, json.loads(body)
    except ValueError:
        return r, {"raw": body}


def raw_upload(head_length, body, read_answer=True):
    """An upload by hand: any Content-Length, any amount of body."""
    s = ctx.wrap_socket(socket.create_connection(("127.0.0.1", PORT), timeout=15), server_hostname="127.0.0.1")
    s.sendall((f"POST /api/upload?name=raw.bin HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://{HOST}\r\n"
               f"Cookie: {cookie}\r\nContent-Length: {head_length}\r\n\r\n").encode() + body)
    answer = b""
    if read_answer:
        s.settimeout(3)
        try:
            while b"}" not in answer:
                piece = s.recv(4096)
                if not piece:
                    break
                answer += piece
        except OSError:
            pass
    s.close()
    return answer.decode("utf-8", "replace")


r, me = req("GET", "/api/me", cookie=cookie)
check("the page is told the upload limit", json.loads(me).get("upload") == 50 * 1024 * 1024, me)
r, d = upload("a.txt", b"secret", cookie=None)
check("upload without a login is refused", r.status == 401 and not os.path.exists(UP), str(d))
r, d = upload("a.txt", b"secret", origin="https://evil.example")
check("upload from another site is refused", r.status == 403 and not os.path.exists(UP), str(d))
r, d = upload("hello world.txt", b"hello upload\n")
path = d.get("path", "")
check("a file is stored in the upload folder", r.status == 200 and path == os.path.join(UP, "hello_world.txt")
      and open(path, "rb").read() == b"hello upload\n", str(d))
check("the folder and the file are private", stat.S_IMODE(os.stat(UP).st_mode) == 0o700
      and stat.S_IMODE(os.stat(path).st_mode) == 0o600)
r, d = upload("hello world.txt", b"second\n")
check("an existing file is not overwritten (the new one gets a number)",
      d.get("name") == "hello_world-1.txt" and open(path, "rb").read() == b"hello upload\n"
      and open(d["path"], "rb").read() == b"second\n", str(d))
r, d = upload("../../../evil.sh", b"x")
check("a name cannot leave the folder", d.get("path") == os.path.join(UP, "evil.sh")
      and not os.path.exists(os.path.join(os.environ["HOME"], "..", "evil.sh")), str(d))
r, d = upload(".bashrc", b"x")
check("no hidden files", d.get("name") == "bashrc", str(d))
r, d = upload("a;$(reboot) `x`.png", b"x")
check("shell characters are taken out of the name", d.get("name") == "a___reboot___x_.png", str(d))
r, d = upload("", b"x")
check("a missing name becomes 'file'", d.get("name") == "file", str(d))
r, d = upload("empty.txt", b"")
check("an empty file is refused", r.status == 400 and "empty" in d.get("error", ""), str(d))
big = os.urandom(5 * 1024 * 1024 + 123)
keep = http.client.HTTPSConnection("127.0.0.1", PORT, context=ctx, timeout=30)
r, d = upload("big.bin", big, conn=keep)
same = r.status == 200 and hashlib.sha256(open(d["path"], "rb").read()).digest() == hashlib.sha256(big).digest()
check("5 MB arrive unchanged", same and d.get("size") == len(big), str(d)[:200])
keep.request("GET", "/api/me", headers={"Cookie": cookie})
check("the connection is usable after an upload", keep.getresponse().read().startswith(b'{"ok":true'))
keep.close()
answer = raw_upload(60 * 1024 * 1024, b"only the start")
check("a file over the limit is refused before it is sent", " 413 " in answer.split("\r\n")[0] and "too large" in answer, answer[:120])
raw_upload(1024 * 1024, os.urandom(300 * 1024), read_answer=False)
time.sleep(1.0)
left = [f for f in os.listdir(UP) if f.endswith(".part") or f.startswith("raw")]
check("an upload that is cut off leaves nothing behind", left == [], str(left))
answer = raw_upload(4, b"abcd")
check("(the same request, complete, is stored)", " 200 " in answer.split("\r\n")[0] and os.path.exists(os.path.join(UP, "raw.bin")), answer[:120])

# ── wrong passwords are slowed down, then blocked ──
codes = [req("POST", "/api/login", {"password": f"guess{i}"})[0].status for i in range(6)]
check("repeated wrong passwords get blocked", codes[-1] == 429, str(codes))
r, _ = req("POST", "/api/login", {"password": PASSWORD})
check("...including the right one, for a while", r.status == 429)
r, _ = req("GET", "/api/me", cookie=cookie)
check("existing logins keep working meanwhile", r.status == 200)
r, _ = req("POST", "/api/logout", {}, cookie=cookie)
check("sign out clears the cookie", "Max-Age=0" in (r.getheader("Set-Cookie") or ""))

print(f"\nRESULT: {passed} passed, {failed} failed")
sys.exit(1 if failed else 0)
