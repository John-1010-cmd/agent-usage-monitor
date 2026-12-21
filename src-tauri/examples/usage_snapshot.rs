//! One-shot field statistics only. No paths, file I/O, profiles or ledger.
//! The trusted caller streams 1..4 read-only snapshots, each framed by a
//! big-endian u32 byte count. The only output is a bounded numeric report.
//! A unique observed key is NOT proof of an independent billable response.
use agent_usage_monitor::{
    sync::Source,
    usage_snapshot::{Counter, MAX_BYTES, Report, analyze},
};
use serde::Serialize;
use std::{
    io::{self, Read},
    process::ExitCode,
};

// Deliberately list the original diagnostic fields. The desktop projection
// additionally contains dates, which must never go to this CLI.
#[derive(Serialize)]
struct NumericReport {
    files: u32,
    lines: u32,
    invalid: u32,
    tail: u32,
    primary_rows: u32,
    other_meter_rows: u32,
    counter_rows: u32,
    missing_key: u32,
    repeated_rows: u32,
    excluded_keys: u32,
    eligible_keys: u32,
    secondary_overlap: u32,
    fields: [Counter; 5],
}

fn summarize(source: Source, files: &[&[u8]]) -> Result<NumericReport, ()> {
    if !(1..=4).contains(&files.len()) {
        return Err(());
    }
    let Report {
        files,
        rejected_files,
        lines,
        invalid,
        tail,
        primary_rows,
        other_meter_rows,
        counter_rows,
        missing_key,
        repeated_rows,
        excluded_keys,
        eligible_keys,
        secondary_overlap,
        fields,
        ..
    } = analyze(source, files).map_err(|_| ())?;
    // The legacy protocol has no rejected-file counter. Never silently
    // turn a rejected frame into a successful partial result.
    if rejected_files != 0 {
        return Err(());
    }
    Ok(NumericReport {
        files,
        lines,
        invalid,
        tail,
        primary_rows,
        other_meter_rows,
        counter_rows,
        missing_key,
        repeated_rows,
        excluded_keys,
        eligible_keys,
        secondary_overlap,
        fields,
    })
}

fn frames(mut data: impl Read, source: Source) -> Result<NumericReport, ()> {
    let mut files = Vec::new();
    loop {
        let mut prefix = [0; 4];
        if data.read(&mut prefix[..1]).map_err(|_| ())? == 0 {
            break;
        }
        data.read_exact(&mut prefix[1..]).map_err(|_| ())?;
        let size = u32::from_be_bytes(prefix) as usize;
        if size > MAX_BYTES || size == 0 || files.len() >= 4 {
            return Err(());
        }
        let mut bytes = vec![0; size];
        data.read_exact(&mut bytes).map_err(|_| ())?;
        files.push(bytes);
    }
    let refs = files.iter().map(Vec::as_slice).collect::<Vec<_>>();
    summarize(source, &refs)
}

fn run() -> Result<(), ()> {
    let mut args = std::env::args_os().skip(1);
    let source = match args.next().as_deref().and_then(|v| v.to_str()) {
        Some("kimi") => Source::Kimi,
        Some("codex") => Source::Codex,
        _ => return Err(()),
    };
    if args.next().is_some() {
        return Err(());
    }
    let report = frames(io::stdin().lock(), source)?;
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|_| ())
}

