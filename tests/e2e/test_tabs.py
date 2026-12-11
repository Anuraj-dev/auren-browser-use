"""M2: connection, identity, tabs and ownership, events."""

import queue
import subprocess
import time
import unittest

from harness import CHROMIUM, Browser, abu_client
from test_page import ref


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
            # CI runs Chrome for Testing under the name `chromium`: abu says which browser it really is
            version = subprocess.run([CHROMIUM, "--version"], capture_output=True, text=True).stdout
            self.assertEqual(ident["browser"], "chrome" if "Chrome for Testing" in version else "chromium")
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

    def test_user_page_opened_tab_is_never_closed(self):
        # The user's own page opens a tab while a session works in it: the session may work in the new tab too,
        # but abu never closes a tab the user's page opened. It can only let go of it.
        with Browser() as b:
            held = lambda: {t["tab"]: t["held"] for t in b.c.call("tabs.list")["tabs"]}
            user = next(t for t, h in held().items() if h is None)
            b.c.call("tabs.claim", tab=user)
            b.c.call("page.navigate", tab=user, url=b.url("newtab.html"))
            snap = b.c.call("page.snapshot", tab=user)["snapshot"]
            b.c.call("input.click", tab=user, ref=ref(snap, "link", "New tab"))
            e = wait_event(b.c, "tab.opened")["params"]
            child = e["tab"]
            self.assertEqual(e["opener"], user)
            self.assertEqual(held()[child], {"session": "e2e", "how": "claimed"})
            self.assertIn("Nothing here.", b.c.call("page.snapshot", tab=child)["snapshot"])      # usable
            with self.assertRaises(abu_client.AbuError) as cm:
                b.c.call("tabs.close", tab=child)
            self.assertEqual((cm.exception.code, cm.exception.applied), ("not_opened", "no"))
            self.assertIn(child, held())                                                           # still there
            b.c.call("tabs.release", tab=child)
            self.assertIsNone(held()[child])                                                       # the user's, still open

            # The other way round: a tab abu opens itself stays closable.
            mine = b.c.call("tabs.open", url=b.url("blank.html"))["tab"]
            self.assertEqual(held()[mine], {"session": "e2e", "how": "opened"})
            self.assertEqual(b.c.call("tabs.close", tab=mine), {"closed": True})

    def test_close_of_a_page_asking_to_confirm_leaving(self):
        # A page that armed "Leave site?" after the user used it can't be closed until someone answers: tabs.close
        # says so (dialog_open) within seconds, instead of waiting for that answer. The tab stays held until it's gone.
        with Browser() as b:
            held = lambda: {t["tab"]: t["held"] for t in b.c.call("tabs.list")["tabs"]}
            tab = b.c.call("tabs.open", url=b.url("leave.html"))["tab"]
            snap = b.c.call("page.snapshot", tab=tab)["snapshot"]
            b.c.call("input.click", tab=tab, ref=ref(snap, "button", "Arm leave warning"))

            start = time.monotonic()
            with self.assertRaises(abu_client.AbuError) as cm:
                b.c.call("tabs.close", tab=tab, timeout=20)         # it used to block until the dialog was answered
            self.assertEqual((cm.exception.code, cm.exception.applied), ("dialog_open", "unknown"))
            self.assertLess(time.monotonic() - start, 10)
            d = wait_event(b.c, "dialog.opened")["params"]
            self.assertEqual((d["tab"], d["type"]), (tab, "beforeunload"))
            self.assertEqual(held()[tab], {"session": "e2e", "how": "opened"})      # still ours, still open

            # Closing again must not get past the dialog (Chrome would leave without asking): only an answer does.
            start = time.monotonic()
            with self.assertRaises(abu_client.AbuError) as cm:
                b.c.call("tabs.close", tab=tab, timeout=10)
            self.assertEqual((cm.exception.code, cm.exception.applied), ("dialog_open", "no"))
            self.assertLess(time.monotonic() - start, 5)
            self.assertEqual(held()[tab], {"session": "e2e", "how": "opened"})

            b.c.call("dialog.answer", tab=tab, dialog=d["dialog"], accept=True)    # leave
            self.assertEqual(wait_event(b.c, "tab.closed")["params"]["tab"], tab)
            self.assertNotIn(tab, held())
            self.assertEqual(b.c.call("status")["sessions"], {})                    # no hold left behind

            plain = b.c.call("tabs.open", url=b.url("blank.html"))["tab"]           # a normal close is as before
            self.assertEqual(b.c.call("tabs.close", tab=plain), {"closed": True})
            asking = b.c.call("tabs.open", url=b.url("click.html"))["tab"]          # so is one with an alert or confirm up
            snap = b.c.call("page.snapshot", tab=asking)["snapshot"]
            b.c.call("input.click", tab=asking, ref=ref(snap, "button", "Ask"))
            wait_event(b.c, "dialog.opened")
            self.assertEqual(b.c.call("tabs.close", tab=asking), {"closed": True})


class TwoAgents(unittest.TestCase):
    def test_agents_are_apart_and_let_go_when_they_exit(self):
        import json, subprocess, time
        from harness import ABU
        with Browser() as b:
            def agent(name):
                p = subprocess.Popen([str(ABU), "mcp"], env=b.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True)
                n = iter(range(1, 1000))
                def ask(method, params):
                    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": next(n), "method": method, "params": params}) + "\n")
                    p.stdin.flush()
                    return json.loads(p.stdout.readline())
                ask("initialize", {"protocolVersion": "2025-06-18", "clientInfo": {"name": name}})
                tool = lambda t, **a: ask("tools/call", {"name": t, "arguments": a})["result"]
                return p, tool

            def held():
                return {t["tab"]: (t["held"] or {}).get("session") for t in b.c.call("tabs.list")["tabs"]}

            pa, a = agent("Claude Code")
            pb, bb = agent("codex")
            try:
                a("open", url=b.url("blank.html"))
                bb("open", url=b.url("blank.html"))
                sessions = {s for s in held().values() if s}
                sa = next(s for s in sessions if s.startswith("claude-code-"))
                sb = next(s for s in sessions if s.startswith("codex-"))
                ta = next(t for t, s in held().items() if s == sa)
                tb = next(t for t, s in held().items() if s == sb)

                # Each acts only in its own tab.
                self.assertFalse(bb("snapshot", tab=tb).get("isError"))
                r = a("snapshot", tab=tb)
                self.assertTrue(r["isError"])
                self.assertIn("not_held", r["content"][0]["text"])
                self.assertFalse(a("snapshot", tab=ta).get("isError"))
                # One agent's end_turn leaves the other's tab attached.
                a("end_turn")
                attached = b.c.call("status")["attached"]
                self.assertIn(tb, attached)
                self.assertNotIn(ta, attached)

                # Agent A exits: after the grace its tab is the user's (still open), B keeps its own.
                a("snapshot", tab=ta)
                pa.stdin.close()
                pa.wait(timeout=10)
                time.sleep(7)
                h = held()
                self.assertIn(ta, h)
                self.assertIsNone(h[ta])
                self.assertEqual(h[tb], sb)
                self.assertNotIn(ta, b.c.call("status")["attached"])
                self.assertFalse(bb("snapshot", tab=tb).get("isError"))
            finally:
                for p in (pa, pb):
                    if p.poll() is None:
                        p.stdin.close()
                        p.wait(timeout=10)
                    p.stdout.close()


if __name__ == "__main__":
    unittest.main()
