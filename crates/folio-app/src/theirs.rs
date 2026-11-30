//! What someone else last did to a note, going by the note's own history:
//! an agent, another window, the command line, another program writing the
//! file. It is what the list of what others have changed is made from, for
//! notes that were not open when they were changed as for those that were.
//!
//! A note's history says who made each change and when. What another writer
//! did is the run of changes under their name that is latest in it; and it
//! is theirs to be shown, and put back, for as long as the note is as that
//! run left it. Once the note has been changed again it is not, as it is not
//! for a change marked in a note that is open.

use std::ops::Range;

use folio_core::{ChangeInfo, NoteDoc};

/// What another writer did to a note, which is still as they left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Theirs {
    /// Who, as the note's history has it.
    pub who: String,
    /// When they last changed it, in seconds since the Unix epoch.
    pub when: i64,
    /// The note as it was before they changed it: nothing, if there was no
    /// note before, and they made it.
    pub before: Option<String>,
}

/// How many of another writer's runs of changes are looked at, the latest
/// first, to find the one the note is as it was left by. (Each is a version
/// of the note to be worked out.)
const RUNS: usize = 6;

/// The seconds since the Unix epoch, as a note's history counts time: to
/// the nearest second, not the one that has begun. (Counted any other way,
/// a change made half a second before now could be stamped as later than
/// now.)
pub(crate) fn now() -> i64 {
    let epoch = std::time::UNIX_EPOCH;
    let since = std::time::SystemTime::now().duration_since(epoch);
    since.map_or(0, |since| ((since.as_millis() + 500) / 1000) as i64)
}

/// What someone other than `me` last did to a note after `since`, if the
/// note is still as they left it.
///
/// That is the latest run of their changes; or, when that one has been put
/// back, the one before it, which the note is then as it was left by: so
/// what several writers did one after another is put back a writer at a
/// time.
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
        // A run: the changes one after another that one writer made, as
        // far back as the time that is asked about.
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
        // (The latest change of all left the note as it is.)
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
        // (What came to nothing is nothing to show.)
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

/// The one stretch that covers everything in which two texts differ: how
/// many characters they have the same at the start, and at the end.
fn same_ends(one: &[char], other: &[char]) -> (usize, usize) {
    let same = |pair: &(&char, &char)| pair.0 == pair.1;
    let front = one.iter().zip(other).take_while(same).count();
    let room = one.len().min(other.len()) - front;
    let ends = one.iter().rev().zip(other.iter().rev());
    let back = ends.take(room).take_while(same).count();
    (front, back)
}

/// Where a note differs from what it was, as one stretch of it: the
/// characters of the note as it `is` that are not as they were, and what
/// was there. Nothing, if it is as it was.
pub(crate) fn stretch(was: &str, is: &str) -> Option<(Range<usize>, String)> {
    if was == is {
        return None;
    }
    let (was, is): (Vec<char>, Vec<char>) = (was.chars().collect(), is.chars().collect());
    let (front, back) = same_ends(&was, &is);
    let old = was[front..was.len() - back].iter().collect();
    Some((front..is.len() - back, old))
}

/// What to put where in a note to make it what it was: the edits, in the
/// order to make them in, each a stretch of characters and what goes there.
pub(crate) fn back_to(was: &str, is: &str) -> Vec<(Range<usize>, String)> {
    stretch(was, is).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Have someone else write in a note: on a copy of it, as another
    /// writer has, which is then taken in.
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

        // What they did is all they did one after another, not the last
        // step of it.
        written(&doc, "ana", "one\ntwo\n");
        written(&doc, "ana", "one\ntwo\nthree\n");
        let theirs = Some(("ana".to_owned(), Some("one\n".to_owned())));
        assert_eq!(found(&doc), theirs);
        // Changed again, it is no longer theirs to put back;
        doc.set_text("me", "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(found(&doc), None);
        // made what they left again, it is.
        doc.set_text("me", "one\ntwo\nthree\n").unwrap();
        assert_eq!(found(&doc), theirs);
        // And put back, there is nothing of theirs in it.
        doc.set_text("me", "one\n").unwrap();
        assert_eq!(found(&doc), None);
        // What was changed before a time is not looked for.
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
        // With the last of them put back, the note is as the one before
        // left it.
        doc.set_text("me", "one\nana\n").unwrap();
        assert_eq!(
            found(&doc),
            Some(("ana".to_owned(), Some("one\n".to_owned())))
        );
        doc.set_text("me", "one\n").unwrap();
        assert_eq!(found(&doc), None);

        // A note that someone else made was nothing before.
        let made = NoteDoc::with_text("theirs\n", "bot");
        assert_eq!(found(&made), Some(("bot".to_owned(), None)));
        // What came to nothing is nothing.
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
        // Added at the end, and taken away from the middle.
        assert_eq!(stretch("one\n", "one\ntwo\n"), Some((4..8, String::new())));
        assert_eq!(stretch("a b c", "a c"), Some((2..2, "b ".to_owned())));
        // Characters, not bytes.
        assert_eq!(stretch("\u{e9}a", "\u{e9}b"), Some((1..2, "a".to_owned())));
        // Putting it back is putting what was there where it differs.
        assert_eq!(
            back_to("one\ntwo\n", "one\n2nd\n"),
            [(4..7, "two".to_owned())]
        );
        assert!(back_to("one\n", "one\n").is_empty());
    }
}
