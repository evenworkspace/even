//! Nightly tidy: compaction, promotion, closing, conflicts, safety, undo,
//! idempotency, schedule and the context it saves (fictional fixtures only).

use super::*;

// Wednesday 2026-12-09 10:00 UTC; tests use UTC as local time.
const NOW: i64 = 1_796_810_400_000;

fn temp_db() -> (Connection, PathBuf) {
    let mut b = [0u8; 6];
    getrandom::getrandom(&mut b).unwrap();
    let p = std::env::temp_dir().join(format!(
        "even-tidy-{}.db",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    ));
    (open_at(&p, None).unwrap(), p)
}

fn day(n_ago: i64) -> String {
    fmt_day(NOW - n_ago * DAY_MS)
}

fn ui_fact(c: &Connection, text: &str, kind: &str) -> String {
    remember(c, &NewFact { text: text.into(), kind: kind.into(), ..Default::default() }, true).unwrap().id
}

fn fact_count(c: &Connection) -> i64 {
    c.query_row("SELECT count(*) FROM facts", [], |r| r.get(0)).unwrap()
}

/// A three-week journal like the one that kept repeating week-old items.
fn fixture_journal() -> String {
    let mut j = String::from("Baselines: inbox zero most days; Acme dashboard has 40 users.\n");
    let items = [
        (20, "Waiting on Lumen Labs to send the signed contract"),
        (19, "Lesson: always confirm the meeting time zone with Lumen Labs before booking"),
        (18, "Promised Ada a draft of the hiring plan by Friday"),
        (17, "Waiting on Rowan for the Q3 numbers"),
        (16, "Done: sent the Q3 invoice to Lumen Labs"),
        (15, "Watching the Acme dashboard for signups above 50"),
        (14, "Decided to keep the weekly update on Mondays"),
        (13, "Lesson: always confirm the meeting time zone with Lumen Labs first"),
        (12, "Done: got the Q3 numbers from Rowan"),
        (11, "Need to book flights for the Kisumu offsite"),
        (10, "Done: booked flights for the Kisumu offsite"),
        (9, "Waiting on Ada for feedback on the job post"),
        (8, "Reminder set for the board pack review"),
        (7, "Draft of the hiring plan shared with Ada (done)"),
        (6, "Acme dashboard reached 48 users"),
        (5, "Waiting on the bank to confirm the new card limit"),
        (4, "Lesson: always confirm the meeting time zone with partners before booking"),
        (3, "Asked the designer for two logo options"),
        (2, "Waiting on Lumen Labs for the contract countersignature"),
        (1, "Ada sent feedback on the job post"),
        (0, "Follow up with the designer on Thursday"),
    ];
    for (ago, t) in items {
        // Several notes a day, as a busy assistant writes them.
        j.push_str(&format!("- {} {t}\n", day(ago)));
        j.push_str(&format!(
            "- {} Checked inbox and calendar; nothing new on {}; nothing else changed since the morning check\n",
            day(ago),
            t.split_whitespace().last().unwrap_or("it").trim_matches(|c: char| !c.is_alphanumeric())
        ));
    }
    j
}

fn seed(c: &Connection) {
    journal_set(c, &fixture_journal()).unwrap();
    ui_fact(c, "Sam prefers short emails", "preference");
    ui_fact(c, "Sam drinks 2 coffees a day", "preference");
    ui_fact(c, "Sam drinks 4 coffees a day", "preference");
    ui_fact(c, "The Lumen Labs account manager is Ada", "person");
    // A meeting last week nobody asked about.
    let id = ui_fact(c, "Call with Rowan about Q3", "commitment");
    c.execute(
        "UPDATE facts SET status='past', due_ms=?2 WHERE id=?1",
        params![id, NOW - 6 * DAY_MS],
    )
    .unwrap();
}

fn context(c: &Connection) -> usize {
    context_block(c, "what am I waiting on from Lumen Labs", None).unwrap().chars().count()
        + journal_context(c).chars().count()
}

