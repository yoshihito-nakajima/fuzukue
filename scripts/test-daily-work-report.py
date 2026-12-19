"""Exercise the daily CLI with an isolated synthetic database and JSONL only."""
import csv
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("daily-work-report.py")
DAY = "2020-01-02"
START = int(datetime.fromisoformat(DAY + "T00:00:00+09:00").timestamp()) * 1000


def line(kind, time="15:00:00", **payload):
    return json.dumps(dict(type=kind, payload=payload, timestamp=f"2020-01-01T{time}Z"))


class DailyReport(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "private ?#"
        self.root.mkdir()
        self.output = self.root / "report"
        self.path = self.root / "private ?#history.sqlite"
        db = sqlite3.connect(self.path)
        self.db = db
        self.addCleanup(db.close)
        db.executescript("""
            CREATE TABLE turns(thread_id, cursor, started_at_ms, finished, cancel_cursor);
            CREATE TABLE events(thread_id, cursor, body);
            CREATE TABLE worker_jobs(id, thread_id, origin, spec, remote, outcome, cancelled, completed_duration_ms);
            CREATE TABLE worker_messages(job_id, sent);
            CREATE TABLE todo_worker_jobs(job_id, todo_id);
            INSERT INTO worker_messages VALUES ('private-job',1),('private-job',1),('private-job',0);
            INSERT INTO todo_worker_jobs VALUES ('private-job',5), ('private-job',2);
        """)
        db.executemany("INSERT INTO turns VALUES ('private-thread',?,?,1,?)",
                       [(0, START - 1, None), (1, START, 4), (8, START + 86400000, None)])
        spec = dict(role="heavy", model="=private", effort="private", fast=True, instruction="private")
        remote = dict(integration=dict(status="integrated", tests="failed", worker_tests="passed"))
        db.execute("INSERT INTO worker_jobs VALUES ('private-job','private-thread',1,?,?,'failed',0,101)",
                   (json.dumps(spec), json.dumps(remote)))
        events = [
            (1, dict(type="user_message", text="private")),
            (2, dict(type="user_message", steering=dict(turn_cursor=1, confirmed=True))),
            (3, dict(type="worker_status", job_id="private-job", status="queued", model="gpt-6-luna")),
            (4, dict(type="turn_finished", outcome="cancelled")),
            (5, dict(type="worker_status", job_id="private-job", status="failed", model="gpt-6.2-sol")),
            (6, dict(type="progress", worker_report=dict(kind="outcome", job_id="private-job", outcome="succeeded"))),
            (7, dict(type="result_linked", job_id="private-link", status="private")),
            # No event at the next turn's start. Its events still cannot leak into this day.
            (9, dict(type="turn_finished", outcome="completed")),
        ]
        db.executemany("INSERT INTO events VALUES ('private-thread',?,?)", [(i, json.dumps(e)) for i, e in events])
        db.commit()
        for name in ("sessions", "archived_sessions"):
            (self.root / name).mkdir()

    def invoke(self, *args, ok=True):
        result = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT), "--date", DAY, "--db", str(self.path),
                                 "--output", str(self.output), "--codex-home", str(self.root), *args],
                                capture_output=True, text=True)
        self.assertNotIn("private", result.stdout + result.stderr)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        if ok:
            for file in self.output.iterdir():
                self.assertNotIn(b"private", file.read_bytes())
                if os.name == "posix":
                    self.assertEqual(file.stat().st_mode & 0o077, 0)
            return json.loads(result.stdout)

    def rows(self, index):
        with next(self.output.glob(f"{index:02}_*.csv")).open(encoding="utf-8-sig", newline="") as f:
            return list(csv.DictReader(f))

    def test_today_is_private_and_repeated_exports_keep_both_versions(self):
        env = dict(os.environ, HOME=str(self.root), USERPROFILE=str(self.root))
        seen = set()
        for _ in range(2):
            raw = subprocess.check_output(
                [sys.executable, "-I", "-B", str(SCRIPT), "--today", "--db", str(self.path),
                 "--codex-home", str(self.root)], env=env, text=True)
            self.assertNotIn("private", raw)
            folder = json.loads(raw)["directory"]
            self.assertTrue(folder.startswith("~/Fuzukue-Reports/"))
            seen.add(self.root / folder[2:])
        self.assertEqual(len(seen), 2)
        for folder in seen:
            self.assertTrue((folder / "一覧.md").is_file())
            self.assertEqual(len(list(folder.glob("*.csv"))), 5)

    def test_history_outcomes_integrity_and_no_overwrite(self):
        before = self.path.read_bytes()
        counts = self.invoke()
        self.assertEqual(before, self.path.read_bytes())
        self.assertEqual([counts[k] for k in ("receipts", "events", "jobs", "turns", "calls")], [1, 6, 1, 0, 0])
        [receipt], [worker] = self.rows(1), self.rows(3)
        self.assertEqual((receipt["受付状態"], receipt["追送件数"], receipt["停止要求"]), ("cancelled", "1", "1"))
        self.assertEqual(worker["作業ID"], self.rows(2)[2]["作業ID_Wまたは結果ID_R"])
        self.assertEqual([worker[k] for k in ("関連TODO", "終了時モデル", "ジョブ状態", "作業役の報告", "統合状態",
                                              "作業役テスト", "統合テスト", "追送済み", "未送信")],
                         ["#2 #5", "gpt-6.2-sol", "failed", "succeeded", "integrated", "passed", "failed", "2", "1"])
        sums = (self.output / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
        self.invoke(ok=False)
        self.assertEqual(len(sums), 6)
        for entry in sums:
            digest, name = entry.split("  ")
            self.assertEqual(digest, hashlib.sha256((self.output / name).read_bytes()).hexdigest())

    def test_session_overlap_missing_and_partial_usage(self):
        usage = line("token_usage_record", response_id="private-r1", usage=dict(input_tokens=7, output_tokens=3),
                     turn_token_usage=dict(input_tokens=999))
        prefix = [
            line("session_meta", originator="fuzukue-server", id="private-s"),
            line("event_msg", "14:59:59", type="task_started", turn_id="private-before"),
            line("event_msg", type="task_started", turn_id="private-main"),
            line("turn_context", model="gpt-6.3-astra", effort="high"),
            line("response_item", type="message", role="user",
                 content=[dict(text=json.dumps(dict(request_source="user", body="private")))]),
            line("response_item", "15:00:01", type="message", role="assistant", content=[dict(text="private")]),
            line("response_item", "15:00:02", type="function_call"), usage, usage,
        ]
        other = [
            line("token_usage_record", response_id="private-r2", usage=dict(input_tokens=2)),
            line("event_msg", type="task_complete", duration_ms=3000),
            line("session_meta", source=dict(subagent="private"), originator="private"),
            line("event_msg", type="task_started", turn_id="private-child", root_turn_id="private-main"),
            line("turn_context", model="private", effort="private"),
            line("event_msg", type="turn_aborted"),
            line("event_msg", type="task_started", turn_id="private-missing"),
            '{"private":',
        ]
        (self.root / "sessions/private.jsonl").write_text("\n".join(prefix), encoding="utf-8")
        (self.root / "archived_sessions/private.jsonl").write_text("\n".join(prefix + other), encoding="utf-8")
        stats = self.invoke()
        self.assertEqual([stats[k] for k in ("files", "turns", "calls", "invalid")], [2, 3, 2, 1])
        main, child, missing = self.rows(4)
        self.assertEqual([main[k] for k in ("依頼種別", "状態", "初回テキスト_ms", "ツール呼出数", "入力", "出力")],
                         ["ユーザー", "完了", "1000", "1", "9", ""])
        self.assertEqual([child["親系列ID"], child["区分"], child["状態"]], [main["計測ID"], "補助", "中断"])
        self.assertEqual([missing["状態"], missing["使用量レコード数"]], ["終了記録なし", ""])
        self.assertEqual([row["計測ID"] for row in self.rows(5)], [main["計測ID"]] * 2)

    def test_dispatch_uses_structured_first_start_and_corresponding_end(self):
        def call(tool, start, end, server="fuzukue_memory"):
            return line("event_msg", type="item_completed", started_at_ms=START + start, completed_at_ms=START + end,
                        item=dict(type="McpToolCall", server=server, tool=tool, arguments="private", result="private"))

        rows = [
            line("session_meta", originator="fuzukue-server"),
            line("event_msg", type="task_started", turn_id="private-main"),
            line("response_item", type="message", role="user", content=[dict(text='{"request_source":"user"}')]),
            line("response_item", type="custom_tool_call", name="exec", input="private delegate_batch"),
            call("delegate", 5, 20, server="private"), call("other", 10, 11), call("delegate", 100, 50),
            call("delegate", 5000, 5010), call("delegate_batch", 3210, 6250),
        ]
        (self.root / "sessions/private.jsonl").write_text("\n".join(rows), encoding="utf-8")
        self.invoke()
        report = (self.output / "一覧.md").read_text(encoding="utf-8")
        self.assertIn("3,210 ms", report)
        self.assertIn("6,250 ms", report)
        self.assertIn("3.21秒 | 6.25秒", report)
        self.assertNotIn("5.01秒", report)
        self.assertEqual(len(self.rows(4)[0]), 23)

    def test_follow_once_keeps_first_export_and_tracks_only_original(self):
        self.db.execute("UPDATE turns SET finished=0 WHERE cursor=1")
        self.db.execute("DELETE FROM events WHERE cursor=4")
        self.db.commit()
        command = [sys.executable, "-I", "-B", str(SCRIPT), "--date", DAY, "--db", str(self.path),
                   "--output", str(self.output), "--codex-home", str(self.root), "--follow-current", "5"]
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
            first = child.stdout.readline()
            self.assertEqual(json.loads(first)["follow"], "watching")
            self.assertEqual(self.rows(1)[0]["受付状態"], "進行中")
            self.db.execute("UPDATE turns SET finished=1 WHERE cursor=1")
            self.db.execute("INSERT INTO events VALUES ('private-thread',4,?)",
                            (json.dumps(dict(type="turn_finished", outcome="completed")),))
            self.db.execute("INSERT INTO turns VALUES ('private-other',1,?,0,NULL)", (START + 10,))
            self.db.execute("INSERT INTO events VALUES ('private-other',1,?)", (json.dumps(dict(type="user_message")),))
            self.db.commit()
            final, error = child.communicate(timeout=8)
            self.assertEqual(child.returncode, 0, error)
            self.assertNotIn("private", first + final + error)
            self.assertEqual(json.loads(final)["follow"], "finished")
        self.assertEqual(self.rows(1)[0]["受付状態"], "進行中")
        self.output = self.root / "report-final"
        self.assertEqual(self.rows(1)[0]["受付状態"], "completed")
        self.assertEqual(len(self.rows(1)), 2)

    def test_follow_requires_one_unfinished_user_turn_and_a_bounded_timeout(self):
        for value in ("0", "3601"):
            self.invoke("--follow-current", value, ok=False)
        self.assertEqual(self.invoke("--follow-current", "1")["follow"], "no_active")
        self.db.execute("UPDATE turns SET finished=0 WHERE cursor=1")
        self.db.execute("INSERT INTO turns VALUES ('private-other',1,?,0,NULL)", (START + 1,))
        self.db.execute("INSERT INTO events VALUES ('private-other',1,?)", (json.dumps(dict(type="user_message")),))
        self.db.commit()
        self.output = self.root / "ambiguous"
        self.assertEqual(self.invoke("--follow-current", "1")["follow"], "ambiguous")
        self.assertFalse((self.root / "ambiguous-final").exists())

    def test_follow_timeout_keeps_only_initial_snapshot(self):
        self.db.execute("UPDATE turns SET finished=0 WHERE cursor=1")
        self.db.execute("DELETE FROM events WHERE cursor=4")
        self.db.commit()
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--date", DAY, "--db", str(self.path),
             "--output", str(self.output), "--codex-home", str(self.root), "--follow-current", "1"],
            capture_output=True, text=True, check=True, timeout=5)
        self.assertEqual([json.loads(line)["follow"] for line in result.stdout.splitlines()], ["watching", "timeout"])
        self.assertEqual(self.rows(1)[0]["受付状態"], "進行中")
        self.assertFalse((self.root / "report-final").exists())

    def test_errors_leave_no_output_and_do_not_echo_arguments(self):
        self.invoke("--date", "private", ok=False)
        self.path = self.root / "missing-private.sqlite"
        self.invoke(ok=False)
        self.assertFalse(self.path.exists())
        self.assertFalse(self.output.exists())
        self.output.mkdir()
        self.invoke(ok=False)
        self.assertEqual(list(self.output.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
