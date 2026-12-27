use super::*;

#[test]
fn bp104_checked_unicode_ranges_reject_stale_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("invoice.rs");
    let source = "\u{feff}let имя = 42;\r\nlet x = 7;\r\n";
    fs::write(&path, source)?;
    let json = serde_json::json!({"message":"error","level":"error","spans":[{"file_name":"invoice.rs","is_primary":true,"line_start":1,"column_start":5,"line_end":2,"column_end":6,"text":[{"text":"let имя = 42;"},{"text":"let x = 7;"}]}],"children":[{"message":"partial","level":"help","spans":[{"file_name":"invoice.rs","is_primary":true,"line_start":1,"column_start":5,"suggested_replacement":"a"},{"file_name":"invoice.rs","is_primary":true,"line_start":2,"column_start":5,"suggested_replacement":"b"}]}]});
    let issue = Problem::from_rustc_json(&blueprint_infrastructure::storage::Disk, &json.to_string(), dir.path()).context("diagnostic")?;
    assert!(issue.suggestions.is_empty());
    let loc = issue.location.context("location")?;
    assert_eq!(
        &source[loc.checked_range(source).context("unicode range")?],
        "имя = 42;\r\nlet x"
    );
    assert!(loc.checked_range(&source.replace("7;", "9;")).is_none());
    Ok(())
}

#[cfg(windows)]
#[test]
#[ignore = "requires GPUI and real Cargo diagnostics"]
fn bp104_from_call_to_diagnostic_apply_recheck_undo_and_back() -> Result<()> {
    use super::super::checks::Phase;
    let temp = tempfile::tempdir()?;
    let manifest = crate::project::create_cargo_project(
        temp.path(),
        "fix_test",
        crate::project::ProjectKind::Binary,
    )?;
    let main = manifest
        .parent()
        .context("root")?
        .join("src/main.rs")
        .canonicalize()?;
    let other = main.with_file_name("billing.rs");
    let bad =
        "pub fn send(){\n    let total = 3_i64;\n    total += 1;\n    println!(\"{}\",total);\n}\n";
    fs::write(&main, "mod billing;\nfn main(){billing::send();}\n")?;
    fs::write(&other, bad)?;
    let project = CargoProject::open(&manifest)?;
    let target = project.preferred_target(&manifest).context("target")?;
    run_window_test(
        move |cx| {
            cx.open_window(
                gpui::WindowOptions {
                    show: false,
                    focus: false,
                    ..Default::default()
                },
                move |w, cx| {
                    cx.new(|cx| {
                        let mut e = Editor::new(w, cx);
                        e.welcome = false;
                        e.session.project = Some(project);
                        e.session.target = Some(target);
                        e
                    })
                },
            )
        },
        move |cx, h| {
            let check = |e: &mut Editor, cx: &mut gpui::Context<Editor>| -> Result<()> {
                let drain = |e: &mut Editor, cx: &mut gpui::Context<Editor>| -> Result<()> {
                    let deadline = std::time::Instant::now() + Duration::from_secs(40);
                    while e.session.job.is_some() {
                        ensure!(std::time::Instant::now() < deadline, "Cargo timeout");
                        e.poll_jobs(cx);
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                };
                e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                let call = *e.session.graph()
                    .nodes
                    .iter()
                    .find(|(_, n)| n.display_name().contains("send"))
                    .context("call")?
                    .0;
                e.selected = Some(call);
                e.execute(true, cx);
                drain(e, cx)?;
                assert_eq!(e.session.checks.cargo, Phase::Failed, "{}", e.console);
                e.next_problem()?;
                assert_eq!(e.session.document.as_ref().context("other")?.identity, other);
                assert_eq!(
                    e.session.problems[e.problem.index.context("index")?]
                        .code
                        .as_deref(),
                    Some("E0384")
                );
                let view = e.problem.view.as_ref().context("source")?;
                assert!(view.text[view.highlight.clone().context("range")?].contains("total"));
                let preview = e.problem.preview.as_ref().context("preview")?;
                assert!(preview.applicable && preview.after.contains("let mut total"));
                assert_eq!(fs::read_to_string(&other)?, bad);
                fs::write(&other, format!("{bad}// external\n"))?;
                assert!(e.apply_problem_fix(cx).is_err());
                assert!(fs::read_to_string(&other)?.contains("// external"));
                fs::write(&other, bad)?;
                e.apply_problem_fix(cx)?;
                drain(e, cx)?;
                assert_eq!(e.session.checks.cargo, Phase::Passed, "{} {}", e.status, e.console);
                assert!(e.session.problems.is_empty() && e.problem.view.is_none());
                assert_eq!(
                    fs::read_to_string(&other)?,
                    bad.replace("let total", "let mut total")
                );
                e.history(false);
                assert_eq!(fs::read_to_string(&other)?, bad);
                e.history(true);
                assert!(fs::read_to_string(&other)?.contains("let mut total"));
                e.back();
                assert_eq!(e.session.document.as_ref().context("main")?.identity, main);
                assert_eq!(e.selected, Some(call));
                fs::write(
                    &other,
                    "pub fn send(){let total:i64=true; println!(\"{}\",total);}\n",
                )?;
                e.execute(true, cx);
                drain(e, cx)?;
                e.next_problem()?;
                let (out, pin) = e.problem.pin.context("expected a type error at Value")?;
                assert!(!out);
                assert_eq!(Some(pin.node), e.selected);
                assert!(
                    e.session.graph()
                        .links
                        .iter()
                        .any(|l| l.to == pin && e.session.graph().check_link(*l).is_err())
                );
                let outside = temp.path().join("outside.rs");
                fs::write(&outside, "let x = true;\n")?;
                let json = serde_json::json!({"message":"external","level":"error","spans":[{"file_name":outside,"is_primary":true,"line_start":1,"column_start":9,"line_end":1,"column_end":13,"text":[{"text":"let x = true;"}]}]});
                e.session.problems.push(
                    Problem::from_rustc_json(&blueprint_infrastructure::storage::Disk, &json.to_string(), temp.path()).context("external")?,
                );
                e.open_problem(e.session.problems.len() - 1)?;
                assert!(e.problem.showing && e.problem.preview.is_none());
                assert_eq!(
                    e.problem.view.as_ref().context("external source")?.text,
                    "let x = true;\n"
                );
                assert_eq!(e.session.document.as_ref().context("active")?.identity, other);
                Ok(())
            };
            h.update(cx, |e, _, cx| check(e, cx))??;
            Ok(())
        },
    )
}
