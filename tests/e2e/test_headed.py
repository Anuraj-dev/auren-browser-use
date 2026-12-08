"""M3, headed: a tab in an --app window (like an Omarchy web app) is found, claimed, typed into and clicked."""

import time
import unittest

from harness import Browser
from test_page import ref


class AppWindow(unittest.TestCase):
    def test_app_window(self):
        with Browser(headed=True) as b:
            url = b.url("form.html")
            b.app_window(url)
            tab, end = None, time.monotonic() + 15
            while tab is None and time.monotonic() < end:
                tab = next((t["tab"] for t in b.c.call("tabs.list")["tabs"] if t["window_type"] == "app" and t["url"] == url), None)
                time.sleep(0.2)
            self.assertIsNotNone(tab, "the app window's tab never showed up")
            b.c.call("tabs.claim", tab=tab)
            text = b.c.call("page.snapshot", tab=tab)["snapshot"]
            r = b.c.call("input.type", tab=tab, ref=ref(text, "textbox", "Message"), text="hi from abu")
            self.assertEqual(r["check"], "ok")
            o = b.c.call("input.click", tab=tab, ref=ref(text, "button", "Send"))["observation"]
            self.assertIn('"Sent: hi from abu"', o["text"])
            b.c.call("tabs.release", tab=tab)


if __name__ == "__main__":
    unittest.main()
