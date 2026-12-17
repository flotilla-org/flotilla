#!/usr/bin/env python3
"""Wheelhouse's accessibility tree over AT-SPI, end to end (#948;
docs/accessibility.md): a session bus and an accessibility bus of the test's
own, with the AT-SPI registry on it, Wheelhouse launched against them, and
its tree read and acted on through gi.repository.Atspi, as a screen reader
or a computer-use agent reads it.

Needs dbus-daemon, at-spi2-registryd (at-spi2-core) and Atspi's GObject
introspection (python3-gi, gir1.2-atspi-2.0), and a display: run it under
xvfb-run. WHEELHOUSE_ATSPI_REGISTRYD names the registry daemon when it isn't
in /usr/libexec. Usage: test-accesskit.py [build/wheelhouse]"""
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import workspace_seed

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(sys.argv.pop(1) if len(sys.argv) > 1 else ROOT / 'build/wheelhouse').resolve()
REGISTRYD = os.environ.get('WHEELHOUSE_ATSPI_REGISTRYD') or next(
    (p for p in ('/usr/libexec/at-spi2-registryd', '/usr/lib/at-spi2-core/at-spi2-registryd', '/usr/lib/at-spi2-registryd') if os.path.exists(p)), None)

# Anyone on this machine's own buses may do anything: they are the test's.
BUS_CONFIG = """<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>{kind}</type>
  <listen>unix:dir={dir}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""

# What at-spi-bus-launcher serves on the session bus: where the
# accessibility bus is, and that accessibility is on.
A11Y_BUS = """<node>
  <interface name="org.a11y.Bus">
    <method name="GetAddress"><arg type="s" direction="out"/></method>
  </interface>
  <interface name="org.a11y.Status">
    <property name="IsEnabled" type="b" access="readwrite"/>
    <property name="ScreenReaderEnabled" type="b" access="readwrite"/>
  </interface>
</node>"""


def start_bus(directory, kind):
    """A dbus-daemon of the test's own; returns it and its address."""
    config = Path(directory, kind + '.conf')
    sockets = Path(directory, kind)
    sockets.mkdir()
    config.write_text(BUS_CONFIG.format(kind=kind, dir=sockets))
    daemon = subprocess.Popen(['dbus-daemon', '--config-file=' + str(config), '--nofork', '--print-address=1'],
                              stdout=subprocess.PIPE, text=True)
    return daemon, daemon.stdout.readline().strip()


class Buses:
    """A session bus serving org.a11y.Bus, an accessibility bus, and the
    registry on it; a GLib main loop on a thread of its own serves the
    one and runs Atspi's client side."""

    def __init__(self, directory):
        self.processes = []
        session, self.session = start_bus(directory, 'session')
        a11y, self.a11y = start_bus(directory, 'a11y')
        self.processes += [session, a11y]
        os.environ['DBUS_SESSION_BUS_ADDRESS'] = self.session
        os.environ['AT_SPI_BUS_ADDRESS'] = self.a11y
        import gi
        gi.require_version('Atspi', '2.0')
        from gi.repository import Atspi, Gio, GLib
        self.Atspi, self.GLib = Atspi, GLib
        self.context = GLib.MainContext.new()
        self.loop = GLib.MainLoop.new(self.context, False)
        ready = threading.Event()

        def serve():
            self.context.push_thread_default()
            connection = Gio.bus_get_sync(Gio.BusType.SESSION, None)
            info = Gio.DBusNodeInfo.new_for_xml(A11Y_BUS)

            def call(connection, sender, path, interface, method, parameters, invocation):
                invocation.return_value(GLib.Variant('(s)', (self.a11y,)))

            def get(connection, sender, path, interface, name):
                return GLib.Variant('b', True)

            for interface in info.interfaces:
                connection.register_object('/org/a11y/bus', interface, call, get, None)
            Gio.bus_own_name_on_connection(connection, 'org.a11y.Bus', Gio.BusNameOwnerFlags.NONE, None, None)
            ready.set()
            self.loop.run()

        self.thread = threading.Thread(target=serve, daemon=True)
        self.thread.start()
        ready.wait(10)
        self.processes.append(subprocess.Popen([REGISTRYD]))
        # Atspi reads the registry once, at init: it must be there first.
        a11y = Gio.DBusConnection.new_for_address_sync(
            self.a11y, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            owned = a11y.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'NameHasOwner',
                                   GLib.Variant('(s)', ('org.a11y.atspi.Registry',)), None, Gio.DBusCallFlags.NONE, -1, None)
            if owned.unpack()[0]:
                break
            time.sleep(.05)
        Atspi.init()

    def stop(self):
        self.loop.quit()
        for process in reversed(self.processes):
            process.terminate()
            process.wait(timeout=10)


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__('localhost', timeout=7)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def tree(node, depth=0):
    """A node and what it holds, as lines, for failure messages."""
    try:
        line = '  ' * depth + '%s %r' % (node.get_role_name(), node.get_name())
        return [line] + [l for i in range(node.get_child_count()) for l in tree(node.get_child_at_index(i), depth + 1)]
    except Exception as error:  # a node gone while read
        return ['  ' * depth + repr(error)]


