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
use norn_api::runtime::{HttpRequest, HttpResponse};
use norn_api::socket_host::{Floor, Job, Limits, Reply, serve};

const TOO_MUCH: &str = "/too-much";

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
                Ok(Progress::Body(_)) => {}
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
        false
    }

    fn has_room(&self, _seat: u64) {}
}

fn work(jobs: &Receiver<Job>) {
    while let Ok(job) = jobs.recv() {
        let (method, path, person, body) = heard(&job.request);
        let says = format!("{method} {path} {person} {body}");
        let status = if path.ends_with(TOO_MUCH) { 413 } else { 200 };
        job.answer(Reply::Answer(HttpResponse::json(status, says)));
    }
}

fn hosting<T>(connections: usize, talk: impl FnOnce(SocketAddr) -> T) -> T {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let place = listener.local_addr().unwrap();
    let (jobs, arrived) = sync_channel(4);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(move || work(&arrived));
        let host = scope.spawn(|| {
            let limits = Limits {
                connections,
                threads: 2,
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
    hosting(8, |place| {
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
    hosting(most, |place| {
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
        assert!(open().is_none_or(|(answered, _)| !answered));
        held.remove(leaves);
        let until = Instant::now() + Duration::from_secs(5);
        while open().is_none_or(|(answered, _)| !answered) {
            assert!(Instant::now() < until);
        }
    });
}
