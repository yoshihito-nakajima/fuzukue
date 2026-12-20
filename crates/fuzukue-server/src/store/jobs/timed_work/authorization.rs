//! Only fresh direct posts can offer time. The desk chooses an allocation,
//! never a new ceiling. No transcript scan or worker input can create one.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

static DURATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([0-9]+)\s*(時間|分|hours?\b|minutes?\b)").unwrap());

pub(super) fn normalize(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap(),
            _ => c,
        })
        .collect::<String>()
        .to_lowercase()
}

pub(crate) fn timed_message(text: &str) -> bool {
    DURATION.is_match(&normalize(text))
}

// Only the initial offer needs positive evidence of a new time budget.
// A saved, scoped reservation does not need a second duration or command.
pub(super) fn ambiguous(text: &str) -> bool {
    static VETO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"例えば|たとえば|例文|例[:：]|引用|見積|かかる|くらい|ぐらい|程度|予定|計画|相談|検討だけ|説明|",
            r"しない|しなく|やめ|止め|停止|保留|中止|不要|ないで|まだ|仮に|もし|なら|だけでいい|どう思|できる|",
            r"(?i)\b(about|example|estimate|plan|instead|cancel|stop|do not|how long|would|could|can you)\b"
        ))
        .unwrap()
    });
    text.trim().is_empty()
        || text.contains([
            '?', '？', '\n', '\r', '「', '」', '『', '』', '"', '\'', '\u{60}', '>', '“', '”',
        ])
        || VETO.is_match(text)
}

fn directive(text: &str) -> bool {
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(進めて|進めろ|進めよう|任せる|取りかかれ|取り掛かれ|とりかかれ|取りかかって|着手して|",
            r"始めて|開始して|巻まで(?:順に)?再開して|やって|改善して|実装して|直して|作業して|やれ|使って|確保して|渡す)",
            r"(欲しい|ほしい|ください|ね)?[。.!！ ]*$|^(please )?(work on|spend|continue|fix|start|reserve) "
        ))
        .unwrap()
    });
    !ambiguous(text) && REQUEST.is_match(text)
}

fn ceiling(text: &str) -> Option<(i64, String)> {
    let text = normalize(text);
    if !directive(&text) {
        return None;
    }
    let mut matches = DURATION.captures_iter(&text);
    let cap = matches.next()?;
    let span = cap.get(0)?;
    let before = text[..span.start()].trim_end();
    let after = text[span.end()..].trim_start();
    if matches.next().is_some()
        || before.ends_with(['.', '-', '+', '〜', '~', '～', '約', '・', '/'])
        || after.starts_with(['半', '後', '前', '程', '〜', '~', '～'])
        || after.starts_with("以内に")
        // A reporting interval is never a ceiling on work.
        || ["ごと", "毎", "おき"].iter().any(|suffix| after.starts_with(suffix))
        || before.ends_with("every")
        || after.starts_with("で終")
        || after.starts_with("か")
    {
        return None;
    }
    let amount: i64 = cap[1].parse().ok()?;
    let minutes = amount.checked_mul(if matches!(&cap[2], "時間" | "hour" | "hours") {
        60
    } else {
        1
    })?;
    if !(1..=1440).contains(&minutes) {
        return None;
    }
    let topic = if matches!(before, "spend" | "reserve") {
        after.trim_start_matches("on ").trim_start_matches("for ")
    } else if !before.is_empty() {
        before
            .trim_end_matches(" for")
            .trim_end_matches(['を', 'に', '、', ' '])
            .trim_start_matches("please ")
            .trim_start_matches("work on ")
    } else {
        after.split_once('を').map_or("", |(topic, _)| topic)
    };
    Some((minutes, topic.split_whitespace().collect()))
}

fn compact(text: &str) -> String {
    normalize(text).split_whitespace().collect()
}

