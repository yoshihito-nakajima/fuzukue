#!/usr/bin/env python3
"""指定した日本時間の1日に始まった作業を、新しい非公開ディレクトリに集計する。"""
import argparse
from bisect import bisect_right
from collections import Counter, defaultdict
from contextlib import closing
import csv
import ctypes
from datetime import date, datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import runpy
import sqlite3
from statistics import median
import sys
from tempfile import TemporaryDirectory
import time


# Share the local turn report's parsing, model allowlist and first-response timing.
codex = runpy.run_path(str(Path(__file__).resolve().with_name("codex-turn-report.py")))
object_json = codex["object_json"]
JST = timezone(timedelta(hours=9))
TOKEN_KEYS = ("input_tokens", "cached_input_tokens", "cache_write_input_tokens",
              "output_tokens", "reasoning_output_tokens", "total_tokens")
TOKENS = "入力,キャッシュ済み入力,キャッシュ書込み,出力,推論出力,合計"
TABLES = (
    ("01_受付.csv", "受付ID,開始時刻_JST,種別,受付状態,停止要求,追送件数,スレッド内順序"),
    ("02_追送と状態遷移.csv", "受付ID,スレッド内順序,種別,追送確認済み,作業ID_Wまたは結果ID_R,状態"),
    ("03_作業役.csv", "作業ID,受付ID,関連TODO,役割,指定モデル,終了時モデル,指定推論強度,指定Fast,"
     "所要時間_ms,ジョブ状態,作業役の報告,統合状態,作業役テスト,統合テスト,取消要求,追送済み,未送信"),
    ("04_ターン別計測.csv", "計測ID,親系列ID,開始時刻_JST,終了時刻_JST,記録元,区分,依頼種別,状態,モデル,"
     f"推論強度,初回トークン_ms,初回テキスト_ms,初回ツール_ms,完了時間_ms,ツール呼出数,使用量レコード数,{TOKENS},セッションID"),
    ("05_呼び出し別消費量.csv", f"計測ID,ターン内順序,記録時刻_JST,モデル,{TOKENS}"),
)
REQUESTS = {"user": "ユーザー", "worker_event": "作業通知", "scheduled": "定期実行", "external": "外部"}
EVENTS = {"user_message": "ユーザー", "worker_event": "作業通知", "worker_status": "worker_status",
          "turn_finished": "turn_finished", "worker_prompt": "worker_prompt",
          "approval_decided": "approval_decided", "result_linked": "result_linked"}
TERMINAL = ("completed", "failed", "cancelled", "interrupted", "denied")
STATES = TERMINAL + ("running", "queued", "waiting_dependency", "dependency_held", "overlap_warning",
                     "needs_approval", "needs_answer", "integration_preflight", "integration_stopped",
                     "integration_integrated")
REPORTS = ("succeeded", "no_change", "failed", "blocked", "cancelled", "unreported")
INTEGRATION = ("integrated", "stopped", "pending", "not_started", "not_applicable", "waiting", "running")
TESTS = ("passed", "failed", "not_configured", "unverified", "not_run", "running")
ORIGINS = {"fuzukue-server": "Fuzukue", "toryo": "Toryo", "codex_vscode": "Codex"}
TOOLS = ("function_call", "custom_tool_call", "web_search_call", "local_shell_call")


def string(value):
    return value if isinstance(value, str) else ""


def number(value):
    return value if codex["number"](value) else None


def flag(value):
    return int(value) if value in (0, 1) else None


def label(value, allowed):
    return value if value in allowed else "" if value is None else "unknown"


def model(value):
    if value == "codex-auto-review" or codex["MODEL"].fullmatch(string(value)):
        return value
    return "" if value is None else "unknown"


def alias(prefix, value):
    if not string(value):
        return ""
    return prefix + hashlib.sha256(value.encode("utf-8", "surrogatepass")).hexdigest()[:14]


def iso(ms):
    if ms is None:
        return ""
    return datetime.fromtimestamp(ms / 1000, JST).isoformat(timespec="milliseconds")


