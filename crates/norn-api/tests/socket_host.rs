#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "the model check stops at the first difference"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use hegel::generators as gs;
use norn_api::auth_lease::AuthLease;
use norn_api::http_wire::{Arrived, Progress, RequestReader};
use norn_api::live::{Inbox, Outbox, SUBSCRIBE_PATH};
use norn_api::runtime::{HttpRequest, HttpResponse};
use norn_api::socket_host::{Floor, Job, Limits, MOST_REQUESTS, Reply, Seated, serve};
use norn_api::ws_frame::{PING, whole_frame};

use crate::live_room::Door;

const TOO_MUCH: &str = "/too-much";
const LOST: &str = "/v1/lost";

#[derive(Debug, Clone)]
struct Sent {
    method: &'static str,
    path: String,
    person: String,
    body: String,
    version: &'static str,
    connection: &'static str,
}

impl Sent {
    fn draw(tc: &hegel::TestCase) -> Self {
        let body = tc.draw(crate::ints(0_usize, 3_000));
        Self {
            method: ["GET", "POST", "DELETE", "HEAD"][tc.draw(crate::ints(0_usize, 3))],
            path: format!(
                "/v1/{}{}",
                tc.draw(gs::integers::<u32>()),
                ["", "", "", TOO_MUCH][tc.draw(crate::ints(0_usize, 3))]
            ),
            person: format!("user:{}", tc.draw(gs::integers::<u32>())),
            body: "é".repeat(body / 2),
            version: ["1.1", "1.1", "1.1", "1.0"][tc.draw(crate::ints(0_usize, 3))],
            connection: ["keep-alive", "x, upgrade", "keep-alive, Close"]
                [tc.draw(crate::ints(0_usize, 6)) / 3],
        }
    }

    fn keeps_open(&self) -> bool {
        self.version == "1.1" && self.method != "HEAD" && !self.connection.contains("Close")
    }

    fn wire(&self) -> String {
        let Self {
            method,
            path,
            person,
            body,
            version,
            connection,
        } = self;
        let length = body.len();
        format!(
            "{method} {path}?a=b HTTP/{version}\r\nAuthorization: {person} \r\nconnection: {connection}\r\ncontent-length: {length}\r\n\r\n{body}"
        )
    }

    fn says(&self) -> (String, String, String, String) {
        let Self {
            method,
            path,
            person,
            body,
            ..
        } = self.clone();
        (method.to_owned(), path, person, body)
    }
}

fn heard(request: &HttpRequest) -> (String, String, String, String) {
    assert_eq!(request.query, "a=b");
    let person = request.headers["authorization"][0].clone();
    let HttpRequest {
        method, path, body, ..
    } = request.clone();
    (method, path, person, body)
}

fn read_all(mut wire: &[u8], tc: &hegel::TestCase, longest: usize) -> (Vec<Arrived>, Option<u16>) {
    let mut reader = RequestReader::default();
    let mut arrived = Vec::new();
    while !wire.is_empty() {
        let size = tc.draw(crate::ints(1_usize, longest)).min(wire.len());
        let (mut now, later) = wire.split_at(size);
        wire = later;
        loop {
            match reader.read(&mut now) {
                Err(refusal) => return (arrived, Some(refusal.status)),
                Ok(Progress::Done(next)) => arrived.push(next),
                Ok(Progress::More) => break,
            }
        }
        assert_eq!(now, [0_u8; 0]);
    }
    (arrived, None)
}

