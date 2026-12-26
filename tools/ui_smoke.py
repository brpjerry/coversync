#!/usr/bin/env python3
"""Drive the coversync UI in headless Firefox through geckodriver.

Takes screenshots of the main views and prints browser console errors.
Needs `geckodriver` and python-websocket-client (for console logs).

    COVERSYNC_PASSWORD=... tools/ui_smoke.py http://127.0.0.1:8770/ shots/ [--light] [--save]

It signs in with the password in COVERSYNC_PASSWORD, or the one after --password
(which other users can see in the process list: prefer the variable).
--auth checks the login view instead of the tour, and stops at the first failure: a
    wrong password, signing in, a session that ends under unsaved tag edits (Escape in
    the login view must keep them), and signing out (asked first while edits are unsaved).
--devices pairs a device instead of the tour (scratch daemons only: it adds, revokes and
    removes one): Add device shows a code and a QR code, the script redeems the code at
    /api/pair as an app would, the dialog shows the device, its token works, and revoking it
    in Sync setup's list gets the token 401. Then the dialog by keyboard (focus stays in it,
    Escape closes only it). Stops at the first failure.
--save clicks Save in the tag editor and library setup: only use it against a scratch library.
--covered opens the list of albums whose tags weren't saved over another edit: Edit tags,
    one album's import (with its sheet under it) and a batch's. Keys must not reach what's
    under the list, nor the player and the uploads, and all must be as it was once the list
    closes. Needs an album in the Library, and two in the Inbox that miss only text tags the
    Library rules require. The page's saves, imports, lookups and uploads are refused before
    they're sent, and nothing is played, so nothing changes.
--import FOLDER ends the tour by importing the Inbox's albums, with FOLDER as the scratch
    Library.
"""

import base64
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

try:
    import websocket  # python-websocket-client
except ImportError:
    websocket = None

ELEMENT = "element-6066-11e4-a52e-4f735466cecf"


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
                        "media.autoplay.blocking_policy": 0,
                        "security.enterprise_roots.enabled": True,
                    },
                },
            }
        }
        res = self.cmd("POST", "/session", {"capabilities": caps})
        self.sid = res["sessionId"]
        self.logs = []
        ws_url = res["capabilities"].get("webSocketUrl")
        if ws_url and websocket:
            self.ws = websocket.create_connection(ws_url, suppress_origin=True)
            self.ws.send(json.dumps({
                "id": 1,
                "method": "session.subscribe",
                "params": {"events": ["log.entryAdded"]},
            }))
            threading.Thread(target=self._read_logs, daemon=True).start()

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
        self.s("POST", f"/element/{el[ELEMENT]}/click", {})

    def click(self, css):
        self._click(self.s("POST", "/element", {"using": "css selector", "value": css}))

    def click_text(self, scope, text):
        """Click a button by its text; switches (such as Save lookups for "Save") are left alone."""
        xpath = f"//{scope}//button[not(@role='switch')][normalize-space(.)='{text}' or starts-with(normalize-space(.), '{text} ')]"
        self._click(self.s("POST", "/element", {"using": "xpath", "value": xpath}))

    def click_xpath(self, xpath):
        self._click(self.s("POST", "/element", {"using": "xpath", "value": xpath}))

    def click_sort(self, label):
        """Pick a sort from the top bar's sort menu."""
        self.click(".sort-btn")
        self.wait("return !!document.querySelector('[role=menu]')")
        self.click_xpath(f"//div[@role='menu']//button[@role='menuitemradio'][.//span[contains(concat(' ', normalize-space(@class), ' '), ' label ')][normalize-space(.)='{label}']]")

    def filter_by(self, kind):
        """Show a tag's values in the sidebar's filter (its name there)."""
        self.wait("return !!document.querySelector('aside [role=combobox]')")
        self.choose("aside", kind)
        self.wait("return !!document.querySelector('aside button.value')")

    def options(self, within):
        """What the listbox in `within` offers, in order."""
        self.click(f"{within} [role=combobox]")
        self.wait("return !!document.querySelector('[role=listbox] [role=option]')")
        labels = self.js("return [...document.querySelectorAll('[role=listbox] [role=option]')].map(o => o.textContent.trim())")
        press(self, ESCAPE)
        self.wait("return !document.querySelector('[role=listbox]')")
        return labels

    def choose(self, within, which):
        """Choose an option of the listbox in `within` by its label, or how that starts."""
        self.click(f"{within} [role=combobox]")
        option = ("const all = [...document.querySelectorAll('[role=listbox] [role=option]')], which = arguments[0];"
                  "const text = o => o.textContent.trim();"
                  "return all.find(o => text(o) === which) ?? all.find(o => text(o).startsWith(which))")
        self.wait(option, 15, which)
        self._click(self.js(option, which))
        self.wait("return !document.querySelector('[role=listbox]')")

    def open_setup(self, label):
        """Open a setup screen (Inbox setup, Library setup, Appearance, Sync setup) from the sidebar."""
        if self.js("return document.querySelector('.sidebar').classList.contains('collapsed')"):
            self.click(".toggle")
            time.sleep(0.5)
        short = {"Inbox setup": "Inbox", "Library setup": "Library", "Sync setup": "Sync"}.get(label, label)
        self.click_xpath(f"//nav[@aria-label='Setup']//button[normalize-space(.)='{short}']")

    def right_click(self, css):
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

    def toasts(self):
        return self.js("return [...document.querySelectorAll('.toast')].map(t => t.textContent.replace(/\\s+/g, ' ').trim())")

    def resize(self, width, height):
        self.s("POST", "/window/rect", {"width": width, "height": height})

    def type(self, css, text):
        el = self.s("POST", "/element", {"using": "css selector", "value": css})
        self.s("POST", f"/element/{el[ELEMENT]}/value", {"text": text})

    def shot(self, path):
        Path(path).write_bytes(base64.b64decode(self.s("GET", "/screenshot")))
        print("screenshot", path)

    def quit(self):
        try:
            self.s("DELETE", "")
        finally:
            self.proc.terminate()


