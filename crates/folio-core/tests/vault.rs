//! The vault's promises, tested against a real directory.

use std::{fs, path::Path};

use folio_core::{DocId, Error, NoteDoc, NotePath, SIDECAR_DIR, Vault, VaultEvent};
use tempfile::TempDir;

fn new_vault() -> (TempDir, Vault) {
    let dir = TempDir::new().unwrap();
    Vault::init(dir.path()).unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    (dir, vault)
}

fn reopen(dir: &Path) -> Vault {
    let mut vault = Vault::open(dir).unwrap();
    vault.reconcile_all().unwrap();
    vault
}

fn note(path: &str) -> NotePath {
    NotePath::parse(path).unwrap()
}

fn read(dir: &TempDir, path: &str) -> String {
    fs::read_to_string(dir.path().join(path)).unwrap()
}

fn write(dir: &TempDir, path: &str, text: &str) {
    let file = dir.path().join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// A client replica that is in sync with the vault.
fn replica(vault: &mut Vault, id: DocId) -> NoteDoc {
    NoteDoc::from_bytes(&vault.export_since(id, &[]).unwrap()).unwrap()
}

#[test]
fn files_that_were_already_there_become_notes() {
    let (dir, mut vault) = new_vault();
    write(&dir, "inbox.md", "# Inbox\n");
    write(&dir, "projects/folio.typ", "= Folio\n");
    write(&dir, "projects/todo.txt", "not a note");
    write(&dir, ".obsidian/workspace.md", "hidden");

    vault.reconcile_all().unwrap();

    let paths: Vec<_> = vault
        .list()
        .into_iter()
        .map(|n| n.path.to_string())
        .collect();
    assert_eq!(paths, ["inbox.md", "projects/folio.typ"]);
    let id = vault.resolve(&note("inbox.md")).unwrap();
    assert_eq!(vault.text(id).unwrap(), "# Inbox\n");
}

#[test]
fn a_client_edit_reaches_the_file() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "hello", "test").unwrap();
    assert_eq!(read(&dir, "a.md"), "hello");

    let client = replica(&mut vault, id);
    let update = client.append("client", " world").unwrap();
    vault.import(id, &update).unwrap();
    assert!(vault.has_unflushed());
    vault.flush().unwrap();

    assert_eq!(read(&dir, "a.md"), "hello world");
    assert!(!vault.has_unflushed());
}

#[test]
fn an_external_edit_and_an_unflushed_client_edit_both_survive() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "alpha\nbeta\n", "test").unwrap();
    vault.take_events();

    // A client appends a line; the daemon has it in memory but not on disk.
    let client = replica(&mut vault, id);
    vault
        .import(id, &client.append("client", "gamma\n").unwrap())
        .unwrap();

    // Meanwhile another program rewrites the file from what it read earlier.
    write(&dir, "a.md", "ALPHA\nbeta\n");
    vault.reconcile_paths(&[dir.path().join("a.md")]).unwrap();

    let events = vault.take_events();
    let [
        VaultEvent::Updated {
            id: changed,
            update,
        },
    ] = events.as_slice()
    else {
        panic!("expected one update, got {events:?}");
    };
    assert_eq!(*changed, id);

    vault.flush().unwrap();
    assert_eq!(read(&dir, "a.md"), "ALPHA\nbeta\ngamma\n");

    // The client converges by applying the broadcast update.
    client.import(update).unwrap();
    assert_eq!(client.text(), "ALPHA\nbeta\ngamma\n");
}

#[test]
fn flush_merges_an_external_write_it_was_never_told_about() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "one\ntwo\n", "test").unwrap();

    let client = replica(&mut vault, id);
    vault
        .import(id, &client.append("client", "three\n").unwrap())
        .unwrap();
    // No reconcile: the watcher event has not arrived yet.
    write(&dir, "a.md", "zero\none\ntwo\n");
    vault.flush().unwrap();

    assert_eq!(read(&dir, "a.md"), "zero\none\ntwo\nthree\n");
}

