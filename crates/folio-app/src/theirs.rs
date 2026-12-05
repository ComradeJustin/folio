//! Finds the latest change of another writer in a note's history: an agent,
//! another window, the CLI or another program. The list of changes by others
//! reads these [`Theirs`] values, for open and closed notes. A change by
//! another writer is their latest run of changes in the history. It is
//! available to show and revert only while the note stays as that run left it.

use std::ops::Range;

use folio_core::{ChangeInfo, NoteDoc};

/// The last change of another writer to a note that is still as they left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Theirs {
    /// Writer name, as the note history gives it.
    pub who: String,
    /// Time of their last change, in seconds since the Unix epoch.
    pub when: i64,
    /// Note text before their change, or `None` if they created the note.
    pub before: Option<String>,
}

/// Maximum number of runs by other writers to check, latest first, since each
/// run needs a computed version.
const RUNS: usize = 6;

/// Returns the seconds since the Unix epoch, rounded to the nearest second as
/// in note history. Truncation can give a recent change a time later than now.
pub(crate) fn now() -> i64 {
    let epoch = std::time::UNIX_EPOCH;
    let since = std::time::SystemTime::now().duration_since(epoch);
    since.map_or(0, |since| ((since.as_millis() + 500) / 1000) as i64)
}

/// Returns the last change after `since` by a writer other than `me`, if the
/// note is as they left it. After a revert of that run, returns the run before
/// it, so reverts go back one writer at a time.
pub(crate) fn last(doc: &NoteDoc, me: &str, since: i64) -> folio_core::Result<Option<Theirs>> {
    let history = doc.history()?;
    let recent = (history.iter())
        .take_while(|change| change.timestamp > since)
        .count();
    let named = |change: &ChangeInfo| change.actor.clone().unwrap_or_default();
    let now = doc.text();
    let mut looked_at = 0;
    let mut at = 0;
    while at < recent && looked_at < RUNS {
        // A run is the consecutive changes of one writer, back to `since`.
        let who = named(&history[at]);
        let run = (history[at..recent].iter())
            .take_while(|change| named(change) == who)
            .count();
        let (first, latest, after) = (at, &history[at], at + run);
        at = after;
        if who == me {
            continue;
        }
        looked_at += 1;
        // The run at the head of the history left the note as it is now.
        let left = match first {
            0 => now.clone(),
            _ => doc.text_at(latest.peer, latest.counter)?,
        };
        if left != now {
            continue;
        }
        let before = match history.get(after) {
            Some(change) => Some(doc.text_at(change.peer, change.counter)?),
            None => None,
        };
        // Skip a run that produced no net change.
        if before.as_deref() == Some(now.as_str()) {
            continue;
        }
        let who = match who.is_empty() {
            true => "someone".to_owned(),
            false => who,
        };
        return Ok(Some(Theirs {
            who,
            when: latest.timestamp,
            before,
        }));
    }
    Ok(None)
}

/// Returns the common prefix and suffix lengths of two texts, in characters,
/// without overlap.
fn same_ends(one: &[char], other: &[char]) -> (usize, usize) {
    let same = |pair: &(&char, &char)| pair.0 == pair.1;
    let front = one.iter().zip(other).take_while(same).count();
    let room = one.len().min(other.len()) - front;
    let ends = one.iter().rev().zip(other.iter().rev());
    let back = ends.take(room).take_while(same).count();
    (front, back)
}

/// Returns the range of `is` that differs from `was`, in characters, with the
/// old text, or `None` if equal.
pub(crate) fn stretch(was: &str, is: &str) -> Option<(Range<usize>, String)> {
    if was == is {
        return None;
    }
    let (was, is): (Vec<char>, Vec<char>) = (was.chars().collect(), is.chars().collect());
    let (front, back) = same_ends(&was, &is);
    let old = was[front..was.len() - back].iter().collect();
    Some((front..is.len() - back, old))
}

/// Returns the edits, in order, that turn `is` back into `was`: each a
/// character range and its replacement.
pub(crate) fn back_to(was: &str, is: &str) -> Vec<(Range<usize>, String)> {
    stretch(was, is).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sets the text of a copy of `doc` as writer `who` and imports the update
    /// into `doc`.
    fn written(doc: &NoteDoc, who: &str, text: &str) {
        let theirs = NoteDoc::from_bytes(&doc.snapshot().unwrap()).unwrap();
        let update = theirs.set_text(who, text).unwrap();
        doc.import(&update).unwrap();
    }

    fn found(doc: &NoteDoc) -> Option<(String, Option<String>)> {
        let theirs = last(doc, "me", 0).unwrap()?;
        Some((theirs.who, theirs.before))
    }

    #[test]
    fn what_another_writer_did_is_theirs_while_the_note_is_as_they_left_it() {
        let doc = NoteDoc::with_text("one\n", "me");
        assert_eq!(found(&doc), None, "nobody else has written in it");

        written(&doc, "ana", "one\ntwo\n");
        written(&doc, "ana", "one\ntwo\nthree\n");
        let theirs = Some(("ana".to_owned(), Some("one\n".to_owned())));
        assert_eq!(found(&doc), theirs);
        doc.set_text("me", "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(found(&doc), None);
        doc.set_text("me", "one\ntwo\nthree\n").unwrap();
        assert_eq!(found(&doc), theirs);
        doc.set_text("me", "one\n").unwrap();
        assert_eq!(found(&doc), None);
        written(&doc, "ana", "one\nmore\n");
        assert!(found(&doc).is_some());
        assert_eq!(last(&doc, "me", now() + 60).unwrap(), None);
    }

    #[test]
    fn several_writers_one_after_another_are_put_back_one_at_a_time() {
        let doc = NoteDoc::with_text("one\n", "me");
        written(&doc, "ana", "one\nana\n");
        written(&doc, "bot", "one\nana\nbot\n");
        assert_eq!(
            found(&doc),
            Some(("bot".to_owned(), Some("one\nana\n".to_owned())))
        );
        doc.set_text("me", "one\nana\n").unwrap();
        assert_eq!(
            found(&doc),
            Some(("ana".to_owned(), Some("one\n".to_owned())))
        );
        doc.set_text("me", "one\n").unwrap();
        assert_eq!(found(&doc), None);

        let made = NoteDoc::with_text("theirs\n", "bot");
        assert_eq!(found(&made), Some(("bot".to_owned(), None)));
        let doc = NoteDoc::with_text("one\n", "me");
        written(&doc, "ana", "one\ntwo\n");
        written(&doc, "ana", "one\n");
        assert_eq!(found(&doc), None);
    }

    #[test]
    fn where_a_note_differs_from_what_it_was_is_one_stretch() {
        assert_eq!(stretch("same", "same"), None);
        assert_eq!(
            stretch("one\ntwo\nthree\n", "one\n2nd\nthree\n"),
            Some((4..7, "two".to_owned()))
        );
        assert_eq!(stretch("one\n", "one\ntwo\n"), Some((4..8, String::new())));
        assert_eq!(stretch("a b c", "a c"), Some((2..2, "b ".to_owned())));
        assert_eq!(stretch("\u{e9}a", "\u{e9}b"), Some((1..2, "a".to_owned())));
        assert_eq!(
            back_to("one\ntwo\n", "one\n2nd\n"),
            [(4..7, "two".to_owned())]
        );
        assert!(back_to("one\n", "one\n").is_empty());
    }
}