def appearance_flow(d, out, tag):
    """Add Label and Genre to the sort menu, move Label up; save only with --save."""
    tabs = "return [...document.querySelectorAll('[aria-labelledby=tabs-title] .tab-label')].map(b => b.textContent.trim())"
    d.open_setup("Appearance")
    d.wait("return !!document.querySelector('.chips')")
    # The tabs card sits below Cover art size; keep it clear of the save bar.
    d.js("document.querySelector('#tabs-title').scrollIntoView({block: 'start'})")
    time.sleep(0.6)
    print("tabs before:", d.js(tabs))
    print("appearance chips shown:", d.js("return document.querySelectorAll('.chip').length"))
    d.click_text("main", "Show all tags")
    time.sleep(0.4)
    print("after show all:", d.js("return document.querySelectorAll('.chip').length"))
    d.click_xpath("//button[contains(@class,'chip')][normalize-space(.)='Label']")
    d.click_xpath("//button[contains(@class,'chip')][normalize-space(.)='Genre']")
    time.sleep(0.4)
    d.click_xpath("//li[.//span[contains(@class,'tab-label')][normalize-space(.)='Label']]//button[contains(@aria-label,'up')]")
    time.sleep(0.6)
    print("sort menu edits:", d.js(tabs), "| changes:", d.js("return document.querySelector('.savebar .summary')?.textContent.trim()"))
    d.shot(out / f"9a-appearance-{tag}.png")
    if "--save" in sys.argv:
        d.click_text("main", "Save")
        d.wait("return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes('Appearance saved'))")
        d.click_text("header", "Inbox")
        d.wait("return document.querySelectorAll('.card').length > 0")
        time.sleep(0.6)
        d.click_sort("Label")
        time.sleep(0.8)
        print("sorted by label, first albums:", d.js("return [...document.querySelectorAll('.card .title')].slice(0, 4).map(t => t.textContent)"))
        d.shot(out / f"9b-sorted-by-label-{tag}.png")
        # Put the defaults back for later steps and runs.
        d.open_setup("Appearance")
        d.wait("return !!document.querySelector('.chips')")
        d.click_text("main", "Reset to defaults")
        d.click_text("main", "Save")
        d.wait("return [...document.querySelectorAll('.toast')].filter(t => t.textContent.includes('Appearance saved')).length >= 1")
        time.sleep(0.5)
    else:
        d.click_text("main", "Revert")
        time.sleep(0.4)
    print("tabs after:", d.js(tabs))
    print("back button:", d.js("return document.querySelector('.setup .back')?.title"))
    d.click(".setup .back")
    d.wait("return document.querySelectorAll('.card').length > 0")
    print("after back:", repr(d.js("return location.search")))


def sync_flow(d, out, tag):
    """Flip the Sync switch; with --save, check the sidebar's Sync section follows, then flip it back."""
    section = "return !!document.querySelector('#sidebar-sync-title')"
    switch = "return document.querySelector('main [role=switch]').getAttribute('aria-checked')"
    d.open_setup("Sync setup")
    d.wait("return !!document.querySelector('#sync-title')")
    time.sleep(0.6)
    initially = d.js(switch) == "true"
    print("sync section:", d.js(section), "| switch:", d.js(switch))
    d.click("main [role=switch]")
    time.sleep(0.4)
    print("switch:", d.js(switch), "| dirty dot:", d.js("return !!document.querySelector('nav .dot')"),
          "| changes:", d.js("return document.querySelector('.savebar .summary')?.textContent.trim()"))
    d.shot(out / f"9c-sync-setup-{tag}.png")
    if "--save" in sys.argv:
        d.click_text("main", "Save")
        d.wait("return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes('Sync setup saved'))")
        d.wait(f"{section} === {str(not initially).lower()}")
        print("sync section after saving:", d.js(section))
        d.shot(out / f"9d-sync-saved-{tag}.png")
        # Put the setting back for later steps and runs.
        d.click("main [role=switch]")
        d.click_text("main", "Save")
        d.wait(f"{section} === {str(initially).lower()}")
        print("sync section after restoring:", d.js(section))
    else:
        d.click_text("main", "Revert")
        d.wait(f"{switch} === '{str(initially).lower()}'")
        print("after revert:", d.js(switch))
    d.click(".setup .back")
    d.wait("return document.querySelectorAll('.card').length > 0")


def filter_flow(d, out, tag):
    """The sidebar's tag filters: pick values of two tags, search a list, then clear them."""
    cards = "return document.querySelectorAll('.card').length"
    stats = "return document.querySelector('.stats')?.textContent.trim()"
    values = ("return [...document.querySelectorAll('aside .value')]"
              ".map(v => v.querySelector('.name').textContent + ' ' + v.querySelector('.n').textContent)")
    tags = d.options("aside")
    print("filter tags:", tags, "| values:", d.js(values)[:8])
    d.click("aside .value")
    time.sleep(0.6)
    print("picked:", d.js(cards), "cards |", d.js(stats), "| chips:",
          d.js("return [...document.querySelectorAll('aside .chip')].map(c => c.textContent.trim())"))
    # Another tag's counts only cover the albums the first one leaves.
    d.choose("aside", tags[-1])
    time.sleep(0.4)
    print("other tag:", d.js("return document.querySelector('aside [role=combobox]').textContent.trim()"), "| values:", d.js(values)[:8])
    d.shot(out / f"1b-filter-{tag}.png")
    d.click(".toggle")
    time.sleep(0.7)
    print("closed sidebar width:", d.js("return document.querySelector('.sidebar').getBoundingClientRect().width"),
          "| toggle badge:", d.js("return document.querySelector('.toggle .filtered')?.textContent"))
    d.shot(out / f"1b-filter-closed-{tag}.png")
    d.click(".toggle")
    time.sleep(0.7)
    first = d.js("return document.querySelector('aside .value .name')?.textContent ?? ''")
    d.type("aside input[type=search]", first[:2])
    time.sleep(0.4)
    print("searched values:", d.js(values)[:8])
    d.click("aside .field .clear")
    d.click("aside .clear-all")
    time.sleep(0.4)
    print("cleared:", d.js(cards), "cards |", d.js(stats))


