"""Uses the packaged app like a person would, on a real sample folder.

Two runs, because WebKit ignores the real mouse while it is automated:
1. automated: add /samples through the folder dialog, time the page and the
   searches while it is analyzed, and note where things are on screen;
2. normal: restart, then click, listen, seek, stop and drag with the mouse.
"""

import hashlib
import json
import os
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

APP = "/usr/bin/beatcache"
LOG = "/tmp/app.log"
DROPS = "/tmp/drops"
EVERYTHING = {"root": None, "folder": None}
BY_PATH = {"key": "path", "descending": False}
failed = []


def check(name, ok, info=""):
    print("PASS" if ok else "FAIL", name, info, flush=True)
    if not ok:
        failed.append(name)


def xdo(*args):
    subprocess.run(["xdotool", *map(str, args)], check=False)


def app_window():
    for _ in range(120):
        out = subprocess.run(
            ["xdotool", "search", "--name", "^BeatCache$"], capture_output=True, text=True
        ).stdout.split()
        if out:
            return out[-1]
        time.sleep(0.5)
    sys.exit("the window did not open")


class Page:
    """The app under WebKitWebDriver."""

    def __init__(self):
        env = dict(os.environ, TAURI_AUTOMATION="true", TAURI_WEBVIEW_AUTOMATION="true")
        self.driver = subprocess.Popen(
            ["WebKitWebDriver", "--port=4444"], stdout=open(LOG, "w"), stderr=subprocess.STDOUT, env=env
        )
        time.sleep(2)
        options = {"webkitgtk:browserOptions": {"binary": APP, "args": []}}
        session = self.request("POST", "/session", {"capabilities": {"alwaysMatch": options}})
        self.session = "/session/" + session["sessionId"]
        self.request("POST", self.session + "/timeouts", {"script": 120000})

    def request(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request("http://127.0.0.1:4444" + path, data, method=method)
        try:
            return json.load(urllib.request.urlopen(req, timeout=180))["value"]
        except urllib.error.HTTPError as e:
            raise RuntimeError(e.read().decode()[:500]) from e

    def js(self, script, *args):
        return self.request("POST", self.session + "/execute/sync", {"script": script, "args": args})

    def invoke(self, command, **args):
        """Runs an app command; returns (result, milliseconds)."""
        script = """const [c, a, done] = arguments, t = performance.now();
          window.__TAURI_INTERNALS__.invoke(c, a).then(
            v => done([v, performance.now() - t]), e => done([null, -1, String(e)]))"""
        r = self.request("POST", self.session + "/execute/async", {"script": script, "args": [command, args]})
        if len(r) == 3:
            raise RuntimeError(f"{command}: {r[2]}")
        return r[0], r[1]

    def wait(self, condition, seconds):
        end = time.time() + seconds
        while not self.js("return " + condition):
            if time.time() > end:
                sys.exit("timed out: " + condition)
            time.sleep(0.05)

    def box(self, selector, index=0):
        return self.js(
            "const r = document.querySelectorAll(arguments[0])[arguments[1]].getBoundingClientRect();"
            "return [r.x, r.y, r.width, r.height]",
            selector,
            index,
        )

    def close(self):
        self.request("DELETE", self.session)
        self.driver.terminate()
        time.sleep(3)
        # The driver now and then leaves the app open, with an empty window
        # that would cover the next one. Quitting by hand is checked later.
        subprocess.run(["pkill", "-f", APP], check=False)
        time.sleep(1)


def index_samples(page):
    page.wait("document.querySelector('.tree-header button') !== null", 90)
    xdo("windowmove", app_window(), 0, 0)
    page.js("document.querySelector('.tree-header button').click()")
    time.sleep(4)
    xdo("key", "ctrl+l")
    xdo("type", "--delay", 30, "/samples")
    for _ in range(4):  # the first ones only accept the path completion
        time.sleep(1.5)
        if page.invoke("list_roots")[0]:
            break
        xdo("key", "Return")
    time.sleep(1.5)
    check("folder added through the dialog", len(page.invoke("list_roots")[0]) == 1)

    start, slowest, stable = time.time(), 0, 0
    limit = int(os.environ.get("LIMIT", 3600))
    while time.time() - start < limit:
        page_of_rows, ms = page.invoke("search", scope=EVERYTHING, filter={}, sort=BY_PATH, offset=0, limit=200)
        slowest = max(slowest, ms)
        done = page.js("return document.querySelector('.progress-summary').innerText").replace("\n", " ")
        print(f"  {time.time() - start:4.0f}s {done}", flush=True)
        stable = stable + 1 if "complete" in done and page_of_rows["total"] else 0
        if stable == 2:
            break
        time.sleep(5)
    check("analysis finished", stable == 2, f"{page_of_rows['total']} samples in {time.time() - start:.0f}s")
    check("searches stay under 1 s meanwhile", slowest < 1000, f"slowest {slowest:.0f} ms")
    if page_of_rows["total"] < 11:
        sys.exit("analysis is all that can be tested: the mouse part needs a folder with 11 samples or more")


def layout(page):
    page.wait("document.querySelectorAll('.sample-row:not(.pending)').length > 10", 60)
    page.js(
        "document.querySelectorAll('.sample-row')[3].dispatchEvent("
        "new PointerEvent('pointerdown', {button: 0, buttons: 1, bubbles: true}));"
        "window.dispatchEvent(new PointerEvent('pointerup', {bubbles: true}))"
    )
    page.wait("document.querySelectorAll('.similar-row').length > 4", 60)
    return {
        "rows": [page.box(".sample-row", i) for i in range(10)],
        "similar": [page.box(".similar-row", i) for i in range(4)],
        "track": page.box(".waveform-track"),
        "name": page.box(".waveform-name"),
        "stop": page.box(".play-button"),
    }


def record(seconds, action=None):
    """Peak level (0..32767) of what the app plays."""
    p = subprocess.Popen(
        "parec -d out.monitor --format=s16le --rate=44100 --channels=1 --latency-msec=20".split(),
        stdout=subprocess.PIPE,
    )
    chunks = []
    reader = threading.Thread(target=lambda: chunks.append(p.stdout.read()))
    reader.start()
    time.sleep(0.3)
    if action:
        action()
    time.sleep(seconds)
    p.terminate()
    reader.join()
    n = len(chunks[0]) // 2
    return max(map(abs, struct.unpack(f"<{n}h", chunks[0][: n * 2])), default=0)


def use_with_mouse(at):
    app = subprocess.Popen([APP], stdout=open(LOG, "w"), stderr=subprocess.STDOUT)
    window = app_window()
    time.sleep(float(os.environ.get("SETTLE", 6)))
    xdo("windowmove", window, 0, 0, "windowactivate", window)
    target = subprocess.Popen(["python3", "/s/drop_target.py"], stdout=open(DROPS, "w"), stderr=subprocess.DEVNULL)
    time.sleep(3)

    def spot(box, across=0.08):  # page position to screen: openbox adds 1 px and a 20 px title
        return int(1 + box[0] + box[2] * across), int(20 + box[1] + box[3] / 2)

    def click(point):
        xdo("mousemove", *point, "click", 1)

    def drag(point):
        xdo("mousemove", *point, "sleep", 0.2, "mousedown", 1, "sleep", 0.4)
        for x in (point[0] + 8, point[0] + 30, point[0] + 60, 1220, 1300, 1400):
            xdo("mousemove", x, 260, "sleep", 0.15)
        xdo("mouseup", 1)
        time.sleep(2)

    def drops():
        return open(DROPS).read().split("\n")[:-1]

    def drags_started():
        return open(LOG).read().count("[drag] starting")

    def shown_name():
        x, y, _, h = map(int, at["name"])
        area = f"420x{h}+{x + 1}+{y + 20}"
        png = subprocess.run(["import", "-window", "root", "-crop", area, "rgb:-"], capture_output=True).stdout
        return hashlib.md5(png).hexdigest()

    record(1)
    check("silent before playing", record(0.5) < 20)
    # Quiet files exist, so any of a few rows will do.
    levels = [record(1.5, lambda i=i: click(spot(at["rows"][i]))) for i in (1, 2, 3)]
    check("clicking a row plays it", max(levels) > 300, f"peaks {levels}")
    level = record(1.5, lambda: click(spot(at["track"], 0.02)))
    check("clicking the waveform plays from there", level > 50, f"peak {level}")
    # The same button plays when nothing is heard, so while something is.
    click(spot(at["track"], 0.02))
    time.sleep(0.15)
    click(spot(at["stop"], 0.5))
    time.sleep(0.8)
    check("stop is silent", record(0.5) < 20)

    for i in (1, 4, 6, 9):
        drag(spot(at["rows"][i]))
    got = drops()
    check("4 drags out of the list", len(set(got)) == 4 and all(d.startswith("ok") for d in got), got)
    click(spot(at["rows"][3]))
    time.sleep(3)
    drag(spot(at["similar"][0]))  # not one that is clicked below: the press selects it
    check("drag out of Similar", len(drops()) == 5 and drops()[-1].startswith("ok"), drops()[4:])

    time.sleep(1)
    before = drags_started()
    changed = 0
    for i in range(3):
        for box in (at["similar"][i + 1], at["rows"][2 + 2 * i]):
            old = shown_name()
            click(spot(box))
            time.sleep(2.5)
            changed += shown_name() != old
    check("6 plain clicks each select", changed == 6, changed)
    check("plain clicks start no drag", drags_started() == before)

    subprocess.run(["import", "-window", "root", "/out/load.png"], check=False)
    xdo("windowactivate", window, "key", "alt+F4")
    try:
        check("closes cleanly", app.wait(20) == 0)
    except subprocess.TimeoutExpired:
        check("closes cleanly", False)
        app.kill()
    target.terminate()
    check("no panic in the log", "panicked" not in open(LOG).read())


page = Page()
index_samples(page)
positions = layout(page)
page.close()
use_with_mouse(positions)
if failed:
    print(open(LOG).read()[-3000:])
    sys.exit("LOAD TEST FAILED: " + ", ".join(failed))
print("load test passed")
