use super::CANCELLED;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Condvar, Mutex,
};
use std::time::Duration;

struct State {
    limit: u32,
    active: u32,
}

pub(super) struct OnlineLimit {
    state: Mutex<State>,
    changed: Condvar,
}

pub(super) static ONLINE: OnlineLimit = OnlineLimit::new();

pub fn set_online_concurrency(limit: u32) {
    ONLINE.set(limit);
}

impl OnlineLimit {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                limit: 1,
                active: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn set(&self, limit: u32) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let limit = limit.clamp(1, crate::config::MAX_ONLINE_CONCURRENCY);
        let increased = limit > state.limit;
        state.limit = limit;
        if increased {
            self.changed.notify_all();
        }
    }

    pub(super) fn acquire(&self, cancelled: &AtomicBool) -> Result<Permit<'_>, String> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(CANCELLED.into());
            }
            if state.active < state.limit {
                state.active += 1;
                return Ok(Permit(self));
            }
            // Popup cancellation is an AtomicBool. Only threads actively queued
            // for a network slot need to wake to check it.
            (state, _) = self
                .changed
                .wait_timeout(state, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub(super) struct Permit<'a>(&'a OnlineLimit);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active = state.active.saturating_sub(1);
        if state.active < state.limit {
            self.0.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::{
        request_completion,
        tests::{read_request, service},
        LanguagePair,
    };
    use std::{
        io::Write,
        net::{TcpListener, TcpStream},
        sync::{mpsc, Arc},
        thread::{self, JoinHandle},
        time::Instant,
    };

    const OK: &str = r#"{"choices":[{"message":{"content":"fixture reply"}}]}"#;

    struct Fixture {
        limit: Arc<OnlineLimit>,
        listener: TcpListener,
    }

    impl Fixture {
        fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            Self {
                limit: Arc::new(OnlineLimit::new()),
                listener,
            }
        }

        fn start(
            &self,
            name: &str,
            cancelled: Arc<AtomicBool>,
            timeout: Duration,
        ) -> JoinHandle<Result<String, String>> {
            let limit = self.limit.clone();
            let service = service(
                name,
                &format!("http://{}/v1", self.listener.local_addr().unwrap()),
            );
            let (ready, prepared) = mpsc::channel();
            let task = thread::spawn(move || {
                request_completion(
                    &limit,
                    "fixture source",
                    &service,
                    LanguagePair::EN_ZH,
                    "",
                    false,
                    &mut |_| {},
                    &cancelled,
                    timeout,
                    |_| {
                        ready.send(()).unwrap();
                        Ok(String::new())
                    },
                )
                .map(|r| r.content)
            });
            // The request passed endpoint validation; an absent socket now tests
            // the gate rather than arbitrary worker-thread startup latency.
            prepared.recv_timeout(Duration::from_secs(3)).unwrap();
            task
        }

        fn socket(&self, timeout: Duration) -> Option<TcpStream> {
            let end = Instant::now() + timeout;
            loop {
                match self.listener.accept() {
                    Ok((socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_secs(3)))
                            .unwrap();
                        return Some(socket);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => (),
                    Err(error) => panic!("local listener: {error}"),
                }
                if Instant::now() >= end {
                    return None;
                }
                thread::sleep(Duration::from_millis(3));
            }
        }

        fn arrival(&self, name: &str) -> TcpStream {
            let socket = self
                .socket(Duration::from_secs(3))
                .expect("expected an HTTP connection");
            let (line, auth, body) = read_request(&socket);
            assert!(line.starts_with("POST /v1/chat/completions "));
            assert!(auth.is_none());
            assert_eq!(body["model"], format!("model-{name}"));
            assert_eq!(
                body.pointer("/chat_template_kwargs/enable_thinking"),
                Some(&serde_json::json!(false))
            );
            socket
        }

        fn assert_queued(&self) {
            assert!(
                self.socket(Duration::from_millis(90)).is_none(),
                "exceeded the concurrent request limit"
            );
        }
    }

    fn headers(socket: &mut TcpStream, status: &str, size: usize) {
        write!(socket,"HTTP/1.1 {status}\r\nContent-Length: {size}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n").unwrap();
        socket.flush().unwrap();
    }

    #[test]
    fn live_connections_obey_limit_changes_cancellation_and_error_release() {
        let fixture = Fixture::new();
        let timeout = Duration::from_secs(5);
        let first = fixture.start("first", Arc::default(), timeout);
        let mut one = fixture.arrival("first");
        // win one slot and then send headers only: the response body still owns it
        headers(&mut one, "200 OK", OK.len());
        let second = fixture.start("second", Arc::default(), timeout);
        fixture.assert_queued(); // default = 1
        fixture.limit.set(2);
        let mut two = fixture.arrival("second"); // the first response is still pending
        let removed = Arc::new(AtomicBool::new(false));
        let stale = fixture.start("stale", removed.clone(), timeout);
        let next = fixture.start("next", Arc::default(), timeout);
        fixture.assert_queued(); // limit = 2
        fixture.limit.set(1);
        removed.store(true, Ordering::Release);
        assert_eq!(stale.join().unwrap().unwrap_err(), CANCELLED);
        headers(&mut two, "429 Too Many Requests", 0);
        assert!(second.join().unwrap().unwrap_err().contains("429"));
        fixture.assert_queued(); // lowering keeps both sent transfers alive; one is still busy
        one.write_all(OK.as_bytes()).unwrap();
        assert_eq!(first.join().unwrap().unwrap(), "fixture reply");
        let mut three = fixture.arrival("next");
        headers(&mut three, "200 OK", 1);
        three.write_all(b"!").unwrap();
        assert!(next.join().unwrap().unwrap_err().contains("JSON"));
        let last = fixture.start("last", Arc::default(), timeout);
        let mut four = fixture.arrival("last");
        headers(&mut four, "200 OK", OK.len());
        four.write_all(OK.as_bytes()).unwrap();
        assert_eq!(last.join().unwrap().unwrap(), "fixture reply");
    }

    #[test]
    fn an_abandoned_in_flight_request_keeps_its_slot_until_the_network_times_out() {
        let fixture = Fixture::new();
        let cancel = Arc::new(AtomicBool::new(false));
        let first = fixture.start("timed-out", cancel.clone(), Duration::from_millis(500));
        let mut held = fixture.arrival("timed-out");
        headers(&mut held, "200 OK", OK.len());
        cancel.store(true, Ordering::Release);
        let next = fixture.start("next", Arc::default(), Duration::from_secs(3));
        fixture.assert_queued();
        assert!(first.join().unwrap().is_err());
        let mut socket = fixture.arrival("next");
        headers(&mut socket, "200 OK", OK.len());
        socket.write_all(OK.as_bytes()).unwrap();
        assert_eq!(next.join().unwrap().unwrap(), "fixture reply");
    }

    #[test]
    fn supported_capacity_includes_one_through_eight() {
        let limit = OnlineLimit::new();
        for (input, expected) in [(0, 1), (1, 1), (2, 2), (8, 8), (u32::MAX, 8)] {
            limit.set(input);
            assert_eq!(limit.state.lock().unwrap().limit, expected);
        }
    }
}