def attention_flow(d, out, tag):
    """The sidebar's Needs attention filter: what albums need, and their cards saying it."""
    d.filter_by("Needs attention")
    print("needs attention:", d.js("return [...document.querySelectorAll('aside .value')]"
                                   ".map(v => v.querySelector('.name').textContent + ' ' + v.querySelector('.n').textContent)"))
    d.click("aside .value")
    time.sleep(0.8)
    print("picked:", d.js("return document.querySelectorAll('.card').length"), "cards | flags:",
          d.js("return [...document.querySelectorAll('.card .flag')].slice(0, 6).map(f => f.textContent.trim())"))
    d.shot(out / f"1g-attention-{tag}.png")
    d.click("aside .clear-all")
    time.sleep(0.6)
    print("cleared:", d.js("return document.querySelectorAll('.card').length"), "cards | flags:",
          d.js("return document.querySelectorAll('.card .flag').length"))


def phone_flow(d, out, tag):
    """Phone width: the compact sort button, the sidebar drawer, and the save bar docked at the bottom."""
    d.resize(390, 844)
    time.sleep(0.8)
    print("phone width:", d.js("return innerWidth"),
          "| sort label hidden:", d.js("return getComputedStyle(document.querySelector('.sort-btn .label')).display === 'none'"),
          "| page overflows:", d.js("return document.documentElement.scrollWidth > document.documentElement.clientWidth"))
    d.shot(out / f"1h-phone-grid-{tag}.png")
    d.open_setup("Appearance")
    d.wait("return !!document.querySelector('.cover-preview')")
    time.sleep(0.8)
    # An unsaved change docks the save bar along the bottom edge.
    d.js("document.querySelector('.chips .chip:not(.on)').click()")
    d.wait("return !!document.querySelector('.savebar')")
    time.sleep(0.6)
    print("phone save bar:", d.js("const el = document.querySelector('.savebar'); const r = el.getBoundingClientRect();"
                                  "return `${getComputedStyle(el).position}, ${Math.round(innerHeight - r.bottom)}px from the bottom, ${Math.round(r.width)}px wide`"),
          "| overflows:", d.js("return document.documentElement.scrollWidth > document.documentElement.clientWidth"))
    d.shot(out / f"1i-phone-savebar-{tag}.png")
    d.click_text("main", "Revert")
    time.sleep(0.4)
    d.resize(1440, 1000)
    d.click_text("header", "Inbox")
    d.wait("return document.querySelectorAll('.card').length > 0")
    time.sleep(0.6)


