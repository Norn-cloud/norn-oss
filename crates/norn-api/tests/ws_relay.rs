#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "the model check stops at the first difference"
)]

use hegel::generators as gs;
use norn_api::ws_frame::{
    BINARY, CLOSE, FrameReader, PING, PONG, Part, TEXT, unmask, whole_frame, write_head,
};
use norn_api::ws_relay::{Ends, Lane};

const LONGEST: usize = 300;

fn frame(fin: bool, opcode: u8, payload: &[u8], key: Option<[u8; 4]>) -> Vec<u8> {
    let length = u64::try_from(payload.len()).unwrap();
    let mut wire = write_head(fin, opcode, length).unwrap().bytes().to_vec();
    if let Some(key) = key {
        wire[1] |= 0x80;
        wire.extend_from_slice(&key);
    }
    let from = wire.len();
    wire.extend_from_slice(payload);
    unmask(&mut wire[from..], key.unwrap_or_default(), 0);
    wire
}

#[hegel::test(crate::hegel_cases(400))]
fn a_lane_passes_each_message_unchanged_and_keeps_control_frames(tc: hegel::TestCase) {
    let masked = tc.draw(gs::booleans());
    let key = masked.then(|| tc.draw(gs::integers::<u32>()).to_be_bytes());
    let (mut wire, mut onward) = (Vec::new(), Vec::new());
    let mut pong = None;
    let mut ends = None;
    'sent: for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let pieces = tc.draw(crate::ints(1_usize, 4));
        let mut total = 0;
        for piece in 0..pieces {
            let length = tc.draw(crate::ints(0_usize, 140));
            let payload = vec![tc.draw(gs::integers::<u8>()); length];
            let kind = if length.is_multiple_of(2) {
                TEXT
            } else {
                BINARY
            };
            let opcode = if piece == 0 { kind } else { 0 };
            let data = frame(piece + 1 == pieces, opcode, &payload, key);
            wire.extend_from_slice(&data);
            total += length;
            if total > LONGEST {
                ends = Some(Ends::Broken((1009, "message too large")));
                break 'sent;
            }
            onward.extend(data);
            match tc.draw(crate::ints(0_u8, 5)) {
                0 => {
                    let control = payload.get(..60).unwrap_or(&payload);
                    wire.extend(frame(true, PING, control, key));
                    pong = Some(control.to_vec());
                }
                1 => wire.extend(frame(true, PONG, b"", key)),
                _ => {}
            }
        }
    }
    if ends.is_none() && tc.draw(gs::booleans()) {
        wire.extend(frame(true, CLOSE, b"\x0f\xa1expired", key));
        ends = Some(Ends::Left(b"\x0f\xa1expired".to_vec()));
    }
    let mut lane = Lane::new(masked, LONGEST);
    let (mut passed, mut answered, mut ended) = (Vec::new(), None, None);
    let mut rest = wire.as_slice();
    while !rest.is_empty() && ended.is_none() {
        let size = tc.draw(crate::ints(1_usize, 400)).min(rest.len());
        let (now, later) = rest.split_at(size);
        rest = later;
        let passing = lane.pass(now);
        let midway = passing.midway;
        passed.extend(passing.onward);
        answered = passing.pong.or(answered);
        ended = passing.ends;
        let mut frames = FrameReader::new(masked);
        let mut all = passed.as_slice();
        while frames.read(&mut all).unwrap().is_some() {}
        assert_eq!(midway, !frames.is_between_frames());
    }
    assert_eq!((passed, answered, ended), (onward, pong, ends));
}

#[hegel::test(crate::hegel_cases(200))]
fn a_whole_frame_reads_back(tc: hegel::TestCase) {
    let masks = tc.draw(gs::booleans());
    let length = tc.draw(crate::ints(0_usize, 70_000));
    let payload = vec![tc.draw(gs::integers::<u8>()); length];
    let wire = whole_frame(TEXT, &payload, masks).unwrap();
    let mut frames = FrameReader::new(masks);
    let mut rest = wire.as_slice();
    let Some(Part::Head(head, _)) = frames.read(&mut rest).unwrap() else {
        panic!("no head");
    };
    assert!(head.fin && head.opcode == TEXT && head.key.is_some() == masks);
    let mut heard = Vec::new();
    while let Some(Part::Payload { bytes, .. }) = frames.read(&mut rest).unwrap() {
        heard.extend_from_slice(bytes);
        if rest.is_empty() {
            break;
        }
    }
    unmask(&mut heard, head.key.unwrap_or_default(), 0);
    assert_eq!(heard, payload);
    assert!(frames.is_between_frames());
}
