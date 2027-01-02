//! A Jupyter kernel: runs the cells of a notebook. What the messages are is
//! described at https://jupyter-client.readthedocs.io/en/stable/messaging.html.
use crate::cell::{self, Event};
use crate::date;
use crate::session::Session;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc};
use zeromq::{PubSocket, RepSocket, RouterSocket, Socket, SocketRecv, SocketSend, ZmqMessage};

type Failure = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Failure>;

const MARK: &[u8] = b"<IDS|MSG>";
const LOGO: &str = include_str!("../editors/jupyter/logo-svg.svg");

/// Tells Jupyter about this program, and returns where that is written.
pub fn install(program: &Path) -> std::io::Result<PathBuf> {
    let dir = data_dir().join("kernels").join("quartile");
    std::fs::create_dir_all(&dir)?;
    let spec = json!({
        "argv": [program, "jupyter", "{connection_file}"],
        "display_name": "Quartile",
        "language": "quartile",
        "interrupt_mode": "message",
    });
    std::fs::write(dir.join("kernel.json"), format!("{spec:#}\n"))?;
    std::fs::write(dir.join("logo-svg.svg"), LOGO)?;
    Ok(dir)
}

fn data_dir() -> PathBuf {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("JUPYTER_DATA_DIR") {
        return dir;
    }
    if cfg!(windows) {
        return var("APPDATA").unwrap_or_default().join("jupyter");
    }
    let home = var("HOME").unwrap_or_default();
    if cfg!(target_os = "macos") {
        return home.join("Library/Jupyter");
    }
    var("XDG_DATA_HOME").unwrap_or(home.join(".local/share")).join("jupyter")
}

/// Answers a notebook until it says that it is done.
pub fn serve(connection: &Path) -> Result<()> {
    let about: Value = serde_json::from_str(&std::fs::read_to_string(connection)?)?;
    cell::survive_panics();
    // Suggestions check scripts on these threads, and the checker is recursive.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(16 << 20)
        .enable_all()
        .build()?;
    runtime.block_on(async { tokio::spawn(answer(about)).await? })
}

async fn answer(about: Value) -> Result<()> {
    let text = |name: &str| about[name].as_str().unwrap_or("").to_string();
    if text("transport") != "tcp" {
        return Err("only the transport tcp is supported".into());
    }
    let place = |name: &str| format!("tcp://{}:{}", text("ip"), about[name]);
    let (mut shell, mut control) = (RouterSocket::new(), RouterSocket::new());
    let (mut stdin, mut beat) = (RouterSocket::new(), RepSocket::new());
    let mut iopub = PubSocket::new();
    shell.bind(&place("shell_port")).await?;
    control.bind(&place("control_port")).await?;
    stdin.bind(&place("stdin_port")).await?;
    beat.bind(&place("hb_port")).await?;
    iopub.bind(&place("iopub_port")).await?;
    leave_with_parent();
    tokio::spawn(async move {
        while let Ok(message) = beat.recv().await {
            let _ = beat.send(message).await;
        }
    });
    let wire = Arc::new(Wire {
        key: text("key").into_bytes(),
        session: unique(),
        iopub: Mutex::new(iopub),
    });
    let kernel = |socket| Kernel {
        wire: wire.clone(),
        socket,
        session: Session::new(std::env::current_dir().unwrap_or_default()),
        count: 0,
        waiting: VecDeque::new(),
    };
    let (mut shell, mut control) = (kernel(shell), kernel(control));
    // Asks to stop come while a cell runs.
    tokio::spawn(async move { shell.serve().await });
    control.serve().await
}

/// Ends the kernel when the program that started it is gone.
fn leave_with_parent() {
    #[cfg(unix)]
    if std::env::var_os("JPY_PARENT_PID").is_some() {
        let parent = std::os::unix::process::parent_id();
        std::thread::spawn(move || {
            while std::os::unix::process::parent_id() == parent {
                std::thread::sleep(Duration::from_secs(1));
            }
            std::process::exit(0);
        });
    }
}

