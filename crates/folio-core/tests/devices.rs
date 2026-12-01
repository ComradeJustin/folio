//! Two copies of a vault, on two devices, kept in step by exchanging
//! updates: of each note, and of the map that says which note is where.
//! Nothing here travels over anything; what one vault exports is handed
//! straight to the other, as whatever carries it between machines would.

use std::{fs, thread::sleep, time::Duration};

use folio_core::{DocId, NoteDoc, NotePath, Taken, Vault, VaultEvent};
use tempfile::TempDir;

struct Device {
    name: &'static str,
    dir: TempDir,
    vault: Vault,
}

fn device(name: &'static str) -> Device {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    Device { name, dir, vault }
}

fn note(path: &str) -> NotePath {
    NotePath::parse(path).unwrap()
}

impl Device {
    fn make(&mut self, path: &str, text: &str) -> DocId {
        // (Ids are in the order notes were made in, to the millisecond.)
        sleep(Duration::from_millis(3));
        self.vault.create(note(path), text, "editor").unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.dir.path().join(path)).ok()
    }

    /// Write in a note as a window on this device would.
    fn append(&mut self, id: DocId, text: &str) {
        let all = self.vault.export_since(id, &[]).unwrap();
        let replica = NoteDoc::from_bytes(&all).unwrap();
        let update = replica.append("editor", text).unwrap();
        self.vault.import(id, &update).unwrap();
        self.vault.flush().unwrap();
    }

    /// Every note with its path and what its file holds.
    fn notes(&self) -> Vec<(DocId, String, Option<String>)> {
        let listed = self.vault.list().into_iter();
        listed
            .map(|note| {
                let path = note.path.to_string();
                (note.id, path.clone(), self.read(&path))
            })
            .collect()
    }

    fn paths(&self) -> Vec<String> {
        self.notes().into_iter().map(|(_, path, _)| path).collect()
    }

    /// Every note file in the folder, whether the vault knows of it or not.
    fn files(&self) -> Vec<String> {
        fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    let relative = path.strip_prefix(root).unwrap();
                    out.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(self.dir.path(), self.dir.path(), &mut out);
        out.sort();
        out
    }
}

/// Send everything one device has to another: its notes, and then its map
/// of them, as a device sends them. All of it, every time: taking in what
/// is already there changes nothing.
fn send(from: &mut Device, to: &mut Device) {
    for (id, _) in from.vault.versions() {
        let update = from.vault.export_since(id, &[]).unwrap();
        to.vault.import_remote(id, &update).unwrap();
    }
    let map = from.vault.manifest_export_since(&[]).unwrap();
    to.vault
        .import_manifest(&[map], from.name, to.name)
        .unwrap();
    to.vault.flush().unwrap();
}

/// Exchange until neither has anything the other lacks, and check that
/// they then agree on every note and every file.
fn meet(one: &mut Device, other: &mut Device) {
    for _ in 0..3 {
        send(one, other);
        send(other, one);
    }
    assert_eq!(one.notes(), other.notes(), "the devices do not agree");
    assert_eq!(one.files(), other.files());
    // And what each vault says is there, is there.
    for (_, path, text) in one.notes() {
        assert!(text.is_some(), "{path} has no file");
    }
}

#[test]
fn a_note_made_on_one_device_appears_on_the_other() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("plans/trip.md", "# Trip\n\nPack the tent.\n");
    desk.vault.take_events();

    meet(&mut laptop, &mut desk);
    assert_eq!(
        desk.read("plans/trip.md").unwrap(),
        "# Trip\n\nPack the tent.\n"
    );
    // It is the same note, not one like it; and whoever is listening on
    // the desk is told there is one.
    assert_eq!(desk.vault.resolve(&note("plans/trip.md")), Some(id));
    let created = VaultEvent::Created {
        id,
        path: note("plans/trip.md"),
    };
    assert!(desk.vault.take_events().contains(&created));
    // Its history came with it.
    let history = desk.vault.history(id).unwrap();
    assert_eq!(history[0].actor.as_deref(), Some("editor"));
}

