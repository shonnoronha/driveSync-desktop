//! Paths, conflict names, ignore rules and lazy hashing. Port of `RelPathTest`, `ConflictNamerTest`,
//! `IgnoreRulesTest` and `HashRequirementsTest`.
mod common;
use std::collections::HashSet;

use common::*;

// ---- RelPath ----

#[test]
fn rel_path_normalizes_and_rejects() {
    assert_eq!(RelPath::of("/a//b/c.txt/").as_str(), "a/b/c.txt");
    for bad in ["", "/", "//", ".", "..", "a/./b", "a/../b", "../x"] {
        assert!(RelPath::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(RelPath::of("...hidden/.a..b").as_str(), "...hidden/.a..b");
}

#[test]
fn rel_path_parts() {
    let p = path("Notes/2026/todo.md");
    assert_eq!(p.name(), "todo.md");
    assert_eq!(p.parent(), Some(path("Notes/2026")));
    assert_eq!(
        p.segments().collect::<Vec<_>>(),
        vec!["Notes", "2026", "todo.md"]
    );
    assert_eq!(p.depth(), 3);
    let top = path("todo.md");
    assert_eq!(top.parent(), None);
    assert_eq!(top.depth(), 1);
    assert!(top.ancestors().is_empty());
    assert_eq!(
        path("a/b/c/d").ancestors(),
        vec![path("a/b/c"), path("a/b"), path("a")]
    );
    assert_eq!(path("a").child("b"), path("a/b"));
    assert_eq!(path("a/b").sibling("c"), path("a/c"));
    assert_eq!(path("b").sibling("c"), path("c"));
}

#[test]
fn rel_path_ancestry_needs_a_whole_segment() {
    assert!(path("a").is_ancestor_of(&path("a/b")));
    assert!(path("a").is_ancestor_of(&path("a/b/c")));
    assert!(!path("a").is_ancestor_of(&path("ab/c")));
    assert!(!path("a").is_ancestor_of(&path("a")));
    assert!(!path("a/b").is_ancestor_of(&path("a")));
    let mut v = [path("b"), path("a/b"), path("a")];
    v.sort();
    assert_eq!(
        v.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        vec!["a", "a/b", "b"]
    );
    assert_eq!(path("a/b"), path("a//b"));
}

// ---- Conflict names ----

fn namer(device: &str, taken: &[&str]) -> ConflictNamer {
    let stamp = ConflictStamp {
        device_name: device.into(),
        ..test_stamp()
    };
    ConflictNamer::new(&stamp, taken.iter().map(|t| path(t)).collect())
}

#[test]
fn builds_the_conflict_name() {
    for (original, expected) in [
        (
            "report.docx",
            "report (conflict 2026-11-12 14-30 Pixel).docx",
        ),
        ("Makefile", "Makefile (conflict 2026-11-12 14-30 Pixel)"),
        (".bashrc", ".bashrc (conflict 2026-11-12 14-30 Pixel)"),
        (
            "archive.tar.gz",
            "archive.tar (conflict 2026-11-12 14-30 Pixel).gz",
        ),
        (
            "Docs/2026/report.docx",
            "Docs/2026/report (conflict 2026-11-12 14-30 Pixel).docx",
        ),
        ("trailing.", "trailing (conflict 2026-11-12 14-30 Pixel)."),
    ] {
        assert_eq!(
            namer("Pixel", &[]).conflict_path(&path(original)),
            path(expected)
        );
    }
}

#[test]
fn uses_24h_time_and_zero_pads() {
    let stamp = ConflictStamp {
        time: StampTime {
            year: 2026,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
        },
        device_name: "Pixel".into(),
    };
    let mut n = ConflictNamer::new(&stamp, HashSet::new());
    assert_eq!(
        n.conflict_path(&path("a.txt")),
        path("a (conflict 2026-01-02 03-04 Pixel).txt")
    );
}

#[test]
fn counters_and_uniqueness() {
    let mut n = namer("Pixel", &["a (conflict 2026-11-12 14-30 Pixel).txt"]);
    assert_eq!(
        n.conflict_path(&path("a.txt")),
        path("a (conflict 2026-11-12 14-30 Pixel 2).txt")
    );

    let mut n = namer("Pixel", &["a (conflict 2026-11-12 14-30 Pixel 2).txt"]);
    let names: Vec<String> = (0..3)
        .map(|_| n.conflict_path(&path("a.txt")).to_string())
        .collect();
    assert_eq!(
        names,
        vec![
            "a (conflict 2026-11-12 14-30 Pixel).txt",
            "a (conflict 2026-11-12 14-30 Pixel 3).txt",
            "a (conflict 2026-11-12 14-30 Pixel 4).txt",
        ]
    );

    let mut n = namer("Pixel", &["x/a (conflict 2026-11-12 14-30 Pixel).txt"]);
    assert_eq!(
        n.conflict_path(&path("y/a.txt")),
        path("y/a (conflict 2026-11-12 14-30 Pixel).txt")
    );
}

#[test]
fn sanitizes_the_device_name() {
    for (device, expected) in [
        ("My/Phone:1", "My_Phone_1"),
        ("a\\b*c?d", "a_b_c_d"),
        ("<x>|\"y\"", "_x___y_"),
        ("  Pixel 9  ", "Pixel 9"),
        ("", "device"),
        ("   ", "device"),
        ("Pi\nxel", "Pi_xel"),
    ] {
        assert_eq!(
            namer(device, &[]).conflict_path(&path("a.txt")),
            path(&format!("a (conflict 2026-11-12 14-30 {expected}).txt")),
            "{device:?}"
        );
    }
}

// ---- Ignore rules ----

#[test]
fn ignored_names() {
    for raw in [
        "a.tmp",
        "a.TMP",
        "video.mp4.crdownload",
        "big.iso.part",
        "BIG.ISO.PART",
        ".photo.jpg.drivesync-part",
        "~$report.docx",
        ".thumbnails",
        ".trashed-1700000000-photo.jpg",
        "sub/dir/a.tmp",
        ".thumbnails/x.jpg",
        "a/.thumbnails/b/c.jpg",
        "x.part/inner.txt",
        "~$lock/a.txt",
        ".drivesync-recycle",
        ".drivesync-recycle/a.txt",
        ".drivesync-recycle/deep/b/c.txt",
    ] {
        assert!(is_ignored(&path(raw)), "{raw}");
    }
}

#[test]
fn regular_names_are_not_ignored() {
    for raw in [
        "a.txt",
        "notes.tmp.txt",
        "part",
        "tmp",
        "thumbnails",
        ".thumbnails2",
        "trashed-1-x.jpg",
        "report~$.docx",
        "a.drivesync-part.txt",
        "docs/.drivesync-recycle-not",
    ] {
        assert!(!is_ignored(&path(raw)), "{raw}");
    }
}

#[test]
fn temp_path_is_a_hidden_sibling_and_is_itself_ignored() {
    let temp = temp_path_for(&path("Photos/photo.jpg"));
    assert_eq!(temp, path("Photos/.photo.jpg.drivesync-part"));
    assert!(is_ignored(&temp));
    assert_eq!(temp_path_for(&path("a")), path(".a.drivesync-part"));
}

// ---- Lazy hashing ----

fn need(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
) -> HashSet<RelPath> {
    let snapshot = base.map(|entries| BaseSnapshot { entries });
    local_paths_needing_hash(&local, &remote, snapshot.as_ref())
}

fn paths(items: &[&str]) -> HashSet<RelPath> {
    items.iter().map(|p| path(p)).collect()
}

#[test]
fn hash_requirements() {
    assert_eq!(
        need(
            vec![local_unhashed("a", "v1", DEFAULT_MTIME)],
            vec![],
            Some(vec![base("a", "v1")])
        ),
        paths(&[])
    );
    assert_eq!(
        need(
            vec![local_unhashed("a", "longer", DEFAULT_MTIME)],
            vec![],
            Some(vec![base("a", "v1")])
        ),
        paths(&["a"])
    );
    assert_eq!(
        need(
            vec![local_unhashed("a", "v1", EDITED_MTIME)],
            vec![],
            Some(vec![base("a", "v1")])
        ),
        paths(&["a"])
    );
    assert_eq!(
        need(
            vec![local_at("a", "longer", EDITED_MTIME)],
            vec![remote("a", "x")],
            Some(vec![base("a", "v1")])
        ),
        paths(&[])
    );
    assert_eq!(
        need(vec![local_folder("d")], vec![remote("d", "x")], None),
        paths(&[])
    );
    assert_eq!(
        need(
            vec![local_unhashed("a", "x", DEFAULT_MTIME)],
            vec![remote("a", "x")],
            None
        ),
        paths(&["a"])
    );
    assert_eq!(
        need(
            vec![local_unhashed("a", "x", DEFAULT_MTIME)],
            vec![remote_folder("a")],
            None
        ),
        paths(&[])
    );
    assert_eq!(
        need(vec![local_unhashed("a", "x", DEFAULT_MTIME)], vec![], None),
        paths(&[])
    );
}

#[test]
fn hash_requirements_for_renames() {
    assert_eq!(
        need(
            vec![local_unhashed("renamed", "12345", DEFAULT_MTIME)],
            vec![],
            Some(vec![base("old", "abcde")])
        ),
        paths(&["renamed"])
    );
    assert_eq!(
        need(
            vec![local_unhashed("renamed", "123456", DEFAULT_MTIME)],
            vec![],
            Some(vec![base("old", "abcde")])
        ),
        paths(&[])
    );
    let still_there = local_unhashed("old", "abcde", DEFAULT_MTIME);
    let fresh = local_unhashed("fresh", "12345", DEFAULT_MTIME);
    assert_eq!(
        need(
            vec![still_there, fresh],
            vec![],
            Some(vec![base("old", "abcde")])
        ),
        paths(&[])
    );
    let fresh = LocalEntry::file(path("fresh"), 0, 0, None);
    assert_eq!(
        need(vec![fresh], vec![], Some(vec![base_folder("gone")])),
        paths(&[])
    );
}

#[test]
fn mixed_input_returns_exactly_the_paths_that_matter() {
    let local = vec![
        local_unhashed("same", "v1", DEFAULT_MTIME),
        local_unhashed("touched", "v1", EDITED_MTIME),
        local_unhashed("both-new", "n", DEFAULT_MTIME),
        local_unhashed("solo", "only-here", DEFAULT_MTIME),
    ];
    let base = vec![base("same", "v1"), base("touched", "v1")];
    assert_eq!(
        need(local, vec![remote("both-new", "n")], Some(base)),
        paths(&["touched", "both-new"])
    );
}