/// What all sockets share.
struct Wire {
    key: Vec<u8>,
    session: String,
    iopub: Mutex<PubSocket>,
}

struct Message {
    /// Who asked.
    ids: Vec<Vec<u8>>,
    header: Value,
    content: Value,
}

impl Message {
    fn kind(&self) -> &str {
        self.header["msg_type"].as_str().unwrap_or("")
    }
}

impl Wire {
    fn sign(&self, parts: &[Vec<u8>]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("any key works");
        parts.iter().for_each(|p| mac.update(p));
        mac
    }

    /// Nothing if the message was not written by someone who knows the key.
    fn read(&self, message: ZmqMessage) -> Option<Message> {
        let mut parts: Vec<Vec<u8>> = message.into_vec().iter().map(|p| p.to_vec()).collect();
        let mark = parts.iter().position(|p| p == MARK)?;
        let rest = parts.split_off(mark);
        let (signature, parts4) = (rest.get(1)?, rest.get(2..6)?);
        if !self.key.is_empty() {
            self.sign(parts4).verify_slice(&from_hex(signature)?).ok()?;
        }
        let value = |i: usize| serde_json::from_slice(&parts4[i]).ok();
        Some(Message { ids: parts, header: value(0)?, content: value(3)? })
    }

    fn write(&self, ids: &[Vec<u8>], kind: &str, parent: &Message, content: Value) -> ZmqMessage {
        let header = json!({
            "msg_id": unique(),
            "session": self.session,
            "username": "quartile",
            "date": now(),
            "msg_type": kind,
            "version": "5.3",
        });
        let parts = [header, parent.header.clone(), json!({}), content];
        let parts = parts.map(|p| p.to_string().into_bytes());
        let signature = match self.key.is_empty() {
            true => String::new(),
            false => hex(&self.sign(&parts).finalize().into_bytes()),
        };
        let own = [MARK.to_vec(), signature.into_bytes()].into_iter().chain(parts);
        let mut all = ids.iter().cloned().chain(own);
        let mut message = ZmqMessage::from(all.next().expect("there is the mark"));
        all.for_each(|part| message.push_back(part.into()));
        message
    }

    /// Tells everyone who looks at the notebook.
    async fn publish(&self, kind: &str, parent: &Message, content: Value) -> Result<()> {
        let message = self.write(&[kind.as_bytes().to_vec()], kind, parent, content);
        Ok(self.iopub.lock().await.send(message).await?)
    }
}

struct Kernel {
    wire: Arc<Wire>,
    socket: RouterSocket,
    session: Session,
    count: usize,
    /// Came in while a cell ran, and whether to answer it without doing it.
    waiting: VecDeque<(Message, bool)>,
}

impl Kernel {
    async fn serve(&mut self) -> Result<()> {
        loop {
            let (message, skipped) = match self.waiting.pop_front() {
                Some(first) => first,
                None => match self.wire.read(self.socket.recv().await?) {
                    Some(message) => (message, false),
                    None => continue,
                },
            };
            let status = |state: &str| json!({ "execution_state": state });
            self.wire.publish("status", &message, status("busy")).await?;
            let content = match skipped {
                true => Some(json!({ "status": "aborted", "execution_count": self.count })),
                false => self.handle(&message).await?,
            };
            if let Some(content) = content {
                self.reply(&message, content).await?;
            }
            self.wire.publish("status", &message, status("idle")).await?;
            if message.kind() == "shutdown_request" {
                // Let the answers go out.
                tokio::time::sleep(Duration::from_millis(100)).await;
                std::process::exit(0);
            }
        }
    }

    /// Cells that were sent before this moment will not run.
    async fn skip(&mut self) -> Result<()> {
        const MOMENT: Duration = Duration::from_millis(10);
        while let Ok(message) = tokio::time::timeout(MOMENT, self.socket.recv()).await {
            let Some(message) = self.wire.read(message?) else { continue };
            self.waiting.push_back((message, false));
        }
        for (message, skipped) in &mut self.waiting {
            *skipped = message.kind() == "execute_request";
        }
        Ok(())
    }

