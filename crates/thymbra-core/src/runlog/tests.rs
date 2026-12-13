use super::*;

const HEADER: &str = "\
---
schema: 1
run_id: 01JF8Z6Q3H7C2Y4B9K0M5N1P2R
procedure_id: weekly-photo-backup
procedure_hash: sha256:00ff
trigger: schedule
scheduled_for: 2026-12-14T06:00:00Z
tz: Europe/Istanbul
inputs: {}
---
# weekly-photo-backup · 2026-12-14 09:00 (Europe/Istanbul)
";

/// One event block with a heading line, as the core writes it.
fn block(yaml: &str) -> String {
    format!("\n### 09:00:02 · event\n```event\n{yaml}```\n")
}

fn log(blocks: &[&str]) -> String {
    let mut s = HEADER.to_string();
    for b in blocks {
        s.push_str(&block(b));
    }
    s
}

#[test]
fn header_fields() {
    let log = parse(&log(&[])).unwrap();
    let h = &log.header;
    assert_eq!(h.schema, 1);
    assert_eq!(h.run_id.to_string(), "01JF8Z6Q3H7C2Y4B9K0M5N1P2R");
    assert_eq!(h.procedure_id, "weekly-photo-backup");
    assert_eq!(h.trigger, Trigger::Schedule);
    assert_eq!(h.scheduled_for.to_string(), "2026-12-14T06:00:00Z");
    assert_eq!(h.tz, "Europe/Istanbul");
    assert!(log.events.is_empty());
    assert_eq!(log.torn, None);
}

#[test]
fn spec_example_event() {
    let log = parse(&log(&[
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: step_started\nstep: disk\nattempt: 1\n",
    ]))
    .unwrap();
    assert_eq!(log.events.len(), 1);
    let e = &log.events[0];
    assert_eq!(e.seq, 1);
    assert_eq!(e.at.to_string(), "2026-12-14T06:00:02Z");
    assert_eq!(
        e.event,
        Event::StepStarted {
            step: "disk".into(),
            attempt: 1
        }
    );
    // Header is lines 1–11, the event's fence is 3 lines after the blank line.
    assert_eq!(e.line, 14);
}