#[test]
fn edits_made_while_nothing_was_running_are_picked_up() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "before\n", "test").unwrap();
    drop(vault);

    write(&dir, "a.md", "before\nafter\n");
    let mut vault = reopen(dir.path());

    assert_eq!(vault.resolve(&note("a.md")), Some(id));
    assert_eq!(vault.text(id).unwrap(), "before\nafter\n");
    let actors: Vec<_> = vault
        .history(id)
        .unwrap()
        .into_iter()
        .filter_map(|c| c.actor)
        .collect();
    assert_eq!(actors, ["fs", "test"]);
}

#[test]
fn moving_a_file_keeps_the_notes_identity() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("draft.md"), "text", "test").unwrap();
    vault.take_events();

    fs::create_dir(dir.path().join("archive")).unwrap();
    fs::rename(
        dir.path().join("draft.md"),
        dir.path().join("archive/final.md"),
    )
    .unwrap();
    vault.reconcile_all().unwrap();

    assert_eq!(vault.resolve(&note("archive/final.md")), Some(id));
    assert_eq!(vault.resolve(&note("draft.md")), None);
    assert_eq!(
        vault.take_events(),
        [VaultEvent::Renamed {
            id,
            from: note("draft.md"),
            to: note("archive/final.md")
        }]
    );
}

#[test]
fn moving_a_file_with_unflushed_edits_loses_nothing() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "text", "test").unwrap();
    let client = replica(&mut vault, id);
    vault
        .import(id, &client.append("client", " more").unwrap())
        .unwrap();

    fs::rename(dir.path().join("a.md"), dir.path().join("b.md")).unwrap();
    vault.flush().unwrap();

    assert_eq!(vault.resolve(&note("b.md")), Some(id));
    assert_eq!(read(&dir, "b.md"), "text more");
    assert!(!dir.path().join("a.md").exists());
}

#[test]
fn a_file_that_is_deleted_and_recreated_is_the_same_note() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "v1\n", "test").unwrap();

    fs::remove_file(dir.path().join("a.md")).unwrap();
    vault.reconcile_all().unwrap();
    assert_eq!(vault.resolve(&note("a.md")), None);

    write(&dir, "a.md", "v1\nv2\n");
    vault.reconcile_all().unwrap();

    assert_eq!(vault.resolve(&note("a.md")), Some(id));
    assert_eq!(vault.text(id).unwrap(), "v1\nv2\n");
    assert!(
        vault.history(id).unwrap().len() >= 2,
        "history from before the delete is kept"
    );
}

#[test]
fn renaming_and_deleting_through_the_vault_moves_the_files() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "text", "test").unwrap();

    vault.rename(id, note("sub/b.md"), "test").unwrap();
    assert_eq!(read(&dir, "sub/b.md"), "text");
    assert!(!dir.path().join("a.md").exists());

    vault.delete(id).unwrap();
    assert!(!dir.path().join("sub/b.md").exists());
    assert!(vault.is_empty());

    // The filesystem events that follow change nothing.
    vault.take_events();
    vault.reconcile_all().unwrap();
    assert!(vault.take_events().is_empty());
}

#[test]
fn creating_over_an_existing_file_is_refused() {
    let (dir, mut vault) = new_vault();
    write(&dir, "a.md", "mine");
    assert!(matches!(
        vault.create(note("a.md"), "yours", "test"),
        Err(Error::AlreadyExists(_))
    ));
    assert_eq!(read(&dir, "a.md"), "mine");
}

#[test]
fn flushed_note_text_survives_rebuilding_the_sidecar() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "kept", "test").unwrap();
    drop(vault);

    fs::remove_dir_all(dir.path().join(SIDECAR_DIR)).unwrap();
    Vault::init(dir.path()).unwrap();
    let mut vault = reopen(dir.path());

    let new_id = vault.resolve(&note("a.md")).unwrap();
    assert_ne!(new_id, id);
    assert_eq!(vault.text(new_id).unwrap(), "kept");
    assert_eq!(read(&dir, "a.md"), "kept");
}