    /// What can be written at a place. Jupyter wants the best first.
    fn complete(&self, code: &str, cursor: usize) -> Value {
        let at = code.char_indices().nth(cursor).map_or(code.len(), |c| c.0);
        let (before, after) = code.split_at(at);
        let found: Value = serde_json::from_str(&self.session.complete(before)).unwrap_or_default();
        let replace = found["replace"].as_u64().unwrap_or(0) as usize;
        let word: String = before.chars().skip(before.chars().count() - replace).collect();
        let quote = word.chars().next().filter(|c| ['"', '`'].contains(c));
        // The editor has already written the closing quote.
        let closing = quote.is_some_and(|q| after.starts_with(q)) as usize;
        let wanted = word.trim_start_matches(['"', '`']).to_lowercase();
        let mut items: Vec<(bool, String, &Value)> = Vec::new();
        for item in found["items"].as_array().into_iter().flatten() {
            let name = item["name"].as_str().unwrap_or("").trim_matches('"').to_lowercase();
            if !name.contains(&wanted) {
                continue;
            }
            let insert = match quote {
                Some('`') => format!("`{}`", item["name"].as_str().unwrap_or("")),
                _ => item["insert"].as_str().unwrap_or("").to_string(),
            };
            items.push((!name.starts_with(&wanted), insert, item));
        }
        items.sort_by_key(|i| i.0);
        let (start, end) = (cursor - replace, cursor + closing);
        let matches: Vec<&String> = items.iter().map(|i| &i.1).collect();
        let more: Vec<Value> = items
            .iter()
            .map(|(_, insert, item)| {
                json!({
                    "start": start, "end": end, "text": insert,
                    "type": item["kind"], "signature": item["detail"],
                })
            })
            .collect();
        json!({
            "status": "ok", "matches": matches, "cursor_start": start, "cursor_end": end,
            "metadata": { "_jupyter_types_experimental": more },
        })
    }

    async fn reply(&mut self, to: &Message, content: Value) -> Result<()> {
        let kind = to.kind().replace("_request", "_reply");
        let message = self.wire.write(&to.ids, &kind, to, content);
        Ok(self.socket.send(message).await?)
    }

    async fn handle(&mut self, message: &Message) -> Result<Option<Value>> {
        let content = &message.content;
        let code = content["code"].as_str().unwrap_or("");
        let cursor = content["cursor_pos"].as_u64().unwrap_or(0) as usize;
        Ok(Some(match message.kind() {
            "kernel_info_request" => json!({
                "status": "ok",
                "protocol_version": "5.3",
                "implementation": "quartile",
                "implementation_version": env!("CARGO_PKG_VERSION"),
                "language_info": {
                    "name": "quartile",
                    "version": env!("CARGO_PKG_VERSION"),
                    "mimetype": "text/x-quartile",
                    "file_extension": ".qtl",
                    // Editors do not know Quartile. Julia has the same comments and most words.
                    "pygments_lexer": "julia",
                    "codemirror_mode": "julia",
                },
                "banner": concat!("Quartile ", env!("CARGO_PKG_VERSION")),
                "help_links": [{
                    "text": "Quartile guide",
                    "url": concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/guide.md"),
                }],
            }),
            "execute_request" => self.execute(message, code).await?,
            "complete_request" => self.complete(code, cursor),
            "inspect_request" => {
                let found = word_at(code, cursor).and_then(|w| self.session.explain(&w));
                let data = found.as_ref().map_or(json!({}), |text| json!({ "text/plain": text }));
                json!({ "status": "ok", "found": found.is_some(), "data": data, "metadata": {} })
            }
            "is_complete_request" => match self.session.is_unfinished(code) {
                true => json!({ "status": "incomplete", "indent": "  " }),
                false => json!({ "status": "complete" }),
            },
            "history_request" => json!({ "status": "ok", "history": [] }),
            "comm_info_request" => json!({ "status": "ok", "comms": {} }),
            "shutdown_request" => {
                Session::stop();
                json!({ "status": "ok", "restart": content["restart"] })
            }
            "interrupt_request" => {
                Session::stop();
                json!({ "status": "ok" })
            }
            _ => return Ok(None),
        }))
    }