def read_history(db, start, end):
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA query_only=ON")
    db.execute("PRAGMA trusted_schema=OFF")
    db.execute("BEGIN")
    turns = list(db.execute("""
        SELECT thread_id, cursor, started_at_ms, finished, cancel_cursor
        FROM turns WHERE started_at_ms>=? AND started_at_ms<? ORDER BY started_at_ms, cursor, thread_id
    """, (start, end)))
    keys = {(t["thread_id"], t["cursor"]): f"F{i:03}" for i, t in enumerate(turns, 1)}
    jobs = {}
    for row in db.execute("""
        SELECT w.id, w.thread_id, w.origin, w.spec, w.remote, w.outcome, w.cancelled, w.completed_duration_ms,
               (SELECT count(*) FROM worker_messages WHERE job_id=w.id AND sent=1) sent,
               (SELECT count(*) FROM worker_messages WHERE job_id=w.id AND sent=0) unsent
        FROM worker_jobs w JOIN turns t ON w.thread_id=t.thread_id AND w.origin=t.cursor
        WHERE t.started_at_ms>=? AND t.started_at_ms<? ORDER BY t.started_at_ms, t.cursor, w.id
    """, (start, end)):
        jobs[row["id"]] = dict(row)

    kinds, outcomes, history, follow = {}, {}, [], Counter()
    for thread in dict.fromkeys(t["thread_id"] for t in turns):
        # Keep the next day's boundaries too. Worker reports can arrive after the
        # originating turn, but unrelated later events must not attach to it.
        cursors = [r[0] for r in db.execute("SELECT cursor FROM turns WHERE thread_id=? ORDER BY cursor", (thread,))]
        first = min(c for th, c in keys if th == thread)
        for cursor, raw in db.execute("""
            SELECT cursor, body FROM events WHERE thread_id=? AND cursor>=? ORDER BY cursor
        """, (thread, first)):
            event = object_json(raw)
            kind = string(event.get("type"))
            report = event.get("worker_report")
            if kind == "progress" and isinstance(report, dict) and report.get("kind") == "outcome":
                job = jobs.get(string(report.get("job_id")))
                if job and job["thread_id"] == thread and cursor >= job["origin"]:
                    job["report"] = label(report.get("outcome"), REPORTS)
            if kind not in EVENTS:
                continue
            job_id = string(event.get("job_id"))
            job = jobs.get(job_id)
            if (kind == "worker_status" and job and job["thread_id"] == thread and cursor >= job["origin"]
                    and job["outcome"] and event.get("status") == job["outcome"]):
                job["model"] = model(event.get("model"))
            steer = event.get("steering")
            steer = steer if isinstance(steer, dict) else {}
            parent = steer.get("turn_cursor")
            owner = cursors[bisect_right(cursors, cursor) - 1]
            key = keys.get((thread, owner if parent is None else number(parent)))
            if not key:
                continue
            if parent is not None:
                follow[key] += 1
            elif cursor == owner:
                kinds[key] = EVENTS[kind]
            if kind == "turn_finished":
                outcomes[key] = label(event.get("outcome"), TERMINAL)
            history.append((key, number(cursor), "追送" if parent is not None else EVENTS[kind],
                            flag(steer.get("confirmed")), alias("R" if kind == "result_linked" else "W", job_id),
                            label(event.get("status"), STATES)))

    receipts = []
    for t in turns:
        key = keys[t["thread_id"], t["cursor"]]
        status = outcomes.get(key) or ("終了情報なし" if t["finished"] else "進行中")
        receipts.append((key, iso(t["started_at_ms"]), kinds.get(key, "不明"), status,
                         int(t["cancel_cursor"] is not None), follow[key], number(t["cursor"])))
    workers = []
    for job in jobs.values():
        spec = object_json(job["spec"])
        integration = object_json(job["remote"]).get("integration")
        integration = integration if isinstance(integration, dict) else {}
        todos = db.execute("SELECT todo_id FROM todo_worker_jobs WHERE job_id=? ORDER BY todo_id", (job["id"],))
        workers.append((
            alias("W", job["id"]), keys[job["thread_id"], job["origin"]],
            " ".join(f"#{n}" for n, in todos if number(n) is not None), label(spec.get("role"), ("light", "heavy", "bulk")),
            model(spec.get("model")), job.get("model"), label(spec.get("effort"), codex["EFFORTS"]),
            flag(spec.get("fast")), number(job["completed_duration_ms"]), label(job["outcome"], TERMINAL),
            job.get("report"), label(integration.get("status"), INTEGRATION), label(integration.get("worker_tests"), TESTS),
            label(integration.get("tests"), TESTS), flag(job["cancelled"]), job["sent"], job["unsent"],
        ))
    return receipts, history, workers


