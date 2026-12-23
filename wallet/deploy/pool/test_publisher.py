import hashlib
import hmac
import json
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path

SCRIPT = Path(__file__).with_name("tensorcash-pool-publisher.py")
spec = spec_from_file_location("publisher", SCRIPT)
m = module_from_spec(spec)
spec.loader.exec_module(m)
A = "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL"
B = "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F"


def address(i):
    body = b"\x1d\x25" + i.to_bytes(20, "big")
    return m._base58_encode(body + hashlib.sha256(hashlib.sha256(body).digest()).digest()[:4])


def line(worker, n, ts=100):
    return m.canonical_json({"type": "share", "ts": ts, "worker": worker, "share_diff": str(n)}) + b"\n"


class PublisherTests(unittest.TestCase):
    def test_public_address_and_worker_grammar(self):
        for addr in [A, B]:
            self.assertEqual(m.parse_event(line(addr, 2))[1], addr)
            self.assertEqual(m.parse_event(line(addr + ".ok_1-Rig", 2))[1], addr)
        for worker in [A[:-1] + "M", A + ".", A + ".a.b", A + ".- hello", "nickname", "t1not-valid"]:
            with self.subTest(worker=worker), self.assertRaises(ValueError):
                m.parse_event(line(worker, 1))

    def test_incremental_partial_append_rotation_truncation(self):
        with tempfile.TemporaryDirectory() as folder:
            ledger = Path(folder) / "ledger.jsonl"
            one, two = line(A + ".rig1", 5), line(A + ".rig2", 7, 130)
            ledger.write_bytes(one + two[:12])
            first = m.read_incremental(ledger, None, 200, 100, 1000)
            self.assertEqual((first["offset"], first["accounts"][A]["shares"]), (len(one), 1))
            with ledger.open("ab") as f:
                f.write(two[12:])
            snap = m.read_incremental(ledger, json.loads(m.canonical_json(first)), 200, 100, 1000)
            self.assertEqual(snap["accounts"][A]["work"], 12)
            self.assertEqual(len(snap["accounts"][A]["rigs"]), 2)
            steady = m.read_incremental(ledger, snap, 1030, 100, 1000)
            self.assertEqual(steady["accounts"][A]["work"], 12)
            self.assertEqual(steady["accounts"][A]["buckets"], {})
            ledger.rename(ledger.with_suffix(".old"))
            ledger.write_bytes(line(B, 42))
            rotated = m.read_incremental(ledger, steady, 1031, 100, 1000)
            self.assertEqual(list(rotated["accounts"]), [B])
            self.assertEqual(rotated["accounts"][B]["work"], 42)
            ledger.write_bytes(b"")
            self.assertEqual(m.read_incremental(ledger, rotated, 1032, 100, 1000)["accounts"], {})

    def test_exact_window_exclusions_threshold_and_speed(self):
        with tempfile.TemporaryDirectory() as folder:
            ledger = Path(folder) / "ledger.jsonl"
            team, whale, dust, border = A, B, address(1), address(2)
            ledger.write_bytes(b"".join((line(team, 12345), line(whale, 5996), line(dust, 1), line(border, 3, 200),
                                         line(whale, 77, 99), line(whale, 77, 201))))
            state = m.read_incremental(ledger, None, 250, 100, 200)
            track = m.build_snapshot(state["accounts"], {}, {team}, 250, 100, 200)[0]["track_a"]
            self.assertEqual(track["total_non_team_work"], "6000")
            self.assertEqual((track["excluded_addresses_count"], track["excluded_work"]), (1, "12345"))
            self.assertEqual([r["address"] for r in track["rows"]], [whale, border])
            self.assertEqual(track["rows"][0]["est_nonces_per_s_15m"], 5996 / 900)
            self.assertEqual(track["rows"][0]["last_share_ts"], 100)

    def test_three_addresses_leave_budget(self):
        alloc, used = m.allocate({A: 7, B: 65, address(7): 1024})
        self.assertEqual(set(alloc.values()), {m.CAP_ZAT})
        self.assertEqual(used, 3975 * 100_000_000)
        self.assertEqual(m.POOL_ZAT - used, 9275 * 100_000_000)

    def test_whale_cap_redistributes_to_other_14(self):
        works = {address(i): 10_000 for i in range(14)} | {A: 1_000_000}
        alloc, used = m.allocate(works)
        self.assertEqual(used, m.POOL_ZAT)
        self.assertEqual(alloc.pop(A), m.CAP_ZAT)
        self.assertEqual({*alloc.values()}, {85_178_571_428, 85_178_571_429})

    def test_25_equal_get_530_tnc(self):
        alloc, used = m.allocate({address(i): 1234 for i in range(25)})
        self.assertEqual(used, m.POOL_ZAT)
        self.assertEqual(set(alloc.values()), {530 * 100_000_000})

    def test_snapshot_digest_and_signature_are_deterministic(self):
        rows = [m.parse_event(line(a, n)) for a, n in [(A, 8), (B, 25), (address(7), 10)]]
        def snapshot(events):
            accounts = {}
            for event in events:
                m._aggregate(accounts, event, 200, 0, 200)
            return m.build_snapshot(accounts, {}, set(), 200, 0, 200)
        snap, rows_for_hash = snapshot(rows)
        self.assertEqual((snap, rows_for_hash), snapshot(reversed(rows)))
        digest = hashlib.sha256(m.canonical_json(rows_for_hash)).hexdigest()
        self.assertEqual(snap["track_a"]["snapshot_sha256"], digest)
        self.assertEqual(snap["track_a"]["allocated_tnc_zat"], 397_500_000_000)
        body, signature = m.signed_body(snap, b"fixture")
        self.assertEqual(hmac.new(b"fixture", body, hashlib.sha256).hexdigest(), signature)
        self.assertEqual(json.loads(body), snap)

    def test_wire_clipping_keeps_metadata(self):
        accounts = {}
        for i in range(600):
            m._aggregate(accounts, m.parse_event(line(address(i), 10**34)), 200, 0, 200)
        snap, rows = m.build_snapshot(accounts, {}, set(), 200, 0, 200)
        budget = 64 * 1024
        with patch.object(m, "MAX_BODY", budget):
            body, _ = m.signed_body(snap, b"fixture")
        wire = json.loads(body)["track_a"]
        self.assertLessEqual(len(body), budget)
        self.assertLess(len(wire["rows"]), 500)
        self.assertEqual(wire["rows"], snap["track_a"]["rows"][:len(wire["rows"])])
        self.assertEqual(wire["qualified_count"], len(rows))
        self.assertEqual(wire["snapshot_sha256"], snap["track_a"]["snapshot_sha256"])

    def test_dump_is_offline_full_and_validates_complete_ledger(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            ledger, excluded, dest = [root / x for x in ("ledger", "excluded", "snapshot")]
            excluded.write_text("[]")
            ledger.write_bytes(b"".join(line(address(i), 1) for i in range(501)))
            args = [sys.executable, str(SCRIPT), "--ledger", str(ledger), "--excluded-file", str(excluded),
                    "--hmac-file", str(root / "nonexistent"), "--state", str(root / "nonexistent-state"),
                    "--window-start-utc", "0", "--window-end-utc", "200", "--dump-snapshot", str(dest)]
            subprocess.run(args, check=True, capture_output=True)
            dump = json.loads(dest.read_bytes())
            self.assertEqual(len(dump["rows"]), 501)
            self.assertEqual(hashlib.sha256(m.canonical_json(dump["rows"])).hexdigest(), dump["snapshot_sha256"])
            with ledger.open("ab") as f:
                f.write(b"{")
            self.assertNotEqual(subprocess.run(args, capture_output=True).returncode, 0)
            self.assertFalse((root / "nonexistent-state").exists())


if __name__ == "__main__":
    unittest.main()
