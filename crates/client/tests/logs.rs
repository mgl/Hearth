//! The log file of the app. Its own test binary: the log and the panic hook
//! are those of the whole process.

use hearth_client::logs;

#[test]
fn the_file_tells_what_went_wrong_and_quotes_nobody() {
    let dir = std::env::temp_dir().join(format!("hearth-log-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    logs::start();
    tracing::info!(target: "hearth_client", "before the profile is known");
    assert_eq!(logs::file(), None);
    logs::keep(&dir);
    let file = logs::file().unwrap();
    assert_eq!(file, dir.join("logs").join("hearth.log"));
    let read = || std::fs::read_to_string(&file).unwrap();
    let version = format!("Hearth {} on ", env!("CARGO_PKG_VERSION"));
    assert!(read().contains(&version), "{}", read());

    let detail = || tracing::debug!(target: "hearth_client", "a detail");
    detail();
    assert!(!logs::detailed() && !read().contains("a detail"));
    logs::set_detailed(true);
    detail();
    assert!(logs::detailed());
    assert_eq!(read().matches("a detail").count(), 1);
    logs::set_detailed(false);
    detail();
    assert!(!logs::detailed());
    assert_eq!(read().matches("a detail").count(), 1);

    let secret = std::hint::black_box("see you at noon");
    let quoting = std::thread::Builder::new().name("quoting".into());
    let quoting = quoting
        .spawn(move || panic!("cannot cut {secret:?}"))
        .unwrap();
    assert!(quoting.join().is_err());
    assert!(
        std::thread::spawn(|| panic!("no such state"))
            .join()
            .is_err()
    );
    let log = read();
    assert!(log.contains("panic in thread quoting at "), "{log}");
    assert!(log.contains("logs.rs:"), "{log}");
    assert!(log.contains(": no such state"), "{log}");
    assert!(!log.contains("noon"), "{log}");
    std::fs::remove_dir_all(&dir).unwrap();
}