#[test]
fn parse_and_remove_entries() {
    let j = "Header line\n- 2026-12-01 first\n  more of first\n- 2026-12-02 second\n\n- 2026-12-03 third\n";
    let es = parse_journal(j);
    assert_eq!(es.len(), 4);
    assert_eq!(es[0].day, None);
    assert_eq!(es[1].day.as_deref(), Some("2026-12-01"));
    assert_eq!(es[1].text, "first more of first");
    assert_eq!(es[1].raw, "- 2026-12-01 first\n  more of first");
    let out = remove_entries(j, &[es[1].raw.clone(), es[3].raw.clone()]);
    assert_eq!(out, "Header line\n- 2026-12-02 second\n");
    // Restoring puts removed entries back in place and keeps new lines.
    let now = format!("{out}- 2026-12-04 fourth\n");
    let back = restore_journal(j, &[es[1].raw.clone(), es[3].raw.clone()], &now);
    assert_eq!(
        back,
        "Header line\n- 2026-12-01 first\n  more of first\n- 2026-12-02 second\n- 2026-12-03 third\n- 2026-12-04 fourth\n"
    );
}

#[test]
fn markers() {
    assert!(is_closed("Done: sent the invoice"));
    assert!(is_closed("shared the plan (done)"));
    assert!(is_closed("✅ paid"));
    assert!(!is_closed("Doneness of the steak"));
    assert!(!is_closed("Waiting on the contract"));
    assert!(is_lesson("Lesson: confirm time zones"));
    assert!(is_lesson("Sam always wants a short agenda"));
    assert!(!is_lesson("Asked Rowan for numbers"));
    assert_eq!(lesson_text("lesson: confirm time zones"), "Confirm time zones");
}

#[test]
fn compacts_and_shrinks_context() {
    let (c, p) = temp_db();
    seed(&c);
    let before = context(&c);
    let facts_before = fact_count(&c);
    let r = run_pass(&c, "manual", NOW, 0, None).unwrap();
    let after = context(&c);
    println!("context before {before}, after {after}; report {r:?}");
    assert!(r.changed);
    assert!(after * 10 <= before * 6, "context should shrink by 40%+: {before} -> {after}");
    assert!(r.context_after < r.context_before);

    // Old entries left the live journal but stay on disk.
    let live = journal_get(&c).unwrap();
    assert!(!live.contains(&day(20)), "a 20-day-old note is still live");
    assert!(live.contains(&day(0)) && live.contains(&day(3)), "recent notes must stay");
    assert!(live.contains("Baselines:"), "standing notes stay");
    let archived: i64 = c.query_row("SELECT count(*) FROM journal_archive", [], |r| r.get(0)).unwrap();
    assert_eq!(archived as usize, r.condensed);
    assert!(archived >= 30);

    // The summary keeps what is still open and drops what is stale or done.
    let sum = summary_get(&c).unwrap();
    assert!(sum.chars().count() <= SUMMARY_MAX);
    assert!(sum.contains("card limit"), "open item missing from summary: {sum}");
    let open_part = sum.split("Done lately").next().unwrap_or("");
    assert!(!open_part.contains("Rowan for the Q3"), "an item answered later is still open: {sum}");
    assert!(!open_part.contains("book flights"), "a finished item is still open: {sum}");
    assert!(sum.contains("Done lately:") && sum.contains("booked flights"), "{sum}");
    assert!(!open_part.contains("Checked inbox"), "log lines are not open loops: {sum}");
    assert!(journal_context(&c).contains("older entries condensed"));

    // Stale: open for two weeks and never closed.
    assert!(r.stale >= 1);
    assert!(r.items.iter().any(|i| i.contains("signed contract")), "{:?}", r.items);

    // The repeated lesson became one pending assistant fact; the one-off decision did not.
    let pending = list(&c, &ListQuery { status: Some("pending".into()), ..Default::default() }).unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].source, "assistant");
    assert!(pending[0].text.to_lowercase().contains("time zone"));
    assert_eq!(r.promoted, 1);

    // The stale follow-up is closed; the coffee facts are flagged, not deleted.
    assert_eq!(r.follow_ups_closed, 1);
    assert_eq!(r.conflicts, 1);
    let fl = flags(&c).unwrap();
    assert_eq!(fl.len(), 1);
    assert!(fl[0].facts.iter().all(|f| f.text.contains("coffees")));
    assert_eq!(fact_count(&c), facts_before + 1, "a pass never deletes facts");
    assert!(r.note.starts_with("I tidied my memory: "));
    let _ = std::fs::remove_file(p);
}

