#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Modified,
    Checking,
    Passed,
    Failed,
    Stale,
}
impl Phase {
    pub fn invalidate(&mut self) {
        *self = match self {
            Self::Idle | Self::Modified => Self::Modified,
            _ => Self::Stale,
        }
    }
}

#[derive(Default)]
pub struct Checks {
    pub local_error: Option<String>,
    pub has_node_errors: bool,
    pub cargo: Phase,
    // Run and Check share a worker. A successful Run does not check all targets.
    checking_workspace: bool,
    obsolete: bool,
}

impl Checks {
    pub fn invalidate(&mut self) {
        self.obsolete = true;
        self.cargo.invalidate();
    }
    pub fn start(&mut self, check: bool) {
        self.obsolete = false;
        self.checking_workspace = check;
        if check {
            self.cargo = Phase::Checking;
        }
    }
    pub fn accepts_results(&self) -> bool {
        !self.obsolete
    }
    pub fn finish(&mut self, result: Option<&str>) {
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
