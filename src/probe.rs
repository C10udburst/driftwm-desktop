//! Questions asked of something outside this process, with a deadline.
//!
//! Three things here can go unanswered forever: a session bus that is up and deaf, a
//! compositor socket whose peer has stopped reading, and a person who has walked away from
//! a dialog. None of them is a reason for a process to stop, and none of them is a reason
//! for a command the user typed to hang until they kill it. So the question goes to a
//! worker thread and the answer is whatever arrived by the deadline — where "nothing
//! arrived" is itself an answer, and the caller decides what it means.

use std::time::Duration;

/// Ask, and stop waiting at `budget`. `None` means the deadline passed, which is different
/// from an answer of "no" and is always handled rather than retried forever.
///
/// The worker is left running when the deadline passes. That is deliberate: nothing here is
/// worth the machinery of cancellation, and a thread parked on a socket the compositor never
/// answers dies with the process.
pub fn within<T: Send + 'static>(
    budget: Duration,
    question: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(question());
    });
    rx.recv_timeout(budget).ok()
}

/// The same, for questions whose only interesting answer is yes, and where silence means
/// no: a question nobody answers must not become a reason to do nothing.
pub fn yes_within(budget: Duration, question: impl FnOnce() -> bool + Send + 'static) -> bool {
    within(budget, question).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn an_answer_is_heard() {
        assert!(yes_within(Duration::from_secs(5), || true));
        assert!(!yes_within(Duration::from_secs(5), || false));
        assert_eq!(within(Duration::from_secs(5), || 7), Some(7));
    }

    #[test]
    fn a_question_nobody_answers_is_answered_at_the_deadline() {
        // The failure mode this exists to prevent: a session bus that is up and deaf turned
        // a single-instance check into a start that never happened.
        let start = Instant::now();
        let heard = yes_within(Duration::from_millis(120), || {
            std::thread::sleep(Duration::from_secs(3600));
            true
        });
        assert!(!heard, "a timeout answers no");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "and answers it at the deadline, not whenever: {:?}",
            start.elapsed()
        );
        assert_eq!(
            within(Duration::from_millis(60), || {
                std::thread::sleep(Duration::from_secs(3600));
                "late"
            }),
            None,
            "and `None` distinguishes silence from an answer of nothing"
        );
    }
}
