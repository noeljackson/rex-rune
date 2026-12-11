//! The installed Rex CLI used by explicit local actions.
use std::path::PathBuf;

pub(super) fn user_executable() -> Option<PathBuf> {
    let directory = std::env::var_os("XDG_BIN_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local/bin"))
        })?;
    let path = directory.join("rex");
    path.is_file().then_some(path)
}

#[cfg(not(test))]
pub(super) fn start_local_server(endpoint: &str) -> Result<(), String> {
    use std::{ffi::OsStr, io::ErrorKind, process::Stdio, time::Duration};
    use tokio::process::Command;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let spawn = |program: &OsStr| {
            Command::new(program)
                .args(["--autostart=false", "--server", endpoint, "server", "start"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
        };
        let child = match spawn(OsStr::new("rex")) {
            Err(error) if error.kind() == ErrorKind::NotFound => match user_executable() {
                Some(path) => spawn(path.as_os_str()),
                None => Err(error),
            },
            result => result,
        }
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => "Install the Rex CLI on this machine and try again.".into(),
            _ => format!("Couldn't run the Rex CLI: {error}"),
        })?;
        let output = tokio::time::timeout(Duration::from_secs(25), child.wait_with_output())
            .await
            .map_err(|_| "The Rex command timed out.".to_owned())?
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(|| output.status.to_string(), str::to_owned))
    })
}
