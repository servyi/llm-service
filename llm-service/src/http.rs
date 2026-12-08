//! HTTP/1.1 over a TCP listener — as much of it as the service needs, and
//! no more: one request per connection, a request's head read by
//! [`httparse`], and a reply that goes out as it is written, so that a
//! stream stays a stream. Nothing here parses text by hand.
//!
//! A server library with an output buffer of its own was tried first and
//! measured: it held a reply back, headers included, until its whole body
//! was there. That is why this module exists.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

/// How many headers a request may carry.
const MAX_HEADERS: usize = 64;
/// How much of a reply goes out at a time.
const PIECE: usize = 4096;
/// What a piece is filled with before it is read into.
const EMPTY_BYTE: u8 = 0;

const VERSION: &str = "HTTP/1.1";
const LINE_END: &str = "\r\n";
const HEAD_END: &str = "\r\n\r\n";
const SPACE: &str = " ";
const CLOSE_AFTER_REPLY: &str = "Connection: close";
const CONTENT_TYPE_LINE: &str = "Content-Type: ";
/// The header that says how long a request's body is.
const LENGTH_HEADER: &str = "content-length";
const LOG_PREFIX: &str = "[llm-service] a connection ended on: ";
const CTX_HEAD: &str = "the request's head could not be read";
const CTX_BODY: &str = "the request's body could not be read";
const CTX_LENGTH: &str = "the Content-Length of the request is not a number";

pub(crate) const OK: u16 = 200;
pub(crate) const BAD_REQUEST: u16 = 400;
const UNAUTHORIZED: u16 = 401;
const FORBIDDEN: u16 = 403;
const NOT_FOUND: u16 = 404;
const TOO_MANY_REQUESTS: u16 = 429;
const INTERNAL_ERROR: u16 = 500;
const BAD_GATEWAY: u16 = 502;
const SERVICE_UNAVAILABLE: u16 = 503;
const GATEWAY_TIMEOUT: u16 = 504;

const R_OK: &str = "OK";
const R_BAD_REQUEST: &str = "Bad Request";
const R_UNAUTHORIZED: &str = "Unauthorized";
const R_FORBIDDEN: &str = "Forbidden";
const R_NOT_FOUND: &str = "Not Found";
const R_TOO_MANY_REQUESTS: &str = "Too Many Requests";
const R_INTERNAL_ERROR: &str = "Internal Server Error";
const R_BAD_GATEWAY: &str = "Bad Gateway";
const R_SERVICE_UNAVAILABLE: &str = "Service Unavailable";
const R_GATEWAY_TIMEOUT: &str = "Gateway Timeout";
/// A status the table does not know: the number is what matters.
const R_UNSPECIFIED: &str = "Status";

/// One header: its field and its value.
type Header = (String, String);

/// What came in: the method, the path, the headers and the body of a request.
pub struct Request {
    pub method: String,
    /// The path as it came, with its query when there is one.
    pub path: String,
    headers: Vec<Header>,
    pub body: Vec<u8>,
}

impl Request {
    /// The value of the header `name`, when the request carries one.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(field, _)| field.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Where an answer goes: the connection of the request. Written to as it is
/// made, never kept back.
pub struct Reply {
    stream: TcpStream,
}

impl Reply {
    /// Begin the answer with `status`, saying its body is `content_type`.
    pub fn start(&mut self, status: u16, content_type: Option<&str>) -> io::Result<()> {
        let mut head = format!(
            "{VERSION}{SPACE}{status}{SPACE}{}{LINE_END}",
            reason(status)
        );
        if let Some(content_type) = content_type {
            head.push_str(CONTENT_TYPE_LINE);
            head.push_str(content_type);
            head.push_str(LINE_END);
        }
        // the body ends where the connection does: its length is not known
        head.push_str(CLOSE_AFTER_REPLY);
        head.push_str(HEAD_END);
        self.stream.write_all(head.as_bytes())?;
        self.stream.flush()
    }

    /// Send `bytes` of the body.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    /// Whether the other side has closed the connection — a client that
    /// gave up waiting. Looked for without consuming anything: what is
    /// found is the end of the stream, not a byte.
    pub fn client_gone(&mut self) -> io::Result<bool> {
        self.stream.set_nonblocking(true)?;
        let gone = match self.stream.peek(&mut [EMPTY_BYTE]) {
            Ok(0) => true,
            Ok(_) => false,
            // nothing to read: the connection is still open
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => false,
            Err(e) => {
                self.stream.set_nonblocking(false)?;
                return Err(e);
            }
        };
        self.stream.set_nonblocking(false)?;
        Ok(gone)
    }