def request_kind(payload):
    parts = payload.get("content")
    if payload.get("role") == "user" and isinstance(parts, list):
        for part in parts:
            if isinstance(part, dict):
                source = string(object_json(part.get("text")).get("request_source"))
                if source in REQUESTS:
                    return REQUESTS[source]
    return ""


def session_turns(lines, start, end, stats):
    origin, level, session = "不明", "親", ""
    turn = None
    for index, line in enumerate(lines):
        row = object_json(line)
        kind, payload = row.get("type"), row.get("payload")
        if not isinstance(payload, dict):
            stats["invalid"] += 1
            continue
        event = payload.get("type") if kind == "event_msg" else None
        if kind == "session_meta":
            origin = ORIGINS.get(string(payload.get("originator")), "その他")
            level = "補助" if isinstance(payload.get("source"), dict) else "親"
            session = alias("S", payload.get("id") or payload.get("session_id"))
        elif event == "task_started":
            if turn:
                yield turn
            turn = None
            when = codex["timestamp_ms"](row.get("timestamp"))
            if when is None:
                stats["invalid"] += 1
                continue
            if not start <= when < end:
                continue
            raw_id = string(payload.get("turn_id"))
            key = alias("T", raw_id or f"missing:{stats['files']}:{index}")
            turn = dict(key=key, root=alias("T", payload.get("root_turn_id")) or key, start=when, session=session,
                        source=origin, level=level, kind="", status="終了記録なし", model="", effort="", tools=0, calls={})
        elif turn and (not raw_id or payload.get("turn_id", raw_id) == raw_id):
            if kind == "turn_context":
                turn.update(model=model(payload.get("model")), effort=label(payload.get("effort"), codex["EFFORTS"]))
            elif kind == "response_item":
                codex["response"](turn, payload, row.get("timestamp"))
                turn["tools"] += int(payload.get("type") in TOOLS)
                if origin == "Fuzukue" and not turn["kind"]:
                    turn["kind"] = request_kind(payload)
            elif event == "item_completed" and origin == "Fuzukue" and level == "親":
                # Concurrent calls can complete out of order. Keep the start
                # and finish of the same earliest invocation, even on failure.
                item = payload.get("item")
                if (isinstance(item, dict) and item.get("type") == "McpToolCall"
                        and item.get("server") == "fuzukue_memory" and item.get("tool") in ("delegate", "delegate_batch")):
                    began = number(payload.get("started_at_ms"))
                    ended = number(payload.get("completed_at_ms"))
                    if (began is not None and ended is not None and turn["start"] <= began <= ended
                            and ("dispatch" not in turn or began < turn["dispatch"][0])):
                        turn["dispatch"] = (began, ended)
            elif kind == "token_usage_record":
                # Never add turn_token_usage or thread_token_usage; both are cumulative.
                call = string(payload.get("response_id")) or index
                usage = payload.get("usage")
                usage = usage if isinstance(usage, dict) else {}
                turn["calls"].setdefault(call, (
                    iso(codex["timestamp_ms"](row.get("timestamp"))),
                    model(payload.get("model")) or turn["model"], *(number(usage.get(k)) for k in TOKEN_KEYS),
                ))
            elif event in ("task_complete", "turn_aborted"):
                turn.update(end=codex["timestamp_ms"](row.get("timestamp")),
                            status="完了" if event == "task_complete" else "中断",
                            duration=number(payload.get("duration_ms")), ttft=number(payload.get("time_to_first_token_ms")))
                yield turn
                turn = None
    if turn:
        yield turn


