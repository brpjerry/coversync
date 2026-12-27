#!/usr/bin/env python3
"""Drive the coversync UI in headless Firefox through geckodriver.

    COVERSYNC_PASSWORD=... tools/ui_smoke.py http://127.0.0.1:8770/ shots/

Signs in with the password in COVERSYNC_PASSWORD. Without --auth, --devices or --import it
takes a tour: it opens each screen, photographs it into shots/, and checks a few things on
the way. The tour changes nothing without --save, and needs an album in the Inbox and one in
the Library. A failed check ends any run with an error, and so does an error in the browser's
console at the end of the tour.

Needs Firefox, geckodriver and python-websocket-client.
"""

import argparse
import base64
import json
import os
import re
import socket
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import websocket  # python-websocket-client

ELEMENT = "element-6066-11e4-a52e-4f735466cecf"
SHIFT, TAB, ENTER, ESCAPE = "\ue008", "\ue004", "\ue007", "\ue00c"
LOGIN_FIELD = ".login input[type=password]"
CARDS = "return document.querySelectorAll('.card').length > 0"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Driver:
    def __init__(self, dark=True):
        self.port = free_port()
        self.proc = subprocess.Popen(
            # A BiDi port of its own, so several smoke tests can run at once.
            ["geckodriver", "--port", str(self.port), "--websocket-port", str(free_port()),
             "--log", "error"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.base = f"http://127.0.0.1:{self.port}"
        for _ in range(50):
            try:
                urllib.request.urlopen(self.base + "/status", timeout=1)
                break
            except OSError:
                time.sleep(0.1)
        caps = {
            "alwaysMatch": {
                "webSocketUrl": True,
                "moz:firefoxOptions": {
                    "args": ["-headless", "--width=1440", "--height=1000"],
                    "prefs": {
                        "ui.systemUsesDarkTheme": 1 if dark else 0,
                        "media.autoplay.default": 0,
                        "security.enterprise_roots.enabled": True,
                    },
                },
            }
        }
        res = self.cmd("POST", "/session", {"capabilities": caps})
        self.sid = res["sessionId"]
        self.logs = []
        self.ws = websocket.create_connection(res["capabilities"]["webSocketUrl"], suppress_origin=True)
        self.bidi("session.subscribe", {"events": ["log.entryAdded"]})
        threading.Thread(target=self._read_logs, daemon=True).start()

    def bidi(self, method, params):
        self.ws.send(json.dumps({"id": 1, "method": method, "params": params}))

    def _read_logs(self):
        while True:
            try:
                msg = json.loads(self.ws.recv())
            except Exception:
                return
            if msg.get("method") == "log.entryAdded":
                p = msg["params"]
                self.logs.append(f"[{p.get('level')}] {p.get('text')}")

    def cmd(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method,
                                     headers={"content-type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                return json.load(r)["value"]
        except urllib.error.HTTPError as e:
            raise RuntimeError(json.load(e)["value"]["message"]) from None

    def s(self, method, path, body=None):
        return self.cmd(method, f"/session/{self.sid}{path}", body)

    def go(self, url):
        self.s("POST", "/url", {"url": url})

    def js(self, script, *args):
        return self.s("POST", "/execute/sync", {"script": script, "args": list(args)})

    def wait(self, script, timeout=15.0, *args):
        end = time.time() + timeout
        while time.time() < end:
            if self.js(script, *args):
                return True
            time.sleep(0.2)
        raise TimeoutError(script)

    def _click(self, el):
        # WebDriver scrolls the element just into view, which can leave it under
        # the sticky save bar at the bottom edge; centre it first.
        self.js("arguments[0].scrollIntoView({block: 'center'})", el)
        self.settle()
        self.s("POST", f"/element/{el[ELEMENT]}/click", {})

    def click(self, css):
        self._click(self.s("POST", "/element", {"using": "css selector", "value": css}))

    def click_text(self, scope, text):
        xpath = f"//{scope}//button[normalize-space(.)='{text}' or starts-with(normalize-space(.), '{text} ')]"
        self._click(self.s("POST", "/element", {"using": "xpath", "value": xpath}))

    def click_xpath(self, xpath):
        self._click(self.s("POST", "/element", {"using": "xpath", "value": xpath}))

    def open_tab(self, name):
        """Show the Inbox or the Library, from the top bar."""
        self.click_text("header", name)
        self.wait("return document.querySelector('.tabs .on')?.textContent.trim().startsWith(arguments[0])", 15, name)

    def open_setup(self, name):
        """Open a setup screen by its name in the sidebar."""
        self.click_xpath(f"//nav[@aria-label='Setup']//button[normalize-space(.)='{name}']")
        self.wait("return document.querySelector('nav[aria-label=Setup] .on')?.textContent.trim() === arguments[0]"
                  " && !!document.querySelector('.setup > section.card')", 15, name)

    def right_click(self, css):
        self.settle()
        el = self.s("POST", "/element", {"using": "css selector", "value": css})
        origin = {ELEMENT: el[ELEMENT]}
        self.s("POST", "/actions", {"actions": [{
            "type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"},
            "actions": [
                {"type": "pointerMove", "origin": origin, "x": 0, "y": 0},
                {"type": "pointerDown", "button": 2},
                {"type": "pointerUp", "button": 2},
            ],
        }]})
        self.s("DELETE", "/actions")

    def clear_and_type(self, css, text):
        self.js("const el = document.querySelector(arguments[0]); el.value = '';"
                "el.dispatchEvent(new Event('input', {bubbles: true}))", css)
        self.type(css, text)

    def text(self, css):
        """An element's text, with its spaces collapsed; None if it isn't there."""
        return self.js("return document.querySelector(arguments[0])?.textContent.replace(/\\s+/g, ' ').trim()", css)

    def wait_toast(self, text):
        """Wait for a notice; one that reports an error ends the run."""
        self.wait("const error = document.querySelector('.toast.error .message');"
                  " if (error) throw new Error(error.textContent);"
                  " return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes(arguments[0]))", 20, text)

    def press(self, *keys):
        """Press a key, or several held together, wherever focus is."""
        self.s("POST", "/actions", {"actions": [{
            "type": "key", "id": "keyboard",
            "actions": [{"type": "keyDown", "value": k} for k in keys]
            + [{"type": "keyUp", "value": k} for k in reversed(keys)],
        }]})
        self.s("DELETE", "/actions")

    def resize(self, width, height):
        """Set the page's size: Firefox's window itself won't go below 500 pixels."""
        self.bidi("browsingContext.setViewport", {
            "context": self.s("GET", "/window"), "viewport": {"width": width, "height": height}})
        self.wait("return innerWidth === arguments[0]", 15, width)

    def settle(self):
        """Wait for the covers in view, and for every animation that ends.
        Appearance's preview cuts off some of its covers, which then never load."""
        self.wait("return [...document.querySelectorAll('img:not(.cover-preview img)')].every(i => i.complete || i.getBoundingClientRect().top >= innerHeight)"
                  " && document.getAnimations().every(a =>"
                  " a.playState !== 'running' || a.effect.getComputedTiming().endTime === Infinity)")

    def type(self, css, text):
        el = self.s("POST", "/element", {"using": "css selector", "value": css})
        self.s("POST", f"/element/{el[ELEMENT]}/value", {"text": text})

    def shot(self, path):
        self.settle()
        Path(path).write_bytes(base64.b64decode(self.s("GET", "/screenshot")))
        print("screenshot", path)

    def quit(self):
        try:
            self.s("DELETE", "")
        finally:
            self.proc.terminate()


def edit_tags(d):
    """Open the open album's tag editor: a Library album's Edit tags, or an
    Inbox album's Import, which opens it when Smart suggestions are off."""
    d.click(".sheet .actions .import, .sheet .mode button:last-child")
    d.wait("return !!document.querySelector('.editor .album-grid, .dialog')")
    if d.js("return !!document.querySelector('.dialog')"):
        raise SystemExit("Smart suggestions are on, so Inbox albums have no tag editor: "
                         "turn them off, or open a Library album first.")


def import_from_menu(d):
    """Import to Library from the open menu, through the album's tag editor
    when that opens (Smart suggestions off), with no edits."""
    d.click_text("*[@role='menu']", "Import to Library")
    editor = ".sheet .editor .savebar .primary"
    d.wait("return !!document.querySelector(arguments[0])", 20, f"{editor}, .dialog")
    if d.js("return !!document.querySelector(arguments[0])", editor):
        d.wait("return !document.querySelector(arguments[0]).disabled", 20, editor)
        # A toast can cover the save bar, so not a pointer click.
        d.js("document.querySelector(arguments[0]).click()", editor)


def import_flow(d, out, tag, library_folder):
    """Set up a library folder and import every album of the Inbox into it."""
    d.open_setup("Library")
    d.clear_and_type("#library-folder", library_folder)
    d.wait("return /created when you save|starts a new library|Ready for imports/.test(document.querySelector('.folder-field').textContent)")
    d.click(".suggestion:nth-child(2)")
    d.wait("return !!document.querySelector('.example .path')")
    d.shot(out / f"8a-library-location-{tag}.png")
    d.click_text("main", "Save")
    d.wait_toast("Library setup saved")

    d.open_tab("Inbox")
    d.wait(CARDS)
    titles = "return [...document.querySelectorAll('.card .title')].map(t => t.textContent)"
    albums = d.js(titles)
    for i in range(len(albums)):
        d.right_click(".cell:nth-child(1) .cover")
        d.wait("return !!document.querySelector('[role=menu]')")
        if i == 0:
            d.shot(out / f"8b-context-menu-{tag}.png")
        # The title as it is (the toast's), not with its spaces collapsed.
        album = d.js("return document.querySelector('[role=menu]').getAttribute('aria-label')")
        # This album's toast, not an earlier one's.
        imported = "[...document.querySelectorAll('.toast')].some(t => t.textContent.includes(`Imported “${arguments[0]}”`))"
        import_from_menu(d)
        d.wait(f"return !!document.querySelector('.dialog') || {imported}", 20, album)
        if d.js("return !!document.querySelector('.dialog')"):
            d.shot(out / f"8c-import-editor-{tag}.png")
            for _ in d.js("return [...document.querySelectorAll('.dialog input.missing')].map((e, i) => i)"):
                d.type(".dialog input.missing", "Maltine Records")
            d.wait("return !document.querySelector('.dialog .btn.primary').disabled")
            d.shot(out / f"8d-import-ready-{tag}.png")
            d.click(".dialog .btn.primary")
        d.wait(f"return {imported}", 20, album)
    d.open_tab("Library")
    d.wait(CARDS)
    check(set(albums) <= set(d.js(titles)), f"the Library has the {len(albums)} imported albums")
    d.shot(out / f"8e-library-{tag}.png")


def api_call(url, token=None, body=None):
    """An app's request: the status and the JSON answer (None if there isn't one)."""
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, headers=headers, method="POST" if data else "GET")
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            status, raw = r.status, r.read()
    except urllib.error.HTTPError as e:
        status, raw = e.code, e.read()
    try:
        return status, json.loads(raw)
    except ValueError:
        return status, None


def devices_flow(d, out, tag, url):
    """Pair a device from Sync setup, use its token, and revoke it there.
    Stops at the first failed check."""
    name = "Smoke test phone"
    row = f"//li[contains(@class,'device')][.//b[normalize-space(.)='{name}']]"
    has = "return document.evaluate(arguments[0], document, null, XPathResult.BOOLEAN_TYPE, null).booleanValue"
    base = url if url.endswith("/") else url + "/"

    d.open_setup("Sync")
    d.shot(out / f"10a-devices-{tag}.png")
    d.click_text("main", "Add device")
    d.wait("return document.activeElement === document.querySelector('.dialog .field input')")
    d.type(".dialog .field input", name)
    d.shot(out / f"10b-add-device-{tag}.png")
    d.click_text("div[@role='dialog']", "Show code")
    d.wait("return !!document.querySelector('.dialog .code')")
    code = d.text(".dialog .code")
    check(re.fullmatch(r"[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}", code or ""), f"code shown: {code}")
    check(d.js("return (document.querySelector('.dialog .qr path')?.getAttribute('d') ?? '').length > 100"),
          "QR code drawn")
    check(d.text(".dialog .server code") == base, f"server address: {base}")
    d.shot(out / f"10c-code-{tag}.png")

    # The app's side: the code as typed, in lowercase.
    status, paired = api_call(base + "api/pair", body={
        "code": code.lower(), "platform": "android", "app_version": "0.1.0", "hostname": "smoke-phone"})
    check(status == 200 and paired["token"].startswith("cst_"), f"/api/pair: {status}")
    token = paired["token"]
    check(api_call(base + "api/status", token)[0] == 200, "the token opens /api/status")
    d.wait("return !!document.querySelector('.dialog .result h3')")
    shown = d.text(".dialog .result")
    check("is paired" in shown and "smoke-phone" in shown, f"the dialog shows it: {shown}")
    d.shot(out / f"10d-paired-{tag}.png")
    d.click_text("div[@role='dialog']", "Done")
    d.wait("return !document.querySelector('.dialog')")
    d.wait(has, 15.0, row)
    d.shot(out / f"10e-device-list-{tag}.png")

    d.click_xpath(row + "//button[normalize-space(.)='Revoke']")
    d.wait("return !!document.querySelector('.device .confirm')")
    d.click_xpath(row + "//div[contains(@class,'confirm')]//button[normalize-space(.)='Revoke']")
    d.wait(has, 15.0, row + "//span[normalize-space(.)='Revoked']")
    status, body = api_call(base + "api/status", token)
    check(status == 401 and body["code"] == "invalid_token", f"revoked: /api/status answers {status}")
    d.shot(out / f"10f-revoked-{tag}.png")
    d.click_xpath(row + "//button[normalize-space(.)='Remove']")
    d.click_xpath(row + "//div[contains(@class,'confirm')]//button[normalize-space(.)='Remove']")
    d.wait(f"return !({has.removeprefix('return ')})", 15.0, row)
    check(True, "removed from the list")
    add_device_keyboard(d)


def add_device_keyboard(d):
    """Add device by keyboard: focus starts in the name, stays in the dialog
    through each step and around Tab's ends, and Escape closes only the
    dialog, giving focus back to Add device."""
    focus_in_dialog = "return !!document.activeElement?.closest('.dialog')"
    d.click_text("main", "Add device")
    d.wait("return document.activeElement === document.querySelector('.dialog .field input')")
    d.type(".dialog .field input", "Keyboard phone")
    d.press(ENTER)
    d.wait("return !!document.querySelector('.dialog .code')")
    d.wait(focus_in_dialog)
    check(d.js("return document.activeElement.textContent.trim()") == "Copy link",
          "after Show code, focus is on Copy link")
    # Past the last control (Cancel) Tab comes back to the first (Close), and back.
    d.js("[...document.querySelectorAll('.dialog .foot button')].pop().focus()")
    d.press(TAB)
    check(d.js("return document.activeElement.getAttribute('aria-label')") == "Close",
          "Tab past the last control wraps to the first")
    d.press(SHIFT, TAB)
    check(d.js("return document.activeElement.textContent.trim()") == "Cancel",
          "Shift+Tab before the first wraps to the last")
    # Even with focus lost to the page, Escape closes the dialog and nothing else.
    d.js("document.activeElement.blur()")
    d.press(ESCAPE)
    d.wait("return !document.querySelector('.dialog')")
    check("view=sync-setup" in d.js("return location.search"), "Escape left Sync setup open")
    check(d.js("return document.activeElement?.textContent.trim()") == "Add device",
          "focus is back on Add device")


def password():
    if os.environ.get("COVERSYNC_PASSWORD"):
        return os.environ["COVERSYNC_PASSWORD"]
    raise SystemExit("The UI asks for a password: set COVERSYNC_PASSWORD.")


def sign_in(d):
    """Sign in on the login view if it's up, and wait for the app."""
    d.wait("return !!document.querySelector('.login, .page')")
    if not d.js(f"return !!document.querySelector('{LOGIN_FIELD}')"):
        if d.js("return !!document.querySelector('.login')"):
            raise SystemExit("The server has no password yet: run coversyncd set-password.")
        return
    d.type(LOGIN_FIELD, password())
    d.click(".login button[type=submit]")
    d.wait("return !document.querySelector('.login') && !!document.querySelector('.page')")


def check(ok, what):
    """Stop the run unless `ok`; say what was checked."""
    if not ok:
        raise AssertionError(what)
    print("  ok:", what)


def auth_flow(d, out, tag):
    """The login view: a wrong password, signing in, a session that ends under
    an album with unsaved tag edits (Escape in the login view must not close
    it), signing back in, and signing out (asked first while a setup screen
    has unsaved changes). Starts signed out; stops at the first failed check."""
    d.wait(f"return !!document.querySelector('{LOGIN_FIELD}')")
    d.settle()
    check(d.js(f"return document.activeElement === document.querySelector('{LOGIN_FIELD}')"),
          "the password field has focus")
    d.shot(out / f"a1-login-{tag}.png")
    d.type(LOGIN_FIELD, "not the password")
    d.click(".login button[type=submit]")
    d.wait("return !!document.querySelector('.login .problem')")
    check("Incorrect password" in d.text(".login .problem"), "a wrong password is refused")
    d.shot(out / f"a2-wrong-{tag}.png")
    d.clear_and_type(LOGIN_FIELD, password())
    d.click(".login button[type=submit]")
    d.wait("return !document.querySelector('.login') && document.querySelectorAll('.card').length > 0")
    d.settle()
    shown = d.js("return [...document.querySelectorAll('.card img')].filter(i => i.naturalWidth).length")
    check(shown > 0, f"signed in, {shown} covers shown through the cookie")
    d.shot(out / f"a3-signed-in-{tag}.png")

    # An album with unsaved tag edits, then the session ends under it (as when
    # another tab signs out, or the password is reset).
    d.click(".cell:first-child .cover")
    d.wait("return !!document.querySelector('.tracks li')")
    edit_tags(d)
    field = ".album-grid .field:nth-child(4) input"
    d.type(field, " (edited)")
    d.settle()
    edited = d.text(".editor .summary")
    value = d.js("return document.querySelector(arguments[0]).value", field)
    check(value.endswith(" (edited)") and "change" in edited and "No changes" not in edited,
          f"an unsaved tag edit: {edited!r}")
    d.js("fetch(new URL('api/logout', document.baseURI), {method: 'POST'})")
    started = time.time()
    d.wait("return !!document.querySelector('.login.over input[type=password]')", 20)
    print(f"session ended: login view over the app after {time.time() - started:.1f}s")
    check(d.text(".login h1") == "You’ve been signed out", "it says the session ended")
    check(d.js("return !!document.querySelector('.page').closest('[inert]')"), "the app under it is inert")
    check(d.js("return document.querySelectorAll('.toast.error').length") == 0, "no error toasts")
    # Escape typed in the login view stays there.
    d.type(LOGIN_FIELD, ESCAPE)
    d.settle()
    check(d.js("return !!document.querySelector('.sheet .editor')") and d.text(".editor .summary") == edited,
          "Escape in the login view leaves the album and its tag edit open")
    d.shot(out / f"a4-session-ended-{tag}.png")
    sign_in(d)
    d.settle()
    check(d.text(".editor .summary") == edited and d.js("return document.querySelector(arguments[0]).value", field) == value,
          "signed back in, the tag edit is still there")
    check(d.js("const i = document.querySelector('.hero-cover img'); return !i || (i.complete && i.naturalWidth > 0)"),
          "the album's cover shows")
    # Now Escape closes the album again (dropping the edit, as it always has).
    d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
    d.wait("return !document.querySelector('.sheet')")

    # A track whose stream was refused while signed out plays once signed back in.
    d.click(".cell:first-child .cover")
    d.wait("return !!document.querySelector('.tracks li')")
    # The seek below goes 150s in, and playing on is watched for a few more.
    long_track = d.js("return [...document.querySelectorAll('.tracks li .row')].findIndex(row =>"
                      " row.querySelector('.dur').textContent.trim().split(':')"
                      ".reduce((n, part) => n * 60 + Number(part), 0) >= 180)")
    if long_track < 0:
        print("  skip: replaying a refused stream needs a track of 3 minutes or more on this album")
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        d.wait("return !document.querySelector('.sheet')")
    else:
        d.js("document.querySelectorAll('.tracks li .row')[arguments[0]].click()", long_track)
        d.wait("return !!document.querySelector('.player')")
        time.sleep(2)
        play = ".player button.main"
        d.click(play)
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        d.wait("return !document.querySelector('.sheet')")
        d.js("fetch(new URL('api/logout', document.baseURI), {method: 'POST'})")
        d.wait("return !!document.querySelector('.login.over input[type=password]')", 20)
        # Seek well ahead under the login view, past what was fetched: refused.
        d.js("const s = document.querySelector('.player [role=slider]');"
             "for (let i = 0; i < 30; i++) s.dispatchEvent(new KeyboardEvent('keydown', {key: 'ArrowRight', bubbles: true}))")
        time.sleep(1.5)
        sign_in(d)

        def position():
            shown = d.js("return document.querySelector('.player .t').textContent").strip()
            return sum(int(p) * 60 ** i for i, p in enumerate(reversed(shown.split(":"))))

        before = position()
        d.click(play)
        time.sleep(3)
        check(d.js(f"return document.querySelector('{play}').getAttribute('aria-label')") == "Pause"
              and position() > before >= 60,
              f"Play after signing back in plays on from {before}s (now {position()}s)")
        d.click(play)

    # Signing out asks first while a setup screen has unsaved changes.
    d.open_setup("Appearance")
    d.wait("return !!document.querySelector('.slider')")
    d.js("const s = document.querySelector('.slider');"
         "s.value = +s.value === +s.min ? s.max : s.min;"
         "s.dispatchEvent(new Event('input', {bubbles: true}))")
    d.settle()
    before = d.text(".savebar .summary")
    check(before is not None, f"an unsaved Appearance change: {before!r}")
    # The question is answered "no" here, and noted.
    d.js("window.asked = []; window.confirm = (m) => (window.asked.push(m), false)")
    d.click_xpath("//aside//button[normalize-space(.)='Sign out']")
    asked = d.js("return window.asked")
    check(len(asked) == 1 and "unsaved" in asked[0], f"Sign out asks first: {asked!r}")
    check(not d.js("return !!document.querySelector('.login')") and d.text(".savebar .summary") == before,
          "declining keeps the session and the change")
    d.click_text("main", "Revert")

    # With nothing unsaved, Sign out starts the page afresh, signed out.
    d.click_xpath("//aside//button[normalize-space(.)='Sign out']")
    d.wait("return !!document.querySelector('.login:not(.over) input[type=password]')")
    d.settle()
    check(d.js("return !document.querySelector('.page')"), "signed out, nothing of the library on screen")
    status = d.js("const r = new XMLHttpRequest(); r.open('GET', new URL('api/status', document.baseURI), false);"
                  "r.send(); return r.status")
    check(status == 401, "the API answers 401 afterwards")
    d.shot(out / f"a5-signed-out-{tag}.png")


def tour(d, out, tag, save):
    """Every screen, photographed, with a few checks on the way."""
    d.wait(CARDS)
    d.shot(out / f"1-inbox-{tag}.png")
    for name in d.js("return [...document.querySelectorAll('nav[aria-label=Setup] button')].map(b => b.textContent.trim())"):
        d.open_setup(name)
        d.shot(out / f"2-setup-{name.lower().replace(' ', '-')}-{tag}.png")
    revert(d, save)

    # An album of the Library: an Inbox album has no tag editor with Smart suggestions on.
    d.open_tab("Library")
    d.wait(CARDS)
    d.shot(out / f"3-library-{tag}.png")
    title = d.text(".card .title")
    d.click(".cell:first-child .cover")
    d.wait("return !!document.querySelector('.tracks li')")
    d.shot(out / f"4-album-{tag}.png")
    d.press("/")
    check(not d.js("return document.activeElement === document.querySelector('.search input')"),
          '"/" leaves the search behind an open album alone')
    d.click(".actions .btn.primary")
    d.wait("return !!document.querySelector('.player')")
    d.shot(out / f"5-player-{tag}.png")
    edit_tags(d)
    d.type(".album-grid .field:nth-child(4) input", " (edited)")
    d.type(".tr:nth-child(2) .col-title", " — remix")
    d.shot(out / f"6-editor-{tag}.png")
    if save:
        d.click_xpath("//div[contains(@class,'editor')]//button[normalize-space(.)='Save']")
        d.wait_toast("Saved")
    d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
    d.wait("return !document.querySelector('.sheet')")
    d.type(".search input", title)
    d.shot(out / f"7-search-{tag}.png")

    d.resize(390, 844)
    d.shot(out / f"8-phone-{tag}.png")
    check(d.js("return document.documentElement.scrollWidth <= document.documentElement.clientWidth"),
          "the page doesn't scroll sideways on a phone")
    d.click(".toggle")
    d.wait("return !!document.querySelector('.scrim')")
    d.shot(out / f"9-drawer-{tag}.png")
    d.press(ESCAPE)
    d.settle()
    check(not d.js("return !!document.querySelector('.scrim')"), "Escape closes the drawer")


def revert(d, save):
    """Flip Preserve modification date and take it back; with --save, save it both ways, too."""
    selector = "main .keep-added [role=switch]"
    switch = f"return document.querySelector('{selector}').getAttribute('aria-checked')"
    d.open_setup("Inbox")
    before = d.js(switch)
    d.click(selector)
    check(d.js(switch) != before, "Preserve modification date flips")
    d.click_text("main", "Revert")
    check(d.js(switch) == before, "Revert brings the old value back")
    for _ in range(2 if save else 0):
        d.click(selector)
        d.click_text("main", "Save")
        d.wait("return !document.querySelector('.savebar')")


def options():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("url", help="where the UI is")
    parser.add_argument("shots", type=Path, help="folder for the screenshots")
    parser.add_argument("--light", action="store_true", help="the light theme, not the dark one")
    parser.add_argument("--save", action="store_true",
                        help="on the tour, also save the edits to Inbox setup and an album's tags "
                             "(only against a scratch library)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--auth", action="store_true",
                      help="check the login view: a wrong password, signing in, a session that ends under "
                           "unsaved tag edits (Escape in the login view must keep them), and signing out "
                           "(asked first while edits are unsaved)")
    mode.add_argument("--devices", action="store_true",
                      help="pair a device from Sync setup, redeeming the code at /api/pair as an app would, "
                           "use its token, revoke it and remove it, then use Add device by keyboard "
                           "(scratch daemons only)")
    mode.add_argument("--import", dest="library", metavar="FOLDER",
                      help="import the Inbox's albums, with FOLDER as the Library (scratch daemons only)")
    return parser.parse_args()


def main():
    args = options()
    out, tag = args.shots, "light" if args.light else "dark"
    out.mkdir(parents=True, exist_ok=True)
    d = Driver(dark=not args.light)
    try:
        d.go(args.url)
        if args.auth:
            auth_flow(d, out, tag)
            return
        sign_in(d)
        if args.devices:
            devices_flow(d, out, tag, args.url)
        elif args.library:
            import_flow(d, out, tag, args.library)
        else:
            tour(d, out, tag, args.save)
            errors = [line for line in d.logs if line.startswith("[error]")]
            check(not errors, f"{len(errors)} errors in the console")
    finally:
        for line in d.logs:
            if line.startswith(("[error]", "[warn]")):
                print("console:", line[:300])
        d.quit()


if __name__ == "__main__":
    main()