#[test]
fn what_both_wrote_while_apart_is_all_there_afterwards() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("list.md", "- milk\n");
    meet(&mut laptop, &mut desk);

    laptop.append(id, "- bread\n");
    desk.append(id, "- eggs\n");
    desk.write("list.md", "- oat milk\n- eggs\n");
    desk.vault.reconcile_all().unwrap();
    meet(&mut laptop, &mut desk);

    let text = laptop.read("list.md").unwrap();
    for line in ["- oat milk", "- bread", "- eggs"] {
        assert_eq!(text.matches(line).count(), 1, "{text}");
    }
}

#[test]
fn a_note_renamed_on_one_and_edited_on_the_other_keeps_the_edit_under_the_new_name() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("draft.md", "first\n");
    meet(&mut laptop, &mut desk);

    laptop
        .vault
        .rename(id, note("essays/final.md"), "editor")
        .unwrap();
    desk.append(id, "second\n");
    desk.vault.take_events();
    meet(&mut laptop, &mut desk);

    assert_eq!(laptop.paths(), ["essays/final.md"]);
    assert_eq!(desk.read("essays/final.md").unwrap(), "first\nsecond\n");
    assert_eq!(desk.files(), ["essays/final.md"], "nothing is left behind");
    let renamed = VaultEvent::Renamed {
        id,
        from: note("draft.md"),
        to: note("essays/final.md"),
    };
    assert!(desk.vault.take_events().contains(&renamed));
}

#[test]
fn links_follow_a_move_made_on_another_device() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let plan = laptop.make("plan.md", "the plan\n");
    laptop.make("index.md", "See [[plan]] and [it](plan.md).\n");
    meet(&mut laptop, &mut desk);

    desk.vault
        .rename(plan, note("work/roadmap.md"), "editor")
        .unwrap();
    meet(&mut laptop, &mut desk);
    assert_eq!(
        laptop.read("index.md").unwrap(),
        "See [[roadmap]] and [it](work/roadmap.md).\n"
    );
}

#[test]
fn a_folder_moved_on_one_device_moves_on_the_other() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    laptop.make("old/a.md", "a\n");
    laptop.make("old/deep/b.md", "b\n");
    laptop.make("other.md", "other\n");
    meet(&mut laptop, &mut desk);

    laptop.vault.rename_folder("old", "new", "editor").unwrap();
    meet(&mut laptop, &mut desk);
    assert_eq!(desk.paths(), ["new/a.md", "new/deep/b.md", "other.md"]);
    assert_eq!(desk.files(), ["new/a.md", "new/deep/b.md", "other.md"]);
}

#[test]
fn a_note_deleted_on_one_device_goes_to_the_others_trash_and_comes_back_from_either() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("gone.md", "still wanted\n");
    let kept = laptop.make("kept.md", "kept\n");
    meet(&mut laptop, &mut desk);
    desk.vault.take_events();

    laptop.vault.delete(id).unwrap();
    meet(&mut laptop, &mut desk);
    assert_eq!(desk.paths(), ["kept.md"]);
    assert_eq!(desk.files(), ["kept.md"]);
    let removed = VaultEvent::Removed {
        id,
        path: note("gone.md"),
    };
    assert!(desk.vault.take_events().contains(&removed));
    // It is in the trash of the device that did not delete it, too.
    let trashed: Vec<_> = desk.vault.trashed().into_iter().map(|t| t.path).collect();
    assert_eq!(trashed, ["gone.md"]);

    // Brought back there, it is back on the device that deleted it.
    desk.vault.restore_trashed(id).unwrap();
    meet(&mut laptop, &mut desk);
    assert_eq!(laptop.paths(), ["gone.md", "kept.md"]);
    assert_eq!(laptop.read("gone.md").unwrap(), "still wanted\n");
    assert_eq!(laptop.vault.resolve(&note("gone.md")), Some(id));
    assert!(laptop.vault.trashed().is_empty());
    assert_eq!(laptop.vault.resolve(&note("kept.md")), Some(kept));
}

