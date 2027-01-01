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
use norn_api::http_wire::{Arrived, Progress, RequestReader, response_head};
use norn_api::runtime::{HttpRequest, HttpResponse};
use norn_api::socket_host::{Floor, Job, Limits, Reply, serve};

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
            path: format!("/v1/{}", tc.draw(gs::integers::<u32>())),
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
        assert!(now.is_empty());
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
        13 => wire += &format!("GET /v1 HTTP/1.1\r\na: {}\r\n\r\n", "b".repeat(16 * 1_024)),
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
        let _heard = job.reply.send(Reply::Answer(HttpResponse::json(200, says)));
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

fn response(reader: &mut BufReader<TcpStream>) -> Option<(String, bool, String)> {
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
    let mut body = vec![0; length.parse().unwrap()];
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
            let Some((status, closes, says)) = response(&mut reader) else {
                panic!("no answer for {sent:?}");
            };
            let (method, path, person, body) = sent.says();
            assert_eq!(status, "http/1.1 200 ok");
            assert_eq!(says, format!("{method} {path} {person} {body}"));
            assert_eq!(closes, !sent.keeps_open());
            if closes {
                assert!(response(&mut reader).is_none());
                break;
            }
        }
    });
}

#[test]
fn a_full_house_says_so_and_has_room_again() {
    hosting(2, |place| {
        let ask = b"GET /v1/a?a=b HTTP/1.1\r\nauthorization: user:ada\r\n\r\n";
        let open = || {
            let mut stream = TcpStream::connect(place).unwrap();
            let _sent = stream.write_all(ask);
            let mut reader = BufReader::new(stream);
            response(&mut reader).map(|(status, _, _)| (status, reader))
        };
        let (status, held) = open().unwrap();
        assert_eq!(status, "http/1.1 200 ok");
        assert!(open().is_none_or(|(status, _)| status.contains("503")));
        drop(held);
        let until = Instant::now() + Duration::from_secs(5);
        while open().is_none_or(|(status, _)| !status.contains("200")) {
            assert!(Instant::now() < until);
        }
    });
}

#[test]
fn a_bodiless_answer_has_no_length() {
    let mut response = HttpResponse::json(204, "left over".to_owned());
    response
        .headers
        .push(("Connection".into(), "upgrade".into()));
    let (head, body) = response_head(&response, true);
    assert!(!head.contains("content-length") && !head.contains("connection"));
    assert_eq!(body, "");
}
