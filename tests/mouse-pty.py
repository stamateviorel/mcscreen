#!/usr/bin/env python3
"""Mouse reports must reach a program inside a session untouched.

GNU screen rewrites the SGR mouse prefix (ESC[< becomes ESC[M) when the
terminal description names it as the "mouse key", which terminals of type
xterm-256color do; the program then reads the rest as typed text. mcscreen's
screenrc block switches that off. This drives mcscreen in a real pty (tmux
cannot show the fault: its terminal type has another mouse key).

usage: mouse-pty.py <scratch-dir> <mcscreen-binary>      prints PASS/FAIL lines
"""
import fcntl, os, pty, re, select, shutil, struct, subprocess, sys, termios, time

S, BIN = sys.argv[1], sys.argv[2]
LOGGER = r"""
import os, select, sys, termios, time, tty
out = open(sys.argv[1], "wb", buffering=0)
old = termios.tcgetattr(0)
tty.setraw(0)
os.write(1, b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006hMOUSEREADY\r\n")
end = time.time() + 40
try:
    while time.time() < end:
        if select.select([0], [], [], 0.2)[0]:
            d = os.read(0, 4096)
            if b"q" in d:
                break
            out.write(d)
finally:
    os.write(1, b"\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l")
    termios.tcsetattr(0, termios.TCSADRAIN, old)
"""
env = dict(os.environ, SCREENDIR=S + "/s", HOME=S + "/home", TERM="xterm-256color")
for k in ("STY", "XDG_CONFIG_HOME", "SCREENRC", "TMUX"):
    env.pop(k, None)
failed = 0


def sh(cmd):
    return subprocess.run(cmd, shell=True, env=env, capture_output=True, text=True).stdout


def quit_all():
    for s in re.findall(r"\d+\.[\w-]+", sh("screen -ls")):
        sh(f"screen -S {s} -X quit")


def run(mode):
    quit_all()
    shutil.rmtree(S, ignore_errors=True)
    os.makedirs(S + "/s", mode=0o700)
    os.makedirs(S + "/home/.config/mcscreen")
    with open(S + "/home/.config/mcscreen/config", "w") as f:
        f.write(mode + "\n")
    with open(S + "/logger.py", "w") as f:
        f.write(LOGGER)
    sh(f"{BIN} --setup")
    sh("screen -dmS aa")
    time.sleep(0.5)
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(S)
        os.execvpe(BIN, [BIN], env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    seen = b""

    def pump(t):
        nonlocal seen
        end = time.time() + t
        while time.time() < end:
            if select.select([fd], [], [], 0.05)[0]:
                try:
                    seen += os.read(fd, 65536)
                except OSError:
                    return

    def wait(needle, t=8):
        end = time.time() + t
        while time.time() < end and needle not in seen:
            pump(0.1)
        return needle in seen

    wait(b"Help")
    os.write(fd, b"\x1b[H\r")  # Home, Enter: open the session
    pump(1.5)
    os.write(fd, f"python3 -I {S}/logger.py {S}/log.bin\r".encode())
    ready = wait(b"MOUSEREADY")
    pump(0.5)
    sent = 0
    for i in range(1, 21):  # movement, whole and in two pieces (slow link)
        os.write(fd, f"\x1b[<35;{10 + i};{5 + i % 20}M".encode())
        pump(0.02)
        os.write(fd, f"\x1b[<35;{10 + i}".encode())
        pump(0.03)
        os.write(fd, f";{6 + i % 20}M".encode())
        pump(0.02)
        sent += 2
    os.write(fd, b"\x1b[<0;20;10M\x1b[<0;20;10m")  # a click
    sent += 2
    pump(1.0)
    os.write(fd, b"q")
    pump(0.8)
    try:
        os.kill(pid, 15)
        os.waitpid(pid, 0)
    except OSError:
        pass
    try:
        data = open(S + "/log.bin", "rb").read()
    except OSError:
        data = b""
    whole = re.findall(rb"\x1b\[<\d+;\d+;\d+[Mm]", data)
    stray = re.sub(rb"\x1b\[<\d+;\d+;\d+[Mm]", b"", data)
    return ready, sent, len(whole), stray


for mode in ("# defaults", "clickable_bars = on"):
    ready, sent, whole, stray = run(mode)
    ok = ready and whole == sent and not stray
    failed += not ok
    print(f"{'PASS' if ok else 'FAIL'}  [{mode}] mouse reports reach the program untouched "
          f"({whole} of {sent}, {len(stray)} stray bytes{': ' + repr(stray[:60]) if stray else ''})")
quit_all()
sys.exit(1 if failed else 0)
