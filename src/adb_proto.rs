//! Minimal client for the ADB server smart-socket protocol.
//!
//! Talking to `adb`'s TCP server directly avoids spawning a process for the
//! many tiny requests an agent makes (`getprop`, `pidof`, `pm path`,
//! screenshots). Complex transfers (`install`, `push`, `pull`, PTY) still use
//! the `adb` binary.
//!
//! Wire format: every request is a 4-byte ASCII hex length followed by the
//! service name. The server answers `OKAY` or `FAIL`; a `FAIL` carries a
//! length-prefixed message. After a successful `host:transport:<serial>`,
//! device services such as `shell:<cmd>` stream raw bytes until EOF.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const MAX_BLOB: usize = 16 * 1024 * 1024;
const MAX_SERVICE: usize = 16 * 1024;

#[derive(Debug)]
pub enum ProtoError {
    /// The server could not be reached or the environment points nowhere.
    Unavailable(String),
    /// A read or write exceeded the requested timeout.
    Timeout(String),
    /// The server answered something that is not the ADB protocol.
    Protocol(String),
    /// The server answered `FAIL`; the message is authoritative.
    Service(String),
    /// A service this client intentionally does not implement.
    Unsupported(String),
}

impl ProtoError {
    /// Connection-level failures are worth retrying with the `adb` binary.
    /// `Service` and `Timeout` mean the server answered, so a retry would only
    /// duplicate the work.
    pub fn should_fallback(&self) -> bool {
        matches!(
            self,
            ProtoError::Unavailable(_) | ProtoError::Protocol(_) | ProtoError::Unsupported(_)
        )
    }
}

impl std::fmt::Display for ProtoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtoError::Unavailable(m)
            | ProtoError::Timeout(m)
            | ProtoError::Protocol(m)
            | ProtoError::Service(m)
            | ProtoError::Unsupported(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ProtoError {}

pub enum Service<'a> {
    Shell(&'a str),
    Exec(&'a str),
    /// Recognised so `statica` can explain why sync transfers stay on the
    /// `adb` binary instead of silently opening the wrong protocol.
    #[allow(dead_code)]
    Sync,
}

/// Resolve the server address from `ADB_SERVER_SOCKET` or
/// `ANDROID_ADB_SERVER_PORT`. `ADB_SERVER_SOCKET=tcp:host:port` wins.
pub fn server_spec() -> Result<(String, u16), ProtoError> {
    let socket = std::env::var("ADB_SERVER_SOCKET").ok();
    let port = std::env::var("ANDROID_ADB_SERVER_PORT").ok();
    parse_server_spec(socket.as_deref(), port.as_deref())
}

fn parse_server_spec(
    socket: Option<&str>,
    port: Option<&str>,
) -> Result<(String, u16), ProtoError> {
    if let Some(raw) = socket.map(str::trim).filter(|s| !s.is_empty()) {
        let spec = raw.strip_prefix("tcp:").unwrap_or(raw);
        if let Some((host, port)) = spec.rsplit_once(':') {
            let port = port.parse::<u16>().map_err(|_| {
                ProtoError::Unavailable(format!("invalid ADB_SERVER_SOCKET {raw:?}"))
            })?;
            if !host.is_empty() {
                return Ok((host.trim_matches(['[', ']']).to_string(), port));
            }
        }
        return Err(ProtoError::Unavailable(format!(
            "ADB_SERVER_SOCKET {raw:?} is not tcp:host:port; using adb"
        )));
    }
    let port = match port.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => v
            .parse::<u16>()
            .map_err(|_| ProtoError::Unavailable(format!("invalid ANDROID_ADB_SERVER_PORT {v:?}")))?,
        None => 5037,
    };
    Ok(("127.0.0.1".to_string(), port))
}

fn io_kind(e: &std::io::Error) -> ProtoError {
    if matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ) {
        ProtoError::Timeout(format!("adb server timeout: {e}"))
    } else {
        ProtoError::Unavailable(format!("adb server: {e}"))
    }
}

pub fn connect(timeout: Duration) -> Result<TcpStream, ProtoError> {
    let (host, port) = server_spec()?;
    connect_addr(&host, port, timeout)
}

