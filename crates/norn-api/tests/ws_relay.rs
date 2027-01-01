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

type Whole = (bool, u8, Vec<u8>, Option<[u8; 4]>);

fn whole_frames(mut wire: &[u8], masked: bool) -> (Vec<Whole>, bool) {
    let mut frames = FrameReader::new(masked);
    let (mut whole, mut open) = (Vec::new(), None::<Whole>);
    while let Some(part) = frames.read(&mut wire).unwrap() {
        match part {
            Part::Head(head, _) => open = Some((head.fin, head.opcode, Vec::new(), head.key)),
            Part::Payload { bytes, ends, .. } => {
                let (fin, opcode, mut payload, key) = open.take().unwrap();
                payload.extend_from_slice(bytes);
                if ends {
                    unmask(&mut payload, key.unwrap_or_default(), 0);
                    whole.push((fin, opcode, payload, key));
                } else {
                    open = Some((fin, opcode, payload, key));
                }
            }
        }
    }
    (whole, frames.is_between_frames())
}

const LAST: [(&[u8], Option<u16>); 10] = [
    (b"", None),
    (b"\x0f\xa1expired", None),
    (b"\x03\xe8", None),
    (b"\x03", Some(1002)),
    (b"\x03\xe7", Some(1002)),
    (b"\x03\xed", Some(1002)),
    (b"\x03\xee", Some(1002)),
    (b"\x03\xf7", Some(1002)),
    (b"\x13\x88", Some(1002)),
    (b"\x03\xe8\xc3", Some(1007)),
];

#[hegel::test(crate::hegel_cases(400))]
fn a_lane_passes_each_message_unchanged_and_keeps_control_frames(tc: hegel::TestCase) {
    let masked = tc.draw(gs::booleans());
    let key = masked.then(|| tc.draw(gs::integers::<u32>()).to_be_bytes());
    let (mut wire, mut onward) = (Vec::new(), Vec::new());
    let mut pong = None;
    let mut ends = None;
    'sent: for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let length = tc.draw(crate::ints(0_usize, LONGEST + 60));
        let text = tc.draw(gs::booleans());
        let mut message = if text {
            "é".repeat(length / 2).into_bytes()
        } else {
            vec![tc.draw(gs::integers::<u8>()); length]
        };
        let cut_off = text && tc.draw(crate::ints(0_u8, 7)) == 0;
        if cut_off {
            message.push(0xC3);
        }
        let size = (message.len() / tc.draw(crate::ints(1_usize, 4))).max(1);
        let pieces: Vec<&[u8]> = if message.is_empty() {
            vec![&[]]
        } else {
            message.chunks(size).collect()
        };
        let mut total = 0;
        for (piece, payload) in pieces.iter().enumerate() {
            let kind = if text { TEXT } else { BINARY };
            let opcode = if piece == 0 { kind } else { 0 };
            let fin = piece + 1 == pieces.len();
            wire.extend_from_slice(&frame(fin, opcode, payload, key));
            total += payload.len();
            if total > LONGEST {
                ends = Some(1009);
                break 'sent;
            }
            if fin && cut_off {
                ends = Some(1007);
                break 'sent;
            }
            onward.push((fin, opcode, payload.to_vec()));
            match tc.draw(crate::ints(0_u8, 5)) {
                0 => {
                    let control = payload.get(..60).unwrap_or(payload);
                    wire.extend(frame(true, PING, control, key));
                    pong = Some(control.to_vec());
                }
                1 => wire.extend(frame(true, PONG, b"", key)),
                _ => {}
            }
        }
    }
    let mut left = None;
    if ends.is_none() && tc.draw(gs::booleans()) {
        let (last, refused) = LAST[tc.draw(crate::ints(0_usize, LAST.len() - 1))];
        wire.extend(frame(true, CLOSE, last, key));
        ends = refused;
        left = refused.is_none().then(|| last.to_vec());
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
        assert_eq!(midway, !whole_frames(&passed, masked).1);
    }
    let (told, closed) = match ended {
        Some(Ends::Broken((code, _))) => (Some(code), None),
        Some(Ends::Left(last)) => (None, Some(last)),
        Some(Ends::Gone) | None => (None, None),
    };
    let (passed, _) = whole_frames(&passed, masked);
    assert!(passed.iter().all(|(.., fresh)| !masked || *fresh != key));
    let passed: Vec<_> = passed
        .into_iter()
        .map(|(fin, opcode, payload, _)| (fin, opcode, payload))
        .collect();
    assert_eq!((passed, answered, told, closed), (onward, pong, ends, left));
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