def read_sessions(home, start, end, stats):
    turns = {}
    for storage in ("sessions", "archived_sessions"):
        for path in sorted((home / storage).rglob("*.jsonl")):
            if path.is_symlink() or not path.is_file() or path.stat().st_mtime < start / 1000:
                continue
            stats["files"] += 1
            with path.open("rb") as lines:
                for turn in session_turns(lines, start, end, stats):
                    # Forks and archived copies may replay a prefix. Count tools
                    # once and prefer the copy that recorded the end event.
                    old = turns.get(turn["key"])
                    if old:
                        if ("end" in old, len(old["calls"])) >= ("end" in turn, len(turn["calls"])):
                            continue
                    turns[turn["key"]] = turn
    timing, calls = [], []
    for t in sorted(turns.values(), key=lambda item: item["start"]):
        if "dispatch" in t and t["kind"] == "ユーザー":
            stats["dispatch"][t["key"]] = tuple(ms - t["start"] for ms in t["dispatch"])
        usage = list(t["calls"].values())
        for seq, call in enumerate(usage, 1):
            calls.append((t["key"], seq, *call))
        totals = [sum(col) if None not in col else None for col in zip(*(u[2:] for u in usage))]
        timing.append((t["key"], t["root"], iso(t["start"]), iso(t.get("end")), t["source"], t["level"],
                       t["kind"], t["status"], t["model"], t["effort"], t.get("ttft"), t.get("text_ms"),
                       t.get("tool_ms"), t.get("duration"), t["tools"], len(usage) or None,
                       *(totals or [None] * len(TOKEN_KEYS)), t["session"]))
    return timing, sorted(calls, key=lambda c: c[2])


