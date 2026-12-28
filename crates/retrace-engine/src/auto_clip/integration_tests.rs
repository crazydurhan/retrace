use super::*;
use crate::auto_clip::{cs2, dota2};

#[test]
fn a_message_without_the_token_is_not_ours() {
    let state = GameState::parse(br#"{"auth":{"token":"secret"}}"#).unwrap();
    assert!(state.has_token("secret"));
    assert!(!state.has_token("other"));
    assert!(!GameState::parse(b"{}").unwrap().has_token(""));
}

fn steam_with_cs2(dir: &std::path::Path) -> (PathBuf, PathBuf) {
    let steam = dir.join("Steam");
    let library = dir.join("Games");
    let cfg = library.join("steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg");
    std::fs::create_dir_all(steam.join("steamapps")).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    let path = library.display().to_string().replace('\\', "\\\\");
    let folders = format!(
        "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"C:\\\\Nowhere\"\n\t\t\"label\"\t\t\"\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{path}\"\n\t}}\n}}\n"
    );
    std::fs::write(steam.join("steamapps/libraryfolders.vdf"), folders).unwrap();
    (steam, cfg)
}

#[test]
fn the_game_is_found_in_another_library_and_its_file_comes_and_goes() {
    let dir = tempfile::tempdir().unwrap();
    let (steam, cfg) = steam_with_cs2(dir.path());
    let own = cfg.join("autoexec.cfg");
    std::fs::write(&own, "bind x").unwrap();

    let folders = config_folders(&steam, &cs2::INTEGRATION);
    assert_eq!(folders, std::slice::from_ref(&cfg));
    assert_eq!(read_token(&folders), None);
    assert!(
        write_files(&folders, &cs2::INTEGRATION, 41_880, "abc123").unwrap(),
        "new"
    );
    assert!(
        !write_files(&folders, &cs2::INTEGRATION, 41_880, "abc123").unwrap(),
        "same"
    );
    assert_eq!(read_token(&folders).as_deref(), Some("abc123"));

    let text = std::fs::read_to_string(cfg.join(FILE_NAME)).unwrap();
    assert!(
        text.contains("\"uri\" \"http://127.0.0.1:41880/\""),
        "{text}"
    );
    assert!(text.contains("\"token\" \"abc123\""), "{text}");
    assert_eq!(text.matches('{').count(), text.matches('}').count());

    remove_files(&folders, &cs2::INTEGRATION);
    assert!(!cfg.join(FILE_NAME).exists());
    assert!(own.exists());
    remove_files(&folders, &cs2::INTEGRATION);
}

#[test]
fn a_computer_without_the_game_has_no_folders() {
    let dir = tempfile::tempdir().unwrap();
    assert!(config_folders(dir.path(), &cs2::INTEGRATION).is_empty());
}

#[test]
fn tokens_are_long_and_differ() {
    let (a, b) = (new_token(), new_token());
    assert_eq!(a.len(), 32);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[test]
fn a_folder_that_dota_2_lacks_is_made_and_taken_away_again() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir
        .path()
        .join("steamapps/common/dota 2 beta/game/dota/cfg");
    std::fs::create_dir_all(&settings).unwrap();
    let folders = config_folders(dir.path(), &dota2::INTEGRATION);
    let folder = settings.join("gamestate_integration");
    assert_eq!(folders, std::slice::from_ref(&folder));
    assert!(!folder.exists());

    assert!(write_files(&folders, &dota2::INTEGRATION, 41_890, "abc").unwrap());
    let text = std::fs::read_to_string(folder.join(FILE_NAME)).unwrap();
    assert!(text.contains("\"player\" \"1\""), "{text}");
    assert!(!text.contains("round"), "{text}");
    remove_files(&folders, &dota2::INTEGRATION);
    assert!(!folder.exists() && settings.exists());

    // Files of other programs stay.
    write_files(&folders, &dota2::INTEGRATION, 41_890, "abc").unwrap();
    let other = folder.join("gamestate_integration_other.cfg");
    std::fs::write(&other, "").unwrap();
    remove_files(&folders, &dota2::INTEGRATION);
    assert!(other.exists() && !folder.join(FILE_NAME).exists());
}