#[test]
fn a_crash_between_saving_the_snapshot_and_writing_the_file_is_repaired() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "old", "test").unwrap();
    let meta = dir
        .path()
        .join(SIDECAR_DIR)
        .join("docs")
        .join(format!("{id}.meta"));
    let meta_before = fs::read(&meta).unwrap();

    let client = replica(&mut vault, id);
    vault
        .import(id, &client.append("client", " new").unwrap())
        .unwrap();
    vault.flush().unwrap();
    drop(vault);

    // Rewind the file and its record, as if the process had died right after
    // the snapshot was saved.
    write(&dir, "a.md", "old");
    fs::write(&meta, meta_before).unwrap();

    let mut vault = reopen(dir.path());
    assert_eq!(vault.text(id).unwrap(), "old new");
    vault.flush().unwrap();
    assert_eq!(read(&dir, "a.md"), "old new");
}

#[test]
fn a_crash_between_writing_the_file_and_recording_it_does_not_duplicate_text() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("a.md"), "old", "test").unwrap();
    let meta = dir
        .path()
        .join(SIDECAR_DIR)
        .join("docs")
        .join(format!("{id}.meta"));
    let meta_before = fs::read(&meta).unwrap();

    let client = replica(&mut vault, id);
    vault
        .import(id, &client.append("client", " new").unwrap())
        .unwrap();
    vault.flush().unwrap();
    drop(vault);

    // Only the record is stale: the file looks externally modified, but its
    // content is exactly what the CRDT already holds.
    fs::write(&meta, meta_before).unwrap();

    let mut vault = reopen(dir.path());
    assert_eq!(vault.text(id).unwrap(), "old new");
    vault.flush().unwrap();
    assert_eq!(read(&dir, "a.md"), "old new");
}

#[test]
fn a_vault_has_one_owner() {
    let (dir, _vault) = new_vault();
    assert!(matches!(
        Vault::open(dir.path()),
        Err(Error::VaultLocked(_))
    ));
}

#[test]
fn a_plain_directory_is_not_a_vault() {
    let dir = TempDir::new().unwrap();
    assert!(matches!(Vault::open(dir.path()), Err(Error::NotAVault(_))));
}

/// The notes linking to `path`, as (linking note, line) pairs.
fn backlinks(vault: &Vault, path: &str) -> Vec<(String, usize)> {
    let id = vault.resolve(&note(path)).unwrap();
    vault
        .backlinks(id)
        .unwrap()
        .into_iter()
        .map(|link| (link.path.to_string(), link.line))
        .collect()
}

fn from(path: &str, line: usize) -> (String, usize) {
    (path.to_owned(), line)
}

#[test]
fn backlinks_keep_up_with_edits_moves_and_restarts() {
    let (dir, mut vault) = new_vault();
    write(
        &dir,
        "index.md",
        "# Index\n\nSee [[Plan]] and [the log](journal/log.md).\n",
    );
    write(&dir, "work/plan.md", "back to [[index]]\n");
    write(&dir, "journal/log.md", "nothing here\n");
    vault.reconcile_all().unwrap();

    assert_eq!(backlinks(&vault, "work/plan.md"), [from("index.md", 2)]);
    assert_eq!(backlinks(&vault, "journal/log.md"), [from("index.md", 2)]);
    assert_eq!(backlinks(&vault, "index.md"), [from("work/plan.md", 0)]);

    // A client adds a link; it counts once it has reached disk.
    let log = vault.resolve(&note("journal/log.md")).unwrap();
    let client = replica(&mut vault, log);
    vault
        .import(log, &client.append("client", "now see [[plan]]\n").unwrap())
        .unwrap();
    vault.flush().unwrap();
    assert_eq!(
        backlinks(&vault, "work/plan.md"),
        [from("index.md", 2), from("journal/log.md", 1)]
    );

    // Moving the target does not break links made by name.
    fs::rename(dir.path().join("work/plan.md"), dir.path().join("plan.md")).unwrap();
    vault.reconcile_all().unwrap();
    assert_eq!(
        backlinks(&vault, "plan.md"),
        [from("index.md", 2), from("journal/log.md", 1)]
    );

    // Another program removes a link.
    write(&dir, "index.md", "# Index\n");
    vault.reconcile_all().unwrap();
    assert_eq!(backlinks(&vault, "plan.md"), [from("journal/log.md", 1)]);

    // Deleting a linking note removes its links.
    fs::remove_file(dir.path().join("journal/log.md")).unwrap();
    vault.reconcile_all().unwrap();
    assert_eq!(backlinks(&vault, "plan.md"), []);

    // The index is rebuilt when the vault is opened again.
    drop(vault);
    let vault = reopen(dir.path());
    assert_eq!(backlinks(&vault, "index.md"), [from("plan.md", 0)]);
}

