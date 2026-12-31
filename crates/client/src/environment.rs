//! The passphrase that the environment gives (`HEARTH_PASSPHRASE`). The app
//! takes it out at once: what it starts later, a browser for a link or a
//! program that helps to install, inherits the environment, and has no use
//! for it. Only the app started again gets it, by name.

use std::process::Command;
use std::sync::OnceLock;

const NAME: &str = "HEARTH_PASSPHRASE";

/// What [`take_passphrase`] found.
static TAKEN: OnceLock<Option<String>> = OnceLock::new();

/// The passphrase of the environment, which no longer has it afterwards.
///
/// To call first in `main`, before the program has another thread: one that
/// reads the environment meanwhile could read anything.
#[expect(unsafe_code, reason = "the environment has no safe way to change")]
pub fn take_passphrase() -> Option<String> {
    let given = std::env::var(NAME).ok().filter(|p| !p.is_empty());
    // SAFETY: the caller is the start of `main`: no other thread exists yet
    // that could read or change the environment
    unsafe { std::env::remove_var(NAME) };
    TAKEN.get_or_init(|| given).clone()
}

/// What starts the app again: it alone is given the passphrase that the
/// environment held, for the app to open its profiles as before.
pub(crate) fn app(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut app = Command::new(program);
    if let Some(Some(passphrase)) = TAKEN.get() {
        app.env(NAME, passphrase);
    }
    app
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "HEARTH_TEST_TAKES_PASSPHRASE";

    /// The environment of a program is not for a test to change while others
    /// run: this one runs alone in a program of its own, started with a
    /// passphrase.
    #[test]
    fn the_passphrase_leaves_the_environment_and_goes_to_the_app_started_again() {
        let name = "environment::tests::\
                    the_passphrase_leaves_the_environment_and_goes_to_the_app_started_again";
        if std::env::var_os(CHILD).is_none() {
            assert_eq!(app("hearth").get_envs().count(), 0, "none was given");
            for (given, taken) in [("secret", "secret"), ("", "none")] {
                let alone = Command::new(std::env::current_exe().unwrap())
                    .args([name, "--exact", "--test-threads=1"])
                    .env(NAME, given)
                    .env(CHILD, taken)
                    .output()
                    .unwrap();
                let said = String::from_utf8_lossy(&alone.stdout);
                assert!(alone.status.success(), "{said}");
                assert!(said.contains("1 passed"), "{said}");
            }
            return;
        }
        let taken = Some(std::env::var(CHILD).unwrap()).filter(|t| t != "none");
        assert_eq!(take_passphrase(), taken);
        assert!(std::env::var_os(NAME).is_none());
        assert_eq!(take_passphrase(), taken, "it is still known");
        let again = app("hearth");
        assert_eq!(again.get_program(), "hearth");
        let envs: Vec<_> = again.get_envs().collect();
        match &taken {
            Some(p) => assert_eq!(envs, [(NAME.as_ref(), Some(p.as_ref()))]),
            None => assert_eq!(envs, []),
        }
        // what the app starts otherwise finds nothing
        #[cfg(unix)]
        {
            let inherits = Command::new("/bin/sh")
                .args(["-c", &format!("printf %s \"${NAME}\"")])
                .output()
                .unwrap();
            assert_eq!(inherits.stdout, b"");
        }
    }
}