def autofill_flow(d, out, tag, save):
    """Inbox setup's autofill card, and its effect on the Needs attention count."""
    # Albums still missing required tags or art after autofill, from the daemon.
    attention = ("const r = new XMLHttpRequest(); r.open('GET', new URL('api/albums?collection=inbox', document.baseURI), false);"
                 "r.send(); const n = String(JSON.parse(r.responseText).filter(a => a.attention).length);")
    count = attention + " return n"
    switch = "//button[@role='switch'][.//span[contains(@class, 'label')][normalize-space(.)='{}']]"
    summary = "return document.querySelector('.savebar .summary')?.textContent.trim()"
    d.js("document.getElementById('autofill-title').scrollIntoView({block: 'start'})")
    time.sleep(0.8)
    d.shot(out / f"1j-autofill-{tag}.png")
    before = d.js(count)
    d.click_xpath(switch.format("Track number from filename"))
    d.click_xpath(switch.format("Album artist from artist"))
    time.sleep(0.5)
    print("autofill switches:", d.js("return document.querySelectorAll('button[role=switch]').length"),
          "| various disabled:", d.js("return [...document.querySelectorAll('button[role=switch]')]"
                                      ".find(b => b.textContent.includes('Various Artists')).disabled"),
          "| savebar:", d.js(summary))
    d.shot(out / f"1k-autofill-off-{tag}.png")
    if not save:
        d.click_text("main", "Revert")
        return
    saved = "return [...document.querySelectorAll('.toast')].filter(t => t.textContent.includes('Inbox setup saved')).length"
    d.click_text("main", "Save")
    d.wait(saved + " > 0")
    d.wait(attention + f" return n !== '{before}'")
    off = d.js(count)
    d.click_xpath(switch.format("Track number from filename"))
    d.click_xpath(switch.format("Album artist from artist"))
    d.click_text("main", "Save")
    d.wait(attention + f" return n === '{before}'")
    print("needs attention: autofill on", before, "| off", off, "| on again", d.js(count))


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
    """Scratch libraries only: set up a library folder and import two albums."""
    text = "return document.querySelector(arguments[0])?.textContent.replace(/\\s+/g, ' ').trim()"
    d.open_setup("Library setup")
    d.wait("return !!document.querySelector('#library-folder')")
    d.clear_and_type("#library-folder", library_folder)
    d.wait("return /created on first import|Ready for imports/.test(document.querySelector('.folder-field').textContent)")
    print("folder verdict:", d.js(text, ".folder-field .verdict"))
    d.click(".suggestion:nth-child(2)")
    d.wait("return !!document.querySelector('.example .path')")
    time.sleep(0.4)
    print("structure preview:", d.js(text, ".example .to"))
    d.shot(out / f"8a-library-location-{tag}.png")
    d.click_text("main", "Save")
    d.wait("return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes('Library setup saved'))")

    d.click_text("header", "Inbox")
    d.wait("return document.querySelectorAll('.card').length > 0")
    time.sleep(0.6)
    titles = d.js("return [...document.querySelectorAll('.card .title')].map(t => t.textContent)")
    print("inbox:", titles)
    for i in range(1, len(titles) + 1):
        d.right_click(f".cell:nth-child(1) .cover")
        d.wait("return !!document.querySelector('[role=menu]')")
        if i == 1:
            time.sleep(0.3)
            d.shot(out / f"8b-context-menu-{tag}.png")
        # The title as it is (the toast's), not with its spaces collapsed.
        album = d.js("return document.querySelector('[role=menu]').getAttribute('aria-label')")
        # This album's toast, not an earlier one's.
        imported = "[...document.querySelectorAll('.toast')].some(t => t.textContent.includes(`Imported “${arguments[0]}”`))"
        import_from_menu(d)
        d.wait(f"return !!document.querySelector('.dialog') || {imported}", 20, album)
        if d.js("return !!document.querySelector('.dialog')"):
            time.sleep(0.8)
            print(f"editor for {album}:", d.js(text, ".status-text"),
                  "| missing inputs:", d.js("return document.querySelectorAll('.dialog input.missing').length"))
            d.shot(out / f"8c-import-editor-{tag}.png")
            for el in d.js("return [...document.querySelectorAll('.dialog input.missing')].map((e, i) => i)"):
                d.type(".dialog input.missing", "Maltine Records")
            time.sleep(0.9)
            print("after filling:", d.js(text, ".status-text"), "| dest:", d.js(text, ".dest-path"))
            d.shot(out / f"8d-import-ready-{tag}.png")
            d.click(".dialog .btn.primary")
        d.wait(f"return {imported}", 20, album)
        print("toasts:", [t for t in d.toasts() if 'Imported' in t][-1:])
        time.sleep(0.8)
    d.click_text("header", "Library")
    d.wait("return document.querySelectorAll('.card').length > 0")
    time.sleep(1.0)
    print("library:", d.js("return [...document.querySelectorAll('.card')].map(c => c.querySelector('.title').textContent + ' / ' + c.querySelector('.artist').textContent)"))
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
    text = "return document.querySelector(arguments[0])?.textContent.replace(/\\s+/g, ' ').trim()"
    name = "Smoke test phone"
    row = f"//li[contains(@class,'device')][.//b[normalize-space(.)='{name}']]"
    has = "return document.evaluate(arguments[0], document, null, XPathResult.BOOLEAN_TYPE, null).booleanValue"
    base = url if url.endswith("/") else url + "/"

    d.open_setup("Sync setup")
    d.wait("return !!document.querySelector('#devices-title')")
    time.sleep(0.8)
    d.shot(out / f"10a-devices-{tag}.png")
    d.click_text("main", "Add device")
    d.wait("return document.activeElement === document.querySelector('.dialog .field input')")
    d.type(".dialog .field input", name)
    time.sleep(0.5)
    d.shot(out / f"10b-add-device-{tag}.png")
    d.click_text("div[@role='dialog']", "Show code")
    d.wait("return !!document.querySelector('.dialog .code')")
    code = d.js(text, ".dialog .code")
    check(re.fullmatch(r"[0-9A-HJKMNP-TV-Z]{4}-[0-9A-HJKMNP-TV-Z]{4}", code or ""), f"code shown: {code}")
    check(d.js("return (document.querySelector('.dialog .qr path')?.getAttribute('d') ?? '').length > 100"),
          "QR code drawn")
    check(d.js(text, ".dialog .server code") == base, f"server address: {base}")
    time.sleep(0.6)
    d.shot(out / f"10c-code-{tag}.png")

    # The app's side: the code as typed, in lowercase.
    status, paired = api_call(base + "api/pair", body={
        "code": code.lower(), "platform": "android", "app_version": "0.1.0", "hostname": "smoke-phone"})
    check(status == 200 and paired["token"].startswith("cst_"), f"/api/pair: {status}")
    token = paired["token"]
    check(api_call(base + "api/status", token)[0] == 200, "the token opens /api/status")
    d.wait("return !!document.querySelector('.dialog .result h3')")
    shown = d.js(text, ".dialog .result")
    check("is paired" in shown and "smoke-phone" in shown, f"the dialog shows it: {shown}")
    time.sleep(0.4)
    d.shot(out / f"10d-paired-{tag}.png")
    d.click_text("div[@role='dialog']", "Done")
    d.wait("return !document.querySelector('.dialog')")
    d.wait(has, 15.0, row)
    time.sleep(0.8)
    print("listed:", d.js("return [...document.querySelectorAll('.device .info')]"
                          ".map(i => i.textContent.replace(/\\s+/g, ' ').trim())"))
    d.shot(out / f"10e-device-list-{tag}.png")

    d.click_xpath(row + "//button[normalize-space(.)='Revoke']")
    d.wait("return !!document.querySelector('.device .confirm')")
    d.click_xpath(row + "//div[contains(@class,'confirm')]//button[normalize-space(.)='Revoke']")
    d.wait(has, 15.0, row + "//span[normalize-space(.)='Revoked']")
    status, body = api_call(base + "api/status", token)
    check(status == 401 and body["code"] == "invalid_token", f"revoked: /api/status answers {status}")
    time.sleep(0.6)
    d.shot(out / f"10f-revoked-{tag}.png")
    d.click_xpath(row + "//button[normalize-space(.)='Remove']")
    d.click_xpath(row + "//div[contains(@class,'confirm')]//button[normalize-space(.)='Remove']")
    d.wait(f"return !({has.removeprefix('return ')})", 15.0, row)
    check(True, "removed from the list")
    add_device_keyboard(d)


def press(d, key):
    """Press a key (a WebDriver key code, such as Tab) wherever focus is."""
    d.s("POST", "/actions", {"actions": [{
        "type": "key", "id": "keyboard",
        "actions": [{"type": "keyDown", "value": key}, {"type": "keyUp", "value": key}],
    }]})
    d.s("DELETE", "/actions")


TAB, ENTER, ESCAPE = "", "", ""
SHIFT, CONTROL = "", ""


def chord(d, modifier, key):
    """Press a key while holding a modifier."""
    d.s("POST", "/actions", {"actions": [{
        "type": "key", "id": "keyboard",
        "actions": [{"type": "keyDown", "value": modifier}, {"type": "keyDown", "value": key},
                    {"type": "keyUp", "value": key}, {"type": "keyUp", "value": modifier}],
    }]})
    d.s("DELETE", "/actions")


