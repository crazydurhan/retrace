use std::time::Instant;

use super::super::moment::{Moment, Rules, Tracker};
use super::super::playing::{MatchCounter, Playing};
use super::super::series::SeriesTracker;
use super::*;

const RULES: Rules = Rules {
    min_kills: 3,
    lead: Duration::from_secs(10),
    tail: Duration::from_secs(5),
    hold: Duration::from_secs(48),
};

/// A message as the game sends it to a player.
fn message(kills: u32) -> Vec<u8> {
    serde_json::json!({
        "provider": { "name": "Dota 2", "appid": 570, "version": 47, "timestamp": 1_798_000_000 },
        "map": {
            "name": "start", "matchid": "8000000001", "clock_time": 900,
            "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "paused": false
        },
        "player": {
            "steamid": "76561198000000001", "name": "someone", "activity": "playing",
            "kills": kills, "deaths": 1, "assists": 2, "kill_streak": kills, "team_name": "radiant"
        },
        "auth": { "token": "secret" }
    })
    .to_string()
    .into_bytes()
}

struct Match {
    start: Instant,
    tracker: SeriesTracker,
    new_kills: u32,
}

impl Match {
    /// The user has one kill already.
    fn new() -> Self {
        let mut game = Self {
            start: Instant::now(),
            tracker: SeriesTracker::new(series_gap),
            new_kills: 0,
        };
        game.kills(0, 1);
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
        self.send(secs, &message(kills));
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
fn kills_soon_after_each_other_are_one_moment() {
    let mut game = Match::new();
    game.kills(20, 2);
    game.kills(30, 3);
    game.kills(47, 5);
    assert_eq!(game.poll(66), None, "one more may follow");
    assert_eq!(game.tracker.next_poll(&RULES), Some(game.at(67)));
    assert_eq!(game.poll(67), game.moment(20, 47, 4));
    assert_eq!(game.poll(200), None, "only once");
}

#[test]
fn kills_far_from_each_other_are_not_added_up() {
    let mut game = Match::new();
    game.kills(20, 2);
    game.kills(30, 3);
    game.kills(60, 4);
    game.kills(100, 5);
    assert_eq!(game.tracker.next_poll(&RULES), None);
    assert_eq!(game.poll(200), None);
}

#[test]
fn a_moment_is_not_lost_when_the_next_kill_comes_before_it_is_saved() {
    let mut game = Match::new();
    game.kills(20, 4);
    game.kills(40, 5);
    assert_eq!(game.poll(40), game.moment(20, 20, 3));
    assert_eq!(game.poll(200), None);
}

#[test]
fn a_long_series_is_saved_before_its_start_leaves_the_memory() {
    let mut game = Match::new();
    game.kills(20, 2);
    game.kills(37, 3);
    game.kills(54, 4);
    assert_eq!(game.poll(67), None);
    assert_eq!(game.poll(68), game.moment(20, 54, 3));
    // The same series goes on.
    game.kills(70, 5);
    assert_eq!(game.poll(91), game.moment(70, 70, 4));
}

#[test]
fn kills_from_before_and_of_another_match_do_not_count() {
    let mut game = Match {
        start: Instant::now(),
        tracker: SeriesTracker::new(series_gap),
        new_kills: 0,
    };
    game.kills(0, 9);
    assert_eq!(game.poll(100), None, "started during a match");
    game.send(110, br#"{"provider":{"appid":570},"player":{}}"#);
    game.kills(120, 9);
    assert_eq!(game.poll(200), None, "came back to it");
    game.kills(210, 0);
    game.kills(220, 3);
    assert_eq!(game.poll(250), game.moment(220, 220, 3));
}

#[test]
fn leaving_the_match_saves_what_is_there() {
    let mut game = Match::new();
    game.kills(20, 4);
    game.send(22, b"{}");
    assert_eq!(game.poll(41), game.moment(20, 20, 3));
}

#[test]
fn watched_players_do_not_count() {
    let mut game = Match::new();
    for (secs, kills) in [(10, 1), (20, 6)] {
        let body = serde_json::json!({
            "map": { "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS" },
            "player": { "team2": { "player0": { "kills": kills } } }
        });
        game.send(secs, body.to_string().as_bytes());
    }
    assert_eq!(game.poll(200), None);
}

#[test]
fn every_kill_is_told_once() {
    let mut game = Match::new();
    game.kills(20, 2);
    game.kills(21, 2);
    game.kills(60, 4);
    assert_eq!(game.new_kills, 3);
    game.send(70, b"{}");
    game.kills(80, 4);
    assert_eq!(game.new_kills, 3);
}

#[test]
fn every_match_has_its_own_number() {
    let mut matches = MatchCounter::default();
    let mut now =
        |body: &str| matches.update(current_match(&GameState::parse(body.as_bytes()).unwrap()));
    let at = |id: u32, state: &str| {
        format!(r#"{{"map":{{"matchid":"{id}","game_state":"DOTA_GAMERULES_STATE_{state}"}}}}"#)
    };

    assert_eq!(now(r#"{"map":{},"player":{}}"#), Playing::Menu);
    assert_eq!(now(&at(8, "HERO_SELECTION")), Playing::Match(1));
    assert_eq!(now(&at(8, "GAME_IN_PROGRESS")), Playing::Match(1));
    assert_eq!(now(&at(8, "POST_GAME")), Playing::Match(1));
    assert_eq!(now(&at(9, "HERO_SELECTION")), Playing::Match(2));
    // Matches against bots all have the same number.
    assert_eq!(now(&at(0, "POST_GAME")), Playing::Match(3));
    assert_eq!(now(&at(0, "HERO_SELECTION")), Playing::Match(4));
}
