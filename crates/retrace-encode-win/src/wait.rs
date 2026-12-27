//! Waiting for a graphics driver that may never answer.

use std::thread;
use std::time::{Duration, Instant};

/// Asks `poll` until it has something, but not longer than `limit`.
pub(crate) fn wait_for<T, E>(
    limit: Duration,
    mut poll: impl FnMut() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let begin = Instant::now();
    loop {
        if let Some(answer) = poll()? {
            return Ok(Some(answer));
        }
        if begin.elapsed() >= limit {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_that_never_answers_is_given_up_on() {
        let limit = Duration::from_millis(50);
        let begin = Instant::now();
        let answer = wait_for(limit, || Ok::<Option<u32>, ()>(None));
        let took = begin.elapsed();
        assert_eq!(answer, Ok(None));
        assert!(took >= limit, "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn an_answer_that_is_there_already_is_taken_without_waiting() {
        let mut asked = 0;
        let answer = wait_for(Duration::ZERO, || {
            asked += 1;
            Ok::<_, ()>(Some("ready"))
        });
        assert_eq!((answer, asked), (Ok(Some("ready")), 1));
    }

    #[test]
    fn a_late_answer_and_an_error_both_end_the_wait() {
        let limit = Duration::from_secs(60);
        let mut asked = 0;
        let answer = wait_for(limit, || {
            asked += 1;
            Ok::<_, ()>((asked == 5).then_some("late"))
        });
        assert_eq!(answer, Ok(Some("late")));
        assert_eq!(
            wait_for(limit, || Err::<Option<()>, _>("lost")),
            Err("lost")
        );
    }
}