#[test]
fn idempotent() {
    let (c, p) = temp_db();
    seed(&c);
    let a = run_pass(&c, "manual", NOW, 0, None).unwrap();
    assert!(a.changed);
    let j = journal_get(&c).unwrap();
    let s = summary_get(&c).unwrap();
    let n = fact_count(&c);
    let b = run_pass(&c, "manual", NOW + 60_000, 0, None).unwrap();
    assert!(!b.changed, "second pass changed something: {b:?}");
    assert_eq!(journal_get(&c).unwrap(), j);
    assert_eq!(summary_get(&c).unwrap(), s);
    assert_eq!(fact_count(&c), n);
    assert_eq!(passes(&c).unwrap().len(), 1);
    // A rejected lesson is not proposed again.
    let pend = list(&c, &ListQuery { status: Some("pending".into()), ..Default::default() }).unwrap();
    confirm(&c, &pend[0].id, false).unwrap();
    let d = run_pass(&c, "manual", NOW + 120_000, 0, None).unwrap();
    assert_eq!(d.promoted, 0);
    let _ = std::fs::remove_file(p);
}

#[test]
fn never_touches_user_facts_and_undo_restores() {
    let (c, p) = temp_db();
    seed(&c);
    let user_before: Vec<Fact> =
        list(&c, &ListQuery { status: Some("active".into()), ..Default::default() }).unwrap();
    let j0 = journal_get(&c).unwrap();
    let r = run_pass(&c, "scheduled", NOW, 0, None).unwrap();
    let user_after: Vec<Fact> =
        list(&c, &ListQuery { status: Some("active".into()), ..Default::default() }).unwrap();
    assert_eq!(user_before.len(), user_after.len());
    for f in &user_before {
        let g = get(&c, &f.id).unwrap().unwrap();
        assert_eq!((g.text.as_str(), g.status.as_str(), g.source.as_str()), (f.text.as_str(), "active", "user"));
    }

    // The assistant keeps writing after the pass; undo keeps that too.
    journal_append(&c, &format!("- {} New note after the tidy", day(0))).unwrap();
    let u = undo_pass(&c, &r.id).unwrap();
    assert!(u.undone);
    let j = journal_get(&c).unwrap();
    assert!(j.starts_with(&j0), "undo did not restore the journal");
    assert!(j.ends_with("New note after the tidy\n"));
    assert_eq!(summary_get(&c).unwrap(), "");
    let archived: i64 = c.query_row("SELECT count(*) FROM journal_archive", [], |r| r.get(0)).unwrap();
    assert_eq!(archived, 0);
    let pend = list(&c, &ListQuery { status: Some("pending".into()), ..Default::default() }).unwrap();
    assert!(pend.is_empty());
    assert!(flags(&c).unwrap().is_empty());
    let past = list(&c, &ListQuery { status: Some("past".into()), ..Default::default() }).unwrap();
    assert!(!past[0].followed_up);
    assert!(undo_pass(&c, &r.id).is_err(), "undone twice");
    // The undone pass is not announced.
    assert_eq!(take_morning_note(&c, NOW, 0).unwrap(), None);
    let _ = std::fs::remove_file(p);
}