#[test]
fn what_was_written_in_a_note_while_another_device_deleted_it_comes_back_with_it() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("note.md", "one\n");
    meet(&mut laptop, &mut desk);

    laptop.vault.delete(id).unwrap();
    desk.append(id, "two, written before the desk heard\n");
    // The desk's writing reaches the laptop, where the note is deleted: it
    // is put by.
    let update = desk.vault.export_since(id, &[]).unwrap();
    assert_eq!(
        laptop.vault.import_remote(id, &update).unwrap(),
        Taken::Kept
    );
    meet(&mut laptop, &mut desk);
    assert!(laptop.paths().is_empty(), "deleted on both");

    laptop.vault.restore_trashed(id).unwrap();
    meet(&mut laptop, &mut desk);
    let text = "one\ntwo, written before the desk heard\n";
    assert_eq!(laptop.read("note.md").unwrap(), text);
    assert_eq!(desk.read("note.md").unwrap(), text);
}

#[test]
fn two_notes_made_apart_at_one_path_are_both_kept() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let first = laptop.make("inbox.md", "from the laptop\n");
    let second = desk.make("inbox.md", "from the desk\n");
    desk.vault.take_events();

    meet(&mut laptop, &mut desk);
    // The one made first keeps the name. The other is beside it, named
    // for the device it was made on: on both devices alike.
    assert_eq!(laptop.paths(), ["inbox (from desk).md", "inbox.md"]);
    assert_eq!(laptop.read("inbox.md").unwrap(), "from the laptop\n");
    assert_eq!(
        laptop.read("inbox (from desk).md").unwrap(),
        "from the desk\n"
    );
    assert_eq!(laptop.vault.resolve(&note("inbox.md")), Some(first));
    assert_eq!(
        desk.vault.resolve(&note("inbox (from desk).md")),
        Some(second)
    );
    // Where the note that lost the name was open, it is said to have
    // moved, not to have gone.
    let moved = VaultEvent::Renamed {
        id: second,
        from: note("inbox.md"),
        to: note("inbox (from desk).md"),
    };
    let events = desk.vault.take_events();
    assert!(events.contains(&moved), "{events:?}");

    // Both go on being the notes they were.
    desk.append(first, "more, written at the desk\n");
    laptop.append(second, "more, written on the laptop\n");
    meet(&mut laptop, &mut desk);
    assert_eq!(
        laptop.read("inbox.md").unwrap(),
        "from the laptop\nmore, written at the desk\n"
    );
    assert_eq!(
        desk.read("inbox (from desk).md").unwrap(),
        "from the desk\nmore, written on the laptop\n"
    );
}

#[test]
fn it_is_the_note_made_first_that_keeps_the_name_whichever_device_hears_first() {
    // The same as above, with the device that made the later note being
    // the one that hears of the other's first.
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let first = laptop.make("inbox.md", "from the laptop\n");
    desk.make("inbox.md", "from the desk\n");

    send(&mut laptop, &mut desk);
    assert_eq!(desk.paths(), ["inbox (from desk).md", "inbox.md"]);
    assert_eq!(desk.read("inbox.md").unwrap(), "from the laptop\n");
    assert_eq!(
        desk.read("inbox (from desk).md").unwrap(),
        "from the desk\n"
    );
    meet(&mut desk, &mut laptop);
    assert_eq!(laptop.vault.resolve(&note("inbox.md")), Some(first));

    // A third device, hearing of both at once, has them the same way.
    let mut phone = device("phone");
    meet(&mut laptop, &mut phone);
    assert_eq!(phone.paths(), ["inbox (from desk).md", "inbox.md"]);
    assert_eq!(phone.read("inbox.md").unwrap(), "from the laptop\n");
}

