//! How Claude reaches the running app: `genie ctl` sends one JSON line over a
//! socket only this user can open, and prints the reply.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    time::Duration,
};

use serde_json::{Value, json};
use smol::channel::{Receiver, Sender};

use crate::paths;

const PATIENCE: Duration = Duration::from_secs(120);

pub const USAGE: &str = "usage:
  genie ctl list                      tools and sources extensions offer
  genie ctl query <text>              search every source
  genie ctl run <ext>/<name> [arg]    call a tool; for an action, arg is an item as JSON
  genie ctl show <ext>                show an extension's view in the conversation";

pub struct Request {
    pub body: Value,
    pub reply: Sender<Value>,
}

fn socket() -> std::path::PathBuf {
    paths::state().join("genie.sock")
}

/// Listen on a thread of its own. Fails if another genie already is.
pub fn serve() -> Result<Receiver<Request>, String> {
    let path = socket();
    if UnixStream::connect(&path).is_ok() {
        return Err("genie is already running; this copy will not answer Claude's tools.".into());
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let (tx, rx) = smol::channel::unbounded();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || answer(stream, &tx));
        }
    });
    Ok(rx)
}

fn answer(mut stream: UnixStream, tx: &Sender<Request>) -> Option<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    BufReader::new(stream.try_clone().ok()?).read_line(&mut line).ok()?;
    let (reply, response) = smol::channel::bounded(1);
    tx.send_blocking(Request { body: serde_json::from_str(&line).ok()?, reply }).ok()?;
    let timeout = async {
        smol::Timer::after(PATIENCE).await;
        Err(smol::channel::RecvError)
    };
    let response = smol::block_on(smol::future::or(response.recv(), timeout))
        .unwrap_or_else(|_| json!({ "error": "no reply; it may be waiting for approval" }));
    writeln!(stream, "{response}").ok()
}

/// The `genie ctl` side.
pub fn call(args: &[String]) -> i32 {
    let arg = |i: usize| args.get(i).cloned();
    let body = match (args.first().map(String::as_str), arg(1)) {
        (Some("list"), None) => json!({ "do": "list" }),
        (Some("query"), Some(_)) => json!({ "do": "query", "text": args[1..].join(" ") }),
        (Some("run"), Some(name)) => json!({ "do": "run", "name": name, "arg": arg(2) }),
        (Some("show"), Some(name)) => json!({ "do": "show", "name": name }),
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let response = (|| {
        let mut stream = UnixStream::connect(socket())?;
        writeln!(stream, "{body}")?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        std::io::Result::Ok(line)
    })();
    match response.map(|line| serde_json::from_str::<Value>(&line).unwrap_or_default()) {
        Ok(Value::Object(o)) if o.contains_key("error") => {
            eprintln!("{}", o["error"].as_str().unwrap_or("failed"));
            1
        }
        Ok(Value::String(text)) => {
            println!("{text}");
            0
        }
        Ok(value) => {
            println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
            0
        }
        Err(error) => {
            eprintln!("genie is not running ({error})");
            1
        }
    }
}