#[hegel::test(crate::hegel_cases(300))]
fn requests_read_the_same_however_they_are_cut(tc: hegel::TestCase) {
    let sent: Vec<_> = (0..tc.draw(crate::ints(1_usize, 5)))
        .map(|_| Sent::draw(&tc))
        .collect();
    let mut wire: String = sent.iter().map(Sent::wire).collect();
    let spoiled = tc.draw(crate::ints(0_usize, 14));
    let spoiler = [
        "",
        "GET /v1 HTTP/1.1\r\ntransfer-encoding: chunked\r\n\r\n",
        "GET /v1 HTTP/1.1\r\ncontent-length: 1\r\ncontent-length: 1\r\n\r\n",
        "GET /v1 HTTP/1.1\r\ncontent-length: +1\r\n\r\n",
        "GET /v1 HTTP/1.1\nhost: a\r\n\r\n",
        "GET /v1 HTTP/1.1\r\nhost: a\r\n b\r\n\r\n",
        "GET /v1 HTTP/1.1\r\nhost : a\r\n\r\n",
        "GET /v1 HTTP/1.1\r\nhost: a\rb\r\n\r\n",
        "GET /v1 HTTP/1.1\r\nhost: a\0b\r\n\r\n",
        "GET  /v1 HTTP/1.1\r\n\r\n",
        "GET v1 HTTP/1.1\r\n\r\n",
        "GET /v1 HTTP/2\r\n\r\n",
        "G\u{e9}T /v1 HTTP/1.1\r\n\r\n",
    ];
    let mut refused = Some(400);
    match spoiled {
        0 => refused = None,
        13 => wire.extend([
            "GET /v1 HTTP/1.1\r\na: ",
            &"b".repeat(16 * 1_024),
            "\r\n\r\n",
        ]),
        14 => {
            refused = Some(413);
            wire += "POST /v1/none HTTP/1.1\r\ncontent-length: 65537\r\n\r\n";
        }
        place => wire += spoiler[place],
    }
    let longest = tc.draw(crate::ints(1_usize, 9_000));
    let (arrived, status) = read_all(wire.as_bytes(), &tc, longest);
    assert_eq!(status, refused);
    assert_eq!(arrived.len(), sent.len());
    for (arrived, sent) in arrived.iter().zip(&sent) {
        assert_eq!(heard(&arrived.request), sent.says());
        assert_eq!(arrived.keeps_open, sent.keeps_open());
    }
}

struct Nobody;

impl Floor for Nobody {
    fn stands(&self, _lease: &AuthLease) -> bool {
        true
    }

    fn has_room(&self, _seat: u64) {}
}

fn seated(door: &Door) -> Reply {
    let lease = Arc::new(door.lease(&door.sign_in(0), 0).unwrap());
    Reply::Live(Seated {
        seat: 1,
        inbox: Arc::new(Inbox::default()),
        outbox: Arc::new(Outbox::new(lease)),
        accept: "accepted".to_owned(),
        protocol: None,
    })
}

fn work(jobs: &Receiver<Job>) {
    let door = Door::new();
    while let Ok(job) = jobs.recv() {
        if job.asks_live() {
            job.answer(seated(&door));
            continue;
        }
        if job.request.path == LOST {
            continue;
        }
        let (method, path, person, body) = heard(&job.request);
        let says = format!("{method} {path} {person} {body}");
        let status = if path.ends_with(TOO_MUCH) { 413 } else { 200 };
        job.answer(Reply::Answer(HttpResponse::json(status, says)));
    }
}

fn hosting<T>((connections, threads): (usize, usize), talk: impl FnOnce(SocketAddr) -> T) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let place = listener.local_addr().unwrap();
    let (jobs, arrived) = sync_channel(4);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(move || work(&arrived));
        let host = scope.spawn(|| {
            let limits = Limits {
                connections,
                threads,
            };
            serve(&listener, (Arc::new(Nobody), jobs), &limits, &stop, || {})
        });
        let idle = TcpStream::connect(place).unwrap();
        let said = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| talk(place)));
        stop.store(true, Ordering::Release);
        let _woken = TcpStream::connect(place);
        let asked = Instant::now();
        host.join().unwrap().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5));
        drop(idle);
        said.unwrap_or_else(|stopped| std::panic::resume_unwind(stopped))
    })
}

fn response(reader: &mut BufReader<TcpStream>, asks_head: bool) -> Option<(String, bool, String)> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return None;
        }
        if line == "\r\n" {
            break;
        }
        lines.push(line.trim_end().to_ascii_lowercase());
    }
    let length = lines
        .iter()
        .find_map(|line| line.strip_prefix("content-length: "))?;
    let length = length.parse().unwrap();
    let mut body = vec![0; if asks_head { 0 } else { length }];
    reader.read_exact(&mut body).unwrap();
    let closes = lines.iter().any(|line| line == "connection: close");
    Some((lines[0].clone(), closes, String::from_utf8(body).unwrap()))
}