def covered_flow(d, out, tag):
    """The tag problems list open over another edit takes every key."""
    # Every tag save, import, lookup and upload fails here, unsent; saves and imports are counted.
    d.js("""
        const send = window.fetch;
        window.confirm = () => true;  // Leaving edits or the batch asks.
        HTMLMediaElement.prototype.play = async () => {};
        window.asked = 0;
        window.fetch = (url, init = {}) => {
            const path = new URL(url, location.href).pathname;
            const writes = /\\/api\\/import$/.test(path) || (init.method === 'PUT' && /\\/tags$/.test(path));
            if (writes) window.asked++;
            if (writes || path.endsWith('/api/identify') || (init.method === 'POST' && path.endsWith('/api/uploads')))
                return Promise.resolve(new Response('{"error": "Refused by the smoke test."}',
                    { status: 500, headers: { 'content-type': 'application/json' } }));
            return send(url, init);
        };
    """)

    def edit_tags():
        """Edit tags of the Library's first album, with a genre typed."""
        d.click(".cell:nth-child(1) .card button")
        d.click_xpath("//button[normalize-space(.)='Edit tags…']")
        d.wait("return !!document.querySelector('[role=dialog] .fields')")
        genre = "//div[@role='dialog']//div[contains(@class, 'field')][label[normalize-space(.)='Genre']]//input"
        field = d.s("POST", "/element", {"using": "xpath", "value": genre})[ELEMENT]
        d.s("POST", f"/element/{field}/value", {"text": "Smoke"})

    def covered(what, name, shown):
        """Open the list over the dialog `shown` finds, and try the keys."""
        d.wait(f"return !!{shown}")
        d.js(f"window.under = {shown}")
        # Filled in, so that Ctrl+Enter there would save or import.
        for field in d.js("return [...under.querySelectorAll('input.missing')]"):
            d.s("POST", f"/element/{field[ELEMENT]}/value", {"text": "Smoke"})
        d.wait("return [...under.querySelectorAll('.btn.primary')].some(b => !b.disabled)")
        kept = "return [...under.querySelectorAll('input, [role=combobox]')].map(e => e.value || e.textContent)"
        before, asked = d.js(kept), d.js("return asked")
        # Another toast may cover this one's, so not a pointer click.
        d.js("[...document.querySelectorAll('.toast button')].find(b => b.textContent.trim() === 'Show').click()")
        d.wait("return !!document.querySelector('[role=dialog] ol.list')")
        time.sleep(1.0)
        d.shot(out / f"covered-{name}-{tag}.png")
        d.js("window.list = document.querySelector('[role=dialog] ol.list').closest('[role=dialog]')")
        reached = []
        # Each way from the list's Done: edits before the list in the page, and after it.
        for keys in (lambda: press(d, TAB), lambda: chord(d, SHIFT, TAB)):
            d.js("list.querySelector('.btn.primary').focus()")
            for _ in range(6):
                keys()
                on = d.js("""
                    const at = document.activeElement, on = at.closest('[role=dialog], [role=region], .toast');
                    if (at === document.body || at === document.documentElement) return null;
                    if (on === list || on?.matches('.toast')) return 'its own';
                    return `${(on ?? at).className}: ${at.ariaLabel || at.textContent.trim()}`;
                """)
                if on not in (None, "its own"):
                    reached.append(on)
                # On the list's Done or the toast's Show, it would close or open the list, as it should.
                if on != "its own":
                    chord(d, CONTROL, ENTER)
        check(not reached, f"Tab from the list never reaches {what} under it {reached or ''}".rstrip())
        check(d.js("return asked") == asked, "Ctrl+Enter there saves and imports nothing")
        # Tab can have left focus on a toast, or outside the page.
        d.js("list.querySelector('.btn.primary').focus()")
        press(d, ESCAPE)
        d.wait("return !document.querySelector('[role=dialog] ol.list')")
        check(d.js(f"return {shown} === under") and d.js(kept) == before,
              "Escape closes the list only, and leaves the rest as it was")
        d.js("under.querySelector('input:not([type=file]), [role=combobox]').focus()")
        check(d.js("return under.contains(document.activeElement)"), "it can be used again")
        press(d, ESCAPE)
        d.wait(f"return !{shown}")

    # The uploads and the player, which stay on screen over everything but the list.
    d.click_text("header", "Inbox")
    d.wait("return !!document.querySelector('header input[type=file][multiple]:not([webkitdirectory])')")
    d.js("""
        const files = new DataTransfer(), input = document.querySelector('header input[type=file][multiple]:not([webkitdirectory])');
        files.items.add(new File(['smoke'], 'smoke.flac'));
        input.files = files.files;
        input.dispatchEvent(new Event('change', { bubbles: true }));
    """)
    d.wait("return !!document.querySelector('[aria-label=\"Hide uploads\"]')")
    d.click_text("header", "Library")
    d.wait("return !!document.querySelector('.card button[aria-label^=\"Play \"]')")
    d.js("document.querySelector('.card button[aria-label^=\"Play \"]').click()")
    d.wait("return !!document.querySelector('[role=region][aria-label=Player]')")
    d.click("button[aria-label='Select albums']")
    edit_tags()
    d.click("[role=dialog] .btn.primary")
    d.wait("return [...document.querySelectorAll('.toast button')].some(b => b.textContent.trim() === 'Show')")
    d.wait("return !document.querySelector('[role=dialog]')")
    edit_tags()
    covered("Edit tags", "tags", "document.querySelector('[role=dialog] .fields')?.closest('[role=dialog]')")

    d.click_text("header", "Inbox")
    d.wait("return !!document.querySelector(`button[title='Select albums to import']`)")
    d.wait("return document.querySelectorAll('.card').length > 1")
    time.sleep(0.8)
    # Imports shown (several at once keep each album's dialog, the others hidden).
    shown = "[...document.querySelectorAll('.dialog')].find(e => e.offsetParent && e.querySelector('.dest-path'))"
    d.right_click(".cell:nth-child(1) .cover")
    d.wait("return !!document.querySelector('[role=menu]')")
    import_from_menu(d)
    covered("one album's import", "import", shown)
    # Then the album's sheet, which it was imported from.
    press(d, ESCAPE)
    d.wait("return !document.querySelector('.sheet, .page [inert], .page[inert]')")
    time.sleep(0.8)
    d.click("button[aria-label='Select albums']")
    for i in (1, 2):
        d.click(f".cell:nth-child({i}) .card button")
    d.click_xpath("//button[starts-with(normalize-space(.), 'Import 2')]")
    covered("a batch", "batch", shown)