    async fn execute(&mut self, message: &Message, code: &str) -> Result<Value> {
        let is = |name: &str, usual| message.content[name].as_bool().unwrap_or(usual);
        let silent = is("silent", false);
        if !silent {
            if is("store_history", true) {
                self.count += 1;
            }
            let input = json!({ "code": code, "execution_count": self.count });
            self.wire.publish("execute_input", message, input).await?;
        }
        let (to, mut events) = mpsc::channel(100);
        let running = self.session.start(code);
        std::thread::spawn(move || {
            running.gather(Duration::from_millis(50), |event| to.blocking_send(event).is_ok());
        });
        let mut failed = None;
        while let Some(event) = events.recv().await {
            let (kind, content) = match event {
                Event::Text(text) => ("stream", json!({ "name": "stdout", "text": text })),
                Event::Table { text, html } => shown("text/html", html, text),
                Event::Chart { text, svg } => shown("image/svg+xml", svg, text),
                Event::Done(after) => {
                    self.session.finish(*after);
                    break;
                }
                Event::Failed(text) => {
                    let error = error(&text);
                    failed = Some(error.clone());
                    ("error", error)
                }
            };
            if !silent {
                self.wire.publish(kind, message, content).await?;
            }
            if failed.is_some() {
                break;
            }
        }
        let count = self.count;
        let Some(mut error) = failed else {
            return Ok(json!({
                "status": "ok", "execution_count": count, "payload": [], "user_expressions": {},
            }));
        };
        error["status"] = "error".into();
        error["execution_count"] = count.into();
        if is("stop_on_error", true) {
            self.skip().await?;
        }
        Ok(error)
    }
}

fn shown(kind: &str, rich: String, text: String) -> (&'static str, Value) {
    let data = json!({ kind: rich, "text/plain": text });
    ("display_data", json!({ "data": data, "metadata": {}, "transient": {} }))
}

/// An error as notebooks want it, with its first word in red.
fn error(text: &str) -> Value {
    let text = text.trim_end();
    let first = text.lines().next().unwrap_or("");
    let first = first.split_once(": ").map_or(first, |(_, rest)| rest);
    let colored = text.replacen("error", "\x1b[1;31merror\x1b[0m", 1);
    let lines: Vec<&str> = colored.lines().collect();
    json!({ "ename": "error", "evalue": first, "traceback": lines })
}

/// The name around a place, which is counted in characters.
fn word_at(code: &str, cursor: usize) -> Option<String> {
    let chars: Vec<char> = code.chars().collect();
    let cursor = cursor.min(chars.len());
    let is_word = |c: &char| c.is_alphanumeric() || *c == '_';
    let before = chars[..cursor].iter().rev().take_while(|c| is_word(c)).count();
    let after = chars[cursor..].iter().take_while(|c| is_word(c)).count();
    (before + after > 0).then(|| chars[cursor - before..cursor + after].iter().collect())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &[u8]) -> Option<Vec<u8>> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    text.chunks(2).map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?)).collect()
}

/// A name that no other message has.
fn unique() -> String {
    static LAST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{time:x}-{}-{n}", std::process::id())
}

fn now() -> String {
    let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, s) = (time.as_secs() / 86400, time.as_secs() % 86400);
    let day = date::text(days as i64);
    let (h, m, s, us) = (s / 3600, s / 60 % 60, s % 60, time.subsec_micros());
    format!("{day}T{h:02}:{m:02}:{s:02}.{us:06}Z")
}
