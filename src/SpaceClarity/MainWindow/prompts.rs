//! Questions that a worker asks in the middle of its work. The window shows
//! them and gives back the answer. Without a window, nothing is allowed.
use std::sync::{
    Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Sender},
};

struct Question {
    text: String,
    answer: Sender<bool>,
}

static QUESTION: Mutex<Option<Question>> = Mutex::new(None);
/// There is a window that asks.
static ASKS: AtomicBool = AtomicBool::new(false);

fn question() -> MutexGuard<'static, Option<Question>> {
    QUESTION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From now on, a window shows the questions, or doesn't any more.
pub(crate) fn window_asks(asks: bool) {
    ASKS.store(asks, Ordering::Release);
    if !asks {
        question().take();
    }
}

/// Whether something that can't go to the Trash is deleted for good. The
/// cleanup engine supplies the validated path and size for this item alone.
pub(crate) fn confirm_without_trash(message: &str) -> bool {
    if !ASKS.load(Ordering::Acquire) {
        return false;
    }
    let (answer, answered) = mpsc::channel();
    let text = message.to_owned();
    // Only one worker runs at a time. A question that nobody answered is no.
    *question() = Some(Question { text, answer });
    answered.recv().unwrap_or(false)
}

/// The question that is waiting for an answer.
pub(crate) fn waiting() -> Option<String> {
    question().as_ref().map(|question| question.text.clone())
}

/// Answer the question that the window showed. One that has taken its place
/// since then still waits for its own answer.
pub(crate) fn answer(shown: &str, yes: bool) {
    let asked = question().take_if(|question| question.text == shown);
    if let Some(asked) = asked {
        let _ = asked.answer.send(yes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_allowed_without_a_window_and_an_answer() {
        assert!(!confirm_without_trash("Test item"));
        window_asks(true);
        for (given, expected) in [(Some(true), true), (Some(false), false), (None, false)] {
            let worker = std::thread::spawn(|| confirm_without_trash("Test item"));
            while waiting().is_none() {
                std::thread::yield_now();
            }
            assert_eq!(waiting().as_deref(), Some("Test item"));
            answer("The one before", true);
            assert!(waiting().is_some());
            match given {
                Some(yes) => answer("Test item", yes),
                None => window_asks(false),
            }
            assert_eq!(worker.join().unwrap(), expected);
            assert!(waiting().is_none());
        }
        assert!(!confirm_without_trash("Test item"));
        answer("Test item", true);
    }
}