    /// Send the rest of `from` as it arrives.
    pub fn pipe(&mut self, from: &mut impl Read) -> io::Result<()> {
        let mut piece = [EMPTY_BYTE; PIECE];
        loop {
            let taken = from.read(&mut piece)?;
            if taken == 0 {
                return Ok(());
            }
            self.write(&piece[..taken])?;
        }
    }
}

/// Accept connections on `listener` for as long as it lives, and answer each
/// request on a thread of its own: one answer may take minutes, and the
/// others need not wait for it.
pub fn serve<F>(listener: TcpListener, answer: Arc<F>)
where
    F: Fn(Request, &mut Reply) + Send + Sync + 'static,
{
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(_) => continue,
        };
        let answer = Arc::clone(&answer);
        let _handler = thread::spawn(move || {
            if let Err(e) = attend(stream, answer.as_ref()) {
                eprintln!("{LOG_PREFIX}{e}");
            }
        });
    }
}

/// Read one request and answer it.
fn attend<F>(stream: TcpStream, answer: &F) -> io::Result<()>
where
    F: Fn(Request, &mut Reply),
{
    let reader = BufReader::new(stream.try_clone()?);
    let request = match read_request(reader) {
        Ok(request) => request,
        Err(e) => {
            let mut reply = Reply { stream };
            let _ = reply.start(BAD_REQUEST, None);
            return Err(e);
        }
    };
    let mut reply = Reply { stream };
    answer(request, &mut reply);
    Ok(())
}

/// The request on `reader`: its head, then as much body as the head announces.
fn read_request(mut reader: BufReader<TcpStream>) -> io::Result<Request> {
    let (_taken, method, path, headers) = head(&mut reader)?;
    let length = match headers
        .iter()
        .find(|(field, _)| field.eq_ignore_ascii_case(LENGTH_HEADER))
    {
        Some((_, value)) => value
            .parse::<u64>()
            .map_err(|_| io::Error::other(CTX_LENGTH))?,
        None => {
            return Ok(Request {
                method,
                path,
                headers,
                body: Vec::new(),
            })
        }
    };
    let mut body = Vec::new();
    let _ = reader
        .take(length)
        .read_to_end(&mut body)
        .map_err(|_| io::Error::other(CTX_BODY))?;
    Ok(Request {
        method,
        path,
        headers,
        body,
    })
}

/// The head of the request on `reader`: how many bytes it is, and its
/// method, path and headers.
fn head(reader: &mut BufReader<TcpStream>) -> io::Result<(usize, String, String, Vec<Header>)> {
    loop {
        let parsed = {
            let mut headers_parsed = [httparse::EMPTY_HEADER; MAX_HEADERS];
            let mut request = httparse::Request::new(&mut headers_parsed);
            match request.parse(reader.buffer()) {
                Ok(httparse::Status::Complete(taken)) => {
                    // copied out: the request borrows what is buffered
                    let method = request.method.unwrap_or_default().to_string();
                    let path = request.path.unwrap_or_default().to_string();
                    let headers = request
                        .headers
                        .iter()
                        .map(|header| {
                            (
                                header.name.to_string(),
                                String::from_utf8_lossy(header.value).into_owned(),
                            )
                        })
                        .collect();
                    Some((taken, method, path, headers))
                }
                // the head is not all here yet
                Ok(httparse::Status::Partial) => None,
                Err(e) => return Err(io::Error::other(format!("{CTX_HEAD}: {e}"))),
            }
        };
        let Some((taken, method, path, headers)) = parsed else {
            if reader.fill_buf()?.is_empty() {
                return Err(io::Error::other(CTX_HEAD));
            }
            continue;
        };
        reader.consume(taken);
        return Ok((taken, method, path, headers));
    }
}

/// What the status line calls a status.
fn reason(status: u16) -> &'static str {
    match status {
        OK => R_OK,
        BAD_REQUEST => R_BAD_REQUEST,
        UNAUTHORIZED => R_UNAUTHORIZED,
        FORBIDDEN => R_FORBIDDEN,
        NOT_FOUND => R_NOT_FOUND,
        TOO_MANY_REQUESTS => R_TOO_MANY_REQUESTS,
        INTERNAL_ERROR => R_INTERNAL_ERROR,
        BAD_GATEWAY => R_BAD_GATEWAY,
        SERVICE_UNAVAILABLE => R_SERVICE_UNAVAILABLE,
        GATEWAY_TIMEOUT => R_GATEWAY_TIMEOUT,
        _ => R_UNSPECIFIED,
    }
}
