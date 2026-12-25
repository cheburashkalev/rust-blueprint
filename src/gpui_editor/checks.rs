//! The lifetime of a check is independent from the console and from file navigation.
use super::Editor;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    Idle,
    Modified,
    Checking,
    Passed,
    Failed,
    Stale,
}
impl Phase {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Modified => "Modified",
            Self::Checking => "Checking…",
            Self::Passed => "OK",
            Self::Failed => "Error",
            Self::Stale => "Stale",
        }
    }
    pub(super) fn color(self) -> u32 {
        match self {
            Self::Idle => 0xa2adb8,
            Self::Modified => 0xffce83,
            Self::Checking => 0x87cfff,
            Self::Passed => 0x8ddbaf,
            Self::Failed => 0xff9595,
            Self::Stale => 0xf5b378,
        }
    }
    pub(super) fn invalidate(&mut self) {
        *self = match self {
            Self::Idle | Self::Modified => Self::Modified,
            _ => Self::Stale,
        }
    }
}

#[derive(Default)]
pub(super) struct Checks {
    pub local_error: Option<String>,
    pub has_node_errors: bool,
    pub cargo: Phase,
    // Run and Check share a worker. A successful Run does not check all targets.
    checking_workspace: bool,
    obsolete: bool,
}

impl Checks {
    pub(super) fn start(&mut self, check: bool) {
        self.obsolete = false;
        self.checking_workspace = check;
        if check {
            self.cargo = Phase::Checking;
        }
    }
    pub(super) fn accepts_results(&self) -> bool {
        !self.obsolete
    }
    pub(super) fn finish(&mut self, result: Option<&str>) {
        if self.checking_workspace && !self.obsolete {
            self.cargo = match result {
                Some(crate::project::CHECK_PASSED) => Phase::Passed,
                Some("Stopped") => Phase::Stale,
                _ => Phase::Failed,
            };
        }
        self.checking_workspace = false;
    }
}
impl Editor {
    pub(super) fn invalidate_checks(&mut self) {
        self.problem = Default::default();
        self.checks.obsolete = true;
        self.checks.cargo.invalidate();
        self.analyzer.invalidate();
        self.semantic_pins.invalidate();
        self.problems.clear();
        self.preflight.clear();
        self.node_issues.clear();
        self.ownership.clear();
        self.moved_fields.clear();
    }
    pub(super) fn check_labels(&self) -> Vec<(&'static str, Phase)> {
        let mut result = Vec::new();
        if self.has_canvas() {
            let bad = self.checks.local_error.is_some()
                || !self.preflight.is_empty()
                || self.checks.has_node_errors;
            result.push(("Graph", if bad { Phase::Failed } else { Phase::Passed }));
        }
        if self.document.is_some() {
            result.push(("Rust", self.analyzer.phase));
        }
        if self.project.is_some() {
            result.push(("Cargo", self.checks.cargo));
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
                            e.project = Some(project);
                            e.target = Some(target);
                            e
                        })
                    },
                )
            },
            move |cx, h| {
                h.update(cx, |e, _, cx| -> Result<()> {
                    let drain = |e: &mut Editor, cx: &mut gpui::Context<Editor>| -> Result<()> {
                        let deadline = Instant::now() + Duration::from_secs(40);
                        while e.job.is_some() {
                            ensure!(Instant::now() < deadline, "Cargo timeout");
                            e.poll_jobs(cx);
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    };
                    e.install_document(Document::open(&main)?, Some(0))?;
                    assert!(e.check_labels().contains(&("Graph", Phase::Passed)));
                    e.execute(true, cx);
                    assert_eq!(e.checks.cargo, Phase::Checking, "{}", e.status);
                    drain(e, cx)?;
                    assert_eq!(e.checks.cargo, Phase::Failed, "{}", e.console);
                    assert!(
                        e.problems
                            .iter()
                            .any(|p| p.code.as_deref() == Some("E0308")),
                        "{}",
                        e.console
                    );
                    e.open_source(&other, Some(0))?;
                    assert!(e.check_labels().contains(&("Graph", Phase::Failed)));
                    e.execute(true, cx);
                    assert!(e.job.is_some(), "{}", e.status);
                    drain(e, cx)?;
                    assert_eq!(e.checks.cargo, Phase::Failed);
                    assert!(
                        e.problems
                            .iter()
                            .any(|p| p.code.as_deref() == Some("E0308"))
                    );
                    e.open_source(&main, Some(0))?;
                    e.execute(true, cx);
                    assert!(e.job.is_some());
                    let id = *e.graph.nodes.keys().next().context("node")?;
                    e.graph.notes.insert(id, "draft".into());
                    e.changed();
                    assert_eq!(e.checks.cargo, Phase::Stale);
                    drain(e, cx)?;
                    assert!(e.problems.is_empty());
                    assert_eq!(e.checks.cargo, Phase::Stale);
                    e.history(false);
                    fs::write(&other, "pub fn send(){println!(\"ok\");}\n")?;
                    e.execute(true, cx);
                    drain(e, cx)?;
                    assert_eq!(e.checks.cargo, Phase::Passed, "{}", e.console);
                    assert!(e.problems.is_empty());
                    let link = *e.graph.links.first().context("call link")?;
                    e.graph.links.push(link);
                    e.changed();
                    assert!(e.check_labels().contains(&("Graph", Phase::Failed)));
                    e.execute(true, cx);
                    assert!(e.job.is_none());
                    Ok(())
                })??;
                Ok(())
            },
        )
    }
}