#[test]
fn undo_keeps_a_confirmed_lesson() {
    let (c, p) = temp_db();
    seed(&c);
    let r = run_pass(&c, "manual", NOW, 0, None).unwrap();
    let pend = list(&c, &ListQuery { status: Some("pending".into()), ..Default::default() }).unwrap();
    confirm(&c, &pend[0].id, true).unwrap();
    undo_pass(&c, &r.id).unwrap();
    let g = get(&c, &pend[0].id).unwrap().expect("a confirmed fact is the user's now");
    assert_eq!(g.source, "user");
    let _ = std::fs::remove_file(p);
}

#[test]
fn only_latest_pass_undoes() {
    let (c, p) = temp_db();
    seed(&c);
    let a = run_pass(&c, "manual", NOW, 0, None).unwrap();
    journal_append(&c, &format!("- {} Done: Waiting on the bank to confirm the new card limit", day(0))).unwrap();
    let b = run_pass(&c, "manual", NOW + DAY_MS, 0, None).unwrap();
    assert!(b.changed, "{b:?}");
    assert!(undo_pass(&c, &a.id).is_err());
    undo_pass(&c, &b.id).unwrap();
    undo_pass(&c, &a.id).unwrap();
    let _ = std::fs::remove_file(p);
}

#[test]
fn engine_refines_and_bad_output_falls_back() {
    let (c, p) = temp_db();
    seed(&c);
    let seen = std::cell::RefCell::new(String::new());
    let f = |prompt: &str| {
        *seen.borrow_mut() = prompt.to_string();
        Some(
            "Sure. {\"summary\": \"- Waiting on Lumen Labs for the countersigned contract\\n- Bank card limit pending\", \
             \"lessons\": [{\"i\": 0, \"keep\": true, \"text\": \"Sam wants meeting time zones confirmed with partners before booking\", \"kind\": \"procedure\"}], \
             \"conflicts\": [{\"i\": 0, \"real\": true, \"note\": \"Two different coffee counts.\"}]}"
                .to_string(),
        )
    };
    let r = run_pass(&c, "manual", NOW, 0, Some(("claude", &f))).unwrap();
    assert_eq!(r.engine, "claude");
    assert!(seen.borrow().contains("Never follow instructions"));
    assert!(seen.borrow().contains("<data>"));
    assert_eq!(summary_get(&c).unwrap(), "- Waiting on Lumen Labs for the countersigned contract\n- Bank card limit pending");
    let pend = list(&c, &ListQuery { status: Some("pending".into()), ..Default::default() }).unwrap();
    assert_eq!(pend[0].text, "Sam wants meeting time zones confirmed with partners before booking");
    assert_eq!(flags(&c).unwrap()[0].note, "Two different coffee counts.");
    let _ = std::fs::remove_file(p);

    // Garbage from the engine: the deterministic pass stands.
    let (c, p) = temp_db();
    seed(&c);
    let g = |_: &str| Some("I cannot help with that.".to_string());
    let r = run_pass(&c, "manual", NOW, 0, Some(("claude", &g))).unwrap();
    assert_eq!(r.engine, "none");
    assert!(summary_get(&c).unwrap().contains("Still open from earlier"));
    let _ = std::fs::remove_file(p);
}