// A fresh, explicitly bounded book request can name a pair of volumes
// without listing every chapter. Only exact numbered titles participate.
// Freeze all remaining chapters in reading order, never a truncated prefix.
fn volume_route(tx: &Transaction<'_>, thread: &str, text: &str) -> Result<Value> {
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(.+?)を[0-9０-９]+(?:分|時間)[、, ]*第([1-9][0-9]*)巻から",
            r"(?:次の?巻|第([1-9][0-9]*)巻)まで(?:順に)?(?:進めて|再開して)(?:ね|ください)?[。！]?$"
        ))
        .unwrap()
    });
    static CHAPTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([1-9][0-9]*)巻の?第([1-9][0-9]*)章$").unwrap());
    let Some(request) = REQUEST.captures(text.trim()) else {
        return Ok(Value::Null);
    };
    let Some(first) = request[2].parse::<u32>().ok() else {
        return Ok(Value::Null);
    };
    let Some(last) = first.checked_add(1) else {
        return Ok(Value::Null);
    };
    if request
        .get(3)
        .is_some_and(|m| m.as_str().parse::<u32>().ok() != Some(last))
    {
        return Ok(Value::Null);
    }
    let prefix = format!("{}：第", request[1].trim());
    let mut chapters = std::collections::BTreeMap::new();
    let mut query = tx.prepare(
        "SELECT id,text,state,waiting FROM thread_todos
         WHERE thread_id=?1 AND substr(text,1,length(?2))=?2",
    )?;
    let mut rows = query.query(params![thread, prefix])?;
    while let Some(row) = rows.next()? {
        let title: String = row.get(1)?;
        let Some(chapter) = CHAPTER.captures(&title[prefix.len()..]) else {
            continue;
        };
        let Ok(volume) = chapter[1].parse::<u32>() else {
            continue;
        };
        if volume != first && volume != last {
            continue;
        }
        let Ok(number) = chapter[2].parse::<usize>() else {
            return Ok(Value::Null);
        };
        let id: i64 = row.get(0)?;
        let done = row.get::<_, String>(2)? == "done";
        if row.get::<_, bool>(3)?
            || chapters.insert((volume, number), (id, done)).is_some()
            || chapters.len() > continuation::MAX_STAGES
        {
            return Ok(Value::Null);
        }
    }
    let mut ids = Vec::new();
    for volume in [first, last] {
        let mut expected = 1;
        for (&(_, number), &(id, done)) in chapters.range((volume, 1)..=(volume, usize::MAX)) {
            if number != expected {
                return Ok(Value::Null);
            }
            expected += 1;
            if !done {
                ids.push((id, false));
            }
        }
        if expected == 1 {
            return Ok(Value::Null);
        }
    }
    targets(tx, thread, &ids)
}

