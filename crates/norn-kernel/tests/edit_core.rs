use norn_kernel::edit_core::{
    EditError, MAX_TEXT_BYTES, Side, TextEdit, TextOp, apply, difference, rebase, transform,
};
use norn_testkit::assert_hegel;
use norn_testkit::hegel::{TestCase, generators as gs};

const LETTERS: &str = "ab\u{645}\u{64e}\u{1f600}\u{200d}\n";

fn text(tc: &TestCase, most: usize) -> String {
    tc.draw(gs::text().alphabet(LETTERS).max_size(most))
}

fn between(tc: &TestCase, least: usize, most: usize) -> usize {
    tc.draw(gs::integers::<usize>().min_value(least).max_value(most))
}

fn end(op: &TextOp) -> usize {
    op.pos.saturating_add(op.delete)
}

fn edit(tc: &TestCase, of: &str) -> Result<TextEdit, EditError> {
    let length = of.chars().count();
    let mut from = 0;
    let mut ops = Vec::new();
    for _ in 0..between(tc, 0, 4) {
        let pos = between(tc, from, length);
        let op = TextOp {
            pos,
            delete: between(tc, pos, length).saturating_sub(pos),
            insert: text(tc, 3),
        };
        from = end(&op);
        ops.push(op);
    }
    TextEdit::new(ops)
}

fn insert(pos: usize, insert: String) -> Result<TextEdit, EditError> {
    TextEdit::new(vec![TextOp {
        pos,
        delete: 0,
        insert,
    }])
}

#[test]
fn an_edit_is_a_splice_of_whole_characters_within_the_byte_limit() {
    assert_hegel(256, |tc| {
        let before = text(&tc, 12);
        let ops: Vec<TextOp> = (0..between(&tc, 0, 3))
            .map(|_| TextOp {
                pos: between(&tc, 0, 14),
                delete: between(&tc, 0, 14),
                insert: text(&tc, 4),
            })
            .collect();
        let ordered = ops.windows(2).all(|pair| pair[1].pos >= end(&pair[0]));
        let max_bytes = between(&tc, 0, 40);
        let mut letters: Vec<char> = before.chars().collect();
        let within = ops.iter().all(|op| end(op) <= letters.len());
        let found = TextEdit::new(ops.clone()).and_then(|edit| {
            assert_eq!(edit.fits(&before), within);
            apply(&before, &edit, max_bytes)
        });
        let expected = if !ordered {
            Err(EditError::Unordered)
        } else if !within {
            Err(EditError::OutOfBounds)
        } else {
            for op in ops.iter().rev() {
                letters.splice(op.pos..end(op), op.insert.chars());
            }
            let edited: String = letters.into_iter().collect();
            if edited.len() > max_bytes {
                Err(EditError::TooLong { max_bytes })
            } else {
                Ok(edited)
            }
        };
        assert_eq!(found, expected);
    });
}

#[test]
fn no_field_limit_exceeds_the_prose_limit() -> Result<(), EditError> {
    let most = "\u{645}".repeat(MAX_TEXT_BYTES.midpoint(0));
    let full = apply("", &insert(0, most.clone())?, usize::MAX);
    assert_eq!(full.as_ref(), Ok(&most));
    let max_bytes = MAX_TEXT_BYTES;
    let longer = apply(&most, &insert(1, "a".to_owned())?, usize::MAX);
    assert_eq!(longer, Err(EditError::TooLong { max_bytes }));
    Ok(())
}

#[test]
fn concurrent_edits_converge_in_either_order() {
    assert_hegel(512, |tc| {
        let base = text(&tc, 12);
        let earlier = edit(&tc, &base).unwrap();
        let later = edit(&tc, &base).unwrap();
        let both = |first: &TextEdit, second: &TextEdit, side: Side| {
            let once = apply(&base, first, MAX_TEXT_BYTES)?;
            apply(&once, &transform(second, first, side), MAX_TEXT_BYTES)
        };
        let found = both(&earlier, &later, Side::Later);
        assert!(found.is_ok(), "{base:?} {earlier:?} {later:?}");
        assert_eq!(
            found,
            both(&later, &earlier, Side::Earlier),
            "{base:?} {earlier:?} {later:?}"
        );
    });
}

#[test]
fn text_put_in_the_same_place_keeps_the_order_of_commits() {
    assert_hegel(256, |tc| {
        let base = text(&tc, 8);
        let pos = between(&tc, 0, base.chars().count());
        let mut later = Vec::new();
        let mut added = String::new();
        for letter in ["1", "2", "3", "4"] {
            let own = letter.repeat(between(&tc, 1, 3));
            added.push_str(&own);
            let edit = insert(pos, own).unwrap();
            let placed = rebase(edit, &base, &later, MAX_TEXT_BYTES).unwrap();
            later.push(placed.unwrap());
        }
        let expected = apply(&base, &insert(pos, added).unwrap(), MAX_TEXT_BYTES);
        assert_eq!(later.pop(), expected.ok());
    });
}

