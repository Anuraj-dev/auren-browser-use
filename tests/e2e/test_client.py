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
    def test_closed_is_true_once_the_host_hangs_up(self):
        folder = tempfile.mkdtemp(prefix="abu-client-")
        self.addCleanup(shutil.rmtree, folder, True)
        path = os.path.join(folder, "fake.sock")
        server = socket.socket(socket.AF_UNIX)
        self.addCleanup(server.close)
        server.bind(path)
        server.listen(1)
        hang_up = threading.Event()

        def host():
            conn, _ = server.accept()
            with conn, conn.makefile("rb") as f:
                req = json.loads(f.readline())
                conn.sendall((json.dumps({"id": req["id"], "result": {"protocol": abu_client.PROTOCOL}}) + "\n").encode())
                hang_up.wait(10)

        threading.Thread(target=host, daemon=True).start()
        h = abu_client.Host("fake", "chromium", "Chromium", "Default", "Person 1", "", folder, False, os.getpid(), path)
        c = abu_client.Connection(h, "test")
        self.addCleanup(c.close)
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


if __name__ == "__main__":
    unittest.main()
