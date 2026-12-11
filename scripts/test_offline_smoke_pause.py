"""The explicit pause oracle cannot be satisfied by quitting the Demo."""

import json
import unittest

from smoke_offline_demo import check_explicit_pause


def observations(commands):
    rows = []
    for command, result in commands:
        rows.extend(({"kind": "input", "text": command},
                     {"kind": "output", "text": json.dumps(result)}))
    return rows


class ExplicitPause(unittest.TestCase):
    def test_status_and_sequence_must_confirm_pause_before_quit(self):
        running = ("/status", {"paused": False, "open_seq": 17})
        pause = ("/pause", {"status": "paused"})
        paused = ("/status", {"paused": True, "open_seq": 17})
        quit_ = ("/quit", {"status": "closed"})
        check_explicit_pause(observations([running, pause, paused, quit_]))
        for invalid in ([running, ("/look", {}), running, quit_],
                        [running, pause, running, quit_],
                        [running, pause, ("/status", {"paused": True, "open_seq": 18}), quit_],
                        [running, quit_, pause, paused]):
            with self.subTest(commands=invalid), self.assertRaises(RuntimeError):
                check_explicit_pause(observations(invalid))


if __name__ == "__main__":
    unittest.main()
