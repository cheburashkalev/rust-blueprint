use super::*;

#[test]
fn clear_while_running_keeps_program_kind_and_raw_transcript() {
    let first = "Finished dev profile\n    Running app.exe\nold output\npartial";
    let raw = format!("{first} line\nwarning: program text\nerror: program text\n");
    let mut panel = Panel {
        stream: Stream::Program,
        paused: true,
        input_active: true,
        ..Panel::default()
    };
    panel.clear(first.len());
    assert_eq!(panel.stream, Stream::Program);
    assert!(panel.paused && panel.input_active);
    for query in ["", "error:"] {
        assert!(panel.log.sync(
            &raw,
            &panel.reports,
            Options {
                stream: panel.stream,
                query: query.into(),
                start: panel.start,
                ..Options::default()
            },
        ));
        let rows = &panel.log.rows;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].text, " line");
        assert_eq!(rows[0].number, 2);
        assert_eq!(rows[2].number, 4);
        assert!(rows.iter().all(|r| r.kind == Kind::Output));
    }
    assert_eq!(panel.log.hits.len(), 1);
    assert!(raw.starts_with(first));
}

#[test]
fn clear_does_not_drop_completed_status_or_change_build_classification() {
    let first = "Cargo command: cargo build\n";
    let raw = format!("{first}warning: build warning\n");
    let mut panel = Panel::default();
    panel.finish(raw.len(), "Cargo exited with exit code: 0", true);
    panel.clear(first.len());
    assert_eq!(
        panel.outcome.as_ref().map(|(_, text)| text.as_str()),
        Some("Cargo exited with exit code: 0")
    );
    panel.log.sync(
        &raw,
        &panel.reports,
        Options {
            stream: Stream::Warnings,
            start: panel.start,
            ..Options::default()
        },
    );
    assert_eq!(panel.log.rows.len(), 1);
    assert_eq!(panel.log.rows[0].kind, Kind::Warning(None));
}
