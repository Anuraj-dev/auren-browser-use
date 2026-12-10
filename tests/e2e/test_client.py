"""The Python client on its own: a fake host on a Unix socket, no browser."""

import json
import os
import shutil
import socket
import tempfile
import threading
import time
import unittest

from harness import abu_client


class Closed(unittest.TestCase):
    def connect(self):
        """A connection to a fake host, and two events: set `hang_up` to end it from there; `left` is set once the
        client has hung up."""
        folder = tempfile.mkdtemp(prefix="abu-client-")
        self.addCleanup(shutil.rmtree, folder, True)
        path = os.path.join(folder, "fake.sock")
        server = socket.socket(socket.AF_UNIX)
        self.addCleanup(server.close)
        server.bind(path)
        server.listen(1)
        hang_up, left = threading.Event(), threading.Event()

        def host():
            conn, _ = server.accept()
            with conn, conn.makefile("rb") as f:
                req = json.loads(f.readline())
                conn.sendall((json.dumps({"id": req["id"], "result": {"protocol": abu_client.PROTOCOL}}) + "\n").encode())
                conn.settimeout(0.05)
                while not hang_up.is_set():
                    try:
                        if not conn.recv(1):
                            left.set()
                            return
                    except TimeoutError:
                        pass

        threading.Thread(target=host, daemon=True).start()
        h = abu_client.Host("fake", "chromium", "Chromium", "Default", "Person 1", "", folder, False, os.getpid(), path)
        c = abu_client.Connection(h, "test")
        self.addCleanup(c.close)
        return c, hang_up, left

    def test_closed_is_true_once_the_host_hangs_up(self):
        c, hang_up, _ = self.connect()
        self.assertIs(c.closed, False)
        with self.assertRaises(AttributeError):
            c.closed = True                                 # read-only

        hang_up.set()
        end = time.monotonic() + 5
        while not c.closed and time.monotonic() < end:
            time.sleep(0.05)
        self.assertIs(c.closed, True)
        with self.assertRaises(abu_client.NotConnected):
            c.call("tabs.list")
        c.close()                                           # after the host left, too

    def test_close_hangs_up(self):
        c, _, left = self.connect()
        c.close()
        c.close()                                           # twice is fine
        self.assertIs(c.closed, True)
        with self.assertRaises(abu_client.NotConnected):
            c.call("tabs.list", timeout=2)
        self.assertTrue(left.wait(5), "the host never saw the client leave")
        self.assertIsNone(c.next_event(timeout=5))          # the reader ended


if __name__ == "__main__":
    unittest.main()