pub(crate) fn connect_addr(
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, ProtoError> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| ProtoError::Unavailable(format!("resolve {host}:{port}: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(ProtoError::Unavailable(format!(
            "resolve {host}:{port}: no addresses"
        )));
    }
    let connect_timeout = timeout.min(Duration::from_secs(3));
    let mut last = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, connect_timeout) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                stream.set_read_timeout(Some(timeout)).map_err(|e| io_kind(&e))?;
                stream.set_write_timeout(Some(timeout)).map_err(|e| io_kind(&e))?;
                return Ok(stream);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(ProtoError::Unavailable(format!(
        "adb server at {host}:{port} is not reachable ({last})"
    )))
}

fn write_request(stream: &mut TcpStream, service: &str) -> Result<(), ProtoError> {
    if service.len() > MAX_SERVICE {
        return Err(ProtoError::Unsupported(format!(
            "adb service request is {} bytes (cap {MAX_SERVICE})",
            service.len()
        )));
    }
    let mut req = format!("{:04x}", service.len()).into_bytes();
    req.extend_from_slice(service.as_bytes());
    stream.write_all(&req).map_err(|e| io_kind(&e))
}

fn read_exact(stream: &mut TcpStream, buf: &mut [u8]) -> Result<(), ProtoError> {
    stream.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ProtoError::Protocol("adb server closed mid-frame".into())
        } else {
            io_kind(&e)
        }
    })
}

fn read_status(stream: &mut TcpStream) -> Result<(), ProtoError> {
    let mut status = [0u8; 4];
    read_exact(stream, &mut status)?;
    match &status {
        b"OKAY" => Ok(()),
        b"FAIL" => {
            let mut len = [0u8; 4];
            read_exact(stream, &mut len)?;
            let len = parse_hex(&len)?;
            if len > MAX_BLOB {
                return Err(ProtoError::Protocol(format!(
                    "adb FAIL message is {len} bytes"
                )));
            }
            let mut msg = vec![0u8; len];
            read_exact(stream, &mut msg)?;
            Err(ProtoError::Service(
                String::from_utf8_lossy(&msg).trim().to_string(),
            ))
        }
        other => Err(ProtoError::Protocol(format!(
            "unexpected adb status {:?}",
            String::from_utf8_lossy(other)
        ))),
    }
}

fn parse_hex(b: &[u8]) -> Result<usize, ProtoError> {
    if b.len() != 4 || !b.iter().all(|c| c.is_ascii_hexdigit()) {
        return Err(ProtoError::Protocol(format!(
            "bad adb length {:?}",
            String::from_utf8_lossy(b)
        )));
    }
    usize::from_str_radix(std::str::from_utf8(b).unwrap_or("0"), 16)
        .map_err(|_| ProtoError::Protocol("bad adb length".into()))
}

fn read_blob(stream: &mut TcpStream) -> Result<Vec<u8>, ProtoError> {
    let mut len = [0u8; 4];
    read_exact(stream, &mut len)?;
    let len = parse_hex(&len)?;
    if len > MAX_BLOB {
        return Err(ProtoError::Protocol(format!(
            "adb response is {len} bytes (cap {MAX_BLOB})"
        )));
    }
    let mut body = vec![0u8; len];
    read_exact(stream, &mut body)?;
    Ok(body)
}

fn read_stream(stream: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, ProtoError> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(ProtoError::Timeout(format!(
                        "adb stream timed out after {}s",
                        timeout.as_secs()
                    )));
                }
            }
            Err(e) => return Err(io_kind(&e)),
        }
    }
}

fn open_transport(stream: &mut TcpStream, serial: &str) -> Result<(), ProtoError> {
    write_request(stream, &format!("host:transport:{serial}"))?;
    read_status(stream)
}

/// `host:version` as a plain string (e.g. `0029`).
pub fn host_version(timeout: Duration) -> Result<String, ProtoError> {
    let mut stream = connect(timeout)?;
    host_version_on(&mut stream)
}

fn host_version_on(stream: &mut TcpStream) -> Result<String, ProtoError> {
    write_request(stream, "host:version")?;
    read_status(stream)?;
    Ok(String::from_utf8_lossy(&read_blob(stream)?).to_string())
}

