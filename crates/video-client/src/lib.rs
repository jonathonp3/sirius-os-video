use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sirius_video_protocol::{EmptyParams, HelloParams, HelloResult};

#[derive(Debug, Clone)]
pub enum ClientError {
    Io(String),
    Protocol(String),
    Closed,
    Timeout,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(value) | Self::Protocol(value) => write!(f, "{value}"),
            Self::Closed => write!(f, "client closed"),
            Self::Timeout => write!(f, "request timed out"),
        }
    }
}

impl std::error::Error for ClientError {}

struct Inner {
    writer: Mutex<UnixStream>,
    pending: Arc<Mutex<HashMap<i64, mpsc::Sender<Result<Value, ClientError>>>>>,
    next_id: AtomicI64,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

impl Client {
    pub fn connect(path: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path)
            .map_err(|error| ClientError::Io(format!("{}: {error}", path.display())))?;
        let reader = BufReader::new(
            stream
                .try_clone()
                .map_err(|e| ClientError::Io(e.to_string()))?,
        );
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let inner = Arc::new(Inner {
            writer: Mutex::new(stream),
            pending: pending.clone(),
            next_id: AtomicI64::new(1),
            closed: AtomicBool::new(false),
        });
        let read_inner = inner.clone();
        std::thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(id) = value.get("id").and_then(Value::as_i64) else {
                    continue;
                };
                let result = if let Some(error) = value.get("error") {
                    Err(ClientError::Protocol(
                        error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("engine error")
                            .to_string(),
                    ))
                } else {
                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                };
                if let Some(sender) = read_inner.pending.lock().unwrap().remove(&id) {
                    let _ = sender.send(result);
                }
            }
            read_inner.closed.store(true, Ordering::SeqCst);
            read_inner.pending.lock().unwrap().clear();
        });
        let client = Self { inner };
        let hello: HelloResult = client.call(
            "system.hello",
            &HelloParams {
                client: "pictor-client".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
        )?;
        let _ = hello;
        Ok(client)
    }

    pub fn connect_default() -> Result<Self, ClientError> {
        Self::connect(&default_socket())
    }

    pub fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: &impl Serialize,
    ) -> Result<T, ClientError> {
        let value = self.call_value(
            method,
            serde_json::to_value(params).map_err(|e| ClientError::Protocol(e.to_string()))?,
        )?;
        serde_json::from_value(value).map_err(|e| ClientError::Protocol(e.to_string()))
    }

    pub fn call_value(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(ClientError::Closed);
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel();
        self.inner.pending.lock().unwrap().insert(id, sender);
        let line = serde_json::to_string(
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )
        .map_err(|e| ClientError::Protocol(e.to_string()))?;
        {
            let mut writer = self.inner.writer.lock().unwrap();
            writeln!(writer, "{line}").map_err(|e| ClientError::Io(e.to_string()))?;
            writer.flush().map_err(|e| ClientError::Io(e.to_string()))?;
        }
        match receiver.recv_timeout(Duration::from_secs(15)) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.inner.pending.lock().unwrap().remove(&id);
                Err(ClientError::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(ClientError::Closed),
        }
    }

    pub fn is_connected(&self) -> bool {
        !self.inner.closed.load(Ordering::SeqCst)
    }
}

pub fn default_socket() -> PathBuf {
    if let Ok(path) = std::env::var("SIRIUS_VIDEO_SOCKET") {
        return PathBuf::from(path);
    }
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        return PathBuf::from(runtime).join("sirius-video.sock");
    }
    std::env::temp_dir().join("sirius-video.sock")
}