#[test]
fn two_files_of_one_path_that_say_the_same_are_one_note() {
    // The folder was copied to the other machine before either synced.
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    for device in [&mut laptop, &mut desk] {
        sleep(Duration::from_millis(3));
        device.write("recipes/bread.md", "Flour, water, salt.\n");
        device.write("todo.md", "- call Ana\n");
        device.vault.reconcile_all().unwrap();
    }
    // (One was saved with the other system's line ends.)
    desk.write("todo.md", "- call Ana\r\n");
    desk.vault.reconcile_all().unwrap();
    let firsts: Vec<DocId> = laptop.notes().into_iter().map(|(id, ..)| id).collect();

    meet(&mut laptop, &mut desk);
    assert_eq!(desk.paths(), ["recipes/bread.md", "todo.md"]);
    assert_eq!(desk.files(), ["recipes/bread.md", "todo.md"]);
    // They are the notes that were made first, on both.
    let now: Vec<DocId> = desk.notes().into_iter().map(|(id, ..)| id).collect();
    assert_eq!(now, firsts);
    // The other of each pair is not lost either: it is in the trash.
    assert_eq!(desk.vault.trashed().len(), 2);

    // And they are one note from here on.
    desk.append(firsts[0], "Yeast.\n");
    meet(&mut laptop, &mut desk);
    assert_eq!(
        laptop.read("recipes/bread.md").unwrap(),
        "Flour, water, salt.\nYeast.\n"
    );
}

#[test]
fn a_file_nobody_knew_of_is_not_written_over_by_a_note_that_arrives_at_its_path() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    laptop.make("ideas.md", "the laptop's ideas\n");
    // Saved by some other program a moment ago; the desk's vault has not
    // looked yet.
    desk.write("ideas.md", "the desk's ideas, not yet seen by folio\n");

    meet(&mut laptop, &mut desk);
    assert_eq!(desk.paths(), ["ideas (from desk).md", "ideas.md"]);
    assert_eq!(desk.read("ideas.md").unwrap(), "the laptop's ideas\n");
    assert_eq!(
        laptop.read("ideas (from desk).md").unwrap(),
        "the desk's ideas, not yet seen by folio\n"
    );
}

#[test]
fn two_notes_that_change_places_both_arrive() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let a = laptop.make("a.md", "was a\n");
    let b = laptop.make("b.md", "was b\n");
    meet(&mut laptop, &mut desk);

    laptop.vault.rename(a, note("c.md"), "editor").unwrap();
    laptop.vault.rename(b, note("a.md"), "editor").unwrap();
    laptop.vault.rename(a, note("b.md"), "editor").unwrap();
    meet(&mut laptop, &mut desk);
    assert_eq!(desk.read("a.md").unwrap(), "was b\n");
    assert_eq!(desk.read("b.md").unwrap(), "was a\n");
    assert_eq!(desk.files(), ["a.md", "b.md"]);
}

#[test]
fn a_note_moved_to_two_places_ends_in_one_of_them_on_both() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("note.md", "text\n");
    meet(&mut laptop, &mut desk);

    laptop.vault.rename(id, note("here.md"), "editor").unwrap();
    desk.vault.rename(id, note("there.md"), "editor").unwrap();
    meet(&mut laptop, &mut desk);
    let paths = laptop.paths();
    assert_eq!(paths.len(), 1);
    assert!(paths[0] == "here.md" || paths[0] == "there.md");
    assert_eq!(laptop.files(), paths);
    assert_eq!(laptop.read(&paths[0]).unwrap(), "text\n");
}

#[test]
fn paths_that_differ_only_in_case_are_one_path() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    laptop.make("Ideas.md", "capital\n");
    desk.make("ideas.md", "small\n");
    meet(&mut laptop, &mut desk);

    // On most systems they would be one file. They are kept as two notes
    // whose names no system confuses.
    assert_eq!(laptop.paths(), ["Ideas.md", "ideas (from desk).md"]);
    assert_eq!(desk.read("Ideas.md").unwrap(), "capital\n");
    assert_eq!(desk.read("ideas (from desk).md").unwrap(), "small\n");
}

#[test]
fn a_note_whose_place_is_heard_of_before_its_text_fills_in_when_the_text_comes() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("late.md", "the text\n");

    let map = laptop.vault.manifest_export_since(&[]).unwrap();
    desk.vault
        .import_manifest(&[map], "laptop", "desk")
        .unwrap();
    assert_eq!(desk.read("late.md").unwrap(), "");
    let update = laptop.vault.export_since(id, &[]).unwrap();
    let taken = desk.vault.import_remote(id, &update).unwrap();
    assert!(matches!(taken, Taken::Applied(outcome) if !outcome.pending));
    desk.vault.flush().unwrap();
    assert_eq!(desk.read("late.md").unwrap(), "the text\n");
    meet(&mut laptop, &mut desk);
}