#[test]
fn search_reads_every_note() {
    let (dir, mut vault) = new_vault();
    write(&dir, "a.md", "first line\nthe Needle is here\n");
    write(
        &dir,
        "sub/b.typ",
        "= Title\n   indented needle\nneedle again\n",
    );
    write(&dir, "c.md", "nothing\n");
    vault.reconcile_all().unwrap();
    let search = |query: &str, limit: usize| -> Vec<(String, usize, usize)> {
        folio_core::search_files(vault.root(), &vault.list(), query, limit)
            .into_iter()
            .map(|hit| (hit.path.to_string(), hit.line, hit.column))
            .collect()
    };
    let hit = |path: &str, line: usize, column: usize| (path.to_owned(), line, column);

    // Lowercase ignores case; one hit per matching line, in path order.
    assert_eq!(
        search("needle", 10),
        [
            hit("a.md", 1, 4),
            hit("sub/b.typ", 1, 12),
            hit("sub/b.typ", 2, 0)
        ]
    );
    // An uppercase letter makes the search exact.
    assert_eq!(search("Needle", 10), [hit("a.md", 1, 4)]);
    assert_eq!(search("needle", 2).len(), 2);
    assert_eq!(search("absent", 10), []);
    assert_eq!(search("   ", 10), []);

    let hits = folio_core::search_files(vault.root(), &vault.list(), "indented", 10);
    assert_eq!(hits[0].context, "indented needle");
}

#[test]
fn a_note_that_moves_takes_the_links_to_it_along() {
    let (dir, mut vault) = new_vault();
    let plan = vault
        .create(
            note("work/Plan.md"),
            "# Plan\n\n![chart](pics/chart.png)\n",
            "ana",
        )
        .unwrap();
    let index = vault
        .create(
            note("index.md"),
            "See [[Plan]] and [the plan](work/Plan.md).\n",
            "ana",
        )
        .unwrap();
    vault.take_events();

    // Renamed and moved in one go.
    vault
        .rename(plan, note("archive/Roadmap.md"), "ben")
        .unwrap();
    assert_eq!(
        read(&dir, "index.md"),
        "See [[Roadmap]] and [the plan](archive/Roadmap.md).\n"
    );
    assert_eq!(
        read(&dir, "archive/Roadmap.md"),
        "# Plan\n\n![chart](../work/pics/chart.png)\n"
    );
    // Whoever has the notes open hears of the changes, and they are in the
    // history as made by whoever moved the note.
    let events = vault.take_events();
    let changed = |id: DocId| {
        let of_it = |event: &&VaultEvent| matches!(event, VaultEvent::Updated { id: doc, .. } if *doc == id);
        events.iter().filter(of_it).count()
    };
    assert_eq!((changed(index), changed(plan)), (2, 1));
    let last = vault.history(index).unwrap().remove(0);
    assert_eq!(last.actor.as_deref(), Some("ben"));

    // And back: the links follow again.
    vault.rename(plan, note("work/Plan.md"), "ben").unwrap();
    assert_eq!(
        read(&dir, "index.md"),
        "See [[Plan]] and [the plan](work/Plan.md).\n"
    );
    // (A link that still leads where it did is left as it is written, even
    // where there is now a shorter way to write it.)
    assert_eq!(
        read(&dir, "work/Plan.md"),
        "# Plan\n\n![chart](../work/pics/chart.png)\n"
    );

    // It all survives being opened again.
    drop(vault);
    let vault = reopen(dir.path());
    assert_eq!(vault.backlinks(plan).unwrap().len(), 2);
}

