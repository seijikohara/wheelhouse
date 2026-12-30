//! Splits a continuous answer into lines.

use http_body_util::BodyExt;
use kube::client::Body;

/// The lines of an answer that continues.
pub(crate) struct Lines<B = Body> {
    body: B,
    buffer: Vec<u8>,
    /// The start of the first line that the caller did not read.
    start: usize,
    /// The start of the part without a known line break.
    checked: usize,
    /// The longest line, in bytes. A longer line arrives in parts.
    limit: usize,
}

/// The reason for the end of an answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// The API server finished the answer.
    Complete,
    /// The connection failed.
    Broken,
}

impl<B> Lines<B>
where
    B: BodyExt + Unpin,
    B::Data: AsRef<[u8]>,
{
    pub fn new(body: B) -> Self {
        Self {
            body,
            buffer: Vec::new(),
            start: 0,
            checked: 0,
            limit: usize::MAX,
        }
    }

    /// Splits the lines that are longer than `limit` bytes.
    pub fn with_limit(body: B, limit: usize) -> Self {
        Self {
            limit,
            ..Self::new(body)
        }
    }

    /// Returns the next line without its line break. The caller can drop the
    /// future without losing a line.
    pub async fn next(&mut self) -> Result<&[u8], End> {
        loop {
            let rest = &self.buffer[self.checked..];
            if let Some(length) = rest.iter().position(|byte| *byte == b'\n') {
                let line = self.start..self.checked + length;
                self.start = line.end + 1;
                self.checked = self.start;
                return Ok(&self.buffer[line]);
            }
            if self.buffer.len() - self.start >= self.limit {
                let part = self.start..self.buffer.len();
                self.start = part.end;
                self.checked = part.end;
                return Ok(&self.buffer[part]);
            }
            self.buffer.drain(..self.start);
            self.start = 0;
            self.checked = self.buffer.len();
            match self.body.frame().await {
                Some(Ok(frame)) => {
                    if let Some(data) = frame.data_ref() {
                        self.buffer.extend_from_slice(data.as_ref());
                    }
                }
                Some(Err(_)) => return Err(End::Broken),
                None => return Err(End::Complete),
            }
        }
    }

    /// Returns the text after the last line break. A program can end without one.
    pub fn rest(&self) -> &[u8] {
        &self.buffer[self.start..]
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::stream;
    use http_body::Frame;
    use http_body_util::StreamBody;

    use super::*;

    #[tokio::test]
    async fn a_line_can_arrive_in_parts() {
        let parts = ["on", "e\ntwo\n\nth", "ree\nfo", "ur"];
        let frames = parts
            .iter()
            .map(|part| Ok::<_, Infallible>(Frame::data(part.as_bytes())));
        let mut lines = Lines::new(StreamBody::new(stream::iter(frames)));
        for expected in ["one", "two", "", "three"] {
            assert_eq!(lines.next().await, Ok(expected.as_bytes()));
        }
        assert_eq!(lines.next().await, Err(End::Complete));
        assert_eq!(lines.rest(), b"four");
    }

    #[tokio::test]
    async fn a_line_without_an_end_arrives_in_parts() {
        let frames =
            ["aaa", "bbb", "c\nd"].map(|part| Ok::<_, Infallible>(Frame::data(part.as_bytes())));
        let mut lines = Lines::with_limit(StreamBody::new(stream::iter(frames)), 5);
        assert_eq!(lines.next().await, Ok(&b"aaabbb"[..]));
        assert_eq!(lines.next().await, Ok(&b"c"[..]));
        assert_eq!(lines.next().await, Err(End::Complete));
        assert_eq!(lines.rest(), b"d");
    }
}
