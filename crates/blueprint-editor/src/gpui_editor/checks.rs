use crate::gpui_editor::graphite as theme;
use super::Editor;
#[cfg(test)]
use blueprint_application::checks::Checks;
pub(super) use blueprint_application::checks::Phase;

pub(super) trait PhaseStyle {
    fn label(self) -> &'static str;
    fn color(self) -> u32;
}
impl PhaseStyle for Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Modified => "Modified",
            Self::Checking => "Checking…",
            Self::Passed => "OK",
            Self::Failed => "Error",
            Self::Stale => "Stale",
        }
    }
    fn color(self) -> u32 {
        match self {
            Self::Idle => theme::QUIET,
            Self::Modified => theme::WARNING,
            Self::Checking => theme::ACCENT,
            Self::Passed => theme::RUN,
            Self::Failed => theme::ERROR,
            Self::Stale => theme::WARNING,
        }
    }
}
impl Editor {
    pub(super) fn invalidate_checks(&mut self) {
        self.session.invalidate_checks();
        self.clear_diagnostic_views();
    }

    pub(super) fn clear_diagnostic_views(&mut self) {
        self.problem = Default::default();
        self.ownership.clear();
    }

    pub(super) fn check_labels(&self) -> Vec<(&'static str, Phase)> {
        let mut result = Vec::new();
        if self.session.has_canvas() {
            let bad = self.session.checks.local_error.is_some()
                || !self.session.preflight.is_empty()
                || self.session.checks.has_node_errors;
            result.push(("Graph", if bad { Phase::Failed } else { Phase::Passed }));
        }
        if self.session.document.is_some() {
            result.push(("Rust", self.session.analyzer.phase));
        }
        if self.session.project.is_some() {
            result.push(("Cargo", self.session.checks.cargo));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bp103_run_does_not_certify_workspace_and_cancel_is_stale() {
        let mut c = Checks::default();
        c.cargo.invalidate();
        assert_eq!(c.cargo, Phase::Modified);
        c.start(false);
        c.finish(Some("Cargo exited with exit code: 0"));
        assert_eq!(c.cargo, Phase::Modified);
        c.start(true);
        c.finish(Some("Stopped"));
        assert_eq!(c.cargo, Phase::Stale);
        c.start(true);
        c.finish(None);
        assert_eq!(c.cargo, Phase::Failed);
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "runs real cargo check inside a GPUI window"]
    fn bp103_workspace_error_edit_during_check_then_pass() -> anyhow::Result<()> {
        use crate::gpui_editor::*;
        use anyhow::ensure;
        use std::{
            fs,
            time::{Duration, Instant},
        };
        let temp = tempfile::tempdir()?;
        let manifest = crate::project::create_cargo_project(
            temp.path(),
            "status_test",
            crate::project::ProjectKind::Binary,
        )?;
        let main = manifest
            .parent()
            .context("root")?
            .join("src/main.rs")
            .canonicalize()?;
        let other = main.with_file_name("billing.rs");
        fs::write(&main, "mod billing;\nfn main(){billing::send();}\n")?;
        fs::write(
            &other,
            "pub fn send(){let total:i64=true; println!(\"{}\",total);}\n",
        )?;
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
                h.update(cx, |e, _, cx| -> Result<()> {
                    let drain = |e: &mut Editor, cx: &mut gpui::Context<Editor>| -> Result<()> {
                        let deadline = Instant::now() + Duration::from_secs(40);
                        while e.session.job.is_some() {
                            ensure!(Instant::now() < deadline, "Cargo timeout");
                            e.poll_jobs(cx);
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    };
                    e.install_document(Document::open_with(&blueprint_infrastructure::storage::Disk, &main)?, Some(0))?;
                    assert!(e.check_labels().contains(&("Graph", Phase::Passed)));
                    e.execute(true, cx);
                    assert_eq!(e.session.checks.cargo, Phase::Checking, "{}", e.status);
                    drain(e, cx)?;
                    assert_eq!(e.session.checks.cargo, Phase::Failed, "{}", e.console);
                    assert!(
                        e.session
                            .problems
                            .iter()
                            .any(|p| p.code.as_deref() == Some("E0308")),
                        "{}",
                        e.console
                    );
                    e.open_source(&other, Some(0))?;
                    assert!(e.check_labels().contains(&("Graph", Phase::Failed)));
                    e.execute(true, cx);
                    assert!(e.session.job.is_some(), "{}", e.status);
                    drain(e, cx)?;
                    assert_eq!(e.session.checks.cargo, Phase::Failed);
                    assert!(
                        e.session
                            .problems
                            .iter()
                            .any(|p| p.code.as_deref() == Some("E0308"))
                    );
                    e.open_source(&main, Some(0))?;
                    e.execute(true, cx);
                    assert!(e.session.job.is_some());
                    let id = *e.session.graph().nodes.keys().next().context("node")?;
                    e.session.fixture_graph_mut().notes.insert(id, "draft".into());
                    e.changed();
                    assert_eq!(e.session.checks.cargo, Phase::Stale);
                    drain(e, cx)?;
                    assert!(e.session.problems.is_empty());
                    assert_eq!(e.session.checks.cargo, Phase::Stale);
                    e.history(false);
                    fs::write(&other, "pub fn send(){println!(\"ok\");}\n")?;
                    e.execute(true, cx);
                    drain(e, cx)?;
                    assert_eq!(e.session.checks.cargo, Phase::Passed, "{}", e.console);
                    assert!(e.session.problems.is_empty());
                    let link = *e.session.graph().links.first().context("call link")?;
                    e.session.fixture_graph_mut().links.push(link);
                    e.changed();
                    assert!(e.check_labels().contains(&("Graph", Phase::Failed)));
                    e.execute(true, cx);
                    assert!(e.session.job.is_none());
                    Ok(())
                })??;
                Ok(())
            },
        )
    }
}