#[test]
fn deleted_notes_can_be_brought_back() {
    let (dir, mut vault) = new_vault();
    let first = vault.create(note("a.md"), "first", "ana").unwrap();
    let second = vault.create(note("sub/b.md"), "second", "ana").unwrap();
    assert!(vault.trashed().is_empty());

    vault.delete(first).unwrap();
    vault.delete(second).unwrap();
    let trashed = vault.trashed();
    let listed: Vec<(DocId, &str)> = trashed
        .iter()
        .map(|note| (note.id, note.path.as_str()))
        .collect();
    assert!(listed.contains(&(first, "a.md")) && listed.contains(&(second, "sub/b.md")));
    assert!(trashed.iter().all(|note| note.deleted.is_some()));

    // Back where it was, as the same note with its history.
    assert_eq!(vault.restore_trashed(second).unwrap(), note("sub/b.md"));
    assert_eq!(read(&dir, "sub/b.md"), "second");
    assert_eq!(vault.resolve(&note("sub/b.md")), Some(second));
    assert!(!vault.history(second).unwrap().is_empty());
    assert_eq!(vault.trashed().len(), 1);
    assert!(matches!(
        vault.take_events().last(),
        Some(VaultEvent::Created { id, .. }) if *id == second
    ));

    // Where something else has taken its place, it comes back beside it.
    vault.create(note("a.md"), "another", "ana").unwrap();
    assert_eq!(
        vault.restore_trashed(first).unwrap(),
        note("a (restored).md")
    );
    assert_eq!(read(&dir, "a (restored).md"), "first");
    assert_eq!(read(&dir, "a.md"), "another");
    assert!(vault.trashed().is_empty());
    assert!(matches!(
        vault.restore_trashed(first),
        Err(Error::UnknownDoc(_))
    ));

    // The trash is still there the next time the vault is opened.
    vault.delete(second).unwrap();
    drop(vault);
    let mut vault = reopen(dir.path());
    assert_eq!(vault.trashed().len(), 1);
    assert_eq!(vault.restore_trashed(second).unwrap(), note("sub/b.md"));
    assert_eq!(read(&dir, "sub/b.md"), "second");
}

#[test]
fn a_folder_moves_with_everything_in_it() {
    let (dir, mut vault) = new_vault();
    let plan = vault
        .create(
            note("work/Plan.md"),
            "![chart](pics/chart.png) [goals](2026/Goals.md) [[Index]]\n",
            "ana",
        )
        .unwrap();
    vault
        .create(note("work/2026/Goals.md"), "[plan](../Plan.md)\n", "ana")
        .unwrap();
    vault
        .create(
            note("Index.md"),
            "![chart](work/pics/chart.png) [[Plan]] [g](work/2026/Goals.md)\n",
            "ana",
        )
        .unwrap();
    write(&dir, "work/pics/chart.png", "png");
    vault.take_events();

    let moved = vault.rename_folder("work", "projects/client", "ben");
    assert_eq!(moved.unwrap(), 2, "two notes");
    for file in ["Plan.md", "2026/Goals.md", "pics/chart.png"] {
        assert!(
            dir.path().join("projects/client").join(file).exists(),
            "{file}"
        );
    }
    assert!(!dir.path().join("work").exists(), "nothing is left behind");
    assert_eq!(vault.resolve(&note("projects/client/Plan.md")), Some(plan));

    // What moved together is linked as it was; what is linked from outside
    // is found where it is now.
    assert_eq!(
        read(&dir, "projects/client/Plan.md"),
        "![chart](pics/chart.png) [goals](2026/Goals.md) [[Index]]\n"
    );
    assert_eq!(
        read(&dir, "projects/client/2026/Goals.md"),
        "[plan](../Plan.md)\n"
    );
    assert_eq!(
        read(&dir, "Index.md"),
        "![chart](projects/client/pics/chart.png) [[Plan]] [g](projects/client/2026/Goals.md)\n"
    );

    // A folder cannot go into itself, nor over notes that are there.
    assert!(matches!(
        vault.rename_folder("projects", "projects/inner", "ben"),
        Err(Error::InvalidPath { .. })
    ));
    vault.create(note("taken/Plan.md"), "x", "ana").unwrap();
    assert!(matches!(
        vault.rename_folder("projects/client", "taken", "ben"),
        Err(Error::AlreadyExists(_))
    ));
    assert!(
        dir.path().join("projects/client/Plan.md").exists(),
        "nothing moved"
    );
}

