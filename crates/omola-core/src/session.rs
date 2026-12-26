//! A long-lived OMC process driven over its ZeroMQ interactive mode.
//!
//! Every `omc script.mos` run pays for `loadModel(Modelica)` again, which is several
//! seconds of a ten-second wait for one component tree. [`OmcSession`] starts
//! `omc --interactive=zmq` once, so libraries are parsed once and each later query costs
//! only the query itself.
//!
//! OMC listens on a ZeroMQ REP socket and writes its endpoint to a port file in the temp
//! directory. The client side of ZMTP 3.0 (greeting, NULL handshake, REQ framing) is a few
//! dozen lines, so it is written here on `std::net` instead of pulling in a ZeroMQ crate
//! or the native libzmq.

use std::{
    io::{self, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::BackendError;

/// How long OMC may take to write its port file after it starts.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Upper bound for one expression; `loadModel(Modelica)` on a slow disk is the longest.
const REPLY_TIMEOUT: Duration = Duration::from_secs(600);

/// One running `omc --interactive=zmq` process and its REQ connection.
pub struct OmcSession {
    child: Child,
    stream: TcpStream,
    port_file: Option<PathBuf>,
    port_suffix: Option<String>,
    _log_file: Option<SessionLog>,
    /// On Windows the process is put in a kill-on-close job object, so it ends with the
    /// workbench even when the workbench itself is killed.
    #[cfg(windows)]
    _job: Option<crate::JobHandle>,
}

impl OmcSession {
    /// Start `executable` in ZeroMQ interactive mode with `cwd` as its working directory
    /// and connect to it.
    pub fn start(executable: &Path, cwd: &Path) -> Result<Self, BackendError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let suffix = format!(
            "omola{}x{}x{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        if !port_file_paths(&suffix).is_empty() {
            return Err(session_error(
                "OMC port file already exists for this session".into(),
            ));
        }
        // OMC's own messages go to a log next to its working directory, so a start that
        // fails can say why. The file is small: OMC prints little in this mode.
        let log_path = cwd.join(format!("{suffix}.log"));
        let stream = placeholder_stream()?;
        // Declare ownership before handles so Windows closes them before removal on error.
        let file = std::fs::File::create_new(&log_path)?;
        let log_guard = SessionLog(log_path.clone());
        let log = file;
        let mut command = Command::new(executable);
        command
            .arg("--interactive=zmq")
            .arg(format!("-z={suffix}"))
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window for a process that lives as long as the workbench.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let spawned = command.spawn();
        drop(command);
        let child = spawned.map_err(|source| BackendError::LaunchFailed {
            executable: executable.to_path_buf(),
            source,
        })?;
        #[cfg(windows)]
        let job = crate::JobHandle::create().filter(|job| job.assign(&child));
        let mut session = Self {
            child,
            // Replaced below; a placeholder keeps `Drop` responsible for the child.
            stream,
            port_file: None,
            port_suffix: Some(suffix.clone()),
            _log_file: Some(log_guard),
            #[cfg(windows)]
            _job: job,
        };
        let deadline = Instant::now() + START_TIMEOUT;
        let (port_file, endpoint) = loop {
            if let Some(found) = find_port_file(&suffix) {
                break found;
            }
            if let Ok(Some(status)) = session.child.try_wait() {
                let output = std::fs::read_to_string(&log_path).unwrap_or_default();
                return Err(session_error(format!(
                    "OMC exited ({status}) before it opened its ZeroMQ port: {}",
                    output.trim()
                )));
            }
            if Instant::now() > deadline {
                return Err(session_error(
                    "OMC did not open its ZeroMQ port within 60 seconds".into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        session.port_file = Some(port_file);
        let address = endpoint
            .trim()
            .strip_prefix("tcp://")
            .ok_or_else(|| session_error(format!("unexpected OMC endpoint {endpoint:?}")))?
            .replace('*', "127.0.0.1");
        let stream = TcpStream::connect(&address)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
        session.stream = stream;
        handshake(&mut session.stream)?;
        Ok(session)
    }

    /// Evaluate one OMC scripting expression and return OMC's reply text, for example
    /// `true` or a quoted string literal (see [`unquote_string`]).
    pub fn eval(&mut self, expression: &str) -> Result<String, BackendError> {
        // REQ: an empty delimiter frame, then the request.
        write_frame(&mut self.stream, 0x01, &[])?;
        write_frame(&mut self.stream, 0x00, expression.as_bytes())?;
        let mut parts: Vec<Vec<u8>> = Vec::new();
        loop {
            let (flags, body) = read_frame(&mut self.stream)?;
            if flags & 0x04 != 0 {
                // A command (PING and the like) between messages carries no reply data.
                continue;
            }
            parts.push(body);
            if flags & 0x01 == 0 {
                break;
            }
        }
        if parts.first().is_some_and(Vec::is_empty) {
            parts.remove(0);
        }
        Ok(String::from_utf8_lossy(&parts.concat()).into_owned())
    }

    /// Evaluate an expression that returns a Boolean.
    pub fn eval_bool(&mut self, expression: &str) -> Result<bool, BackendError> {
        Ok(self.eval(expression)?.trim() == "true")
    }

    /// Evaluate an expression that returns a String and return its contents.
    pub fn eval_string(&mut self, expression: &str) -> Result<String, BackendError> {
        let reply = self.eval(expression)?;
        unquote_string(&reply).ok_or_else(|| {
            session_error(format!(
                "OMC did not answer {expression} with a string: {}",
                reply.chars().take(400).collect::<String>()
            ))
        })
    }

    /// Whether the OMC process is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for OmcSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(file) = &self.port_file {
            let _ = std::fs::remove_file(file);
        } else if let Some(suffix) = &self.port_suffix {
            // The child may have created an empty or unreadable port file before exit.
            // Only clean up a unique matching path; never guess among multiple matches.
            let paths = port_file_paths(suffix);
            if let [file] = paths.as_slice() {
                let _ = std::fs::remove_file(file);
            }
        }
    }
}

struct SessionLog(PathBuf);

impl Drop for SessionLog {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn session_error(message: String) -> BackendError {
    BackendError::Io(io::Error::other(message))
}

/// A connected-but-unused socket so `OmcSession` exists (and owns the child) before OMC
/// has opened its port.
fn placeholder_stream() -> Result<TcpStream, BackendError> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(TcpStream::connect(listener.local_addr()?)?)
}

/// OMC names its port file `openmodelica.<user>.port.<suffix>` on Unix and
/// `openmodelica.port.<suffix>` on Windows, in its temp directory. The user name and the
/// temp directory OMC picks can differ from ours (TMPDIR), so look for the suffix.
fn port_file_paths(suffix: &str) -> Vec<PathBuf> {
    let mut dirs = vec![std::env::temp_dir()];
    if cfg!(unix) {
        dirs.push(PathBuf::from("/tmp"));
    }
    let wanted = format!(".port.{suffix}");
    let mut paths = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("openmodelica.") && name.ends_with(&wanted) {
                let path = entry.path();
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
    }
    paths
}

fn find_port_file(suffix: &str) -> Option<(PathBuf, String)> {
    port_file_paths(suffix).into_iter().find_map(|path| {
        let text = std::fs::read_to_string(&path).ok()?;
        (!text.trim().is_empty()).then_some((path, text))
    })
}

/// ZMTP 3.0 greeting and NULL-mechanism READY exchange for a REQ socket.
fn handshake(stream: &mut (impl Read + Write)) -> Result<(), BackendError> {
    let mut greeting = [0u8; 64];
    greeting[0] = 0xFF;
    greeting[9] = 0x7F;
    greeting[10] = 3; // version 3.0
    greeting[12..16].copy_from_slice(b"NULL");
    stream.write_all(&greeting)?;
    let mut peer = [0u8; 64];
    stream.read_exact(&mut peer)?;
    if peer[0] != 0xFF || peer[9] & 0x01 != 0x01 || peer[10] < 3 {
        return Err(session_error("OMC's ZeroMQ greeting is not ZMTP 3".into()));
    }
    let mut ready = Vec::new();
    ready.push(5);
    ready.extend_from_slice(b"READY");
    ready.push(11);
    ready.extend_from_slice(b"Socket-Type");
    ready.extend_from_slice(&3u32.to_be_bytes());
    ready.extend_from_slice(b"REQ");
    write_frame(stream, 0x04, &ready)?;
    let (flags, body) = read_frame(stream)?;
    if flags & 0x04 == 0 || !body.starts_with(b"\x05READY") {
        return Err(session_error(
            "OMC did not complete the ZeroMQ handshake".into(),
        ));
    }
    Ok(())
}

/// Write one ZMTP frame; `flags` carries MORE (0x01) and COMMAND (0x04), LONG is added
/// here when the body needs it.
fn write_frame(stream: &mut impl Write, flags: u8, body: &[u8]) -> io::Result<()> {
    let mut header = Vec::with_capacity(9);
    if body.len() > 255 {
        header.push(flags | 0x02);
        header.extend_from_slice(&(body.len() as u64).to_be_bytes());
    } else {
        header.push(flags);
        header.push(body.len() as u8);
    }
    stream.write_all(&header)?;
    stream.write_all(body)?;
    stream.flush()
}

fn read_frame(stream: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut flags = [0u8; 1];
    stream.read_exact(&mut flags)?;
    let flags = flags[0];
    let len = if flags & 0x02 != 0 {
        let mut size = [0u8; 8];
        stream.read_exact(&mut size)?;
        u64::from_be_bytes(size)
    } else {
        let mut size = [0u8; 1];
        stream.read_exact(&mut size)?;
        u64::from(size[0])
    };
    let len = usize::try_from(len)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body)?;
    Ok((flags, body))
}

/// The contents of a Modelica string literal as OMC prints it (`"a \"b\"\n"`), or `None`
/// when `reply` is not one string literal.
pub fn unquote_string(reply: &str) -> Option<String> {
    let inner = reply.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            if c == '"' {
                return None;
            }
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            'f' => out.push('\x0c'),
            'v' => out.push('\x0b'),
            other => out.push(other),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A minimal ZMTP 3.0 REP peer that answers each request with `reply(request)`.
    fn fake_rep(
        reply: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 64];
            stream.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting[0], 0xFF);
            assert_eq!(&greeting[12..16], b"NULL");
            let mut ours = [0u8; 64];
            ours[0] = 0xFF;
            ours[9] = 0x7F;
            ours[10] = 3;
            ours[11] = 1;
            ours[12..16].copy_from_slice(b"NULL");
            stream.write_all(&ours).unwrap();
            let (flags, body) = read_frame(&mut stream).unwrap();
            assert_eq!(flags & 0x04, 0x04);
            assert!(body.starts_with(b"\x05READY"));
            assert!(body.windows(3).any(|w| w == b"REQ"));
            let mut ready = b"\x05READY\x0bSocket-Type".to_vec();
            ready.extend_from_slice(&3u32.to_be_bytes());
            ready.extend_from_slice(b"REP");
            write_frame(&mut stream, 0x04, &ready).unwrap();
            loop {
                let mut parts = Vec::new();
                loop {
                    let Ok((flags, body)) = read_frame(&mut stream) else {
                        return;
                    };
                    parts.push(body);
                    if flags & 0x01 == 0 {
                        break;
                    }
                }
                assert!(parts[0].is_empty(), "REQ sends an empty delimiter first");
                let request = String::from_utf8(parts[1].clone()).unwrap();
                // A PING between messages must be skipped by the client.
                write_frame(&mut stream, 0x04, b"\x04PING\x00\x00").unwrap();
                write_frame(&mut stream, 0x01, &[]).unwrap();
                write_frame(&mut stream, 0x00, reply(&request).as_bytes()).unwrap();
            }
        });
        (address, handle)
    }

    fn connect(address: &str) -> TcpStream {
        let mut stream = TcpStream::connect(address).unwrap();
        handshake(&mut stream).unwrap();
        stream
    }

    #[test]
    fn requests_and_replies_round_trip_including_long_frames() {
        let (address, _server) = fake_rep(|request| {
            if request == "big()" {
                format!("\"{}\"", "x".repeat(100_000))
            } else {
                format!("echo:{request}")
            }
        });
        let stream = connect(&address);
        let listener_child = Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                vec!["/C", "exit"]
            } else {
                vec![]
            })
            .spawn()
            .unwrap();
        let mut session = OmcSession {
            child: listener_child,
            stream,
            port_file: None,
            port_suffix: None,
            _log_file: None,
            #[cfg(windows)]
            _job: None,
        };
        assert_eq!(session.eval("1+1").unwrap(), "echo:1+1");
        let long = "y".repeat(1000);
        assert_eq!(session.eval(&long).unwrap(), format!("echo:{long}"));
        assert_eq!(session.eval_string("big()").unwrap().len(), 100_000);
    }

    fn startup_fixture_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("omola-{name}-test-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn failed_launch_leaves_no_session_log() {
        let dir = startup_fixture_dir("launch");
        let result = OmcSession::start(&dir.join("missing-omc"), &dir);
        let files = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(matches!(result, Err(BackendError::LaunchFailed { .. })));
        assert_eq!(files, 0);
    }

    #[cfg(unix)]
    #[test]
    fn startup_exit_removes_empty_port_and_log_and_keeps_diagnostic() {
        use std::os::unix::fs::PermissionsExt;
        let dir = startup_fixture_dir("exit");
        let executable = dir.join("fake-omc");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
port="${TMPDIR:-/tmp}/openmodelica.omola-test.port.${2#-z=}"
printf '%s' "$port" > port-path
: > "$port"
echo "fixture startup failure" >&2
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = OmcSession::start(&executable, &dir);
        let port = std::fs::read_to_string(dir.join("port-path")).unwrap();
        let port_exists = Path::new(&port).exists();
        let logs_exist = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.path().extension().is_some_and(|ext| ext == "log"));
        // Clean up the fixture independently, including on the old implementation.
        if port_exists {
            std::fs::remove_file(&port).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            matches!(result, Err(BackendError::Io(e)) if e.to_string().contains("fixture startup failure"))
        );
        assert!(!port_exists, "empty startup port file was left behind");
        assert!(!logs_exist, "startup log was left behind");
    }

    #[test]
    fn modelica_string_literals_are_unquoted() {
        assert_eq!(unquote_string("\"plain\"").as_deref(), Some("plain"));
        assert_eq!(
            unquote_string("\"{\\\"a\\\": \\\"b\\\\c\\\"}\"\n").as_deref(),
            Some("{\"a\": \"b\\c\"}")
        );
        assert_eq!(
            unquote_string("\"line\\nbreak\"").as_deref(),
            Some("line\nbreak")
        );
        assert_eq!(
            unquote_string("\"raw\nnewline\"").as_deref(),
            Some("raw\nnewline")
        );
        assert_eq!(unquote_string("true"), None);
        assert_eq!(unquote_string("\"a\" \"b\""), None);
    }

    #[test]
    fn a_non_zmtp_peer_is_rejected() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n".repeat(4).as_slice());
            let mut sink = [0u8; 64];
            let _ = stream.read(&mut sink);
        });
        let mut stream = TcpStream::connect(address).unwrap();
        assert!(handshake(&mut stream).is_err());
        server.join().unwrap();
    }
}
