//! The language is one for the whole process, so these checks have a process of their own.

use retrace_core::{Language, RetraceError, decimal, file_size, kills, percent, set_language, tr};

#[test]
fn texts_and_numbers_follow_the_language() {
    assert_eq!(Language::from_code("tr-TR"), Some(Language::Turkish));
    assert_eq!(Language::from_code("en_US.UTF-8"), Some(Language::English));
    assert_eq!(Language::from_code("de"), None);
    assert_eq!(Language::from_code("auto"), None);
    assert_eq!(Language::from_setting("tr"), Language::Turkish);

    let clips = 3;
    assert_eq!(tr("Save", "Kaydet"), "Save");
    assert_eq!(tr!("{clips} clips", "{clips} klip"), "3 clips");
    assert_eq!(
        (decimal(1.25, 1), percent(40)),
        ("1.2".into(), "40%".into())
    );
    let full = || RetraceError::Io(std::io::ErrorKind::StorageFull.into());
    assert!(full().explain().starts_with("The disk is full."));

    set_language(Language::Turkish);
    assert_eq!(tr("Save", "Kaydet"), "Kaydet");
    assert_eq!(tr!("{clips} clips", "{clips} klip"), "3 klip");
    assert_eq!(
        (decimal(1.25, 1), percent(40)),
        ("1,2".into(), "%40".into())
    );
    assert_eq!(file_size(1536 * 1024 * 1024), "1,5 GB");
    assert_eq!(kills(3), "3 leş");
    assert!(full().explain().starts_with("Disk dolu."));
    assert_eq!(full().code(), "DISK_FULL");
}