#[test]
fn folder_move_checks_attachments_before_moving_notes() {
    let (dir, mut vault) = new_vault();
    let id = vault
        .create(note("work/report.md"), "![chart](chart.png)", "test")
        .unwrap();
    write(&dir, "work/chart.png", "original");
    write(&dir, "archive/chart.png", "other");
    assert!(matches!(
        vault.rename_folder("work", "archive", "test"),
        Err(Error::AlreadyExists(_))
    ));
    assert_eq!(vault.resolve(&note("work/report.md")), Some(id));
    assert_eq!(read(&dir, "work/chart.png"), "original");
    assert_eq!(read(&dir, "archive/chart.png"), "other");
    assert!(!dir.path().join("archive/report.md").exists());
}

#[test]
fn folders_merge_past_the_files_a_system_leaves_in_them() {
    let (dir, mut vault) = new_vault();
    let report = vault.create(note("work/report.md"), "report", "test");
    vault.create(note("archive/old.md"), "old", "test").unwrap();
    for name in [".DS_Store", "desktop.ini", "Thumbs.db"] {
        write(&dir, &format!("work/{name}"), "work");
        write(&dir, &format!("archive/{name}"), "archive");
    }
    assert_eq!(vault.rename_folder("work", "archive", "test").unwrap(), 1);
    assert_eq!(
        vault.resolve(&note("archive/report.md")),
        Some(report.unwrap())
    );
    assert_eq!(read(&dir, "archive/desktop.ini"), "archive");
    assert!(!dir.path().join("work").exists());
}

#[test]
fn a_note_whose_folder_became_a_file_is_put_in_the_trash() {
    let (dir, mut vault) = new_vault();
    let path = note("docs/guide.md");
    let id = vault.create(path.clone(), "guide", "test").unwrap();
    vault.create(note("other.md"), "other", "test").unwrap();
    drop(vault);
    fs::remove_dir_all(dir.path().join("docs")).unwrap();
    write(&dir, "docs", "now a file");

    let mut vault = reopen(dir.path());
    assert_eq!(vault.resolve(&path), None);
    let trashed: Vec<_> = vault.trashed().iter().map(|note| note.id).collect();
    assert_eq!(trashed, [id]);
    vault.flush().unwrap();
}

#[test]
fn folder_moves_validate_both_paths() {
    let (_dir, mut vault) = new_vault();
    for (from, to) in [
        ("..", "new"),
        (".folio", "new"),
        ("work", "../new"),
        ("work", ".folio"),
    ] {
        assert!(matches!(
            vault.rename_folder(from, to, "test"),
            Err(Error::InvalidPath { .. })
        ));
    }
}

#[cfg(windows)]
fn hold(file: &Path) -> Option<Box<dyn std::any::Any>> {
    use std::os::windows::fs::OpenOptionsExt;
    let open = fs::OpenOptions::new().read(true).share_mode(0).open(file);
    Some(Box::new(open.unwrap()))
}

