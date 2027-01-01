use std::time::Instant;

use super::super::integration::GameState;
use super::super::moment::{Moment, Rules, Tracker};
use super::super::series::SeriesTracker;
use super::*;

/// Answers as the game does during a match, and only then.
#[derive(Default)]
struct Game {
    name: Option<&'static str>,
    kills: u32,
    asked: Vec<String>,
}

impl Answers for Game {
    fn get(&mut self, question: &str) -> io::Result<Vec<u8>> {
        self.asked.push(question.to_string());
        let name = self.name.ok_or(io::ErrorKind::ConnectionRefused)?;
        let answer = if question == "activeplayername" {
            json!(name)
        } else {
            json!({ "assists": 1, "creepScore": 90, "deaths": 2, "kills": self.kills, "wardScore": 3.5 })
        };
        Ok(answer.to_string().into_bytes())
    }
}

#[test]
fn the_kills_of_the_user_are_asked_for_by_name() {
    let mut player = Player::new(Game::default());
    assert_eq!(player.kills(), None, "no match");
    player.game.name = Some("Gül şah#TR1");
    player.game.kills = 4;
    player.game.asked.clear();
    assert_eq!(player.kills(), Some(4));
    assert_eq!(player.kills(), Some(4));
    let scores = "playerscores?riotId=G%C3%BCl%20%C5%9Fah%23TR1";
    assert_eq!(player.game.asked, ["activeplayername", scores, scores]);

    // The next match may be one of another account.
    player.game.name = None;
    assert_eq!(player.kills(), None);
    player.game.name = Some("Other#EUW");
    assert_eq!(player.kills(), Some(4));
    assert_eq!(
        player.game.asked.last().unwrap(),
        "playerscores?riotId=Other%23EUW"
    );
}

#[test]
fn someone_who_only_watches_has_no_kills() {
    let mut player = Player::new(Game {
        name: Some(""),
        ..Game::default()
    });
    assert_eq!(player.kills(), None);
    assert_eq!(player.game.asked, ["activeplayername"]);
}

#[test]
fn the_fifth_kill_may_take_longer_than_the_others() {
    let rules = Rules {
        min_kills: 2,
        lead: Duration::from_secs(10),
        tail: Duration::from_secs(5),
        hold: Duration::from_secs(50),
    };
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let moment = |first, last, kills| {
        Some(Moment {
            first: at(first),
            last: at(last),
            kills,
        })
    };
    let mut tracker = SeriesTracker::new(series_gap);
    let say = |tracker: &mut SeriesTracker, secs, kills: u32| {
        let state = json!({ "player": { "kills": kills } }).to_string();
        tracker.update(at(secs), &GameState::parse(state.as_bytes()).unwrap())
    };

    assert_eq!(say(&mut tracker, 0, 0), 0);
    for (secs, kills) in [(100, 1), (109, 2), (118, 3), (120, 4)] {
        assert_eq!(say(&mut tracker, secs, kills), 1);
    }
    assert_eq!(
        tracker.poll(at(140), &rules),
        None,
        "a pentakill may follow"
    );
    assert_eq!(say(&mut tracker, 148, 5), 1);
    assert_eq!(tracker.poll(at(160), &rules), moment(100, 148, 5));

    assert_eq!(say(&mut tracker, 200, 6), 1);
    assert_eq!(say(&mut tracker, 215, 7), 1);
    assert_eq!(
        tracker.poll(at(300), &rules),
        None,
        "too far from each other"
    );
    // The next match.
    assert_eq!(say(&mut tracker, 400, 0), 0);
    assert_eq!(say(&mut tracker, 500, 2), 2);
    assert_eq!(tracker.poll(at(512), &rules), moment(500, 500, 2));
}
