//! Local IPC primitive (`revlc.ipc_connect`) for extensions: connects to a
//! Unix domain socket on Unix or a named pipe on Windows. No protocol logic
//! lives here; extensions encode and decode their own frames in Lua.

use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::time::Duration;

use mlua::{Lua, UserData, UserDataMethods, Value};

/// Maximum bytes readable in a single `read` or `read_exact` call (1 MiB).
const MAX_READ: usize = 1 << 20;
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
}

impl IpcConn {
    pub(super) fn connect(path: &str) -> Result<Self, String> {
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
        Ok(Self { stream: Mutex::new(Some(stream)) })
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
            #[cfg(unix)]
            let _ = stream.set_read_timeout(Some(read_timeout(timeout_ms)));
            #[cfg(windows)]
            let _ = timeout_ms;
            let mut buf = vec![0u8; cap];
            match stream.read(&mut buf) {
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
            #[cfg(unix)]
            let _ = stream.set_read_timeout(Some(read_timeout(timeout_ms)));
            #[cfg(windows)]
            let _ = timeout_ms;
            let mut buf = vec![0u8; n];
            match stream.read_exact(&mut buf) {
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