#[cfg(unix)]
fn hold(file: &Path) -> Option<Box<dyn std::any::Any>> {
    use std::os::unix::fs::PermissionsExt;
    struct Restore(std::path::PathBuf, fs::Permissions);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, self.1.clone());
        }
    }
    let folder = file.parent().unwrap().to_owned();
    let restore = Restore(folder.clone(), folder.metadata().unwrap().permissions());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = folder.join("probe");
    if fs::write(&probe, "").is_ok() {
        fs::remove_file(probe).unwrap();
        return None;
    }
    Some(Box::new(restore))
}

#[test]
fn what_cannot_go_with_a_folder_stays_and_the_rest_is_linked_where_it_went() {
    let (dir, mut vault) = new_vault();
    let plan = vault.create(note("work/Plan.md"), "plan\n", "ana").unwrap();
    let index = "[[Plan]] [p](work/Plan.md) ![c](work/pics/chart.png) ![t](work/held/table.png)\n";
    vault.create(note("Index.md"), index, "ana").unwrap();
    write(&dir, "work/pics/chart.png", "png");
    write(&dir, "work/held/table.png", "held");
    let Some(held) = hold(&dir.path().join("work/held/table.png")) else {
        return;
    };
    let moved = vault.rename_folder("work", "archive", "ben");
    drop(held);

    assert!(matches!(moved, Err(Error::Io { .. })), "{moved:?}");
    assert_eq!(vault.resolve(&note("archive/Plan.md")), Some(plan));
    assert_eq!(read(&dir, "archive/pics/chart.png"), "png");
    assert_eq!(read(&dir, "work/held/table.png"), "held");
    assert_eq!(
        read(&dir, "Index.md"),
        "[[Plan]] [p](archive/Plan.md) ![c](archive/pics/chart.png) ![t](work/held/table.png)\n"
    );
}

#[cfg(windows)]
#[test]
fn a_folder_in_use_is_left_empty_when_what_is_in_it_moves() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, mut vault) = new_vault();
    let plan = vault.create(note("work/Plan.md"), "plan\n", "ana").unwrap();
    vault
        .create(note("Index.md"), "[p](work/Plan.md)\n", "ana")
        .unwrap();
    write(&dir, "work/chart.png", "png");
    let (shared, backup_semantics) = (0x1 | 0x2, 0x0200_0000);
    let in_use = fs::OpenOptions::new()
        .read(true)
        .share_mode(shared)
        .custom_flags(backup_semantics)
        .open(dir.path().join("work"))
        .unwrap();
    let moved = vault.rename_folder("work", "archive", "ben");
    drop(in_use);

    assert_eq!(moved.unwrap(), 1);
    assert_eq!(vault.resolve(&note("archive/Plan.md")), Some(plan));
    assert_eq!(read(&dir, "archive/chart.png"), "png");
    assert_eq!(read(&dir, "Index.md"), "[p](archive/Plan.md)\n");
    let left: Vec<_> = fs::read_dir(dir.path().join("work")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn what_could_not_be_written_is_written_when_the_vault_is_next_opened() {
    let (dir, mut vault) = new_vault();
    let id = vault.create(note("held/a.md"), "one\n", "ana").unwrap();
    let client = replica(&mut vault, id);
    let Some(held) = hold(&dir.path().join("held/a.md")) else {
        return;
    };
    vault
        .import(id, &client.append("client", "two\n").unwrap())
        .unwrap();
    assert!(vault.flush().is_err());
    drop(vault);
    drop(held);
    assert_eq!(read(&dir, "held/a.md"), "one\n");

    let mut vault = Vault::open(dir.path()).unwrap();
    assert!(vault.has_unflushed());
    vault.flush().unwrap();
    assert_eq!(read(&dir, "held/a.md"), "one\ntwo\n");
    drop(vault);
    assert!(!Vault::open(dir.path()).unwrap().has_unflushed());
}

#[test]
fn a_note_that_cannot_be_written_does_not_keep_others_from_moving() {
    let (dir, mut vault) = new_vault();
    let stuck = vault.create(note("stuck.md"), "one\n", "ana").unwrap();
    let other = vault.create(note("other.md"), "other\n", "ana").unwrap();
    vault.create(note("work/plan.md"), "plan\n", "ana").unwrap();
    let client = replica(&mut vault, stuck);
    fs::write(dir.path().join("stuck.md"), [0xff, 0xfe, 0x00]).unwrap();
    vault
        .import(stuck, &client.append("client", "two\n").unwrap())
        .unwrap();
    assert!(vault.flush().is_err() && vault.has_unflushed());

    vault.rename(other, note("moved/other.md"), "ben").unwrap();
    assert_eq!(vault.rename_folder("work", "archive", "ben").unwrap(), 1);
    assert_eq!(read(&dir, "moved/other.md"), "other\n");
    assert_eq!(read(&dir, "archive/plan.md"), "plan\n");
    assert!(vault.rename(stuck, note("moved/stuck.md"), "ben").is_err());
    assert_eq!(vault.resolve(&note("stuck.md")), Some(stuck));
}

#[cfg(unix)]
#[test]
fn an_inaccessible_folder_keeps_its_notes() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, mut vault) = new_vault();
    let path = note("private/draft.md");
    let id = vault.create(path.clone(), "draft", "test").unwrap();
    let folder = dir.path().join("private");
    let previous = folder.metadata().unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    let result = vault.reconcile_all();
    fs::set_permissions(&folder, previous).unwrap();
    result.unwrap();
    assert_eq!(vault.resolve(&path), Some(id));
    assert!(vault.trashed().is_empty());
}