#[test]
fn what_builds_on_changes_that_never_came_is_held_back_and_said_to_be() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let id = laptop.make("a.md", "one\n");
    let first = laptop.vault.manifest_version();
    let before = laptop.vault.version(id).unwrap();
    laptop.vault.rename(id, note("b.md"), "editor").unwrap();
    laptop.append(id, "two\n");

    // Only the later part of each reaches the desk.
    let moved = laptop.vault.manifest_export_since(&first).unwrap();
    let outcome = desk.vault.import_manifest(&[moved], "laptop", "desk");
    assert!(outcome.unwrap().pending);
    assert!(desk.paths().is_empty(), "nothing is made of half a story");
    let later = laptop.vault.export_since(id, &before).unwrap();
    assert_eq!(desk.vault.import_remote(id, &later).unwrap(), Taken::Kept);

    // With all of it, the desk has what the laptop has.
    meet(&mut laptop, &mut desk);
    assert_eq!(desk.read("b.md").unwrap(), "one\ntwo\n");
}

#[test]
fn the_notes_another_device_may_lack_are_those_that_were_touched() {
    let (mut laptop, mut desk) = (device("laptop"), device("desk"));
    let a = laptop.make("a.md", "a\n");
    let b = laptop.make("b.md", "b\n");
    assert_eq!(laptop.vault.take_touched(), [a, b]);
    assert!(laptop.vault.take_touched().is_empty());

    // Written by a window, by another program, or made again from a file:
    // each is something to send.
    laptop.append(a, "more\n");
    laptop.write("b.md", "b, rewritten\n");
    laptop.write("c.md", "new\n");
    laptop.vault.reconcile_all().unwrap();
    let c = laptop.vault.resolve(&note("c.md")).unwrap();
    assert_eq!(laptop.vault.take_touched(), [a, b, c]);

    // The versions kept say how far each has got, without loading it: a
    // vault opened afresh knows them from what was saved.
    laptop.vault.flush().unwrap();
    let before = laptop.vault.versions();
    let Device { dir, vault, .. } = laptop;
    drop(vault);
    let reopened = Vault::open(dir.path()).unwrap();
    let after = reopened.versions();
    assert_eq!(after.len(), before.len());
    for ((old_id, old), (new_id, new)) in before.iter().zip(&after) {
        assert_eq!(old_id, new_id);
        assert!(folio_core::version::covers(old, new).unwrap());
        assert!(folio_core::version::covers(new, old).unwrap());
    }
    assert_eq!(before.len(), 3);

    // What arrives from another device is touched too, there: whoever
    // keeps count works out that there is nothing of it to send back.
    let mut laptop = Device {
        name: "laptop",
        dir,
        vault: reopened,
    };
    send(&mut laptop, &mut desk);
    assert_eq!(desk.vault.take_touched().len(), 3);
}

#[test]
fn the_files_notes_link_to_are_listed_as_paths_in_the_vault() {
    let mut laptop = device("laptop");
    laptop.make(
        "work/report.md",
        "![chart](../assets/chart.png) and [the data](data/table.csv), \
         a [note](other.md), a [site](https://example.org/a.png), \
         and ![](<assets/with space.png>)\n",
    );
    laptop.make(
        "paper.typ",
        "#image(\"figures/plot.svg\")\n#include \"chapter.typ\"\n#bibliography(\"refs.bib\")\n",
    );
    let files: Vec<String> = laptop.vault.linked_files().into_iter().collect();
    assert_eq!(
        files,
        [
            "assets/chart.png",
            "figures/plot.svg",
            "refs.bib",
            "work/assets/with space.png",
            "work/data/table.csv",
        ]
    );

    // The list follows the notes: as they change, and as they move.
    let changed = laptop.vault.links_changed();
    let id = laptop.vault.resolve(&note("paper.typ")).unwrap();
    laptop.vault.delete(id).unwrap();
    assert_ne!(laptop.vault.links_changed(), changed);
    assert!(!laptop.vault.linked_files().contains("refs.bib"));
}
