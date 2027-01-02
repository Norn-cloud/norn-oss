use hegel::generators as gs;
use norn_api::ws_frame::{CLOSE, Messages, PING, PONG, Said, TEXT};

use crate::ws_relay::frame;

const LONGEST: usize = 600;

#[hegel::test(crate::hegel_cases(400))]
fn a_message_reads_the_same_however_it_is_cut(tc: hegel::TestCase) {
    let key = Some(tc.draw(gs::integers::<u32>()).to_be_bytes());
    let (mut wire, mut expected) = (Vec::new(), Vec::new());
    let mut fails = None;
    for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let length = tc.draw(crate::ints(0_usize, LONGEST + 20));
        let text = "é".repeat(length / 2);
        let pieces = tc.draw(crate::ints(1_usize, 4));
        let size = text.len().checked_div(pieces).unwrap().max(1);
        let cut: Vec<&[u8]> = if text.is_empty() {
            vec![&[]]
        } else {
            text.as_bytes().chunks(size).collect()
        };
        for (place, piece) in cut.iter().enumerate() {
            let sent = place.saturating_add(1);
            let opcode = if place == 0 { TEXT } else { 0 };
            wire.extend(frame(sent == cut.len(), opcode, piece, key));
            if tc.draw(crate::ints(0_u8, 3)) == 0 && sent < cut.len() {
                wire.extend(frame(true, PING, piece.get(..9).unwrap_or(b""), key));
                if sent.saturating_mul(size) <= LONGEST {
                    expected.push(Said::Ping(piece.get(..9).unwrap_or(b"").to_vec()));
                }
            }
        }
        if text.len() > LONGEST {
            fails = Some(1009);
            break;
        }
        expected.push(Said::Text(text));
        if tc.draw(gs::booleans()) {
            wire.extend(frame(true, PONG, b"", key));
            expected.push(Said::Pong);
        }
    }
    if fails.is_none() && tc.draw(gs::booleans()) {
        wire.extend(frame(true, CLOSE, b"\x03\xe8", key));
        expected.push(Said::Left);
    }
    let mut messages = Messages::new(LONGEST);
    let mut heard = Vec::new();
    let mut ended = None;
    let mut rest = wire.as_slice();
    while !rest.is_empty() && ended.is_none() {
        let size = tc.draw(crate::ints(1_usize, 700)).min(rest.len());
        let (mut now, later) = rest.split_at(size);
        rest = later;
        loop {
            match messages.read(&mut now) {
                Ok(Some(said)) => heard.push(said),
                Ok(None) => break,
                Err((code, _)) => {
                    ended = Some(code);
                    break;
                }
            }
        }
        assert!(now.is_empty() || ended.is_some());
    }
    assert_eq!((heard, ended), (expected, fails));
    assert!(ended.is_some() || messages.is_between_frames());
}