#[cfg(unix)]
#[test]
fn failed_atomic_replacement_preserves_existing_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    write(&dir, "locked/note.md", "old");
    let folder = dir.path().join("locked");
    let previous = folder.metadata().unwrap().permissions();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let held = folder.join("note.md");
    fs::hard_link(&held, dir.path().join("original")).unwrap();
    // Administrators may still replace the file.
    let result = folio_core::atomic_write(&dir.path().join("tmp"), &folder.join("note.md"), b"new");
    fs::set_permissions(&folder, previous).unwrap();
    assert_eq!(read(&dir, "original"), "old");
    if result.is_ok() {
        assert_eq!(read(&dir, "locked/note.md"), "new");
    } else {
        assert_eq!(read(&dir, "locked/note.md"), "old");
    }
}

#[test]
fn a_note_made_by_a_client_is_taken_in_as_the_client_has_it() {
    let (dir, mut vault) = new_vault();
    let made = NoteDoc::with_text("first\n", "client");
    made.append("client", "second\n").unwrap();
    let id = DocId::generate();
    let all = made.export_since(&[]).unwrap();
    vault.take_draft(id, note("made.md"), &all).unwrap();
    assert_eq!(read(&dir, "made.md"), "first\nsecond\n");
    assert_eq!(vault.resolve(&note("made.md")), Some(id));
    assert!(matches!(
        vault.take_events().as_slice(),
        [VaultEvent::Created { .. }]
    ));
    assert_eq!(replica(&mut vault, id).version(), made.version());

    let more = made.append("client", "third\n").unwrap();
    vault.take_draft(id, note("made.md"), &more).unwrap();
    vault.flush().unwrap();
    assert_eq!(read(&dir, "made.md"), "first\nsecond\nthird\n");

    let other = NoteDoc::with_text("theirs\n", "client");
    let refused = vault.take_draft(
        DocId::generate(),
        note("made.md"),
        &other.export_since(&[]).unwrap(),
    );
    assert!(matches!(refused, Err(Error::AlreadyExists(_))));
    assert_eq!(vault.list().len(), 1);

    drop(vault);
    let mut vault = reopen(dir.path());
    assert_eq!(vault.text(id).unwrap(), "first\nsecond\nthird\n");
}
