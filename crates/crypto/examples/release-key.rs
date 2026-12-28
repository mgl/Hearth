//! The key that signs releases (CONTRIBUTING.md):
//!
//!   release-key generate      prints a new private key, then its public one
//!   release-key sign <file>   writes <file>.sig, with the keys PRIVATE and
//!                             PUBLIC of the environment

use hearth_crypto::release;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["generate"] => {
            let (private, public) = release::generate();
            println!("{private}\n{public}");
            Ok(())
        }
        ["sign", file] => sign(file),
        _ => Err("usage: release-key generate | sign <file>".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn sign(file: &str) -> Result<(), String> {
    let key = |name| std::env::var(name).map_err(|_| format!("{name} is missing"));
    let list = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let signature = release::sign(&key("PRIVATE")?, &key("PUBLIC")?, &list)
        .map_err(|e| format!("the private key is not that of the public one: {e}"))?;
    std::fs::write(format!("{file}.sig"), signature).map_err(|e| format!("{file}.sig: {e}"))
}
