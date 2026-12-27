use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

/// An unexecuted Cargo invocation. Native hosts resolve the Cargo executable
/// and apply process flags only when turning this plan into a child process.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CargoInvocation {
    directory: PathBuf,
    arguments: Vec<OsString>,
    environment: BTreeMap<OsString, OsString>,
}

impl CargoInvocation {
    pub fn new(dir: &Path) -> Self {
        Self { directory: dir.to_owned(), arguments: Vec::new(), environment: BTreeMap::new() }
    }

    pub fn arg(&mut self, argument: impl AsRef<OsStr>) -> &mut Self {
        self.arguments.push(argument.as_ref().to_owned());
        self
    }

    pub fn args<I, S>(&mut self, arguments: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.arguments.extend(arguments.into_iter().map(|arg| arg.as_ref().to_owned()));
        self
    }

    pub fn current_dir(&mut self, directory: impl AsRef<Path>) -> &mut Self {
        self.directory = directory.as_ref().to_owned();
        self
    }

    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.environment.insert(key.as_ref().to_owned(), value.as_ref().to_owned());
        self
    }

    pub fn directory(&self) -> &Path { &self.directory }
    pub fn arguments(&self) -> &[OsString] { &self.arguments }
    pub fn environment(&self) -> &BTreeMap<OsString, OsString> { &self.environment }

    #[cfg(any(test, feature = "test-support"))]
    pub fn output(&self) -> std::io::Result<std::process::Output> {
        let mut command = std::process::Command::new(
            std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
        );
        command.current_dir(self.directory()).args(self.arguments()).envs(self.environment());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command.output()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn capture_for_test(&self) -> std::io::Result<CargoOutput> {
        let output = self.output()?;
        Ok(CargoOutput { success: output.status.success(), stdout: output.stdout, stderr: output.stderr })
    }
}

pub struct CargoOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