/// Raw `host:devices` output, including the header line.
pub fn host_devices(timeout: Duration) -> Result<String, ProtoError> {
    let mut stream = connect(timeout)?;
    host_devices_on(&mut stream)
}

fn host_devices_on(stream: &mut TcpStream) -> Result<String, ProtoError> {
    write_request(stream, "host:devices")?;
    read_status(stream)?;
    Ok(String::from_utf8_lossy(&read_blob(stream)?).to_string())
}

/// `host-serial:<serial>:get-state`; returns e.g. `device` or `offline`.
pub fn get_state(serial: &str, timeout: Duration) -> Result<String, ProtoError> {
    let mut stream = connect(timeout)?;
    write_request(&mut stream, &format!("host-serial:{serial}:get-state"))?;
    read_status(&mut stream)?;
    Ok(String::from_utf8_lossy(&read_blob(&mut stream)?)
        .trim()
        .to_string())
}

pub fn run_service(
    serial: &str,
    service: Service<'_>,
    timeout: Duration,
) -> Result<Vec<u8>, ProtoError> {
    if matches!(service, Service::Sync) {
        return Err(ProtoError::Unsupported(
            "sync: needs the binary sync protocol; using the adb binary".into(),
        ));
    }
    let mut stream = connect(timeout)?;
    run_service_on(&mut stream, serial, service, timeout)
}

fn run_service_on(
    stream: &mut TcpStream,
    serial: &str,
    service: Service<'_>,
    timeout: Duration,
) -> Result<Vec<u8>, ProtoError> {
    open_transport(stream, serial)?;
    match service {
        Service::Sync => unreachable!("checked by run_service"),
        Service::Shell(cmd) => write_request(stream, &format!("shell:{cmd}"))?,
        Service::Exec(cmd) => write_request(stream, &format!("exec:{cmd}"))?,
    }
    read_status(stream)?;
    read_stream(stream, timeout)
}

pub fn shell(serial: &str, cmd: &str, timeout: Duration) -> Result<Vec<u8>, ProtoError> {
    run_service(serial, Service::Shell(cmd), timeout)
}

pub fn exec(serial: &str, cmd: &str, timeout: Duration) -> Result<Vec<u8>, ProtoError> {
    run_service(serial, Service::Exec(cmd), timeout)
}

/// A long-lived `shell:` connection for multi-step input batches. The guest
/// keeps its working directory, environment and running jobs between calls.
pub struct ShellChannel {
    stream: TcpStream,
    buf: Vec<u8>,
    counter: u64,
}

impl ShellChannel {
    pub fn open(serial: &str, timeout: Duration) -> Result<Self, ProtoError> {
        let mut stream = connect(timeout)?;
        open_transport(&mut stream, serial)?;
        write_request(&mut stream, "shell:")?;
        read_status(&mut stream)?;
        let mut channel = Self {
            stream,
            buf: Vec::new(),
            counter: 0,
        };
        // Quiet the PTY before the first command so prompts and the init line
        // do not leak into batch output.
        channel
            .stream
            .write_all(
                b"stty -echo 2>/dev/null; export PS1=''; unset PROMPT_COMMAND; echo __STATICA_READY__:0\n",
            )
            .map_err(|e| io_kind(&e))?;
        channel
            .stream
            .flush()
            .map_err(|e| io_kind(&e))?;
        let _ = channel.read_until("__STATICA_READY__:", timeout)?;
        Ok(channel)
    }

