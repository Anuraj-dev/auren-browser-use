"""M2: connection, identity, tabs and ownership, events."""

import queue
import unittest

from harness import Browser, abu_client


def wait_event(c, name, timeout=10):
    while True:
        e = c.next_event(timeout=timeout)
        if e is None:
            raise AssertionError("connection closed")
        if e["event"] == name:
            return e


class Tabs(unittest.TestCase):
    def test_identity_ownership_events(self):
        with Browser(config='block = ["blocked.test"]\n') as b:
            ident = b.c.hello["identity"]
            self.assertEqual(ident["browser"], "chromium")
            self.assertEqual(ident["profile_dir"], "Default")
            self.assertFalse(ident["default_data_dir"])
            self.assertEqual(b.c.hello["policy"]["block"], ["blocked.test"])

            r = b.c.call("tabs.open", url=b.url("blank.html"))
            tab = r["tab"]
            self.assertFalse(r["focus_may_move"])
            e = wait_event(b.c, "page.loaded")
            self.assertEqual(e["params"]["tab"], tab)
            listed = {t["tab"]: t for t in b.c.call("tabs.list")["tabs"]}
            self.assertEqual(listed[tab]["held"], {"session": "e2e", "how": "opened"})
            user_tab = next(t for t in listed.values() if t["held"] is None)

            other = b.new_connection("other")
            with self.assertRaises(abu_client.AbuError) as cm:
                other.call("tabs.claim", tab=tab)
            self.assertEqual(cm.exception.code, "held_by_other")
            with self.assertRaises(abu_client.AbuError) as cm:
                other.call("tabs.close", tab=tab)
            self.assertEqual(cm.exception.code, "not_held")

            b.c.call("tabs.claim", tab=user_tab["tab"])
            with self.assertRaises(abu_client.AbuError) as cm:
                b.c.call("tabs.close", tab=user_tab["tab"])
            self.assertEqual(cm.exception.code, "not_opened")
            b.c.call("tabs.release", tab=user_tab["tab"])

            with self.assertRaises(abu_client.AbuError) as cm:
                b.c.call("tabs.open", url="https://www.blocked.test/")
            self.assertEqual((cm.exception.code, cm.exception.applied), ("blocked_site", "no"))

            self.assertEqual(b.c.call("tabs.close", tab=tab), {"closed": True})
            wait_event(b.c, "tab.closed")
            with self.assertRaises(queue.Empty):          # events for e2e's tabs don't reach "other"
                while True:
                    e = other.next_event(timeout=0.5)
                    self.assertNotIn(e["event"], ("page.loaded", "tab.closed"))
            other.close()


if __name__ == "__main__":
    unittest.main()
