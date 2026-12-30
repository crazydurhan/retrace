use std::time::Duration;

use super::super::playing::{MatchCounter, Playing};
use super::*;

const ME: &str = "76561198000000001";

const RULES: Rules = Rules {
    min_kills: 3,
    lead: Duration::from_secs(10),
    tail: Duration::from_secs(5),
    hold: Duration::from_secs(48),
};

/// A message as the game sends it.
fn message(player: &str, map_phase: &str, round_phase: &str, kills: u32, health: u32) -> Vec<u8> {
    serde_json::json!({
        "provider": {
            "name": "Counter-Strike: Global Offensive", "appid": 730, "version": 14000,
            "steamid": ME, "timestamp": 1_798_000_000
        },
        "map": {
            "mode": "competitive", "name": "de_mirage", "phase": map_phase, "round": 4,
            "team_ct": { "score": 3 }, "team_t": { "score": 1 }
        },
        "round": { "phase": round_phase },
        "player": {
            "steamid": player, "name": "someone", "team": "CT", "activity": "playing",
            "state": {
                "health": health, "armor": 100, "helmet": true, "money": 3200,
                "round_kills": kills, "round_killhs": 0
            }
        },
        "auth": { "token": "secret" }
    })
    .to_string()
    .into_bytes()
}

struct Match {
    start: Instant,
    tracker: KillTracker,
    new_kills: u32,
}

impl Match {
    fn new() -> Self {
        let mut game = Self {
            start: Instant::now(),
            tracker: KillTracker::default(),
            new_kills: 0,
        };
        game.send(0, &message(ME, "live", "freezetime", 0, 100));
        game
    }

    fn at(&self, secs: u64) -> Instant {
        self.start + Duration::from_secs(secs)
    }

    fn send(&mut self, secs: u64, body: &[u8]) {
        let state = GameState::parse(body).unwrap();
        self.new_kills += self.tracker.update(self.at(secs), &state);
    }

    fn kills(&mut self, secs: u64, kills: u32) {
        self.send(secs, &message(ME, "live", "live", kills, 100));
    }

    fn poll(&mut self, secs: u64) -> Option<Moment> {
        self.tracker.poll(self.at(secs), &RULES)
    }

    fn moment(&self, first: u64, last: u64, kills: u32) -> Option<Moment> {
        Some(Moment {
            first: self.at(first),
            last: self.at(last),
            kills,
        })
    }
}

#[test]
fn kills_of_one_round_are_one_moment_when_the_round_ends() {
    let mut game = Match::new();
    game.kills(20, 1);
    game.kills(24, 2);
    game.kills(30, 4);
    assert_eq!(game.poll(40), None, "more may follow in this round");
    game.send(41, &message(ME, "live", "over", 4, 100));
    assert_eq!(game.poll(45), None);
    assert_eq!(game.tracker.next_poll(&RULES), Some(game.at(46)));
    assert_eq!(game.poll(46), game.moment(20, 30, 4));
    assert_eq!(game.poll(60), None, "only once");
}

#[test]
fn too_few_kills_are_no_moment() {
    let mut game = Match::new();
    game.kills(20, 1);
    game.kills(24, 2);
    game.send(30, &message(ME, "live", "over", 2, 100));
    assert_eq!(game.tracker.next_poll(&RULES), None);
    assert_eq!(game.poll(60), None);
    game.send(37, &message(ME, "live", "freezetime", 0, 100));
    game.kills(60, 1);
    game.send(62, &message(ME, "live", "over", 1, 100));
    assert_eq!(game.poll(90), None, "rounds are not added up");
}

#[test]
fn dying_ends_the_moment() {
    let mut game = Match::new();
    game.kills(20, 3);
    game.send(25, &message(ME, "live", "live", 3, 0));
    assert_eq!(game.poll(29), None);
    assert_eq!(game.poll(30), game.moment(20, 20, 3));
}

#[test]
fn kills_of_a_watched_player_do_not_count() {
    let mut game = Match::new();
    game.kills(20, 1);
    let other = "76561198000000002";
    game.send(25, &message(other, "live", "live", 2, 100));
    game.send(27, &message(other, "live", "live", 5, 100));
    game.send(30, &message(other, "live", "over", 5, 100));
    assert_eq!(game.poll(90), None);
    game.send(37, &message(ME, "live", "freezetime", 0, 100));
    game.kills(50, 3);
    game.send(51, &message(ME, "live", "over", 3, 100));
    assert_eq!(game.poll(56), game.moment(50, 50, 3));
}

