use std::io::{self, ErrorKind, IoSlice};
use std::time::Duration;

use tokio::net::TcpStream;

use crate::http_wire::response_head;
use crate::runtime::HttpResponse;
use crate::socket_io::write_all;
use crate::wire_order_core::{Act, Phase, between_frames, opened, upgraded};
use crate::ws_frame::whole_frame;

const TURN_AWAY_WITHIN: Duration = Duration::from_millis(50);

pub(crate) struct Wire {
    stream: TcpStream,
    order: Option<Phase>,
}

pub(crate) struct Pen<'a> {
    stream: &'a TcpStream,
    order: &'a mut Option<Phase>,
}

fn out_of_turn() -> io::Error {
    ErrorKind::BrokenPipe.into()
}

impl Wire {
    pub(crate) const fn opened(stream: TcpStream) -> Self {
        Self {
            stream,
            order: Some(opened()),
        }
    }

    pub(crate) const fn upgraded(stream: TcpStream) -> Self {
        Self {
            stream,
            order: Some(upgraded()),
        }
    }

    pub(crate) const fn stream(&self) -> &TcpStream {
        &self.stream
    }

    pub(crate) fn into_stream(self) -> TcpStream {
        self.stream
    }

    pub(crate) const fn is_between_frames(&self) -> bool {
        match &self.order {
            Some(phase) => between_frames(phase),
            None => false,
        }
    }

    pub(crate) const fn split(&mut self) -> (&TcpStream, Pen<'_>) {
        let pen = Pen {
            stream: &self.stream,
            order: &mut self.order,
        };
        (pen.stream, pen)
    }

    pub(crate) const fn pen(&mut self) -> Pen<'_> {
        self.split().1
    }
}

impl Pen<'_> {
    pub(crate) fn heard(&mut self, act: Act) -> io::Result<()> {
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, act));
        *self.order = Some(next.ok_or_else(out_of_turn)?);
        Ok(())
    }

    pub(crate) async fn turn_away(&mut self, response: &HttpResponse) -> io::Result<()> {
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, Act::TurnedAway))
            .ok_or_else(out_of_turn)?;
        let (head, body) = response_head(response, (false, false));
        let mut parts = [IoSlice::new(head.as_bytes()), IoSlice::new(body.as_bytes())];
        write_all(self.stream, &mut parts, TURN_AWAY_WITHIN).await?;
        *self.order = Some(next);
        Ok(())
    }

    pub(crate) async fn answer(
        &mut self,
        response: &HttpResponse,
        (keeps_open, asks_head): (bool, bool),
        pause: Duration,
    ) -> io::Result<()> {
        let act = Act::Answered {
            status: response.status,
            last: !keeps_open,
        };
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, act))
            .ok_or_else(out_of_turn)?;
        let (head, body) = response_head(response, (keeps_open, asks_head));
        let mut parts = [IoSlice::new(head.as_bytes()), IoSlice::new(body.as_bytes())];
        write_all(self.stream, &mut parts, pause).await?;
        *self.order = Some(next);
        Ok(())
    }

    pub(crate) async fn upgrade(
        &mut self,
        (accept, protocol): (&str, Option<&str>),
        pause: Duration,
    ) -> io::Result<()> {
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, Act::Upgraded))
            .ok_or_else(out_of_turn)?;
        let protocol = protocol.map_or_else(String::new, |protocol| {
            format!("sec-websocket-protocol: {protocol}\r\n")
        });
        let head = format!(
            "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept}\r\n{protocol}\r\n"
        );
        write_all(self.stream, &mut [IoSlice::new(head.as_bytes())], pause).await?;
        *self.order = Some(next);
        Ok(())
    }

    pub(crate) async fn frame(
        &mut self,
        opcode: u8,
        [first, second]: [IoSlice<'_>; 2],
        pause: Duration,
    ) -> io::Result<()> {
        let length = u64::try_from(first.len().saturating_add(second.len()));
        let head = length
            .ok()
            .and_then(|length| crate::ws_frame_core::write_head(true, opcode, length))
            .ok_or(ErrorKind::InvalidInput)?;
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, Act::Framed { opcode }))
            .ok_or_else(out_of_turn)?;
        let mut parts = [IoSlice::new(head.bytes()), first, second];
        write_all(self.stream, &mut parts, pause).await?;
        *self.order = Some(next);
        Ok(())
    }

    pub(crate) async fn whole(
        &mut self,
        opcode: u8,
        (payload, masks): (&[u8], bool),
        pause: Duration,
    ) -> io::Result<()> {
        let frame = whole_frame(opcode, payload, masks).ok_or(ErrorKind::InvalidInput)?;
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, Act::Framed { opcode }))
            .ok_or_else(out_of_turn)?;
        write_all(self.stream, &mut [IoSlice::new(&frame)], pause).await?;
        *self.order = Some(next);
        Ok(())
    }

    pub(crate) async fn forward(
        &mut self,
        bytes: &[u8],
        midway: bool,
        pause: Duration,
    ) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let next = self
            .order
            .take()
            .and_then(|phase| crate::wire_order_core::step(phase, Act::Forwarded { midway }))
            .ok_or_else(out_of_turn)?;
        write_all(self.stream, &mut [IoSlice::new(bytes)], pause).await?;
        *self.order = Some(next);
        Ok(())
    }
}