def summary(day, tables, stats):
    def fmt(n):
        return f"{n:,}" if n is not None else "—"

    def seconds(ms):
        return f"{ms / 1000:.2f}秒" if ms is not None else "—"

    lines = [
        f"# {day.isoformat()}　作業記録の全件明細", "",
        f"日本時間 {stats['stamp']} に集計開始。当日に開始した受付と計測ターンが対象。中断・失敗・終了記録のない作業も含む。",
        "", "## 明細", "", "| ファイル | 行数 |", "|---|---:|",
    ]
    for (name, _), rows in zip(TABLES, tables):
        lines.append(f"| [{name}]({name}) | {len(rows):,} |")
    lines.extend([
        "", f"追送は{sum(row[5] for row in tables[0]):,}件。受付IDで01〜03、作業ID（W）で02と03、計測IDで04と05を照合できる。"
        "Rは別系統の結果リンク。作業役の報告・ジョブ状態・テスト・統合状態は個別に記録した。",
        "", "受付、作業役、計測ターン、呼び出しは単位が異なる。受付と計測ログは時刻だけで紐づけていない。",
        "", "## 計測の内訳", "", "| 記録元 | 区分 | 依頼種別 | 完了 | 中断 | 終了記録なし |", "|---|---|---|---:|---:|---:|",
    ])
    groups = defaultdict(Counter)
    for row in tables[3]:
        groups[row[4:7]][row[7]] += 1
    for (origin, level, kind), counts in sorted(groups.items()):
        lines.append(f"| {origin} | {level} | {kind or '—'} | {counts['完了']} | {counts['中断']} | {counts['終了記録なし']} |")
    dispatch = stats["dispatch"]
    starts = [start for start, _ in dispatch.values()]
    ends = [end for _, end in dispatch.values()]
    lines.extend([
        "", "## Fuzukue で本人が依頼したターン", "",
        f"最初の委任ツール呼び出しを記録した{len(dispatch)}件。ターン開始から呼び出し開始までの中央値は"
        f"{fmt(median(starts)) + ' ms' if starts else '—'}、同じ呼び出しが終了するまでは"
        f"{fmt(median(ends)) + ' ms' if ends else '—'}。"
        "委任は delegate・delegate_batch の終了イベントで計測。失敗も含み、作業役の実行開始は未計測。", "",
        "| 開始（JST） | モデル | 強度 | 初回テキスト | 初回委任の開始 | 初回委任の終了 | 完了まで | 入力 | キャッシュ済み | 出力 | 呼出 |",
        "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ])
    for row in tables[3]:
        if row[4:7] == ("Fuzukue", "親", "ユーザー"):
            duration = seconds(row[13]) if row[7] == "完了" else row[7]
            start, end = dispatch.get(row[0], (None, None))
            lines.append(f"| {row[2][11:19]} | {row[8]} | {row[9]} | {seconds(row[11])} | "
                         f"{seconds(start)} | {seconds(end)} | {duration} | "
                         f"{fmt(row[16])} | {fmt(row[17])} | {fmt(row[19])} | {fmt(row[15])} |")
    lines.extend([
        "", "## 範囲と読み方", "",
        f"受付DBは読み取り専用。Codex の通常・アーカイブ保管先で対象日以降に更新された{stats['files']:,}ファイルを走査。"
        f"解析できない行は{stats['invalid']:,}件。ターンIDと呼び出しIDで重複を除いた。",
        "", "空欄・横線は未取得または対象外。中断・進行中の値は記録分のみ。初回テキストはログ上の時刻。"
        "キャッシュ済み入力は入力の内数、推論出力は出力の内数。指定Fastは依頼時の設定。",
        "", "手元での比較用。会話本文・認証情報・絶対パス・元のセッションIDは収録していない。",
    ])
    return "\n".join(lines) + "\n"


def publish(staging, dest):
    # POSIX rename() can silently replace an empty directory created by a
    # concurrent writer. Use the platform's atomic no-replace operation.
    if os.name == "nt":
        os.rename(staging, dest)
        return
    libc = ctypes.CDLL(None, use_errno=True)
    src, dst = os.fsencode(staging), os.fsencode(dest)
    if sys.platform == "darwin":
        result = libc.renamex_np(src, dst, 4)  # RENAME_EXCL
    elif sys.platform.startswith("linux") and hasattr(libc, "renameat2"):
        result = libc.renameat2(-100, src, -100, dst, 1)  # AT_FDCWD, RENAME_NOREPLACE
    else:
        raise OSError("atomic rename unavailable")
    if result:
        raise OSError(ctypes.get_errno(), "publish failed")


def active_turns(db, start, end):
    # Bind the optional follow-up to this snapshot, never to a later request.
    return [tuple(row) for row in db.execute("""
        SELECT t.thread_id, t.cursor, t.started_at_ms
        FROM turns t JOIN events e ON t.thread_id=e.thread_id AND t.cursor=e.cursor
        WHERE t.finished=0 AND t.started_at_ms>=? AND t.started_at_ms<?
          AND CASE WHEN json_valid(e.body) THEN json_extract(e.body, '$.type')='user_message' END
        LIMIT 2
    """, (start, end))]


def wait_for_turn(db_path, target, seconds):
    deadline = time.monotonic() + seconds
    with closing(sqlite3.connect(db_path.resolve().as_uri() + "?mode=ro", uri=True, timeout=0.5)) as db:
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA trusted_schema=OFF")
        while True:
            row = db.execute("""
                SELECT finished FROM turns WHERE thread_id=? AND cursor=? AND started_at_ms=?
            """, target).fetchone()
            if row is None:
                return "gone"
            if row[0] == 1:
                return "finished"
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return "timeout"
            time.sleep(min(1, remaining))


def export(day, output, db_path, codex_home, follow=False):
    if os.path.lexists(output):
        raise FileExistsError
    start = int(datetime.combine(day, datetime.min.time(), JST).timestamp()) * 1000
    end = start + 86400000
    stats = dict(files=0, invalid=0, dispatch={}, stamp=datetime.now(JST).strftime("%Y-%m-%d %H:%M:%S"))
    with closing(sqlite3.connect(db_path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        history = read_history(db, start, end)
        active = active_turns(db, start, end) if follow else []
    tables = (*history, *read_sessions(codex_home, start, end, stats))
    output.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=".daily-work-", dir=output.parent) as temp:
        stage = Path(temp)
        for (name, header), rows in zip(TABLES, tables):
            with (stage / name).open("x", encoding="utf-8-sig", newline="") as file:
                writer = csv.writer(file)
                writer.writerow(header.split(","))
                writer.writerows(rows)
        (stage / "一覧.md").write_text(summary(day, tables, stats), encoding="utf-8")
        sums = "".join(f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in sorted(stage.iterdir()))
        (stage / "SHA256SUMS").write_text(sums, encoding="utf-8")
        publish(stage, output)
    counts = dict(zip(("receipts", "events", "jobs", "turns", "calls"), map(len, tables)),
                  files=stats["files"], invalid=stats["invalid"])
    if follow:
        counts["follow"] = ("no_active", "watching", "ambiguous")[len(active)]
    return counts, active[0] if len(active) == 1 else None


class Parser(argparse.ArgumentParser):
    def error(self, message):
        self.exit(2, "引数が不正。--help を参照。\n")


if __name__ == "__main__":
    parser = Parser(description=__doc__)
    dates = parser.add_mutually_exclusive_group(required=True)
    dates.add_argument("--date", metavar="YYYY-MM-DD", help="対象の開始日（日本時間）")
    dates.add_argument("--today", action="store_true", help="今日（日本時間）")
    parser.add_argument("--output", type=Path, metavar="DIR", help="新規作成する出力先（省略時は ~/Fuzukue-Reports 内に作成）")
    parser.add_argument("--db", type=Path, default=Path.home() / ".fuzukue-dev/server/conversations.sqlite3")
    parser.add_argument("--codex-home", type=Path, default=Path.home() / ".codex")
    parser.add_argument("--follow-current", type=int, metavar="SECONDS",
                        help="未完了のユーザー受付が1件なら、終了を待って別名で1回再集計（1〜3600秒）")
    args = parser.parse_args()
    if args.follow_current is not None and not 1 <= args.follow_current <= 3600:
        parser.error("timeout")
    try:
        now = datetime.now(JST)
        day = now.date() if args.today else date.fromisoformat(args.date)
        if not args.today and day.isoformat() != args.date:
            parser.error("date")
    except ValueError:
        parser.error("date")
    os.umask(0o077)
    try:
        folder = f"{day}-{now:%H%M%S-%f}"
        output = args.output.expanduser() if args.output else Path.home() / "Fuzukue-Reports" / folder
        db, home = args.db.expanduser(), args.codex_home.expanduser()
        result, target = export(day, output, db, home, args.follow_current)
        if not args.output:
            result["directory"] = f"~/Fuzukue-Reports/{folder}"
        print(json.dumps(result), flush=True)
        if target is not None:
            status = wait_for_turn(db, target, args.follow_current)
            final = {}
            if status == "finished":
                final, _ = export(day, output.with_name(output.name + "-final"), db, home)
                if not args.output:
                    final["directory"] = f"~/Fuzukue-Reports/{folder}-final"
            print(json.dumps(dict(final, follow=status)))
    except KeyboardInterrupt:
        parser.exit(130, "集計または待機を中止。\n")
    except FileExistsError:
        parser.exit(1, "出力先がすでに存在する。新しいディレクトリを指定してね。\n")
    except (OSError, sqlite3.Error, ValueError, OverflowError, RuntimeError):
        parser.exit(1, "作業記録を出力できない。入力元・DBの形式・出力先を確認。\n")
