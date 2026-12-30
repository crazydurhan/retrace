//! Whether the user is in a match, as far as the game tells.

/// What the game says about it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Playing {
    /// Nothing, as most games do.
    #[default]
    Unknown,
    /// The game runs, but no match does.
    Menu,
    /// Each match has another number.
    Match(u32),
}

/// The match that a message is about.
#[derive(Debug, PartialEq, Eq)]
pub struct CurrentMatch {
    /// Tells it from another one that follows without a break.
    pub name: String,
    /// Whether only its result is shown.
    pub ended: bool,
}

/// Numbers the matches.
#[derive(Debug, Default)]
pub struct MatchCounter {
    number: u32,
    current: Option<CurrentMatch>,
}

impl MatchCounter {
    /// Takes over the match that the last message was about, if there was one.
    pub fn update(&mut self, now: Option<CurrentMatch>) -> Playing {
        let Some(now) = now else {
            self.current = None;
            return Playing::Menu;
        };
        let goes_on = self
            .current
            .as_ref()
            .is_some_and(|before| before.name == now.name && (now.ended || !before.ended));
        if !goes_on {
            self.number += 1;
        }
        self.current = Some(now);
        Playing::Match(self.number)
    }
}