#[hegel::test(crate::hegel_cases(40))]
fn one_connection_answers_every_request_as_its_own_sender(tc: hegel::TestCase) {
    let sent: Vec<_> = (0..tc.draw(crate::ints(1_usize, 6)))
        .map(|_| Sent::draw(&tc))
        .collect();
    let wire: String = sent.iter().map(Sent::wire).collect();
    let longest = tc.draw(crate::ints(200_usize, 9_000));
    hosting((8, 2), |place| {
        let mut writer = TcpStream::connect(place).unwrap();
        writer
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(writer.try_clone().unwrap());
        for cut in wire.as_bytes().chunks(longest) {
            if writer.write_all(cut).is_err() {
                break;
            }
        }
        for sent in &sent {
            let Some((status, closes, says)) = response(&mut reader, sent.method == "HEAD") else {
                panic!("no answer for {sent:?}");
            };
            let (method, path, person, body) = sent.says();
            let too_much = path.ends_with(TOO_MUCH);
            assert_eq!(status.contains(" 413 "), too_much);
            assert_eq!(status.contains(" 200 "), !too_much);
            let expected = format!("{method} {path} {person} {body}");
            assert_eq!(
                says,
                if method == "HEAD" {
                    String::new()
                } else {
                    expected
                }
            );
            assert_eq!(closes, !sent.keeps_open() || too_much);
            if closes {
                let mut more = Vec::new();
                let _ended = reader.read_to_end(&mut more);
                assert_eq!(more, [0_u8; 0]);
                break;
            }
        }
    });
}

#[hegel::test(crate::hegel_cases(20))]
fn a_full_house_says_so_and_has_room_again(tc: hegel::TestCase) {
    let most = tc.draw(crate::ints(2_usize, 7));
    let leaves = tc.draw(crate::ints(0_usize, most - 2));
    hosting((most, 2), |place| {
        let sent = Sent {
            method: "GET",
            path: "/v1/one".to_owned(),
            version: "1.1",
            connection: "keep-alive",
            ..Sent::draw(&tc)
        };
        let open = || {
            let mut stream = TcpStream::connect(place).unwrap();
            let _sent = stream.write_all(sent.wire().as_bytes());
            let mut reader = BufReader::new(stream);
            response(&mut reader, false).map(|(status, _, _)| (status.contains("200"), reader))
        };
        let mut held: Vec<_> = (1..most).map(|_| open().unwrap()).collect();
        assert!(held.iter().all(|(answered, _)| *answered));
        let mut full = BufReader::new(TcpStream::connect(place).unwrap());
        let (status, closes, _) = response(&mut full, false).unwrap();
        assert!(status.contains(" 503 ") && closes, "{status}");
        held.remove(leaves);
        let until = Instant::now() + Duration::from_secs(5);
        while open().is_none_or(|(answered, _)| !answered) {
            assert!(Instant::now() < until);
        }
    });
}

fn get(place: SocketAddr, path: &str, body: &str) -> String {
    let mut stream = TcpStream::connect(place).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let length = body.len();
    let asked = format!(
        "POST {path}?a=b HTTP/1.1\r\nauthorization: ana\r\ncontent-length: {length}\r\n\r\n{body}"
    );
    stream.write_all(asked.as_bytes()).unwrap();
    let (status, ..) = response(&mut BufReader::new(stream), false).unwrap();
    status
}

