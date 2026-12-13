//! HOST-TREE-1: the source-tree digest is order-independent, changes with
//! any file's path or bytes, and refuses ambiguous trees.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test assertions"
)]

use std::collections::BTreeMap;

use hegel::TestCase;
use hegel::generators as gs;
use norn_ir::source_tree::{SourceTreeError, is_valid_path, source_tree_digest};

fn digest(files: &[(&str, &[u8])]) -> Result<String, SourceTreeError> {
    source_tree_digest(files.iter().copied()).map(|digest| digest.0)
}

const TREE: &[(&str, &[u8])] = &[
    ("Cargo.toml", b"[package]\nname = \"norn-builtins\"\n"),
    ("src/lib.rs", b"//! built-ins\n"),
    ("src/decision.rs", b"pub fn decide() {}\n"),
];

/// ST-1: paths are hashed by their exact bytes, never NFC-normalized, and
/// sorted by raw bytes.
const UNICODE_TREE: &[(&str, &[u8])] = &[
    ("\u{e9}.rs", b"same\n"),
    ("e\u{301}.rs", b"same\n"),
    ("z.rs", b"z\n"),
    ("Z.rs", b"Z\n"),
    ("\u{ff61}.rs", b"half\n"),
    ("\u{1f600}.rs", b"smile\n"),
];

const PATH: &str = "[a-z]{1,6}(/[a-z]{1,6}){0,2}";

fn tree(tc: &TestCase) -> BTreeMap<String, Vec<u8>> {
    tc.draw(
        gs::btree_maps(gs::from_regex(PATH), gs::binary().max_size(31))
            .min_size(1)
            .max_size(7),
    )
}

fn listed(files: &BTreeMap<String, Vec<u8>>) -> Vec<(&str, &[u8])> {
    files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
        .collect()
}

fn fresh_path(tc: &TestCase, files: &BTreeMap<String, Vec<u8>>) -> String {
    let path = tc.draw(gs::from_regex(PATH));
    tc.assume(!files.contains_key(&path));
    path
}

#[test]
fn the_digest_does_not_depend_on_listing_order() {
    crate::assert_hegel(64, |tc| {
        let files = tree(&tc);
        let forward = listed(&files);
        let shuffled = tc.draw(gs::permutations(forward.clone()));
        assert_eq!(digest(&shuffled).unwrap(), digest(&forward).unwrap());
        let (pinned, pin) = tc.draw(gs::sampled_from(
            &[
                (TREE, include_str!("fixtures/source-tree.digest")),
                (
                    UNICODE_TREE,
                    include_str!("fixtures/source-tree-unicode.digest"),
                ),
            ][..],
        ));
        let shuffled = tc.draw(gs::permutations(pinned));
        assert_eq!(digest(&shuffled).unwrap(), pin.trim());
        let payload = tc.draw(gs::binary().max_size(31));
        assert_ne!(
            digest(&[("\u{e9}.rs", payload.as_slice())]).unwrap(),
            digest(&[("e\u{301}.rs", payload.as_slice())]).unwrap(),
            "an NFC-equivalent rename is a different tree"
        );
    });
}

#[test]
fn every_change_to_a_path_or_its_bytes_changes_the_digest() {
    crate::assert_hegel(64, |tc| {
        let files = tree(&tc);
        let base = digest(&listed(&files)).unwrap();
        let paths: Vec<String> = files.keys().cloned().collect();
        let chosen = tc.draw(gs::sampled_from(&paths[..]));
        let mut changed = files.clone();
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => {
                let bytes = changed.get_mut(&chosen).unwrap();
                let at = tc.draw(gs::integers::<usize>().max_value(bytes.len()));
                bytes.insert(at, tc.draw(gs::integers::<u8>()));
            }
            1 => {
                let renamed = fresh_path(&tc, &files);
                let bytes = changed.remove(&chosen).unwrap();
                changed.insert(renamed, bytes);
            }
            2 => {
                tc.assume(files.len() > 1);
                changed.remove(&chosen);
            }
            3 => {
                let added = fresh_path(&tc, &files);
                changed.insert(added, tc.draw(gs::binary().max_size(31)));
            }
            _ => {
                let other = tc.draw(gs::sampled_from(&paths[..]));
                tc.assume(files[&chosen] != files[&other]);
                changed.insert(chosen.clone(), files[&other].clone());
                changed.insert(other, files[&chosen].clone());
            }
        }
        assert_ne!(digest(&listed(&changed)).unwrap(), base);
    });
}

#[test]
fn ambiguous_trees_refuse() {
    crate::assert_hegel(64, |tc| {
        assert_eq!(digest(&[]), Err(SourceTreeError::Empty));
        let files = tree(&tc);
        let valid = tc.draw(gs::from_regex(PATH));
        assert!(is_valid_path(&valid));
        let control = char::from(tc.draw(gs::integers::<u8>().max_value(0x1f)));
        let invalid = match tc.draw(gs::integers::<u8>().max_value(8)) {
            0 => String::new(),
            1 => format!("/{valid}"),
            2 => format!("{valid}//{valid}"),
            3 => format!("./{valid}"),
            4 => format!("{valid}/../{valid}"),
            5 => format!("{valid}\\{valid}"),
            6 => format!("{valid}/"),
            7 => format!("{valid}{control}{valid}"),
            _ => "..".to_owned(),
        };
        assert!(!is_valid_path(&invalid), "{invalid:?}");
        let mut entries = listed(&files);
        let at = tc.draw(gs::integers::<usize>().max_value(entries.len()));
        entries.insert(at, (invalid.as_str(), b"x".as_slice()));
        assert_eq!(
            digest(&entries),
            Err(SourceTreeError::InvalidPath(invalid.clone()))
        );
        let mut entries = listed(&files);
        let (path, bytes) = tc.draw(gs::sampled_from(entries.clone()));
        let mut other = bytes.to_vec();
        other.push(0);
        let at = tc.draw(gs::integers::<usize>().max_value(entries.len()));
        entries.insert(at, (path, other.as_slice()));
        assert_eq!(
            digest(&entries),
            Err(SourceTreeError::DuplicatePath(path.to_owned()))
        );
    });
}
