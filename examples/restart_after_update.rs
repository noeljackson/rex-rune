//! Native test entry point for `scripts/restart-after-update-x11.py` and
//! `scripts/restart-after-update-wayland-private.py`.
//!
//! Restart to finish quits through Rune's fast exit, whose last step hands the installed
//! binary to the restart given to `app::run`. By default that restart only reports the binary
//! it was handed. With `REX_RESTART_INTO` set it checks that binary, then runs the app's own
//! restart (`app::exit::restart_with`, what `main` uses) on the program named there instead,
//! so a script can see the process replaced, or a failure reported with status 1.

#[cfg(all(feature = "ui", target_os = "linux"))]
#[path = "../src/app/mod.rs"]
// This entry point stops at the restart path instead of running the installer.
#[allow(dead_code, unused_imports)]
mod app;

#[cfg(all(feature = "ui", target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    use rex_rune::{
        connection::Options,
        update::pacman::{CLIENT, Outcome},
    };
    use std::io::Write;

    let options = Options::from_command_line();
    anyhow::ensure!(
        options.config.is_some() && options.endpoint.is_some(),
        "run through scripts/restart-after-update-x11.py"
    );
    rex_rune::platform::init();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let into = std::env::var_os("REX_RESTART_INTO").map(std::path::PathBuf::from);
    let restart: app::exit::Restart = Box::new(move |binary| {
        let expected = binary == std::path::Path::new(CLIENT);
        if expected {
            println!("fast exit restart received {}", binary.display());
        } else {
            eprintln!(
                "fast exit restart received {}, not {CLIENT}",
                binary.display()
            );
        }
        // Rune ends the process the moment this returns, and the real restart replaces it.
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        if !expected {
            app::platform::end_now(1);
        }
        if let Some(into) = into {
            app::exit::restart_with(args)(into);
        }
    });
    app::run(
        options,
        None,
        |workspace| {
            workspace.finish_pacman_update(Outcome::Installed);
            workspace.open_updates_settings();
        },
        restart,
    )?;
    // Only a headless run, or a loop that ended without a quit, gets here; neither restarts.
    // A startup or display error exits 1 inside app::run.
    anyhow::bail!("app::run returned instead of ending the process")
}

#[cfg(not(all(feature = "ui", target_os = "linux")))]
fn main() {}
