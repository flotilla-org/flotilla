#!/usr/bin/env python3
"""Open the panel menu through Automation and drive it with X11 input.

The Wheelhouse build selects EGL or GLX. WHEELHOUSE_BINARY can point at either.
"""
from contextlib import contextmanager
from collections import namedtuple
import http.client
import json
import os
from pathlib import Path
import shlex
import shutil
import socket
import subprocess
import tempfile
import time

import workspace_seed


WHEELHOUSE = Path(os.environ.get("WHEELHOUSE_BINARY", "build/wheelhouse")).resolve()


def wait_for(predicate, message):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(.025)
    raise AssertionError(message)


class Automation(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost", timeout=5)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(str(self.path))

    def call(self, method, route, data=None):
        try:
            self.request(method, "/v1/" + route, None if data is None else json.dumps(data),
                         {"Content-Type": "application/json"})
            response = self.getresponse()
            payload = response.read()
            assert response.status in (200, 204), (route, response.status, payload)
            return json.loads(payload) if payload else None
        finally:
            self.close()


@contextmanager
def application(popup_windows):
    with tempfile.TemporaryDirectory(prefix="wheelhouse-x11-") as temp:
        directory = Path(temp)
        dashboard = directory / "dashboard"
        workspace = workspace_seed.seed(dashboard, directory / "presentation" / "popup.wheelhouse",
                                        [workspace_seed.terminal("read line")], size=(560, 440))
        (dashboard / "id").write_text("popup")
        user = directory / "user"
        user.write_text(f'// uishell 0.1.0 user file\n\npopup_windows: {int(popup_windows)}\nglass: off\n')
        endpoint = directory / "automation.sock"
        with tempfile.TemporaryFile(mode="w+") as log:
            process = subprocess.Popen(
                [str(WHEELHOUSE), "--window_manager:x11", f"--user:{user}",
                 f"--dashboard:{dashboard}", f"--project:{directory / 'project'}",
                 f"--automation_socket:{endpoint}"], stdout=log, stderr=log)
            try:
                api = Automation(endpoint)

                def ready():
                    assert process.poll() is None, "Wheelhouse exited during startup"
                    try:
                        api.call("GET", "health")
                        return True
                    except OSError:
                        return False

                wait_for(ready, "Automation did not start")
                yield api, f"workspace/{workspace}/panel/1"
            except Exception:
                log.seek(0)
                print(log.read())
                raise
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


Window = namedtuple("Window", "kind id owner x y width height depth override_redirect mapped")


def windows(driver):
    for line in driver("snapshot").splitlines():
        kind, *fields = line.split()
        yield Window(kind, *map(int, fields))


def check_menu(driver, popup_windows, expect_popup):

    def owner_window():
        return next((window for window in windows(driver) if window.kind == "w" and window.mapped), None)

    def menus(owner, mapped=True):
        return [window for window in windows(driver)
                if window.kind == "m" and window.owner == owner.id and (window.mapped or not mapped)]

    def open_menu(api, panel):
        api.call("POST", "commands/invoke", {"command": "command/panel_menu", "target": panel})

    with application(popup_windows) as (api, panel):
        owner = wait_for(owner_window, "No mapped Wheelhouse owner")
        driver("move", owner.id, 80, 60)
        driver("focus", owner.id)
        owner = owner_window()

        def view_count():
            return len(api.call("GET", f"observed/semantic?root={panel}")["nodes"][0]["children"])

        assert view_count() == 1
        open_menu(api, panel)

        if not expect_popup:
            # The menu's keyboard shortcut still works with in-window drawing.
            assert not menus(owner, mapped=False), "An in-window menu allocated a native popup"
            driver("key", owner.id, "d")
            wait_for(lambda: view_count() == 2, "In-window menu shortcut did not duplicate the tab")
            return

        # The mapped menu is a 32-bit override-redirect sibling of its owner.
        [menu] = wait_for(lambda: menus(owner), "No mapped panel menu")
        assert menu.override_redirect and menu.depth == 32
        assert int(driver("focused")) == owner.id, "Menu took keyboard focus"

        # A synthetic key addressed directly to the popup bypasses input masks.
        # It must never reach the owner's command handling through a popup handle.
        driver("key-direct", menu.id, "d")
        assert view_count() == 1, "A directly addressed popup key activated the menu"

        # Click Duplicate Tab wholly outside the owner. The same panel must
        # gain a second view through actual X11 pointer dispatch.
        owner_edge = owner.x + owner.width
        x = max(owner_edge + 10, menu.x + menu.width // 2)
        y = menu.y + 55
        assert x < menu.x + menu.width - 16, (owner_edge, menu)
        assert menu.y + 16 < y < menu.y + menu.height - 16

        # The framebuffer keeps alpha coverage from clear through presentation.
        # An interior pixel becomes opaque, and a pixel in the outer margin
        # stays transparent, including its RGB channels.
        def pixel(px, py):
            return int(driver("pixel", menu.id, px, py))

        wait_for(lambda: pixel(x - menu.x, y - menu.y) >> 24 >= 240,
                 "Menu interior did not render with alpha coverage")
        assert pixel(0, 0) == 0, "Popup margin was not transparent black"
        driver("click", menu.id, x, y)
        wait_for(lambda: view_count() == 2, f"Outside click ({x}, {y}) did not duplicate the tab")
        wait_for(lambda: not menus(owner), "Selecting a menu item left the popup mapped")
        assert int(driver("focused")) == owner.id

        # A desktop work-area change refits an already-open menu.
        open_menu(api, panel)
        wait_for(lambda: menus(owner), "Menu did not reopen")
        driver("workarea", owner_edge)
        try:
            wait_for(lambda: any(window.x + window.width <= owner_edge + 16 for window in menus(owner)),
                     "An open menu did not refit after the work area changed")
        finally:
            driver("workarea")

        # An unfocused or unmapped owner cannot keep a menu mapped.
        driver("focus", 0)
        wait_for(lambda: not menus(owner), "Menu remained mapped after focus left the owner")
        frame = int(driver("reparent", owner.id))
        try:
            driver("focus", owner.id)
            open_menu(api, panel)
            [before_move] = wait_for(lambda: menus(owner), "Menu did not reopen after reparenting")
            driver("focus", 0)
            wait_for(lambda: not menus(owner), "Reparented menu stayed mapped after focus loss")

            # The frame moves without a synthetic ConfigureNotify to the client.
            driver("move", frame, owner.x + 80, owner.y)
            driver("focus", owner.id)
            open_menu(api, panel)
            [after_move] = wait_for(lambda: menus(owner), "Menu did not reopen after the frame moved")
            assert after_move.x == before_move.x + 80, "Popup reopened at the stale owner origin"

            # Moving the frame again while the popup is visible must update it.
            driver("move", frame, owner.x + 120, owner.y)
            wait_for(lambda: any(window.x == before_move.x + 120 for window in menus(owner)),
                     "Mapped popup did not follow the owner frame")
            driver("unmap", owner.id)
            wait_for(lambda: not menus(owner), "Menu remained mapped after its owner was hidden")

            # The owner also releases its pooled popup when closed.
            popup_ids = {window.id for window in menus(owner, mapped=False)}
            assert popup_ids
            driver("close", owner.id)
            wait_for(lambda: not popup_ids.intersection(window.id for window in windows(driver)),
                     "Closing the owner left native menu windows behind")
        finally:
            driver("destroy", frame)


def check_compositor_changes(driver, compositor):
    with application(popup_windows=True) as (api, panel):
        owner = wait_for(lambda: next((w for w in windows(driver) if w.kind == "w" and w.mapped), None),
                         "No mapped Wheelhouse owner")
        driver("focus", owner.id)
        api.call("POST", "commands/invoke", {"command": "command/panel_menu", "target": panel})

        def mapped_menu():
            return any(w.kind == "m" and w.owner == owner.id and w.mapped for w in windows(driver))

        assert not mapped_menu(), "A menu mapped a popup before compositing started"
        with subprocess.Popen(compositor) as process:
            try:
                wait_for(mapped_menu, "An open menu did not become a popup after compositing started")
            finally:
                process.kill()
        wait_for(lambda: not mapped_menu(), "The popup stayed mapped after compositing stopped")

        # The same menu remains interactive in the owner after the compositor exits.
        driver("key", owner.id, "d")
        wait_for(lambda: len(api.call("GET", f"observed/semantic?root={panel}")["nodes"][0]["children"]) == 2,
                 "The menu did not return to in-window drawing")


def main():
    if not WHEELHOUSE.is_file() or not os.access(WHEELHOUSE, os.X_OK):
        raise SystemExit(f"Wheelhouse binary is missing or not executable: {WHEELHOUSE}. Build it with native/build.sh wheelhouse or set WHEELHOUSE_BINARY.")
    with tempfile.TemporaryDirectory(prefix="wheelhouse-x11-driver-") as temp:
        # Buck's ui-diagnostics test passes its prebuilt driver
        # (//wheelhouse:x11-popup-driver); run by hand, it is compiled here.
        binary = os.environ.get("WHEELHOUSE_X11_DRIVER")
        if not binary:
            compiler = shlex.split(os.environ["CC"]) if os.environ.get("CC") else [shutil.which("cc") or shutil.which("clang") or shutil.which("gcc")]
            if not compiler or not compiler[0]:
                raise SystemExit("A C compiler is required for the X11 diagnostic. Set CC to its command.")
            binary = str(Path(temp) / "driver")
            subprocess.run([*compiler, "-Wall", "-Wextra", "-Werror",
                            str(Path(__file__).with_name("x11-popup-driver.c")), "-lX11", "-o", binary], check=True)

        def driver(*args):
            return subprocess.check_output([binary, *map(str, args)], text=True)

        assert not int(driver("selection")), "Run on a fresh Xvfb server"
        check_menu(driver, popup_windows=True, expect_popup=False)
        # An optional real compositor also exercises the blended screen output.
        # Bare Xvfb still exposes the native popup's ARGB pixels for assertions.
        compositor = [binary, "claim"]
        if os.environ.get("WHEELHOUSE_TEST_XCOMPMGR"):
            compositor = ["xcompmgr", "-n"]
        with subprocess.Popen(compositor) as process:
            try:
                wait_for(lambda: int(driver("selection")), "No compositor selection owner")
                check_menu(driver, popup_windows=False, expect_popup=False)
                check_menu(driver, popup_windows=True, expect_popup=True)
            finally:
                process.kill()
        wait_for(lambda: not int(driver("selection")), "Compositor selection did not clear")
        check_compositor_changes(driver, compositor)
    print("X11 popup diagnostic passed")


if __name__ == "__main__":
    main()