#[test]
fn a_long_round_is_saved_before_its_start_leaves_the_memory() {
    let mut game = Match::new();
    game.kills(20, 1);
    game.kills(30, 3);
    assert_eq!(game.tracker.next_poll(&RULES), Some(game.at(68)));
    assert_eq!(game.poll(67), None);
    assert_eq!(game.poll(68), game.moment(20, 30, 3));
    // The last two of the round are worth a clip of their own.
    game.kills(80, 5);
    game.send(82, &message(ME, "live", "over", 5, 100));
    assert_eq!(game.poll(87), game.moment(80, 80, 5));
}

#[test]
fn a_moment_is_not_lost_when_the_next_round_or_the_menu_comes_early() {
    let mut game = Match::new();
    game.kills(20, 3);
    game.send(22, &message(ME, "live", "freezetime", 0, 100));
    assert_eq!(game.tracker.next_poll(&RULES), Some(game.at(25)));
    assert_eq!(game.poll(25), game.moment(20, 20, 3));

    game.kills(50, 3);
    let menu = br#"{"provider":{"steamid":"76561198000000001"},
        "player":{"steamid":"76561198000000001","activity":"menu"}}"#;
    game.send(51, menu);
    assert_eq!(game.poll(55), game.moment(50, 50, 3));
}

#[test]
fn starting_in_the_middle_of_a_round_counts_no_kill_twice() {
    let start = Instant::now();
    let mut game = Match {
        start,
        tracker: KillTracker::default(),
        new_kills: 0,
    };
    game.kills(5, 4);
    game.send(6, &message(ME, "live", "over", 4, 100));
    assert_eq!(game.poll(60), None, "those were before");
}

#[test]
fn warmup_and_modes_without_rounds_do_not_count() {
    let mut game = Match::new();
    game.send(20, &message(ME, "warmup", "live", 5, 100));
    game.send(22, &message(ME, "warmup", "over", 5, 100));
    assert_eq!(game.poll(90), None);

    for mode in ["deathmatch", "gungameprogressive"] {
        let mut game = Match::new();
        let body = String::from_utf8(message(ME, "live", "live", 9, 100)).unwrap();
        game.send(20, body.replace("competitive", mode).as_bytes());
        assert_eq!(game.poll(90), None, "{mode}");
    }
}

#[test]
fn unknown_or_missing_fields_are_no_error() {
    let mut game = Match::new();
    game.send(5, b"{}");
    game.send(
        6,
        br#"{"map":{"phase":"live"},"player":{"state":{}},"new":[1]}"#,
    );
    assert_eq!(game.poll(90), None);
    assert!(GameState::parse(b"[1]").is_none());
    assert!(GameState::parse(b"not json").is_none());
}

#[test]
fn the_clip_goes_from_before_the_first_kill_to_after_the_last() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let moment = Moment {
        first: at(20),
        last: at(30),
        kills: 3,
    };
    assert_eq!(
        moment.part(at(46), &RULES),
        (Duration::from_secs(25), Duration::from_secs(11))
    );
    assert_eq!(
        moment.part(at(33), &RULES),
        (Duration::from_secs(23), Duration::ZERO)
    );
}

#[test]
fn every_kill_is_told_once() {
    let mut game = Match::new();
    game.kills(20, 1);
    game.kills(21, 1);
    game.kills(24, 3);
    assert_eq!(game.new_kills, 3);
    game.send(30, &message("76561198000000002", "live", "live", 5, 100));
    game.send(31, &message(ME, "live", "freezetime", 0, 100));
    game.kills(50, 1);
    assert_eq!(game.new_kills, 4);
    game.send(60, &message(ME, "warmup", "live", 5, 100));
    assert_eq!(game.new_kills, 4);
}

#[test]
fn a_match_lasts_from_loading_the_map_to_leaving_it() {
    let mut matches = MatchCounter::default();
    let mut now =
        |body: &str| matches.update(current_match(&GameState::parse(body.as_bytes()).unwrap()));
    let on = |map: &str, phase: &str| format!(r#"{{"map":{{"name":"{map}","phase":"{phase}"}}}}"#);

    assert_eq!(now(r#"{"player":{"activity":"menu"}}"#), Playing::Menu);
    assert_eq!(now(&on("de_mirage", "warmup")), Playing::Match(1));
    assert_eq!(now(&on("de_mirage", "live")), Playing::Match(1));
    assert_eq!(now(&on("de_mirage", "intermission")), Playing::Match(1));
    assert_eq!(now(&on("de_mirage", "gameover")), Playing::Match(1));
    assert_eq!(
        now(&on("de_mirage", "warmup")),
        Playing::Match(2),
        "again on this map"
    );
    assert_eq!(now(&on("de_nuke", "live")), Playing::Match(3));
    assert_eq!(now(r#"{"player":{"activity":"menu"}}"#), Playing::Menu);
    assert_eq!(now(&on("de_nuke", "live")), Playing::Match(4));
}
