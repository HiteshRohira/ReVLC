//! Local IPC primitive (`revlc.ipc_connect`) for extensions: connects to a
//! Unix domain socket on Unix or a named pipe on Windows. No protocol logic
//! lives here; extensions encode and decode their own frames in Lua.

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Lua, UserData, UserDataMethods, Value};

use super::Watch;

/// Maximum bytes readable in a single `read` or `read_exact` call (1 MiB).
const MAX_READ: usize = 1 << 20;
#[cfg(unix)]
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const DEFAULT_READ_TIMEOUT_MS: u64 = 1_000;
const MIN_READ_TIMEOUT_MS: u64 = 50;
const MAX_READ_TIMEOUT_MS: u64 = 5_000;

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

pub(super) struct IpcConn {
    stream: Mutex<Option<Stream>>,
    watch: Arc<Watch>,
}

impl IpcConn {
    pub(super) fn connect(path: &str, watch: Arc<Watch>) -> Result<Self, String> {
        if path.is_empty() {
            return Err("IPC path is empty".into());
        }
        #[cfg(unix)]
        let stream = {
            let s = std::os::unix::net::UnixStream::connect(path).map_err(|e| e.to_string())?;
            let _ = s.set_write_timeout(Some(WRITE_TIMEOUT));
            let _ = s.set_read_timeout(Some(Duration::from_millis(DEFAULT_READ_TIMEOUT_MS)));
            s
        };
        #[cfg(windows)]
        let stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        Ok(Self { stream: Mutex::new(Some(stream)), watch })
    }

    fn close(&self) {
        let stream = self.stream.lock().unwrap_or_else(|e| e.into_inner()).take();
        #[cfg(unix)]
        if let Some(s) = stream {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        #[cfg(windows)]
        drop(stream);
    }
}

fn read_timeout(timeout_ms: Option<f64>) -> Duration {
    let ms = match timeout_ms {
        Some(ms) if ms.is_finite() => (ms as u64).clamp(MIN_READ_TIMEOUT_MS, MAX_READ_TIMEOUT_MS),
        _ => DEFAULT_READ_TIMEOUT_MS,
    };
    Duration::from_millis(ms)
}

#[cfg(windows)]
fn wait_pipe_readable(stream: &std::fs::File, deadline: std::time::Instant) -> io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let handle = stream.as_raw_handle();
    loop {
        let mut avail: u32 = 0;
        let ok = unsafe {
            PeekNamedPipe(
                handle as _,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut avail,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
        }
        if avail > 0 {
            return Ok(avail as usize);
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
        }
        let left = deadline.saturating_duration_since(now);
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

fn read_some(stream: &mut Stream, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
    #[cfg(unix)]
    {
        let _ = stream.set_read_timeout(Some(timeout));
        stream.read(buf)
    }
    #[cfg(windows)]
    {
        let deadline = std::time::Instant::now() + timeout;
        let avail = wait_pipe_readable(stream, deadline)?;
        let to_read = buf.len().min(avail);
        stream.read(&mut buf[..to_read])
    }
}

fn read_exact_within(stream: &mut Stream, buf: &mut [u8], timeout: Duration) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = stream.set_read_timeout(Some(timeout));
        stream.read_exact(buf)
    }
    #[cfg(windows)]
    {
        let deadline = std::time::Instant::now() + timeout;
        let mut filled = 0;
        while filled < buf.len() {
            let avail = wait_pipe_readable(stream, deadline)?;
            let want = (buf.len() - filled).min(avail);
            let n = stream.read(&mut buf[filled..filled + want])?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed"));
            }
            filled += n;
        }
        Ok(())
    }
}

fn read_err(e: io::Error) -> String {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "timeout".into(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset => "closed".into(),
        _ => e.to_string(),
    }
}

fn lua_err(lua: &Lua, text: impl AsRef<str>) -> mlua::Result<(Value, Value)> {
    Ok((Value::Nil, Value::String(lua.create_string(text.as_ref())?)))
}

impl UserData for IpcConn {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |lua, this, data: mlua::LuaString| {
            this.watch.on()?;
            let mut guard = this.stream.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = guard.as_mut() else {
                return lua_err(lua, "closed");
            };
            #[cfg(unix)]
            let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
            match stream.write_all(&data.as_bytes()).and_then(|()| stream.flush()) {
                Ok(()) => Ok((Value::Boolean(true), Value::Nil)),
                Err(e) => lua_err(lua, read_err(e)),
            }
        });

        methods.add_method("read", |lua, this, (max_bytes, timeout_ms): (usize, Option<f64>)| {
            let cap = max_bytes.min(MAX_READ);
            if cap == 0 {
                return Ok((Value::String(lua.create_string([])?), Value::Nil));
            }
            let mut guard = this.stream.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = guard.as_mut() else {
                return lua_err(lua, "closed");
            };
            let mut buf = vec![0u8; cap];
            let read = read_some(stream, &mut buf, read_timeout(timeout_ms));
            this.watch.on()?;
            match read {
                Ok(0) => lua_err(lua, "closed"),
                Ok(n) => Ok((Value::String(lua.create_string(&buf[..n])?), Value::Nil)),
                Err(e) => lua_err(lua, read_err(e)),
            }
        });

        methods.add_method("read_exact", |lua, this, (n, timeout_ms): (usize, Option<f64>)| {
            if n > MAX_READ {
                return lua_err(lua, "read size exceeds 1 MB limit");
            }
            if n == 0 {
                return Ok((Value::String(lua.create_string([])?), Value::Nil));
            }
            let mut guard = this.stream.lock().unwrap_or_else(|e| e.into_inner());
            let Some(stream) = guard.as_mut() else {
                return lua_err(lua, "closed");
            };
            let mut buf = vec![0u8; n];
            let read = read_exact_within(stream, &mut buf, read_timeout(timeout_ms));
            this.watch.on()?;
            match read {
                Ok(()) => Ok((Value::String(lua.create_string(&buf)?), Value::Nil)),
                Err(e) => lua_err(lua, read_err(e)),
            }
        });

        methods.add_method("close", |_, this, ()| {
            this.close();
            Ok(())
        });
    }
}
