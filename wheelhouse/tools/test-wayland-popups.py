#!/usr/bin/env python3
"""Exercise a compositor-adjusted panel menu through native pointer input.

Run under Xvfb with labwc and xdotool installed, for example:
  xvfb-run -a -s '-screen 0 1280x800x24' python3 tools/test-wayland-popups.py build/wheelhouse
"""
import argparse
import contextlib
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time

import workspace_seed


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__('localhost', timeout=5)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(str(self.path))


def request(path, route, payload=None):
    connection = UnixHTTPConnection(path)
    try:
        if payload is None:
            connection.request('GET', route)
        else:
            connection.request('POST', route, json.dumps(payload), {'Content-Type': 'application/json'})
        response = connection.getresponse()
        data = response.read()
        if response.status >= 400:
            raise RuntimeError(f'{route}: {response.status} {data!r}')
        return json.loads(data) if data else None
    finally:
        connection.close()


def wait_for(predicate, description, *processes, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for process in processes:
            if process.poll() is not None:
                raise RuntimeError(f'{description}: process exited ({process.returncode})')
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise RuntimeError(f'timed out waiting for {description}')


@contextlib.contextmanager
def child(args, env, log):
    with log.open('wb') as output:
        process = subprocess.Popen(args, env=env, stdout=output, stderr=output)
    try:
        yield process
    except Exception:
        print(f'{log.name}:\n' + '\n'.join(log.read_text(errors='replace').splitlines()[-80:]), file=sys.stderr)
        raise
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def pointer(*args):
    subprocess.run(['xdotool', *map(str, args)], check=True, timeout=5)


def owner_position(trace, surface, width, height):
    enter = re.compile(rf'wl_pointer[#@]\d+\.enter\(\d+, wl_surface[#@]{surface}, ([\d.]+), ([\d.]+)\)')
    offset = trace.stat().st_size
    for y in range(60, height, 120):
        for x in range(60, width, 180):
            pointer('mousemove', x, y)
            time.sleep(0.08)
            with trace.open(errors='replace') as log:
                log.seek(offset)
                hit = enter.search(log.read())
            if hit:
                return x - round(float(hit[1])), y - round(float(hit[2]))
    raise RuntimeError('the pointer never entered the owner surface')


def views_in(nodes):
    return sum((n['kind'] == 'view') + views_in(n.get('children', [])) for n in nodes)


def check_popup(binary, root, compositor):
    trace = root / 'wayland.log'
    dashboard = root / 'dashboard'
    text = {'content': {'Local': {'Url': {'url': 'wheelhouse:text'}}}, 'presentation': 'text'}
    width, height = 560, 300
    workspace = workspace_seed.seed(dashboard, root / 'presentation' / 'wayland-popups.wheelhouse',
                                    [text], size=(width, height), label='Popup diagnostic')
    (dashboard / 'id').write_text('wayland-popups')
    endpoint = root / 'automation'
    env = {**os.environ, 'XDG_RUNTIME_DIR': str(root), 'WAYLAND_DISPLAY': 'wayland-0',
           'WAYLAND_DEBUG': 'client', 'LIBGL_ALWAYS_SOFTWARE': '1'}
    args = [binary, '--window_manager:wayland', f'--automation_socket:{endpoint}', f'--dashboard:{dashboard}',
            f'--user:{root}/user', f'--project:{root}/project']
    with child(args, env, trace) as app:
        def protocol(pattern, offset=0):
            with trace.open(errors='replace') as log:
                log.seek(offset)
                return re.search(pattern, log.read())

        def tree():
            try:
                return request(endpoint, '/v1/observed/semantic')
            except (OSError, RuntimeError):
                return None

        wait_for(tree, 'the Automation endpoint', app, compositor)
        owner = wait_for(lambda: protocol(r'get_xdg_surface\(new id xdg_surface[#@]\d+, wl_surface[#@](\d+)\)'),
                         'the toplevel surface', app, compositor)
        screen_w, screen_h = 1280, 800
        x, y = owner_position(trace, owner[1], screen_w, screen_h)

        # Leave room to click beyond the owner, but too little to fit the natural menu.
        left, top = screen_w - width - 120, screen_h - height + 100
        pointer('mousemove', x + width // 2, y + height // 2, 'keydown', 'Alt', 'mousedown', 1,
                'sleep', 0.15, 'mousemove', x + width // 2 + 20, y + height // 2,
                'sleep', 0.15, 'mousemove', left + width // 2, top + height // 2,
                'sleep', 0.15, 'mouseup', 1, 'keyup', 'Alt', 'mousemove', 1, 1)
        time.sleep(0.15)
        x, y = owner_position(trace, owner[1], screen_w, screen_h)
        pointer('mousemove', 1, 1)
        offset = trace.stat().st_size
        before = views_in(tree()['nodes'])

        def open_menu():
            offset = trace.stat().st_size
            request(endpoint, '/v1/commands/invoke', {'command': 'command/panel_menu',
                                                    'target': f'workspace/{workspace}/panel/1'})
            return wait_for(lambda: protocol(r'set_anchor_rect\((\d+), (\d+), (\d+), (\d+)\)', offset),
                            'the menu anchor', app, compositor)

        # The menu's own xdg_popup extends past the toplevel even after the compositor slides it.
        anchor = open_menu()
        config = wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.configure\((-?\d+), (-?\d+), (\d+), (\d+)\)', offset),
                          'the compositor popup configure', app, compositor)
        px, py, pw, ph = map(int, config.groups())
        ax, ay, aw, ah = map(int, anchor.groups())
        assert px < ax - 16, f'labwc did not slide the menu: {config[0]}'
        # The popup, with its margin of 16 around the menu, ends at the anchor.
        assert abs(py + ph - ay) <= 17, f'labwc did not flip the menu above its anchor: {anchor[0]} {config[0]}'
        assert px + pw - 32 > width, f'the usable popup did not extend past the owner: {config[0]}'

        # Wayland sends the configure before the first popup buffer is mapped.
        surface = wait_for(lambda: protocol(r'get_xdg_surface\(new id xdg_surface[#@]\d+, wl_surface[#@](\d+)\)', offset),
                           'the popup surface', app, compositor)[1]
        wait_for(lambda: protocol(rf'wl_surface[#@]{surface}\.attach\(wl_buffer[#@]\d+,', offset),
                 'the first popup buffer', app, compositor)

        # The second row duplicates the tab. Click its right side, outside the owner's surface.
        click_x = x + px + pw - 30
        click_y = y + py + 16 + round((ph - 32) * 4.375 / 22)
        pointer_offset = trace.stat().st_size
        popup_enter = rf'wl_pointer[#@]\d+\.enter\(\d+, wl_surface[#@]{surface},'

        def enter_popup():
            pointer('mousemove', click_x - 2, click_y, 'mousemove', click_x, click_y)
            return protocol(popup_enter, pointer_offset)

        wait_for(enter_popup, 'the compositor to route the pointer to the popup surface', app, compositor)
        screenshot = os.environ.get('WHEELHOUSE_POPUP_SCREENSHOT')
        if screenshot:
            subprocess.run(['import', '-window', 'root', 'png:' + screenshot], check=True, timeout=5)
            pointer('mousemove', 1, 1, 'mousemove', click_x, click_y, 'sleep', 0.1)
        pointer('mousedown', 1, 'sleep', 0.15, 'mouseup', 1)

        def tab_duplicated():
            snapshot = tree()
            return snapshot and views_in(snapshot['nodes']) == before + 1

        wait_for(tab_duplicated, 'an outside click to duplicate the tab', app, compositor)
        wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.destroy\(\)', offset),
                 'the selected menu to unmap', app, compositor)
        print(f'PASS Wayland panel menu: {config[0]}, outside click duplicated the tab')

        # A press-opened menu grabs with that press's serial and an outside press dismisses it.
        # With two tabs the panel has a strip, whose ⋯ the menu is now anchored to.
        offset = trace.stat().st_size
        ax, ay, aw, ah = map(int, open_menu().groups())
        pointer('mousemove', x + 40, y + height // 2, 'mousedown', 1, 'sleep', 0.15, 'mouseup', 1)
        wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.destroy\(\)', offset),
                 'the menu to close', app, compositor)
        offset = trace.stat().st_size
        pointer('mousemove', x + ax + aw // 2, y + ay + ah // 2, 'mousedown', 1)
        try:
            wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.grab\(', offset), 'a press-driven grab',
                     app, compositor)
        finally:
            pointer('mouseup', 1)
        pointer('mousemove', 1, 1, 'click', 1)
        wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.popup_done\(\)', offset),
                 'the compositor to dismiss the grab', app, compositor)
        wait_for(lambda: protocol(r'xdg_popup[#@]\d+\.destroy\(\)', offset),
                 'the dismissed menu to unmap', app, compositor)
        print('PASS Wayland panel menu: pointer-grab dismissal')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary')
    parser.add_argument('--skip-unavailable', action='store_true')
    args = parser.parse_args()
    missing = [command for command in ('labwc', 'xdotool') if not shutil.which(command)]
    if missing:
        message = 'Wayland popup diagnostic requires ' + ', '.join(missing)
        if args.skip_unavailable:
            print('SKIP ' + message, file=sys.stderr)
            return
        parser.error(message)
    binary = str(Path(args.binary).resolve())
    with tempfile.TemporaryDirectory(prefix='wh-wayland-') as tmp:
        root = Path(tmp)
        config = root / 'rc.xml'
        config.write_text('<labwc_config><core><decoration>client</decoration></core>'
                          '<mouse><default /></mouse></labwc_config>')
        env = {**os.environ, 'XDG_RUNTIME_DIR': tmp, 'WLR_BACKENDS': 'x11',
               'WLR_RENDERER': 'pixman', 'LIBGL_ALWAYS_SOFTWARE': '1'}
        env.pop('WAYLAND_DISPLAY', None)
        # X11 provides an injectable seat on an otherwise headless CI runner.
        with child(['labwc', '-C', tmp], env, root / 'labwc.log') as compositor:
            wait_for((root / 'wayland-0').exists, 'labwc to listen', compositor)
            windows = subprocess.check_output(['xdotool', 'search', '--onlyvisible', '--maxdepth', '1',
                                               '--name', '.*'], text=True, timeout=5).splitlines()
            pointer('windowsize', windows[-1], 1280, 800)
            check_popup(binary, root, compositor)


if __name__ == '__main__':
    main()