// Match project labels against existing tasks. Unqualified continuation
// stays within the last successful timed scope or a single clear task.
fn candidates(tx: &Transaction<'_>, thread: &str, topic: &str) -> Result<Value> {
    let open = tx.prepare(
        "SELECT id,text,spec FROM thread_todos WHERE thread_id=?1 AND state='todo' AND NOT waiting ORDER BY id",
    )?.query_map([thread], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut ids = Vec::new();
    if matches!(topic, "" | "また" | "あと" | "もう" | "さらに" | "続き") {
        let prior = tx
            .prepare(
                "SELECT todo_id FROM timed_stages WHERE thread_id=?1 AND origin=(
                SELECT max(origin) FROM timed_work WHERE thread_id=?1 AND released=1 AND stopped IS NULL)",
            )?
            .query_map([thread], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // A shared project label also permits several ordered stages,
        // without opening unrelated tasks in a mixed thread.
        let common = open
            .first()
            .and_then(|(_, title, _)| title.split_once('の'))
            .map(|(project, _)| format!("{project}の"))
            .filter(|prefix| {
                prefix.len() > "の".len() && open.iter().all(|(_, title, _)| title.starts_with(prefix))
            });
        for (id, _, _) in &open {
            if prior.contains(id) || (prior.is_empty() && (open.len() == 1 || common.is_some())) {
                ids.push((*id, false));
            }
        }
    } else {
        for (id, title, spec) in &open {
            if topic == format!("#{id}")
                || compact(title).starts_with(topic)
                || compact(spec).starts_with(topic)
            {
                ids.push((*id, false));
            }
        }
    }
    targets(tx, thread, &ids)
}

pub(crate) fn capture_budget(tx: &Transaction<'_>, thread: &str, cursor: i64, text: &str) -> Result<()> {
    if text.trim_start().starts_with('/') || is_extension(text) {
        return Ok(());
    }
    if let Some((minutes, topic)) = ceiling(text) {
        if store::permission_mode(tx, thread)? == PermissionMode::Plan {
            return Ok(());
        }
        let ordered = ["巻まで", "次の巻", "次巻", "巻から"]
            .iter()
            .any(|phrase| text.contains(phrase));
        let scope = if ordered {
            volume_route(tx, thread, text)?
        } else {
            candidates(tx, thread, &topic)?
        };
        if scope.as_array().is_some_and(|items| !items.is_empty()) {
            tx.execute(
                "INSERT INTO timed_authorizations(thread_id,origin,minutes,targets,state,eligible_cursor)
                 VALUES(?1,?2,?3,?4,?5,?2)",
                params![
                    thread,
                    cursor,
                    minutes,
                    scope.to_string(),
                    if ordered { "ordered" } else { "offered" }
                ],
            )?;
        }
    } else if !timed_message(text) && !ambiguous(&normalize(text))
        && !(text.contains("毎時") && text.contains("報告"))
        && !normalize(text).contains("hourly report") {
        // Never open an old grant for a different named project. This only
        // exposes a pre-existing reservation, not a new offer or extension.
        let previous = tx.query_row(
            "SELECT t.text FROM timed_authorizations a JOIN turns t ON t.thread_id=a.thread_id AND t.cursor=a.origin
             WHERE a.thread_id=?1 AND a.state='reserved'",
            [thread], |r| r.get::<_,String>(0),
        ).optional()?;
        if let Some((_, topic)) = previous.as_deref().and_then(ceiling) {
            let followup = compact(text);
            if (!topic.is_empty() && followup.contains(&topic))
                || ["続き", "予約", "さっきの", "任せ", "そのまま", "前の依頼"]
                    .iter()
                    .any(|s| followup.contains(s))
            {
                tx.execute(
                    "UPDATE timed_authorizations SET eligible_cursor=?2 WHERE thread_id=?1 AND state='reserved'",
                    params![thread, cursor],
                )?;
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    todo_id: i64,
    #[serde(default)]
    partial: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Allocation {
    origin: i64,
    authorization_origin: Option<i64>,
    minutes: i64,
    #[serde(default)]
    stages: Vec<Stage>,
    #[serde(default)]
    use_authorized_route: bool,
    pub(crate) workspace: Option<String>,
    working_directory: Option<String>,
    test: Option<DirectoryTest>,
    after_job_id: Option<String>,
}

pub(super) fn direct(conn: &Connection, thread: &str, cursor: i64) -> Result<(String, i64)> {
    let (text, started, id): (String, i64, String) = conn
        .query_row(
            "SELECT t.text,t.started_at_ms,t.request_id FROM turns t
         JOIN events e ON e.thread_id=t.thread_id AND e.cursor=t.cursor
         JOIN threads th ON th.id=t.thread_id
         WHERE t.thread_id=?1 AND t.cursor=?2 AND t.permission_mode=th.permission_mode
         AND t.pending IS NULL AND t.cancel_cursor IS NULL
         AND json_extract(e.body,'$.type')='user_message'
         AND json_extract(e.body,'$.client_request_id')=t.request_id AND json_extract(e.body,'$.text')=t.text
         AND coalesce(json_array_length(e.body,'$.attachments'),0)=0
         AND NOT EXISTS(SELECT 1 FROM thread_archives WHERE thread_id=?1)",
            params![thread, cursor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .context("直接の依頼または有効な許可が必要")?;
    ensure!(
        crate::service::valid_request_id(&id)
            && store::permission_mode(conn, thread)? != PermissionMode::Plan,
        "このターンでは時間指定作業を開始できない"
    );
    Ok((text, started))
}

fn selected(tx: &Transaction<'_>, thread: &str, stages: &[Stage], allowed: &Value) -> Result<Value> {
    ensure!((1..=16).contains(&stages.len()), USAGE);
    let mut ids = Vec::new();
    for stage in stages {
        let id = stage.todo_id;
        ensure!(id > 0 && !ids.iter().any(|&(other, _)| other == id), USAGE);
        ids.push((id, stage.partial));
    }
    let scope = targets(tx, thread, &ids)?;
    for item in scope.as_array().context(USAGE)? {
        let mut original = allowed
            .as_array()
            .context(USAGE)?
            .iter()
            .find(|row| row["id"] == item["id"])
            .context("許可された範囲外の TODO")?
            .clone();
        if item["partial"] == true {
            original["partial"] = true.into();
        }
        ensure!(original == *item, "許可後に TODO または完了範囲が変更された");
        check_target(tx, thread, item["id"].as_i64().context(USAGE)?)?;
    }
    Ok(scope)
}

impl Store {
    pub(crate) fn timed_authorization(&self, turn: &Turn) -> Result<Option<Value>> {
        if turn.source() != "user" || turn.permission_mode == PermissionMode::Plan {
            return Ok(None);
        }
        self.read(|conn| {
            let row = conn
                .query_row(
                    "SELECT origin,minutes,targets,plan,state='ordered' FROM timed_authorizations
                 WHERE thread_id=?1 AND eligible_cursor=?2 AND state IN ('offered','ordered','reserved')",
                    params![turn.thread_id, turn.cursor],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, bool>(4)?,
                        ))
                    },
                )
                .optional()?;
            let Some((origin, minutes, items, plan, ordered)) = row else {
                return Ok(None);
            };
            let items: Value = serde_json::from_str(&items)?;
            let mut context = json!({"origin":turn.cursor, "authorization_origin":origin,"max_minutes":minutes,
                "stages":items.as_array().context(USAGE)?.iter()
                    .map(|i| json!({"todo_id":i["id"], "partial":i["partial"]})).collect::<Vec<_>>()});
            if ordered {
                context["use_authorized_route"] = true.into();
            }
            if let Some(plan) = plan {
                let saved: Value = serde_json::from_str(&plan)?;
                context["workspace"] = saved["workspace"].clone();
                context["directory"] = saved["directory"].clone();
            }
            Ok(Some(context))
        })
    }

    pub(crate) fn allocate_timed_work(
        &self,
        thread: &str,
        request: Allocation,
        route: &Toryo,
        limit: u32,
        now: i64,
        reserve: bool,
    ) -> Result<Value> {
        self.write(|tx| {
            let now = now.max(crate::jobs::overview::now_ms());
            let cursor = request.origin;
            let origin = request.authorization_origin.unwrap_or(cursor);
            ensure!(live_origin(tx, thread)? == cursor, "依頼のターンが終了した");
            let (_, started) = direct(tx, thread, cursor)?;
            let (original, _) = direct(tx, thread, origin)?;
            let (minutes, items, saved, ordered): (i64, String, Option<String>, bool) = tx
                .query_row(
                    "SELECT minutes,targets,plan,state='ordered' FROM timed_authorizations WHERE thread_id=?1 AND origin=?2
                 AND eligible_cursor=?3 AND ((state IN ('offered','ordered') AND origin=?3) OR state='reserved')",
                    params![thread, origin, cursor],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?
                .context("この依頼に使用できる時間指定の許可がない")?;
            ensure!(
                ceiling(&original).is_some_and(|(max, _)| minutes <= max)
                    && (1..=minutes).contains(&request.minutes),
                "許可された時間を超えている"
            );
            let duration = request.minutes * 60_000;
            ensure!(
                started <= now && now < started.saturating_add(duration),
                "開始できる時間を過ぎた"
            );
            let allowed: Value = serde_json::from_str(&items)?;
            ensure!(ordered == request.use_authorized_route, "今回許可された経路を使う");
            let scope = if ordered {
                ensure!(!reserve && request.after_job_id.is_none() && request.stages.is_empty()
                    && origin == cursor && allowed.is_array() && volume_route(tx, thread, &original)? == allowed,
                    "許可された章の順序・仕様を変更できない");
                allowed
            } else {
                selected(tx, thread, &request.stages, &allowed)?
            };
            let directory = match (request.working_directory, request.test) {
                (Some(working_directory), Some(test)) => {
                    let grant = DirectoryGrant {
                        workspace: Some(route.name().into()),
                        working_directory,
                        test,
                    };
                    validate_directory(&grant)?;
                    Some(grant)
                }
                (None, None) => None,
                _ => anyhow::bail!("フォルダとテストを一緒に指定する"),
            };
            ensure!(
                request.workspace.as_deref().is_none_or(|name| name == route.name()),
                "許可された環境と一致しない"
            );
            let mut plan = bind_route(route, directory.as_ref())?;
            if let Some(ref saved) = saved {
                let old: Value = serde_json::from_str(saved)?;
                ensure!(
                    !reserve && old["directory"] == plan["directory"] && matches_scope(&old, plan.clone()),
                    "予約した環境・フォルダ・テストは変更できない"
                );
            }
            plan["targets"] = scope.clone();
            plan["scheduled_by"] = json!(cursor);
            plan["duration_ms"] = json!(duration);
            plan["limit"] = json!(limit);
            ensure!(
                !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM timed_authorizations WHERE thread_id=?1 AND origin!=?2
                    AND state IN ('reserved','waiting'))",
                    params![thread, origin],
                    |r| r.get::<_, bool>(0)
                )?,
                "この会話には別の開始予約がある"
            );
            let state = if reserve {
                ensure!(request.after_job_id.is_none(), "先行作業は開始予約のときに指定する");
                "reserved"
            } else if let Some(parent) = &request.after_job_id {
                ensure!(
                    reservations::pending_parent(tx, thread, parent)?,
                    "同じ会話の未完了の先行ジョブが必要"
                );
                plan["after_job_id"] = json!(parent);
                "waiting"
            } else {
                register(
                    tx,
                    thread,
                    origin,
                    &plan,
                    limit,
                    started.checked_add(duration).context(USAGE)?,
                )?;
                "used"
            };
            tx.execute(
                "UPDATE timed_authorizations SET minutes=?3,targets=?4,plan=?5,state=?6
                        WHERE thread_id=?1 AND origin=?2",
                params![
                    thread,
                    origin,
                    request.minutes,
                    scope.to_string(),
                    plan.to_string(),
                    state
                ],
            )?;
            if reserve {
                return Ok(json!({"reserved":true,"authorization_origin":origin,"max_minutes":request.minutes}));
            }
            if state == "used" {
                ensure!(crate::jobs::overview::now_ms() < started.saturating_add(duration),
                    "開始できる時間を過ぎた");
            }
            snapshot(tx, thread, now)?.context("時間指定の登録に失敗")
        })
    }
}
