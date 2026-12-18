//! One short-lived Codex stdio connection per profile operation.
use crate::runtime::{self, Helper};
use anyhow::{Result, anyhow, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::fd::AsRawFd,
    process::{ChildStdout, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub struct AppServer<'a> {
    child: Helper,
    output: BufReader<ChildStdout>,
    deadline: Instant,
    cancel: Option<&'a AtomicBool>,
}

impl<'a> AppServer<'a> {
    pub fn connect(
        cmd: &mut Command,
        name: &str,
        timeout: Duration,
        cancel: Option<&'a AtomicBool>,
    ) -> Result<Self> {
        let mut child = Helper(
            cmd.args(["app-server", "--stdio"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let output = BufReader::new(child.0.stdout.take().unwrap());
        let mut server = Self {
            child,
            output,
            deadline: Instant::now() + timeout,
            cancel,
        };
        server.send(json!({
            "jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"clientInfo":{"name":name,"version":env!("CARGO_PKG_VERSION")}}
        }))?;
        loop {
            let msg = server.recv()?;
            if msg["id"] == 1 {
                ensure!(msg["error"].is_null(), "Codex initialization failed");
                server.send(json!({"jsonrpc":"2.0","method":"initialized"}))?;
                return Ok(server);
            }
        }
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.deadline = Instant::now() + timeout;
    }

    pub fn send(&mut self, msg: Value) -> Result<()> {
        // A broken pipe to Codex is a failed operation, unlike a closed stdout pipe.
        writeln!(self.child.0.stdin.as_mut().unwrap(), "{msg}")
            .map_err(|err| anyhow!("Could not send request to Codex: {err}"))
    }

    // Poll between fragments so an incomplete line cannot block Ctrl+C or a probe timeout.
    pub fn recv(&mut self) -> Result<Value> {
        let mut line = Vec::new();
        loop {
            runtime::check()?;
            ensure!(
                !self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)),
                "Cancelled"
            );
            ensure!(Instant::now() < self.deadline, "timeout");
            if self.output.buffer().is_empty()
                && !runtime::ready(self.output.get_ref().as_raw_fd(), Duration::from_millis(50))?
            {
                continue;
            }
            let buf = self.output.fill_buf()?;
            ensure!(!buf.is_empty(), "Codex closed the connection");
            let end = buf.iter().position(|&b| b == b'\n');
            let n = end.unwrap_or(buf.len());
            ensure!(line.len() + n <= 8 * 1024 * 1024, "Oversized reply");
            line.extend_from_slice(&buf[..n]);
            self.output.consume(n + usize::from(end.is_some()));
            if end.is_some() {
                if let Ok(msg) = serde_json::from_slice(&line) {
                    return Ok(msg);
                }
                line.clear();
            }
        }
    }
}
