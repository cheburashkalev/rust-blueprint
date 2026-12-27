use blueprint_application::project::{CargoInvocation, CargoOutput};
use std::{path::Path, process::Command};

pub(crate) fn materialize_cargo(spec: &CargoInvocation) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(spec.directory()).args(spec.arguments()).envs(spec.environment());
    hide_console(&mut command);
    command
}

pub(crate) fn command_output(spec: &CargoInvocation) -> std::io::Result<CargoOutput> {
    let output = materialize_cargo(spec).output()?;
    Ok(CargoOutput { success: output.status.success(), stdout: output.stdout, stderr: output.stderr })
}

pub(crate) fn cargo_command(dir: &Path) -> Command {
    materialize_cargo(&CargoInvocation::new(dir))
}

pub(crate) fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialization_preserves_arg_order_directory_and_env_without_starting_cargo() {
        let work = Path::new("example workspace");
        let mut spec = CargoInvocation::new(Path::new("unused"));
        spec.current_dir(work)
            .args(["run", "--bin", "sample", "--", "two words", "<&>"])
            .env("RUST_BLUEPRINT_TEST_ARG", "opaque value");
        let native = materialize_cargo(&spec);
        assert_eq!(native.get_current_dir(), Some(work));
        assert_eq!(native.get_args().collect::<Vec<_>>(), spec.arguments().iter().map(|arg| arg.as_os_str()).collect::<Vec<_>>());
        assert!(native.get_envs().any(|(key, value)| key == "RUST_BLUEPRINT_TEST_ARG" && value == Some(std::ffi::OsStr::new("opaque value"))));
    }
}
