use retrace_core::init_logging;

#[test]
fn messages_and_panics_reach_the_log_file() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let log_dir = temp.path().join("logs");

    init_logging("retrace-test", &log_dir);
    tracing::warn!("encoder went quiet");
    let _ = std::thread::spawn(|| panic!("worker blew up")).join();

    let files: Vec<_> = std::fs::read_dir(&log_dir)
        .expect("log directory is created")
        .map(|entry| entry.expect("read entry").path())
        .collect();
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("retrace-test.") && name.ends_with(".log"));

    let text = std::fs::read_to_string(&files[0]).expect("read log");
    assert!(text.contains("retrace-test starting"));
    assert!(text.contains("encoder went quiet"));
    assert!(text.contains("worker blew up"));
    assert!(
        !text.contains('\u{1b}'),
        "log files must not contain colors"
    );
}