def preorder(node):
    yield node
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is not None:
            yield from preorder(child)


@unittest.skipUnless(shutil.which('dbus-daemon') and REGISTRYD, 'dbus-daemon and at-spi2-registryd are needed')
class AccessKitTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.TemporaryDirectory(prefix='wh-a11y-', dir='/tmp')
        cls.buses = Buses(cls.dir.name)
        cls.Atspi = cls.buses.Atspi

    @classmethod
    def tearDownClass(cls):
        cls.buses.stop()
        cls.dir.cleanup()

    def launch(self, name, *args, user=''):
        """Wheelhouse with one workspace of two terminal tabs and the
        fixture sidebar, its Automation Endpoint at a socket of its own;
        returns the socket's path and the Workspace ID."""
        root = Path(self.dir.name, name)
        # The endpoint's socket must be in a directory only this user reads.
        root.mkdir(mode=0o700)
        dashboard = root / 'dashboard'
        dashboard.mkdir()
        (dashboard / 'id').write_text(name)
        specs = [workspace_seed.terminal('read answer', '/tmp'), workspace_seed.terminal('read answer')]
        workspace = workspace_seed.seed(dashboard, root / 'presentation' / (name + '.wheelhouse'), specs, label='Accessible')
        (root / 'user').write_text('// uishell 0.1.0 user file\n\n' + user)
        path = str(root / 'endpoint.sock')
        log = open(root / 'log', 'w+')
        self.addCleanup(log.close)
        process = subprocess.Popen([str(BINARY), '--user:%s/user' % root, '--dashboard:%s' % dashboard, '--project:%s/project' % root,
                                    '--andamento_socket:' + path, '--andamento_config:' + str(ROOT / 'data/sidebar/fixture.kdl'), *args],
                                   stdout=log, stderr=log)

        def stop():
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        self.addCleanup(stop)
        self.log = log
        self.process = process
        return path, workspace

    def failure(self, message):
        self.log.seek(0)
        return message + '\n' + self.log.read()

    def get(self, path, target):
        deadline = time.monotonic() + 20
        while True:
            try:
                connection = UnixHTTPConnection(path)
                connection.request('GET', target)
                response = connection.getresponse()
                body = response.read()
                connection.close()
                if response.status == 200:
                    return json.loads(body)
            except OSError:
                pass
            if time.monotonic() > deadline:
                self.fail(self.failure('no answer to ' + target))
            time.sleep(.1)

    def window(self, timeout=20):
        """Wheelhouse's window, once its application is on the registry."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.assertIsNone(self.process.poll(), self.failure('Wheelhouse exited'))
            desktop = self.Atspi.get_desktop(0)
            for i in range(desktop.get_child_count()):
                app = desktop.get_child_at_index(i)
                if app is None or app.get_process_id() != self.process.pid:
                    continue
                for j in range(app.get_child_count()):
                    window = app.get_child_at_index(j)
                    if window is not None and window.get_role() == self.Atspi.Role.FRAME:
                        return window
            time.sleep(.2)
        return None

    def find(self, role, until=lambda nodes: nodes, timeout=20):
        """The window's nodes of `role` once `until` holds of them."""
        deadline = time.monotonic() + timeout
        while True:
            window = self.window()
            self.assertIsNotNone(window, self.failure('no window on the registry'))
            nodes = [n for n in preorder(window) if n.get_role() == role]
            if until(nodes) or time.monotonic() > deadline:
                return window, nodes
            time.sleep(.2)

    def act(self, node, name):
        """Does the action `name` (AccessKit's click, or focus) on `node`."""
        if name == 'focus':
            self.assertTrue(node.get_component_iface().grab_focus())
            return
        action = node.get_action_iface()
        names = [action.get_action_name(i) for i in range(action.get_n_actions())]  # get_name is the localised one
        self.assertIn(name, names)
        self.assertTrue(action.do_action(names.index(name)))

    def test_tabs_and_rows_are_read_and_acted_on(self):
        path, workspace = self.launch('tabs')
        w = 'workspace/' + workspace
        Role = self.Atspi.Role
        window, tabs = self.find(Role.PAGE_TAB, lambda tabs: len(tabs) >= 2)
        dump = '\n'.join(tree(window))
        self.assertIn('Wheelhouse', window.get_name(), dump)
        # Two tabs of the workspace's panel, in a tab list in the panel,
        # each standing for its View by Automation ID.
        ids = {t.get_accessible_id(): t for t in tabs}
        self.assertIn(w + '/view/u:1/tab', ids, dump)
        self.assertIn(w + '/view/u:2/tab', ids, dump)
        strip = ids[w + '/view/u:2/tab'].get_parent()
        self.assertEqual(strip.get_role(), Role.PAGE_TAB_LIST, dump)
        self.assertEqual(strip.get_parent().get_accessible_id(), w + '/panel/1', dump)
        # The sidebar's rows, in its regions.
        _, rows = self.find(Role.TREE_ITEM)
        self.assertTrue(rows, dump)
        self.assertTrue(all(r.get_parent().get_role() == Role.TREE for r in rows), dump)
        # Click on the unselected tab selects its View, as the Semantic
        # Tree says.
        semantic = lambda: self.get(path, '/v1/observed/semantic?root=' + w + '/view/u:2')['nodes'][0]
        self.assertNotIn('selected', semantic().get('state', []))
        self.act(ids[w + '/view/u:2/tab'], 'click')
        deadline = time.monotonic() + 10
        while 'selected' not in semantic().get('state', []) and time.monotonic() < deadline:
            time.sleep(.1)
        self.assertIn('selected', semantic().get('state', []), self.failure('click on a tab'))
        # Focus on a sidebar panel focuses it, as the Placement Tree says.
        _, panes = self.find(Role.PANEL, lambda ps: any((p.get_accessible_id() or '').startswith('window/') for p in ps))
        [sidebar] = [p for p in panes if (p.get_accessible_id() or '').startswith('window/')][:1]
        sidebar_id = sidebar.get_accessible_id()

        def active():
            nodes = self.get(path, '/v1/observed/placement?root=' + sidebar_id)['nodes']
            return 'active' in nodes[0].get('state', []) if nodes else False

        self.assertFalse(active())
        self.act(sidebar, 'focus')
        deadline = time.monotonic() + 10
        while not active() and time.monotonic() < deadline:
            time.sleep(.1)
        self.assertTrue(active(), self.failure('focus on ' + sidebar_id))

    def test_the_palettes_items_are_read(self):
        self.launch('palette', '--palette')
        Role = self.Atspi.Role
        window, items = self.find(Role.LIST_ITEM, lambda items: len(items) >= 2)
        dump = '\n'.join(tree(window))
        self.assertGreaterEqual(len(items), 2, dump)
        [dialog] = [n for n in preorder(window) if n.get_role() == Role.DIALOG]
        listbox = items[0].get_parent()
        self.assertEqual((listbox.get_role(), listbox.get_parent().get_accessible_id()),
                         (Role.LIST_BOX, dialog.get_accessible_id()), dump)
        self.assertTrue(all(item.get_name() for item in items), dump)
        self.assertTrue(any('/item/command/' in (item.get_accessible_id() or '') for item in items), dump)

    def test_accessibility_off_offers_no_tree(self):
        path, _ = self.launch('off', user='accessibility: "off"\n')
        # Once the endpoint answers, frames have run: an adapter would be on the registry.
        self.get(path, '/v1/observed/semantic')
        self.assertIsNone(self.window(timeout=3), self.failure('a window with accessibility off'))


if __name__ == '__main__':
    unittest.main()
