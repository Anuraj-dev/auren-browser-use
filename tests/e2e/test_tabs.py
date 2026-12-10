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