#[hegel::test(crate::hegel_cases(5))]
fn requests_that_never_arrive_take_no_place(tc: hegel::TestCase) {
    let many = MOST_REQUESTS + tc.draw(crate::ints(1_usize, 60));
    let claimed = tc.draw(crate::ints(1_usize, 8 * 1_024 * 1_024));
    let sent = tc.draw(crate::ints(0_usize, 2_000)).min(claimed - 1);
    let body = "a".repeat(tc.draw(crate::ints(0_usize, 60_000)));
    hosting((many + 8, 2), |place| {
        let begun = format!(
            "POST /v1/cell/definitions:plan HTTP/1.1\r\ncontent-length: {claimed}\r\n\r\n{}",
            "a".repeat(sent)
        );
        let begin = |_| {
            let mut stream = TcpStream::connect(place).unwrap();
            stream.write_all(begun.as_bytes()).unwrap();
            stream
        };
        let held: Vec<_> = (0..many).map(begin).collect();
        assert!(get(place, "/v1/one", &body).contains(" 200 "));
        assert!(get(place, LOST, &body).contains(" 500 "));
        drop(held);
    });
}

#[hegel::test(crate::hegel_cases(2))]
fn large_requests_never_wait_for_each_other(tc: hegel::TestCase) {
    const LARGEST: usize = 8 * 1_024 * 1_024;
    let many = tc.draw(crate::ints(9_usize, 11));
    let first = 64 * 1_024 * 1_024 / many;
    let body = vec![b'a'; LARGEST];
    hosting((many + 8, 2), |place| {
        let begun = Instant::now();
        let all_began = std::sync::Barrier::new(many);
        let upload = || {
            let mut stream = TcpStream::connect(place).unwrap();
            let timeout = Some(Duration::from_secs(10));
            stream.set_read_timeout(timeout).unwrap();
            stream.set_write_timeout(timeout).unwrap();
            let head = format!(
                "POST /v1/cell/definitions:plan HTTP/1.1\r\ncontent-length: {LARGEST}\r\n\r\n"
            );
            stream.write_all(head.as_bytes()).unwrap();
            let began = stream.write_all(&body[..first]);
            all_began.wait();
            let sent = began.and_then(|()| stream.write_all(&body[first..]));
            let mut status = [0; 12];
            sent.is_ok() && stream.read_exact(&mut status).is_ok() && &status == b"HTTP/1.1 200"
        };
        let finished = std::thread::scope(|scope| {
            let uploads: Vec<_> = (0..many).map(|_| scope.spawn(upload)).collect();
            let finished = uploads.into_iter().map(|upload| upload.join().unwrap());
            finished.filter(|finished| *finished).count()
        });
        assert!(finished > 0);
        assert!(begun.elapsed() < Duration::from_secs(10));
    });
}

#[hegel::test(crate::hegel_cases(5))]
fn a_flood_of_pings_leaves_room_for_others(tc: hegel::TestCase) {
    let length = tc.draw(crate::ints(0_usize, 125));
    let pings = whole_frame(PING, &vec![7; length], true)
        .unwrap()
        .repeat(4_000);
    hosting((16, 1), |place| {
        let open = |_| {
            let mut stream = TcpStream::connect(place).unwrap();
            let asked = format!("GET {SUBSCRIBE_PATH} HTTP/1.1\r\nupgrade: websocket\r\n\r\n");
            stream.write_all(asked.as_bytes()).unwrap();
            let mut head = [0; 12];
            stream.read_exact(&mut head).unwrap();
            assert_eq!(&head, b"HTTP/1.1 101");
            stream
        };
        let flooding: Vec<_> = (0..4).map(open).collect();
        let over = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for stream in &flooding {
                let (mut writer, mut reader) = (stream, stream);
                let (over, pings) = (&over, &pings);
                scope.spawn(move || {
                    while !over.load(Ordering::Acquire) && writer.write_all(pings).is_ok() {}
                });
                scope.spawn(move || {
                    let mut heard = [0; 4_096];
                    while reader.read(&mut heard).is_ok_and(|size| size > 0) {}
                });
            }
            let ask = || (0..5).all(|_| get(place, "/v1/one", "").contains(" 200 "));
            let answered = std::panic::catch_unwind(ask);
            over.store(true, Ordering::Release);
            for stream in &flooding {
                let _closed = stream.shutdown(std::net::Shutdown::Both);
            }
            assert!(matches!(answered, Ok(true)));
        });
    });
}