def add_device_keyboard(d):
    """Add device by keyboard: focus starts in the name, stays in the dialog
    through each step and around Tab's ends, and Escape closes only the
    dialog, giving focus back to Add device."""
    focus_in_dialog = "return !!document.activeElement?.closest('.dialog')"
    d.click_text("main", "Add device")
    d.wait("return document.activeElement === document.querySelector('.dialog .field input')")
    d.type(".dialog .field input", "Keyboard phone")
    press(d, ENTER)
    d.wait("return !!document.querySelector('.dialog .code')")
    d.wait(focus_in_dialog)
    check(d.js("return document.activeElement.textContent.trim()") == "Copy link",
          "after Show code, focus is on Copy link")
    # Past the last control (Cancel) Tab comes back to the first (Close), and back.
    d.js("[...document.querySelectorAll('.dialog .foot button')].pop().focus()")
    press(d, TAB)
    check(d.js("return document.activeElement.getAttribute('aria-label')") == "Close",
          "Tab past the last control wraps to the first")
    d.s("POST", "/actions", {"actions": [{
        "type": "key", "id": "keyboard",
        "actions": [{"type": "keyDown", "value": ""}, {"type": "keyDown", "value": TAB},
                    {"type": "keyUp", "value": TAB}, {"type": "keyUp", "value": ""}],
    }]})
    d.s("DELETE", "/actions")
    check(d.js("return document.activeElement.textContent.trim()") == "Cancel",
          "Shift+Tab before the first wraps to the last")
    # Even with focus lost to the page, Escape closes the dialog and nothing else.
    d.js("document.activeElement.blur()")
    press(d, ESCAPE)
    d.wait("return !document.querySelector('.dialog')")
    check("view=sync-setup" in d.js("return location.search"), "Escape left Sync setup open")
    check(d.js("return document.activeElement?.textContent.trim()") == "Add device",
          "focus is back on Add device")


def option(name):
    """The value given after a flag, e.g. the folder after --import."""
    if name in sys.argv and sys.argv.index(name) + 1 < len(sys.argv):
        return sys.argv[sys.argv.index(name) + 1]
    raise SystemExit(f"{name} needs a value; see the usage at the top of this file.")


def password():
    if "--password" in sys.argv:
        return option("--password")
    if os.environ.get("COVERSYNC_PASSWORD"):
        return os.environ["COVERSYNC_PASSWORD"]
    raise SystemExit("The UI asks for a password: set COVERSYNC_PASSWORD or pass --password.")


LOGIN_FIELD = ".login input[type=password]"


def sign_in(d, pw=None):
    """Sign in on the login view if it's up, and wait for the app."""
    d.wait("return !!document.querySelector('.login, .page')")
    if not d.js(f"return !!document.querySelector('{LOGIN_FIELD}')"):
        if d.js("return !!document.querySelector('.login')"):
            raise SystemExit("The server has no password yet: run coversyncd set-password.")
        return
    d.type(LOGIN_FIELD, pw or password())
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
    text = "return document.querySelector(arguments[0])?.textContent.replace(/\\s+/g, ' ').trim()"
    d.wait(f"return !!document.querySelector('{LOGIN_FIELD}')")
    time.sleep(0.6)
    print("login view:", d.js(text, ".login h1"), "|", d.js(text, ".login .card > p"))
    check(d.js(f"return document.activeElement === document.querySelector('{LOGIN_FIELD}')"),
          "the password field has focus")
    d.shot(out / f"a1-login-{tag}.png")
    d.type(LOGIN_FIELD, "not the password")
    d.click(".login button[type=submit]")
    d.wait("return !!document.querySelector('.login .problem')")
    time.sleep(0.4)
    check("Incorrect password" in d.js(text, ".login .problem"), "a wrong password is refused")
    d.shot(out / f"a2-wrong-{tag}.png")
    d.clear_and_type(LOGIN_FIELD, password())
    d.click(".login button[type=submit]")
    d.wait("return !document.querySelector('.login') && document.querySelectorAll('.card').length > 0")
    d.wait("return [...document.querySelectorAll('.card img')]"
           ".filter(i => i.getBoundingClientRect().top < innerHeight).every(i => i.complete)")
    shown = d.js("return [...document.querySelectorAll('.card img')].filter(i => i.naturalWidth).length")
    check(shown > 0, f"signed in, {shown} covers shown through the cookie")
    d.shot(out / f"a3-signed-in-{tag}.png")

    # An album with unsaved tag edits, then the session ends under it (as when
    # another tab signs out, or the password is reset).
    time.sleep(1.2)
    d.click(".cell:first-child .cover")
    d.wait("return !!document.querySelector('.tracks li')")
    time.sleep(1.2)
    edit_tags(d)
    field = ".album-grid .field:nth-child(4) input"
    d.type(field, " (edited)")
    time.sleep(0.5)
    summary = "return document.querySelector('.editor .summary')?.textContent.replace(/\\s+/g, ' ').trim()"
    edited = d.js(summary)
    value = d.js("return document.querySelector(arguments[0]).value", field)
    check(value.endswith(" (edited)") and "change" in edited and "No changes" not in edited,
          f"an unsaved tag edit: {edited!r}")
    d.js("fetch(new URL('api/logout', document.baseURI), {method: 'POST'})")
    started = time.time()
    d.wait("return !!document.querySelector('.login.over input[type=password]')", 20)
    print(f"session ended: login view over the app after {time.time() - started:.1f}s")
    check(d.js(text, ".login h1") == "You’ve been signed out", "it says the session ended")
    check(d.js("return !!document.querySelector('.page').closest('[inert]')"), "the app under it is inert")
    check(d.js("return document.querySelectorAll('.toast.error').length") == 0, "no error toasts")
    # Escape typed in the login view stays there.
    el = d.s("POST", "/element", {"using": "css selector", "value": LOGIN_FIELD})
    d.s("POST", f"/element/{el[ELEMENT]}/value", {"text": "\ue00c"})  # Escape
    time.sleep(0.6)
    check(d.js("return !!document.querySelector('.sheet .editor')") and d.js(summary) == edited,
          "Escape in the login view leaves the album and its tag edit open")
    d.shot(out / f"a4-session-ended-{tag}.png")
    sign_in(d)
    time.sleep(0.8)
    check(d.js(summary) == edited and d.js("return document.querySelector(arguments[0]).value", field) == value,
          "signed back in, the tag edit is still there")
    check(d.js("const i = document.querySelector('.hero-cover img'); return !i || (i.complete && i.naturalWidth > 0)"),
          "the album's cover shows")
    # Now Escape closes the album again (dropping the edit, as it always has).
    d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
    d.wait("return !document.querySelector('.sheet')")
    time.sleep(0.8)

    # A track whose stream was refused while signed out plays once signed back in.
    d.click(".cell:first-child .cover")
    d.wait("return !!document.querySelector('.tracks li')")
    time.sleep(1.2)
    # The seek below goes 150s in, and playing on is watched for a few more.
    long_track = d.js("return [...document.querySelectorAll('.tracks li .row')].findIndex(row =>"
                      " row.querySelector('.dur').textContent.trim().split(':')"
                      ".reduce((n, part) => n * 60 + Number(part), 0) >= 180)")
    if long_track < 0:
        print("  skip: replaying a refused stream needs a track of 3 minutes or more on this album")
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        d.wait("return !document.querySelector('.sheet')")
        time.sleep(0.8)
    else:
        d.js("document.querySelectorAll('.tracks li .row')[arguments[0]].click()", long_track)
        d.wait("return !!document.querySelector('.player')")
        time.sleep(2)
        play = ".player button.main"
        d.click(play)
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        d.wait("return !document.querySelector('.sheet')")
        time.sleep(0.8)
        d.js("fetch(new URL('api/logout', document.baseURI), {method: 'POST'})")
        d.wait("return !!document.querySelector('.login.over input[type=password]')", 20)
        # Seek well ahead under the login view, past what was fetched: refused.
        d.js("const s = document.querySelector('.player [role=slider]');"
             "for (let i = 0; i < 30; i++) s.dispatchEvent(new KeyboardEvent('keydown', {key: 'ArrowRight', bubbles: true}))")
        time.sleep(1.5)
        sign_in(d)
        time.sleep(0.5)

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
    time.sleep(0.6)
    unsaved = "return document.querySelector('.savebar .summary')?.textContent.trim() ?? null"
    before = d.js(unsaved)
    check(before is not None, f"an unsaved Appearance change: {before!r}")
    # The question is answered "no" here, and noted.
    d.js("window.asked = []; window.confirm = (m) => (window.asked.push(m), false)")
    d.click_xpath("//aside//button[normalize-space(.)='Sign out']")
    time.sleep(0.5)
    asked = d.js("return window.asked")
    check(len(asked) == 1 and "unsaved" in asked[0], f"Sign out asks first: {asked!r}")
    check(not d.js("return !!document.querySelector('.login')") and d.js(unsaved) == before,
          "declining keeps the session and the change")
    d.click_text("main", "Revert")
    time.sleep(0.4)

    # With nothing unsaved, Sign out starts the page afresh, signed out.
    d.click_xpath("//aside//button[normalize-space(.)='Sign out']")
    d.wait("return !!document.querySelector('.login:not(.over) input[type=password]')")
    time.sleep(0.6)
    check(d.js("return !document.querySelector('.page')"), "signed out, nothing of the library on screen")
    status = d.js("const r = new XMLHttpRequest(); r.open('GET', new URL('api/status', document.baseURI), false);"
                  "r.send(); return r.status")
    check(status == 401, "the API answers 401 afterwards")
    d.shot(out / f"a5-signed-out-{tag}.png")