    fn read_until(&mut self, marker: &str, timeout: Duration) -> Result<(String, i32), ProtoError> {
        let deadline = Instant::now() + timeout;
        let needle = marker.as_bytes();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if let Some(pos) = find_bytes(&self.buf, needle) {
                let after = &self.buf[pos + needle.len()..];
                if let Some(end) = after.iter().position(|&b| b == b'\n' || b == b'\r') {
                    let code = String::from_utf8_lossy(&after[..end])
                        .trim()
                        .parse::<i32>()
                        .unwrap_or(1);
                    let body = String::from_utf8_lossy(&self.buf[..pos]).to_string();
                    let consumed = pos + needle.len() + end + 1;
                    self.buf.drain(..consumed.min(self.buf.len()));
                    return Ok((body, code));
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ProtoError::Timeout(format!(
                    "adb shell batch timed out after {}s",
                    timeout.as_secs()
                )));
            }
            let _ = self
                .stream
                .set_read_timeout(Some(left.min(Duration::from_secs(1))));
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(ProtoError::Protocol(
                        "adb shell stream closed unexpectedly".into(),
                    ))
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(io_kind(&e)),
            }
        }
    }

    /// Run a script in the persistent shell. Returns stdout/stderr and the
    /// shell status of the last command in the script.
    pub fn run(&mut self, script: &str, timeout: Duration) -> Result<(String, i32), ProtoError> {
        self.counter += 1;
        let marker = format!("__STATICA_BATCH_DONE_{}__:", self.counter);
        let payload = format!("{script}\nprintf '\\n{marker}%s\\n' \"$?\"\n");
        self.stream
            .write_all(payload.as_bytes())
            .map_err(|e| io_kind(&e))?;
        self.stream.flush().map_err(|e| io_kind(&e))?;
        let (raw, code) = self.read_until(&marker, timeout)?;
        Ok((strip_echo(&raw, script, &marker), code))
    }

    pub fn close(mut self) {
        let _ = self.stream.write_all(b"exit\n");
        let _ = self.stream.flush();
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn strip_echo(raw: &str, script: &str, marker: &str) -> String {
    let script_lines: Vec<&str> = script
        .lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty())
        .collect();
    raw.lines()
        .map(|l| l.trim_end_matches('\r'))
        .filter(|line| {
            let t = line.trim();
            !t.is_empty()
                && !t.contains(marker)
                && !t.contains("printf '\\n__STATICA_BATCH_DONE_")
                && !script_lines.contains(&t)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    fn read_request(stream: &mut TcpStream) -> String {
        let mut len = [0u8; 4];
        stream.read_exact(&mut len).unwrap();
        let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
        let mut body = vec![0u8; n];
        stream.read_exact(&mut body).unwrap();
        String::from_utf8(body).unwrap()
    }

    fn reply_ok(stream: &mut TcpStream) {
        stream.write_all(b"OKAY").unwrap();
    }

    fn reply_blob(stream: &mut TcpStream, body: &[u8]) {
        stream
            .write_all(format!("{:04x}", body.len()).as_bytes())
            .unwrap();
        stream.write_all(body).unwrap();
    }

    fn reply_fail(stream: &mut TcpStream, msg: &str) {
        stream.write_all(b"FAIL").unwrap();
        reply_blob(stream, msg.as_bytes());
    }

    /// Accept one connection, run `handler`, and keep the listener alive until
    /// `f` has finished with it.
    fn run_server<T>(handler: impl FnOnce(&mut TcpStream) + Send + 'static, f: impl FnOnce(u16) -> T) -> T {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            handler(&mut stream);
            let _ = tx.send(());
        });
        let out = f(port);
        let _ = rx.recv_timeout(Duration::from_secs(5));
        out
    }

    fn conn(port: u16, timeout: Duration) -> TcpStream {
        connect_addr("127.0.0.1", port, timeout).unwrap()
    }

    #[test]
    fn host_version_reads_length_prefixed_payload() {
        let got = run_server(
            |s| {
                assert_eq!(read_request(s), "host:version");
                reply_ok(s);
                reply_blob(s, b"0029");
            },
            |port| host_version_on(&mut conn(port, Duration::from_secs(2))).unwrap(),
        );
        assert_eq!(got, "0029");
    }

    #[test]
    fn host_devices_parses_okay_and_fail() {
        let text = run_server(
            |s| {
                assert_eq!(read_request(s), "host:devices");
                reply_ok(s);
                reply_blob(s, b"List of devices attached\nemulator-5554\tdevice\n");
            },
            |port| host_devices_on(&mut conn(port, Duration::from_secs(2))).unwrap(),
        );
        assert!(text.contains("emulator-5554\tdevice"), "{text}");

        let err = run_server(
            |s| {
                let _ = read_request(s);
                reply_fail(s, "device offline");
            },
            |port| host_devices_on(&mut conn(port, Duration::from_secs(2))).unwrap_err(),
        );
        match err {
            ProtoError::Service(m) => assert_eq!(m, "device offline"),
            other => panic!("expected Service, got {other:?}"),
        }
    }

    #[test]
    fn shell_does_transport_then_streams_raw_output() {
        let out = run_server(
            |s| {
                assert_eq!(read_request(s), "host:transport:emulator-5554");
                reply_ok(s);
                assert_eq!(read_request(s), "shell:getprop sys.boot_completed");
                reply_ok(s);
                s.write_all(b"1\n").unwrap();
            },
            |port| {
                run_service_on(
                    &mut conn(port, Duration::from_secs(2)),
                    "emulator-5554",
                    Service::Shell("getprop sys.boot_completed"),
                    Duration::from_secs(2),
                )
                .unwrap()
            },
        );
        assert_eq!(String::from_utf8_lossy(&out), "1\n");
    }

    #[test]
    fn exec_reports_fail_and_sync_is_unsupported() {
        let err = run_server(
            |s| {
                let _ = read_request(s);
                reply_ok(s);
                let _ = read_request(s);
                reply_fail(s, "unknown service");
            },
            |port| {
                run_service_on(
                    &mut conn(port, Duration::from_secs(2)),
                    "emulator-5554",
                    Service::Exec("screencap -p"),
                    Duration::from_secs(2),
                )
                .unwrap_err()
            },
        );
        assert!(matches!(err, ProtoError::Service(_)), "{err:?}");

        let sync = run_service("x", Service::Sync, Duration::from_secs(1)).unwrap_err();
        assert!(matches!(sync, ProtoError::Unsupported(_)), "{sync:?}");
    }

    #[test]
    fn closed_port_falls_back_instead_of_hanging() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let started = Instant::now();
        let err = connect_addr("127.0.0.1", port, Duration::from_secs(2)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(err.should_fallback(), "{err:?}");
    }

    #[test]
    fn read_timeout_is_reported_not_retried() {
        let err = run_server(
            |s| {
                let _ = read_request(s);
                reply_ok(s);
                thread::sleep(Duration::from_millis(700));
            },
            |port| host_devices_on(&mut conn(port, Duration::from_millis(150))).unwrap_err(),
        );
        assert!(matches!(err, ProtoError::Timeout(_)), "{err:?}");
        assert!(!err.should_fallback());
    }

    #[test]
    fn framing_rejects_bad_lengths_and_oversized_blobs() {
        assert!(parse_hex(b"zzzz").is_err());
        assert!(parse_hex(b"123").is_err());
        assert_eq!(parse_hex(b"00ff").unwrap(), 255);

        let err = run_server(
            |s| {
                let _ = read_request(s);
                s.write_all(b"OKAY").unwrap();
                s.write_all(b"ffff").unwrap();
            },
            |port| host_devices_on(&mut conn(port, Duration::from_secs(1))).unwrap_err(),
        );
        assert!(matches!(err, ProtoError::Protocol(_)), "{err:?}");
    }

    #[test]
    fn server_spec_honors_both_environment_variables() {
        assert_eq!(
            parse_server_spec(None, Some("6123")).unwrap(),
            ("127.0.0.1".into(), 6123)
        );
        assert_eq!(
            parse_server_spec(Some("tcp:10.0.0.2:7000"), Some("6123")).unwrap(),
            ("10.0.0.2".into(), 7000)
        );
        assert_eq!(
            parse_server_spec(Some("127.0.0.1:5038"), None).unwrap(),
            ("127.0.0.1".into(), 5038)
        );
        assert!(parse_server_spec(Some("unix:/tmp/adb.sock"), None).is_err());
    }

    #[test]
    fn echo_stripping_keeps_real_output() {
        let raw = "input tap 1 2\r\nphoto.png\r\n";
        let cleaned = strip_echo(raw, "input tap 1 2", "MARK");
        assert_eq!(cleaned, "photo.png");
    }
}