#[test]
fn every_event_type_parses() {
    let at = "at: 2026-12-14T06:00:02Z\n";
    let bodies = [
        "type: run_started\n",
        "type: run_skipped\nreason: missed\ncount: 3\nfirst: 2026-12-13T06:00:00Z\nlast: 2026-12-13T08:00:00Z\n",
        "type: occurrence_skipped\nreason: overlap\nscheduled_for: 2026-12-14T06:01:00Z\n",
        "type: occurrence_skipped\nreason: missed\ncount: 2\nfirst: 2026-12-13T06:00:00Z\nlast: 2026-12-13T07:00:00Z\n",
        "type: step_waiting\nreason: needs_approval\nwhat: procedure\n",
        "type: step_waiting\nstep: confirm\nreason: needs_input\n",
        "type: step_claimed\nstep: s\nagent: claude\nlease_until: 2026-12-14T06:05:00Z\n",
        "type: claim_expired\nstep: s\nagent: claude\n",
        "type: plan_submitted\nstep: s\nplan:\n  actions: [read]\n  paths: [~/Photos]\n",
        "type: approved\nstep: s\nwhat: plan\nby: ui\n",
        "type: rejected\nwhat: procedure\nby: cli\n",
        "type: tool_called\nstep: s\nplugin: http\ntool: get\nargs: {url: 'https://x', token: '***'}\nstatus: ok\nduration_ms: 12\n",
        "type: human_input\nstep: confirm\noutputs: {choice: OK}\nby: cli\n",
        "type: interruption_resolved\nstep: s\nresolution: mark_done\nby: http\n",
        "type: step_succeeded\nstep: greet\nattempt: 1\noutputs: {}\noutput_file: greet.1.log\n",
        "type: step_failed\nstep: s\nattempt: 2\nreason: timeout\nmessage: took longer than 1s\n",
        "type: step_retry_scheduled\nstep: s\nnext_attempt: 2\nretry_at: 2026-12-14T06:00:32Z\n",
        "type: step_skipped\nstep: s\nreason: upstream_failed\n",
        "type: warning\nstep: s\nmessage: condition read a missing value\n",
        "type: run_succeeded\n",
        "type: run_failed\nreason: step failed\n",
        "type: run_cancelled\n",
    ];
    let blocks: Vec<String> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| format!("seq: {}\n{at}{b}", i + 1))
        .collect();
    let refs: Vec<&str> = blocks.iter().map(String::as_str).collect();
    let log = parse(&log(&refs)).unwrap();
    assert_eq!(log.events.len(), bodies.len());
    for (record, body) in log.events.iter().zip(bodies) {
        let expected = body.lines().next().unwrap().trim_start_matches("type: ");
        assert_eq!(record.event.type_name(), expected);
    }
    match &log.events[12].event {
        Event::HumanInput { outputs, by, .. } => {
            assert_eq!(outputs["choice"], "OK");
            assert_eq!(*by, Actor::Cli);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn seq_gap_is_corrupt() {
    let err = parse(&log(&[
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_started\n",
        "seq: 3\nat: 2026-12-14T06:00:03Z\ntype: run_succeeded\n",
    ]))
    .unwrap_err();
    assert!(matches!(err, RunLogError::Corrupt { .. }), "{err}");
    assert!(err.to_string().contains("expected 2"), "{err}");
}

#[test]
fn seq_duplicate_and_wrong_start_are_corrupt() {
    let dup = log(&[
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_started\n",
        "seq: 1\nat: 2026-12-14T06:00:03Z\ntype: run_succeeded\n",
    ]);
    assert!(matches!(parse(&dup), Err(RunLogError::Corrupt { .. })));
    let start = log(&["seq: 0\nat: 2026-12-14T06:00:02Z\ntype: run_started\n"]);
    assert!(matches!(parse(&start), Err(RunLogError::Corrupt { .. })));
}

#[test]
fn torn_last_block_is_ignored() {
    let mut src = log(&["seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_started\n"]);
    src.push_str("\n### 09:00:03 · greet · started\n```event\nseq: 2\nat: 2026-12-14T06:00:03Z\ntype: step_st");
    let log = parse(&src).unwrap();
    assert_eq!(log.events.len(), 1);
    let torn = log.torn.unwrap();
    assert_eq!(torn.line, 21);
    // Everything up to the end of the accepted event is kept.
    assert!(
        src[..torn.keep_bytes].ends_with("type: run_started\n```\n"),
        "{:?}",
        &src[..torn.keep_bytes]
    );
}

#[test]
fn nothing_is_accepted_after_a_torn_block() {
    let mut src = log(&["seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_started\n"]);
    src.push_str("```event\nseq: 2\nat: 2026-12-14T06:00:03Z\n");
    src.push_str(&block(
        "seq: 2\nat: 2026-12-14T06:00:04Z\ntype: run_succeeded\n",
    ));
    let log = parse(&src).unwrap();
    assert_eq!(log.events.len(), 1);
    assert!(log.torn.is_some());
}

#[test]
fn unknown_event_type_or_field_is_corrupt() {
    for yaml in [
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_exploded\n",
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: step_started\nstep: a\nattempt: 1\nextra: 1\n",
        "seq: 1\nat: 2026-12-14T06:00:02Z\ntype: step_started\nstep: a\n",
        "seq: 1\nat: not-a-time\ntype: run_started\n",
        "at: 2026-12-14T06:00:02Z\ntype: run_started\n",
    ] {
        let err = parse(&log(&[yaml])).unwrap_err();
        assert!(
            matches!(err, RunLogError::Corrupt { line: 14, .. }),
            "{yaml:?}: {err}"
        );
    }
}

#[test]
fn inconsistent_fields_are_corrupt() {
    for body in [
        "type: occurrence_skipped\nreason: overlap\n",
        "type: occurrence_skipped\nreason: missed\nscheduled_for: 2026-12-14T06:01:00Z\n",
        "type: step_waiting\nreason: needs_approval\nstep: s\n",
        "type: step_waiting\nreason: needs_input\n",
        "type: step_waiting\nstep: s\nreason: needs_input\nwhat: before\n",
        "type: approved\nwhat: before\nby: ui\n",
        "type: approved\nstep: s\nwhat: procedure\nby: ui\n",
    ] {
        let yaml = format!("seq: 1\nat: 2026-12-14T06:00:02Z\n{body}");
        assert!(
            matches!(parse(&log(&[&yaml])), Err(RunLogError::Corrupt { .. })),
            "{body:?}"
        );
    }
}

#[test]
fn schema_versions() {
    let newer = HEADER
        .replace("schema: 1", "schema: 2")
        .replace("tz: Europe/Istanbul", "tz: X\nnew_field: 1");
    assert_eq!(parse(&newer), Err(RunLogError::NewerSchema { found: 2 }));
    let older = HEADER.replace("schema: 1", "schema: 0");
    assert_eq!(parse(&older), Err(RunLogError::OlderSchema { found: 0 }));
    let missing = HEADER.replace("schema: 1\n", "");
    assert!(matches!(parse(&missing), Err(RunLogError::Header { .. })));
}

#[test]
fn bad_header() {
    let unknown = HEADER.replace(
        "tz: Europe/Istanbul",
        "tz: Europe/Istanbul\nstatus: running",
    );
    let err = parse(&unknown).unwrap_err();
    assert!(matches!(err, RunLogError::Header { line: 9, .. }), "{err}");
    assert!(
        !err.to_string().contains("column"),
        "position is ours, not the parser's: {err}"
    );
    let bad_id = HEADER.replace("01JF8Z6Q3H7C2Y4B9K0M5N1P2R", "not-a-ulid");
    assert!(matches!(parse(&bad_id), Err(RunLogError::Header { .. })));
    assert!(matches!(
        parse("# no frontmatter\n"),
        Err(RunLogError::Header { line: 1, .. })
    ));
}

#[test]
fn crlf_log() {
    let src = log(&["seq: 1\nat: 2026-12-14T06:00:02Z\ntype: run_started\n"]).replace('\n', "\r\n");
    let log = parse(&src).unwrap();
    assert_eq!(log.events.len(), 1);
}

#[test]
fn other_code_blocks_are_not_events() {
    let mut src = log(&[]);
    src.push_str("\n```yaml\nseq: 1\n```\n");
    assert!(parse(&src).unwrap().events.is_empty());
}