def main():
    url, out = sys.argv[1], Path(sys.argv[2])
    dark = "--light" not in sys.argv
    out.mkdir(parents=True, exist_ok=True)
    d = Driver(dark=dark)
    tag = "dark" if dark else "light"
    try:
        d.go(url)
        if "--auth" in sys.argv:
            auth_flow(d, out, tag)
            return
        sign_in(d)
        if "--devices" in sys.argv:
            devices_flow(d, out, tag, url)
            return
        d.wait("return document.querySelectorAll('.card').length > 0")
        # Only covers in the viewport load; the rest are lazy.
        d.wait("return [...document.querySelectorAll('.card img')]"
               ".filter(i => i.getBoundingClientRect().top < innerHeight).every(i => i.complete)")
        time.sleep(1.2)
        print("cards:", d.js("return document.querySelectorAll('.card').length"))
        d.shot(out / f"1-grid-{tag}.png")
        if "--covered" in sys.argv:
            covered_flow(d, out, tag)
            return

        d.click_sort("Year")
        time.sleep(0.8)
        print("first by year:", d.js("return document.querySelector('.card .artist').textContent.trim()"))
        filter_flow(d, out, tag)
        attention_flow(d, out, tag)
        phone_flow(d, out, tag)
        d.click_sort("Album artist")
        time.sleep(0.6)

        d.click_text("header", "Library")
        d.wait("return !!document.querySelector('.fan')")
        time.sleep(1.2)
        print("library url:", d.js("return location.search"))
        d.shot(out / f"1c-library-{tag}.png")

        d.click_text("main", "Set up rules")
        d.wait("return !!document.querySelector('.impact-text b')")
        time.sleep(1.0)
        print("setup url:", d.js("return location.search"))
        print("impact:", d.js("return document.querySelector('.impact-text').textContent.replace(/\\s+/g, ' ').trim()"))
        d.shot(out / f"1d-setup-{tag}.png")
        d.click_text("main", "Essentials")
        # Toggling one more tag guarantees a change whatever was saved before.
        d.click_xpath("//label[contains(@class, 'kind')][.//span[normalize-space(.)='Track total']]")
        time.sleep(1.0)
        print("essentials:", d.js("return document.querySelector('.impact-text').textContent.replace(/\\s+/g, ' ').trim()"),
              "|", d.js("return document.querySelector('.setup .summary').textContent.trim()"))
        print("rule tags shown:", d.js("return document.querySelectorAll('.kind').length"),
              "| show-all:", d.js("return document.querySelector('.show-all .toggle').textContent.replace(/\\s+/g, ' ').trim()"))
        d.click_text("main", "Show all tags")
        time.sleep(0.4)
        d.click_text("main", "Credits")
        time.sleep(0.6)
        d.shot(out / f"1e-setup-essentials-{tag}.png")
        d.type(".search input", "musicbrainz")
        time.sleep(0.6)
        print("filtered kinds:", d.js("return document.querySelectorAll('.kind').length"))
        d.shot(out / f"1f-setup-filter-{tag}.png")
        d.click(".search .clear")
        if "--save" in sys.argv:
            d.click_text("main", "Save")
            d.wait("return !!document.querySelector('.toast')")
            print("toast:", d.js("return document.querySelector('.toast').textContent.trim()"))
        else:
            d.click_text("main", "Revert")
        time.sleep(0.4)

        d.click_text("header", "Library")
        d.wait("return !!document.querySelector('.fan')")
        d.click_text("main", "Browse Inbox")
        d.wait("return document.querySelectorAll('.card').length > 0")

        d.open_setup("Inbox setup")
        d.wait("return !!document.querySelector('.modes')")
        time.sleep(0.8)
        text = "return document.querySelector(arguments[0])?.textContent.replace(/\\s+/g, ' ').trim()"
        print("inbox setup url:", d.js("return location.search"))
        print("hidden:", d.js(text, ".hidden-stat"), "| inbox badge:", d.js(text, ".tabs .badge"))
        d.wait("return !!document.querySelector('.folder-field .verdict:not(.muted)')")
        print("inbox folder:", d.js(text, ".folder-field .verdict"))
        d.shot(out / f"1g-inbox-setup-{tag}.png")
        # Pick whichever mode isn't saved, so there is always a change.
        d.click(".mode:not(.on)")
        time.sleep(0.7)
        print("selected:", d.js("return document.querySelector('.mode input:checked').value"),
              "| warning:", d.js("return !!document.querySelector('.warn')"),
              "| dirty dot:", d.js("return !!document.querySelector('nav .dot')"))
        d.shot(out / f"1h-inbox-move-{tag}.png")
        if "--save" in sys.argv:
            d.click_text("main", "Save")
            d.wait("return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes('Inbox setup saved'))")
            if d.js("return !document.querySelector('.hidden-row > .btn').disabled"):
                d.click(".hidden-row > .btn")
                d.wait("return !!document.querySelector('.confirm')")
                d.shot(out / f"1i-inbox-confirm-{tag}.png")
                d.click(".confirm .btn.primary")
                d.wait("return [...document.querySelectorAll('.toast')].some(t => t.textContent.includes('restored to the Inbox'))")
                time.sleep(0.8)
                print("after unhide:", d.js(text, ".hidden-stat"), "| inbox badge:", d.js(text, ".tabs .badge"))
        else:
            d.click_text("main", "Revert")
        autofill_flow(d, out, tag, "--save" in sys.argv)
        d.click_text("header", "Inbox")
        d.wait("return document.querySelectorAll('.card').length > 0")

        appearance_flow(d, out, tag)
        print("back to inbox url:", repr(d.js("return location.search")))
        sync_flow(d, out, tag)
        time.sleep(0.8)

        d.click(".cell:first-child .cover")
        d.wait("return !!document.querySelector('.tracks li')")
        time.sleep(1.2)
        d.shot(out / f"2-album-{tag}.png")
        # The top bar is inert behind the sheet: "/" mustn't focus the search field.
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: '/', bubbles: true}))")
        print("top bar inert:", d.js("return !!document.querySelector('.bar').closest('[inert]')"),
              "| '/' focused search:", d.js("return document.activeElement === document.querySelector('.search input')"))

        d.click(".actions .btn.primary")
        d.wait("return !!document.querySelector('.player')")
        time.sleep(2.5)
        print("player:", d.js(
            "const p = document.querySelector('.player');"
            "return p && [p.querySelector('.np-title').textContent, [...p.querySelectorAll('.t')].map(t => t.textContent)]"))
        d.shot(out / f"3-playing-{tag}.png")

        edit_tags(d)
        d.js("const i = document.querySelector('.album-grid .field:nth-child(4) input'); i.focus();")
        d.type(".album-grid .field:nth-child(4) input", " (edited)")
        d.type(".tr:nth-child(2) .col-title", " — remix")
        time.sleep(0.8)
        print("changes:", d.js("return document.querySelector('.summary').textContent.trim()"))
        d.shot(out / f"4-editor-{tag}.png")
        # Save appears only for Library albums: Inbox files are read-only.
        save = "return [...document.querySelectorAll('.editor .savebar button')].find(b => b.textContent.trim() === 'Save' && !b.disabled) ?? null"
        if "--save" in sys.argv and d.js(save):
            d.click_xpath("//div[contains(@class,'editor')]//div[contains(@class,'savebar')]//button[normalize-space(.)='Save']")
            d.wait("return !!document.querySelector('.toast')")
            print("toast:", d.js("return document.querySelector('.toast').textContent.trim()"))
            time.sleep(0.6)
            d.shot(out / f"4b-saved-{tag}.png")

        d.js("document.querySelector('.sheet-wrap').scrollTo(0, 0)")
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        d.wait("return !document.querySelector('.sheet')")
        d.type(".search input", "kano")
        time.sleep(1.0)
        print("filtered:", d.js("return document.querySelectorAll('.card').length"))
        d.shot(out / f"5-search-{tag}.png")

        if "--import" in sys.argv:
            import_flow(d, out, tag, option("--import"))
            return

        d.resize(500, 900)
        time.sleep(0.8)
        print("drawer hidden:", d.js("return document.querySelector('.sidebar').getBoundingClientRect().right <= 0"))
        d.shot(out / f"6-narrow-{tag}.png")
        d.click(".toggle")
        time.sleep(0.6)
        d.shot(out / f"7-drawer-{tag}.png")
        # Picking a tag keeps the drawer open for more; Escape closes it.
        d.click("aside .value")
        time.sleep(0.6)
        print("drawer open after pick:", d.js("return !!document.querySelector('.scrim')"),
              "| cards:", d.js("return document.querySelectorAll('.card').length"))
        d.js("window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape'}))")
        time.sleep(0.6)
        print("drawer closed by Escape:", d.js("return !document.querySelector('.scrim')"))
    finally:
        errors = [l for l in d.logs if l.startswith(("[error]", "[warn]"))]
        print(f"console: {len(d.logs)} entries, {len(errors)} warnings/errors")
        for line in errors[:20]:
            print("  ", line[:300])
        d.quit()


if __name__ == "__main__":
    main()