fn main() -> ExitCode {
    if run().is_ok() {
        ExitCode::SUCCESS
    } else {
        eprintln!("INVALID");
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicts_held_and_zero_not_unknown() {
        let data=br#"{"type":"context.append_loop_event","agentId":"A","event":{"type":"step.end","turnId":"1","messageId":"2","uuid":"3","usage":{"output":5,"inputCacheRead":0}}}
{"type":"usage.record","usage":{"output":5}}
"#;
        let r = summarize(Source::Kimi, &[data, data]).unwrap();
        assert_eq!(
            (r.eligible_keys, r.repeated_rows, r.other_meter_rows),
            (1, 1, 2)
        );
        assert_eq!(
            (
                r.fields[1].n,
                r.fields[1].sum,
                r.fields[2].sum,
                r.fields[3].n
            ),
            (1, Some(0), Some(5), 0)
        );
        assert_eq!(r.fields[3].sum, None);
        let other = String::from_utf8_lossy(data).replace(":5", ":6");
        assert_eq!(
            summarize(Source::Kimi, &[data, other.as_bytes()])
                .unwrap()
                .excluded_keys,
            1
        );
    }
    #[test]
    fn secondary_cannot_add_tokens_and_mismatches_are_held() {
        let data=br#"{"type":"a","payload":{"response_id":"1","usage":{"input_tokens":20,"cached_input_tokens":17,"output_tokens":5,"reasoning_output_tokens":4,"total_tokens":25}}}
{"type":"a","payload":{"response_id":"1","token_usage":{"input_tokens":20,"cached_input_tokens":17,"output_tokens":5,"reasoning_output_tokens":4,"total_tokens":25}}}
{"type":"event_msg","payload":{"type":"token_count"}}
{"type":"a","payload":{"response_id":"2","usage":{"input_tokens":20,"cached_input_tokens":21,"output_tokens":5,"reasoning_output_tokens":4,"total_tokens":25}}}
"#;
        let r = summarize(Source::Codex, &[data]).unwrap();
        assert_eq!(
            (
                r.eligible_keys,
                r.excluded_keys,
                r.secondary_overlap,
                r.counter_rows
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(r.fields[4].sum, Some(25));
        let changed = String::from_utf8_lossy(data).replacen("17", "16", 1);
        assert_eq!(
            summarize(Source::Codex, &[changed.as_bytes()])
                .unwrap()
                .excluded_keys,
            2
        );
    }
    #[test]
    fn unknown_session_cannot_split_a_step_and_incompatible_sessions_exclude_it() {
        let row = r#"{"type":"context.append_loop_event","agentId":"a","event":{"type":"step.end","turnId":"b","messageId":"c","uuid":"d","usage":{"output":15}}}"#;
        for (sessions, expected) in [(vec!["a"], 1), (vec!["a", "b"], 0)] {
            let mut files = vec![format!("{row}\n")];
            for session in sessions {
                let named = row.replacen('{', &format!(r#"{{"sessionId":"{session}","#), 1);
                files.push(format!("{named}\n"));
            }
            let refs = files.iter().map(String::as_bytes).collect::<Vec<_>>();
            assert_eq!(
                summarize(Source::Kimi, &refs).unwrap().eligible_keys,
                expected
            );
        }
    }

    #[test]
    fn counter_with_standalone_meter_is_checked_without_summing_cumulative_info() {
        let report=summarize(Source::Codex,&[br#"{"type":"event_msg","payload":{"type":"token_count","response_id":"R","usage":{"input_tokens":50,"cached_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":1,"total_tokens":51},"info":{"total_token_usage":{"total_tokens":900}}}}
"#]).unwrap();
        assert_eq!(report.counter_rows, 1);
        assert_eq!(report.fields[4].sum, Some(51));
    }
    #[test]
    fn bounded_and_redacted() {
        use agent_usage_monitor::usage_snapshot::MAX_LINE_BYTES;
        assert!(summarize(Source::Kimi, &[&b"{}\n".repeat(513)]).is_err());
        assert!(summarize(Source::Kimi, &[&vec![b'x'; MAX_LINE_BYTES + 1]]).is_err());
        let mut full = vec![b' '; MAX_LINE_BYTES];
        full.extend_from_slice(b"\r\n");
        assert!(summarize(Source::Kimi, &[&full]).is_ok());
        let r = summarize(
            Source::Codex,
            &[b"{\"type\":\"private\",\"text\":\"private\"}\nprivate"],
        )
        .unwrap();
        assert_eq!(r.tail, 1);
        assert!(!serde_json::to_string(&r).unwrap().contains("private"));
    }

    #[test]
    fn framing_is_all_or_nothing_and_does_not_publish_days() {
        let data=br#"{"type":"context.append_loop_event","time":1735689600000,"agentId":"main","event":{"type":"step.end","turnId":"a","messageId":"b","uuid":"c","usage":{"output":1}}}
"#;
        let frame = [(data.len() as u32).to_be_bytes().as_slice(), data].concat();
        let report = frames(frame.repeat(4).as_slice(), Source::Kimi).unwrap();
        assert_eq!(
            (report.files, report.repeated_rows, report.eligible_keys),
            (4, 3, 1)
        );
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 13);
        assert!(json.get("days").is_none());
        assert!(!json.to_string().contains("2025-"));
        for bad in [
            vec![],
            vec![0, 0, 0],
            vec![0; 4],
            frame.repeat(5),
            frame[..frame.len() - 1].to_vec(),
            [frame.as_slice(), &[0, 0, 0, 1]].concat(),
            ((MAX_BYTES + 1) as u32).to_be_bytes().to_vec(),
        ] {
            assert!(frames(bad.as_slice(), Source::Kimi).is_err());
        }
        assert!(summarize(Source::Kimi, &[data, &b"{}\n".repeat(513)]).is_err());
    }
}