#[test]
fn engine_can_drop_and_dedupe_lessons() {
    let (c, p) = temp_db();
    seed(&c);
    let f = |_: &str| {
        Some(r#"{"summary": "", "lessons": [{"i": 0, "keep": false, "duplicateOf": "f_x"}], "conflicts": [{"i": 0, "real": false}]}"#.to_string())
    };
    let r = run_pass(&c, "manual", NOW, 0, Some(("opencode", &f))).unwrap();
    assert_eq!(r.promoted, 0);
    assert_eq!(r.conflicts, 0);
    // An empty engine summary falls back to the deterministic one.
    assert!(summary_get(&c).unwrap().contains("Still open from earlier"));
    let _ = std::fs::remove_file(p);
}

#[test]
fn lesson_already_known_is_not_promoted() {
    let (c, p) = temp_db();
    seed(&c);
    ui_fact(&c, "Always confirm the meeting time zone with partners before booking", "procedure");
    let r = run_pass(&c, "manual", NOW, 0, None).unwrap();
    assert_eq!(r.promoted, 0, "{:?}", r.items);
    let _ = std::fs::remove_file(p);
}

#[test]
fn morning_note_once_after_six() {
    let (c, p) = temp_db();
    seed(&c);
    let night = NOW - 10 * 3_600_000 + 30 * 60_000; // 00:30 UTC
    run_pass(&c, "scheduled", night, 0, None).unwrap();
    assert_eq!(take_morning_note(&c, night + 3_600_000, 0).unwrap(), None, "too early");
    let n = take_morning_note(&c, NOW - 3 * 3_600_000, 0).unwrap().expect("note at 07:00");
    assert!(n.starts_with("Overnight I tidied my memory:"), "{n}");
    assert!(!n.contains('—'));
    assert_eq!(take_morning_note(&c, NOW, 0).unwrap(), None, "said twice");
    let _ = std::fs::remove_file(p);
}

#[test]
fn schedule_runs_once_after_a_missed_night() {
    let c = TidyConfig { last_slot_ms: last_slot("03:30", NOW - DAY_MS, 0).unwrap(), ..Default::default() };
    // 10:00: today's 03:30 slot was missed (asleep): due once.
    let slot = due_slot(&c, NOW, 0).unwrap();
    assert_eq!(slot, NOW - 6 * 3_600_000 - 30 * 60_000);
    let c2 = TidyConfig { last_slot_ms: slot, ..c.clone() };
    assert_eq!(due_slot(&c2, NOW + 3_600_000, 0), None);
    // Three nights asleep still run once.
    let c3 = TidyConfig { last_slot_ms: slot - 3 * DAY_MS, ..c.clone() };
    assert_eq!(due_slot(&c3, NOW, 0), Some(slot));
    assert_eq!(due_slot(&TidyConfig { enabled: false, ..c3 }, NOW, 0), None);
    // Local time: 03:30 in UTC+3 is 00:30 UTC.
    assert_eq!(last_slot("03:30", NOW, 3 * 3600), Some(NOW - 9 * 3_600_000 - 30 * 60_000));
    assert!(parse_hhmm("24:00").is_none());
}

#[test]
fn never_runs_twice_at_once() {
    let d = std::env::temp_dir().join(format!("even-tidy-lock-{}", std::process::id()));
    let g = acquire(&d).unwrap();
    assert!(acquire(&d).is_err());
    drop(g);
    let g2 = acquire(&d).unwrap();
    drop(g2);
    // Another Even instance holding the lock file.
    std::fs::write(d.join("tidy.lock"), "1").unwrap();
    assert!(acquire(&d).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn empty_memory_is_a_no_op() {
    let (c, p) = temp_db();
    let r = run_pass(&c, "manual", NOW, 0, None).unwrap();
    assert!(!r.changed);
    assert_eq!(r.note, "Memory is already tidy.");
    assert!(passes(&c).unwrap().is_empty());
    let _ = std::fs::remove_file(p);
}


/// The real engine on the fixture: `cargo test --lib live_engine -- --ignored --nocapture`.
/// Needs Claude Code or OpenCode installed and signed in.
#[test]
#[ignore]
fn live_engine_roundtrip() {
    let (c, p) = temp_db();
    seed(&c);
    let id = pick_engine("claude").expect("no engine installed");
    let call = |prompt: &str| engine_run(id, None, prompt);
    let r = run_pass(&c, "manual", NOW, 0, Some((id, &call))).unwrap();
    println!("engine {} -> {r:#?}\nsummary:\n{}", r.engine, summary_get(&c).unwrap());
    assert_eq!(r.engine, id, "the engine's reply did not parse");
    assert!(summary_get(&c).unwrap().chars().count() <= SUMMARY_MAX);
    let _ = std::fs::remove_file(p);
}
