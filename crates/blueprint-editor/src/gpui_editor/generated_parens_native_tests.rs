use super::*;
use anyhow::ensure;
use std::{collections::BTreeMap, path::PathBuf, time::{Duration, Instant}};

fn poll(e: &mut Editor, cx: &mut Context<Editor>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(100);
    ensure!(e.session.job.is_some(), "Cargo did not start: {}", e.status);
    while e.session.job.is_some() {
        e.poll_jobs(cx);
        ensure!(Instant::now() < deadline, "Cargo did not finish: {}", e.status);
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
#[ignore = "uses native hidden Windows GPUI Check and Run on two disposable Snake copies"]
fn native_snake_check_and_run_after_generated_parens_cleanup() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("BLUEPRINT_PARENS_SMOKE").context("two scratch copies required")?)
        .canonicalize()?;
    ensure!(root.file_name().is_some_and(|p| p == "generated-parens-smoke"), "not the scratch folder");
    run_window_test(
        |cx| {
            input::init(cx);
            shortcuts::bind(cx);
            cx.open_window(WindowOptions { show: false, focus: false, ..Default::default() }, |w, cx| {
                cx.new(|cx| {
                    let mut e = Editor::new(w, cx);
                    e.settings = Settings::default();
                    e.welcome = false;
                    e
                })
            })
        },
        move |cx, handle| {
            let mut checks = Vec::new();
            let mut scores = Vec::new();
            for mode in ["before", "after"] {
                let scratch = root.join(mode);
                let manifest = scratch.join("Cargo.toml");
                let path = scratch.join("src").join("main.rs");
                handle.update(cx, |e, _, cx| -> Result<()> {
                    let project = crate::project::CargoProject::open_blueprint(&manifest)?;
                    e.session.target = project.preferred_target(&manifest);
                    e.session.project = Some(project);
                    let doc = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                    let function = doc.functions.items.iter().position(|f| f.name == "main")
                        .context("main function")?;
                    let original = doc.source.clone();
                    e.install_document(doc, Some(function))?;
                    assert_eq!(e.session.function, function);
                    if mode == "after" {
                        let statements_before = e.session.graph().clone();
                        e.save()?;
                        let updated = Document::open_with(&blueprint_infrastructure::storage::Disk, &path)?;
                        ensure!(updated.source != original, "Save did not regenerate parentheses");
                        let old = crate::project::reverse::Functions::parse(&original)?;
                        let old_range = old.items[function].item_range.clone();
                        let new_range = updated.functions.items[function].item_range.clone();
                        assert_eq!(&original[..old_range.start], &updated.source[..new_range.start]);
                        assert_eq!(&original[old_range.end..], &updated.source[new_range.end..]);
                        assert_eq!(updated.select_graph(function)?, statements_before);
                        e.install_document(updated, Some(function))?;
                    }
                    e.execute(true, cx);
                    poll(e, cx)?;
                    ensure!(e.session.checks.cargo == checks::Phase::Passed, "Check failed: {}", e.console);
                    let mut warnings = BTreeMap::new();
                    let mut parens_lines = Vec::new();
                    for problem in &e.session.problems {
                        ensure!(problem.severity != crate::project::Severity::Error, "{problem:?}");
                        if let Some(ref code) = problem.code {
                            *warnings.entry(code.clone()).or_insert(0usize) += 1;
                            if code == "unused_parens" && let Some(location) = &problem.location {
                                parens_lines.push(location.line);
                            }
                        }
                    }
                    eprintln!("{mode} Check: unused_parens lines {parens_lines:?}; warnings {warnings:?}");
                    checks.push(warnings);
                    let before_run = std::fs::read_to_string(&path)?;
                    e.execute(false, cx);
                    poll(e, cx)?;
                    assert_eq!(std::fs::read_to_string(&path)?, before_run);
                    ensure!(e.console.contains("exit code: 0"), "Run did not exit successfully: {}", e.console);
                    let score = e.console.lines().map(str::trim).find(|line| *line == "100")
                        .context("Expected Snake score 100")?.to_owned();
                    eprintln!("{mode} Run: score {score}, exit code: 0");
                    scores.push(score);
                    Ok(())
                })??;
            }
            assert_eq!(scores, ["100", "100"]);
            assert_eq!(checks[0].remove("unused_parens"), Some(11));
            assert_eq!(checks[1].remove("unused_parens"), None);
            assert_eq!(checks[0], checks[1]);
            Ok(())
        },
    )
}