fn splices(
    tc: &TestCase,
    length: usize,
    most: usize,
    letters: &str,
) -> Result<TextEdit, EditError> {
    let mut from = 0;
    let mut ops = Vec::new();
    for _ in 0..between(tc, 1, most) {
        let pos = between(tc, from, length);
        let op = TextOp {
            pos,
            delete: between(tc, 0, length.saturating_sub(pos).min(2)),
            insert: tc.draw(gs::text().alphabet(letters).max_size(2)),
        };
        from = end(&op);
        ops.push(op);
    }
    TextEdit::new(ops)
}

fn moved_over_commits(tc: &TestCase, base: &str, most: usize) -> Result<(), EditError> {
    let edit = splices(tc, base.chars().count(), 2, "xyz")?;
    let mut moved = edit.clone();
    let mut later: Vec<String> = Vec::new();
    for letters in ["PQ", "RS", "TU"].iter().take(between(tc, 1, 3)) {
        let text = later.last().map_or(base, String::as_str);
        let commit = splices(tc, text.chars().count(), most, letters)?;
        let next = apply(text, &commit, MAX_TEXT_BYTES)?;
        moved = transform(&moved, &commit, Side::Later);
        later.push(next);
    }
    let last = later.last().map_or(base, String::as_str);
    let expected = apply(last, &moved, MAX_TEXT_BYTES)?;
    let found = rebase(edit.clone(), base, &later, MAX_TEXT_BYTES)?;
    assert!(
        found.is_none_or(|found| found == expected),
        "{base:?} {edit:?} {later:?}"
    );
    Ok(())
}

#[test]
fn an_edit_moved_over_commits_of_several_splices_is_placed_right_or_not_at_all() {
    assert_hegel(1024, |tc| {
        let base: String = "abcdefgh".chars().take(between(&tc, 0, 8)).collect();
        moved_over_commits(&tc, &base, 4).unwrap();
    });
}

#[test]
fn an_edit_moved_over_a_splice_in_repeated_text_is_placed_right_or_not_at_all() {
    assert_hegel(1024, |tc| {
        let base = tc.draw(gs::text().alphabet("ab").max_size(8));
        moved_over_commits(&tc, &base, 1).unwrap();
    });
}

#[test]
fn an_edit_clear_of_every_change_is_placed() {
    assert_hegel(256, |tc| {
        let before = between(&tc, 0, 3);
        let after = between(&tc, 5, 8);
        let commit = TextEdit::new(vec![
            TextOp {
                pos: 3,
                delete: 1,
                insert: "PQ".to_owned(),
            },
            TextOp {
                pos: 5,
                delete: 0,
                insert: "RS".to_owned(),
            },
        ]);
        let edit = TextEdit::new(vec![
            TextOp {
                pos: before,
                delete: 0,
                insert: "x".to_owned(),
            },
            TextOp {
                pos: after,
                delete: 0,
                insert: "y".to_owned(),
            },
        ])
        .unwrap();
        let next = apply("abcdefgh", &commit.unwrap(), MAX_TEXT_BYTES).unwrap();
        let mut letters: Vec<char> = next.chars().collect();
        letters.insert(after.saturating_add(3), 'y');
        let placed = before < 3;
        letters.insert(before, 'x');
        let expected = placed.then(|| letters.into_iter().collect::<String>());
        let found = rebase(edit, "abcdefgh", &[next], MAX_TEXT_BYTES);
        assert_eq!(found, Ok(expected));
    });
}

#[test]
fn an_edit_inside_what_a_commit_changed_is_not_guessed() -> Result<(), EditError> {
    let base = "one. two. three.";
    let ends = TextEdit::new(vec![
        TextOp {
            pos: 0,
            delete: 0,
            insert: ">> ".to_owned(),
        },
        TextOp {
            pos: 16,
            delete: 0,
            insert: " <<".to_owned(),
        },
    ])?;
    let later = [apply(base, &ends, MAX_TEXT_BYTES)?];
    let taken = TextEdit::new(vec![TextOp {
        pos: 5,
        delete: 5,
        insert: String::new(),
    }])?;
    let shorter = [apply(base, &taken, MAX_TEXT_BYTES)?];
    let inside = insert(8, "!!".to_owned())?;
    for (edit, later) in [
        (inside.clone(), &later),
        (taken.clone(), &later),
        (inside, &shorter),
        (taken, &shorter),
    ] {
        assert_eq!(rebase(edit, base, later, MAX_TEXT_BYTES), Ok(None));
    }
    Ok(())
}

#[test]
fn a_difference_leads_from_one_text_to_the_other() {
    assert_hegel(256, |tc| {
        let (before, after) = (text(&tc, 12), text(&tc, 12));
        let edit = difference(&before, &after);
        assert_eq!(edit.ops().is_empty(), before == after);
        assert_eq!(apply(&before, &edit, MAX_TEXT_BYTES), Ok(after));
    });
}

#[test]
fn an_edit_past_the_end_of_its_base_is_refused() -> Result<(), EditError> {
    let later = ["a much longer text".to_owned()];
    let edit = insert(3, "x".to_owned())?;
    assert_eq!(
        rebase(edit, "ab", &later, MAX_TEXT_BYTES),
        Err(EditError::OutOfBounds)
    );
    Ok(())
}
