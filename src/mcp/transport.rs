use super::*;
use std::{
    io::BufRead,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc::{self, SyncSender},
    time::Duration,
};

const MAX: usize = 1024 * 1024;
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Default)]
struct State {
    current: Option<Arc<Job>>,
    last: Option<&'static str>,
}
impl State {
    fn status(&self, data: &Data, active: fn() -> bool) -> Value {
        let plan = self.current.as_ref().filter(|j| j.id.is_some());
        let state = if data.ready().is_err() {
            "paused"
        } else if self.current.is_some() {
            "running"
        } else {
            "idle"
        };
        let status = json!({"state":state,"version":env!("CARGO_PKG_VERSION"),"plan_id":plan.and_then(|j|j.id.as_ref()),"step":plan.map(|j|j.control.step.load(SeqCst)).filter(|n|*n!=0),"last_outcome":self.last,"user_active":active()});
        result(&status.to_string(), false)
    }
}

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn success(id: &Value, value: Value) -> Value {
    let mut v = json!({"jsonrpc":"2.0","id":id});
    v["result"] = value;
    v
}

// Each response holds a share of its line. The last share publishes a
// complete batch, even when one entry finishes on the desktop thread.
struct Line {
    batch: bool,
    values: Mutex<Vec<(usize, Value)>>,
    out: SyncSender<Value>,
}
impl Drop for Line {
    fn drop(&mut self) {
        let mut values = lock(&self.values);
        if values.is_empty() {
            return;
        }
        values.sort_by_key(|(index, _)| *index);
        let reply = if self.batch {
            Value::Array(values.drain(..).map(|(_, v)| v).collect())
        } else if let Some((_, v)) = values.pop() {
            v
        } else {
            return;
        };
        let _ = self.out.send(reply);
    }
}
struct Reply(Arc<Line>, usize);
impl Reply {
    fn send(&self, v: Value) {
        lock(&self.0.values).push((self.1, v))
    }
}
enum Work {
    Initialize,
    Call(Arc<Job>, Reply),
}
struct Reader {
    initialized: bool,
    ready: bool,
    state: Arc<Mutex<State>>,
    tx: SyncSender<Work>,
    data: Data,
    active: fn() -> bool,
}
fn request_id(id: &Value) -> bool {
    id.is_string() || id.is_i64() || id.is_u64()
}
impl Reader {
    fn message(&mut self, v: Value, reply: Reply) {
        let id = &v["id"];
        let Some(method) = v["method"]
            .as_str()
            .filter(|_| v["jsonrpc"] == "2.0" && (v.get("id").is_none() || request_id(id)))
        else {
            reply.send(error(&Value::Null, -32600, "Invalid Request"));
            return;
        };
        let empty = json!({});
        let params = v.get("params").unwrap_or(&empty);
        if v.get("id").is_none() {
            match method {
                "notifications/initialized" if self.initialized && params.is_object() => {
                    self.ready = true
                }
                "notifications/cancelled" => {
                    if let Some(job) = &lock(&self.state).current
                        && params["requestId"] == job.rpc
                    {
                        job.control.cancel.store(true, SeqCst)
                    }
                }
                _ => {}
            }
            return;
        }
        let bad = || error(id, -32602, "Invalid params");
        let response = match method {
            "initialize" => {
                let Some(version) = params["protocolVersion"].as_str() else {
                    return reply.send(bad());
                };
                if self.initialized
                    || !params["capabilities"].is_object()
                    || !params["clientInfo"]["name"].is_string()
                    || !params["clientInfo"]["version"].is_string()
                {
                    return reply.send(bad());
                }
                self.initialized = true;
                let _ = self.tx.send(Work::Initialize);
                let version = if VERSIONS.contains(&version) {
                    version
                } else {
                    VERSIONS[0]
                };
                success(
                    id,
                    json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"deskleash","version":env!("CARGO_PKG_VERSION")},"instructions":schema::INSTRUCTIONS}),
                )
            }
            "ping" | "tools/list" | "tools/call" if !params.is_object() => bad(),
            "ping" => success(id, json!({})),
            "tools/list" | "tools/call" if !self.ready => {
                error(id, -32002, "Server not initialized")
            }
            "tools/list" if params.get("cursor").is_some_and(|c| !c.is_string()) => bad(),
            "tools/list" => success(id, schema::list()),
            "tools/call" => {
                let Some(name) = params["name"].as_str() else {
                    return reply.send(bad());
                };
                let args = params.get("arguments").unwrap_or(&empty);
                if !args.is_object() {
                    return reply.send(bad());
                }
                return self.call(name, args, id, reply);
            }
            _ => error(id, -32601, "Method not found"),
        };
        reply.send(response)
    }
    fn call(&self, name: &str, args: &Value, rpc: &Value, reply: Reply) {
        let fail = |s: &str| reply.send(success(rpc, failure(s)));
        let id = match name {
            "status" => {
                if args != &json!({}) {
                    return fail("status takes no arguments");
                }
                return reply.send(success(
                    rpc,
                    lock(&self.state).status(&self.data, self.active),
                ));
            }
            "look" => None,
            "run_plan" => {
                let Some(id) = args["id"].as_str().filter(|id| history::valid(id)) else {
                    return fail("id must be 1-64 characters [A-Za-z0-9._-]");
                };
                if !args["plan"].is_object() || args.as_object().is_none_or(|m| m.len() != 2) {
                    return fail("expected id and plan object");
                }
                Some(id.to_owned())
            }
            _ => return reply.send(error(rpc, -32602, "Unknown tool")),
        };
        let mut state = lock(&self.state);
        if let Some(current) = &state.current {
            return fail(if id.is_some() && current.id == id {
                if &current.args == args {
                    "plan is running"
                } else {
                    history::DIFFERENT
                }
            } else {
                "busy"
            });
        }
        let job = Arc::new(Job {
            rpc: rpc.clone(),
            args: args.clone(),
            id,
            control: Arc::default(),
        });
        state.current = Some(job.clone());
        if let Err(e) = self.tx.send(Work::Call(job, reply)) {
            state.current = None;
            if let Work::Call(_, reply) = e.0 {
                reply.send(success(rpc, failure("worker unavailable")))
            }
        }
    }
    fn read(&mut self, mut input: impl BufRead, out: SyncSender<Value>) -> io::Result<()> {
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            let n =
                std::io::Read::take(&mut input, MAX as u64 + 1).read_until(b'\n', &mut bytes)?;
            if n == 0 {
                return Ok(());
            }
            // Blank lines carry no message, so they deserve no error reply.
            if bytes.trim_ascii().is_empty() && bytes.last() == Some(&b'\n') {
                continue;
            }
            let overflow = n > MAX && bytes.last() != Some(&b'\n');
            if overflow {
                input.skip_until(b'\n')?;
            }
            let parsed: Option<Value> = if overflow {
                None
            } else {
                decode::parse(&bytes)
            };
            // Keep a small request from amplifying into thousands of schemas.
            if matches!(&parsed,Some(Value::Array(a)) if a.iter().filter(|v|v.get("id").is_some()||v["method"].as_str().is_none()).count()>64)
            {
                let _ = out.send(error(&Value::Null, -32600, "Batch exceeds 64 requests"));
                continue;
            }
            let batch = matches!(&parsed,Some(Value::Array(a)) if !a.is_empty());
            let line = Arc::new(Line {
                batch,
                values: Mutex::default(),
                out: out.clone(),
            });
            match parsed {
                None => Reply(line, 0).send(error(
                    &Value::Null,
                    -32700,
                    "Parse error or line exceeds 1 MiB",
                )),
                Some(Value::Array(items)) if batch => {
                    for (i, item) in items.into_iter().enumerate() {
                        self.message(item, Reply(line.clone(), i))
                    }
                }
                Some(item) => self.message(item, Reply(line, 0)),
            }
        }
    }
}
fn work<B: Backend>(
    rx: mpsc::Receiver<Work>,
    state: Arc<Mutex<State>>,
    data: Data,
    make: fn() -> B,
) {
    let mut worker = Worker {
        backend: make(),
        panel: None,
        data,
        history: Default::default(),
        last: None,
    };
    loop {
        let (job, reply) = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Work::Call(job, reply)) => (job, reply),
            Ok(Work::Initialize) => {
                worker.panel = B::panel(&worker.data);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(_) => {
                if catch_unwind(AssertUnwindSafe(|| worker.backend.warm())).is_err() {
                    worker.backend = make()
                }
                continue;
            }
        };
        let answer = match catch_unwind(AssertUnwindSafe(|| worker.execute(&job))) {
            Ok(Ok(answer)) => answer,
            Ok(Err(why)) => failure(&why),
            Err(_) => {
                worker.backend = make();
                failure("worker panicked; result unknown, look before doing anything else")
            }
        };
        if let Some(panel) = &mut worker.panel {
            panel.reap_failed()
        }
        {
            let mut state = lock(&state);
            state.current = None;
            if job.id.is_some() {
                if let Some(outcome) = worker.last.take() {
                    state.last = Some(outcome)
                } else if answer["isError"] == true {
                    state.last = Some("error")
                }
            }
        }
        reply.send(success(&job.rpc, answer));
    }
}
pub(super) fn serve<B: Backend>(
    input: impl BufRead,
    mut output: impl Write + Send,
    data: Data,
    make: fn() -> B,
    active: fn() -> bool,
) -> Check<()> {
    let state = Arc::new(Mutex::new(State {
        current: None,
        last: history::History::latest(&data),
    }));
    let (tx, rx) = mpsc::sync_channel(2);
    let (out, responses) = mpsc::sync_channel::<Value>(8);
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || -> Check<()> {
            for reply in responses {
                writeln!(output, "{reply}")
                    .and_then(|_| output.flush())
                    .map_err(|_| "stdio output failed")?;
            }
            Ok(())
        });
        let shared = state.clone();
        let path = data.clone();
        let worker = scope.spawn(move || work(rx, shared, path, make));
        let mut reader = Reader {
            initialized: false,
            ready: false,
            state: state.clone(),
            tx,
            data,
            active,
        };
        let read = reader.read(input, out);
        if let Some(job) = &lock(&state).current {
            job.control.cancel.store(true, SeqCst)
        }
        drop(reader);
        worker.join().map_err(|_| "worker failed")?;
        writer.join().map_err(|_| "writer failed")??;
        read.map_err(|_| "stdio input failed")
    })
}
