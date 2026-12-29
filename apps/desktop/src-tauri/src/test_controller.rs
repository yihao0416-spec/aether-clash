//! Loopback HTTP fixture shared by controller integration tests.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub(crate) struct TestController {
    pub port: u16,
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl TestController {
    pub fn start(handler: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let (stop, signal) = mpsc::channel();
        let thread = thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = respond(stream, &handler);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if signal.recv_timeout(Duration::from_millis(5))
                        != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
                Err(e) => panic!("test controller accept failed: {e}"),
            }
        });
        Self {
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for TestController {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            if let Err(error) = thread.join() {
                if !std::thread::panicking() {
                    std::panic::resume_unwind(error);
                }
            }
        }
    }
}

fn respond(mut stream: TcpStream, handler: &dyn Fn(&str, &str) -> (u16, String)) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(&stream);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut parts = request.split_whitespace();
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return Ok(());
    };
    // Consuming only the first packet can reset the connection on a split PUT.
    let mut size = 0;
    for line in reader.by_ref().lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                size = value.trim().parse().unwrap();
            }
        }
    }
    io::copy(&mut reader.take(size), &mut io::sink())?;
    let (status, body) = handler(method, path);
    write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}
