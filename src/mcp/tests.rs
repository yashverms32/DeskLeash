use super::*;
use crate::data::PAUSED;
use std::{
    fs,
    io::{BufReader, Read},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
pub(super) static SERIAL: Mutex<()> = Mutex::new(());
static NEXT: AtomicUsize = AtomicUsize::new(0);
pub(super) struct Temp(pub(super) Data);
impl Temp {
    pub(super) fn new() -> Self {
        let dir = std::path::PathBuf::from(format!(
            "target/test-mcp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, SeqCst)
        ));
        fs::create_dir(&dir).unwrap();
        Self(Data::at(dir))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0.dir).unwrap()
    }
}
#[derive(Default)]
pub(super) struct Fake {
    now: u64,
    runs: usize,
    held: bool,
}
impl Backend for Fake {
    type Ready = ();
    fn prepare(&mut self, _: &Plan, _: &Data, _: Arc<Control>) -> Check<()> {
        Ok(())
    }
    fn first(_: &mut (), p: &Plan) -> Check<bool> {
        Ok(plan::side::classify(&p.steps[0], false)?.front(false))
    }
    fn idle(&self) -> Check<Option<u32>> {
        Ok((!self.held).then_some(self.now as u32))
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn sleep(&mut self, ms: u64) {
        self.now += ms
    }
    fn look(&mut self, l: Look, _: &Settings) -> Check<Value> {
        if l.app.as_deref() == Some("panic.exe") {
            panic!("fixture panic")
        }
        Ok(result("private-title", false))
    }
    fn run(&mut self, p: &Plan, d: &Data, c: Arc<Control>, _: ()) -> Check<plan::Report> {
        self.runs += 1;
        let bytes = fs::read_to_string(d.dir.join("plans.json")).unwrap();
        assert!(bytes.contains("started"));
        c.step.store(1, SeqCst);
        if p.apps[0] == "slow.exe" {
            let start = Instant::now();
            while c.check().is_ok() {
                assert!(start.elapsed().as_secs() < 5);
                thread::sleep(Duration::from_millis(1))
            }
            if c.panel.get().is_some() {
                c.check()?
            }
            return Err("cancelled mid-plan");
        }
        Ok(plan::Report::new(p))
    }
}
pub(super) fn worker(d: &Data) -> Worker<Fake> {
    Worker {
        data: d.clone(),
        backend: Fake::default(),
        panel: None,
        history: Default::default(),
        last: None,
    }
}
pub(super) fn job(app: &str) -> Job {
    Job {
        rpc: json!(1),
        args: json!({"id":"once","plan":{"app":app,"steps":[{"do":"type","text":"super-private"}]}}),
        id: Some("once".into()),
        control: Arc::default(),
    }
}
fn init(version: &str) -> Value {
    json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":version,"capabilities":{},"clientInfo":{"name":"fake","version":"1"}}})
}
fn ready() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
}
fn call(id: u32, name: &str, args: Value) -> Value {
    json!({"id":id,"jsonrpc":"2.0","method":"tools/call","params":{"name":name,"arguments":args}})
}
fn stream(input: &[u8]) -> Vec<Value> {
    let d = Temp::new();
    let mut output = vec![];
    transport::serve(input, &mut output, d.0.clone(), Fake::default, || false).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
#[test]
fn versions_batch_order_notifications_and_errors() {
    for version in ["2025-06-18", "2025-03-26", "2024-11-05", "future"] {
        let batch = json!([{"jsonrpc":"2.0","method":"ping","id":0},ready(),{"jsonrpc":"2.0","method":"unknown","id":"a"},call(2,"status",json!({})),{"jsonrpc":"2.0","method":"ping","id":3,"params":1}]);
        let early = call(1, "status", json!({}));
        let data = format!(
            "{early}\n{}\n{early}\n{batch}\n{}\n[]\n42\n",
            init(version),
            json!({"method":"unknown","jsonrpc":"2.0"})
        );
        let rows = stream(data.as_bytes());
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0]["error"]["code"], -32002);
        assert_eq!(
            rows[1]["result"]["protocolVersion"],
            if version == "future" {
                "2025-06-18"
            } else {
                version
            }
        );
        assert_eq!(rows[2]["error"]["code"], -32002);
        assert_eq!(rows[3][0]["result"], json!({}));
        assert_eq!(rows[3][1]["error"]["code"], -32601);
        assert_eq!(rows[3][2]["result"]["isError"], false);
        assert_eq!(rows[3][3]["error"]["code"], -32602);
        assert_eq!(rows[4]["error"]["code"], -32600);
        assert_eq!(rows[5]["error"]["code"], -32600);
    }
}
#[test]
fn garbage_and_oversize_recover_at_next_line() {
    let mut raw = b"!\n\xff\n".to_vec();
    raw.extend(vec![b'a'; 2 * 1024 * 1024]);
    raw.extend(b"\n{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":4}");
    let rows = stream(&raw);
    assert_eq!(rows.len(), 4);
    for r in &rows[..3] {
        assert_eq!(r["error"]["code"], -32700)
    }
    assert_eq!(rows[3]["id"], 4);
    assert!(stream(b"").is_empty());
    assert!(decode::parse(br#"{"steps":[{"do":"type","text":"one","text":"two"}]}"#).is_none());
    assert!(decode::parse(&[b'['; 1024]).is_none());
}
#[test]
fn schemas_example_selectors_and_ids() {
    let tools: Value = serde_json::from_str(&schema::list().to_string()).unwrap();
    for tool in tools["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false)
    }
    let description = tools["tools"][2]["description"].as_str().unwrap();
    let example: Value =
        serde_json::from_str(description.split_once("Example\n").unwrap().1).unwrap();
    plan::read(example["plan"].to_string().as_bytes()).unwrap();
    for id in ["", "a b", "x/2", "??", &"a".repeat(65)] {
        assert!(!history::valid(id))
    }
    assert!(history::valid("a_0.-"));
    assert!(history::valid(&"b".repeat(64)));
    for bad in [
        json!({"what":"all"}),
        json!({"under":{}}),
        json!({"list":true,"app":"x.exe"}),
        json!({"monitor":1}),
        json!({"area":"screen","allow_unchecked":true}),
        json!({"max_items":5001}),
        json!({"depth":0}),
        json!({"under":{"name":null}}),
        json!({"window":"9"}),
    ] {
        assert!(Look::parse(bad).is_err())
    }
    assert!(
        Look::parse(
            json!({"window":"0xff","under":{"role":"Edit"},"max_items":5000,"what":"both"})
        )
        .is_ok()
    );
}
#[test]
fn fake_clock_gates_user_activity_held_keys_and_timeout() {
    let d = Temp::new();
    let mut f = Fake::default();
    let c = Control::default();
    let mut s = Settings::default();
    assert_eq!(idle(&mut f, &s, &c, &d.0), Ok(2000));
    f.held = true;
    s.idle_wait_ms = 107;
    s.idle_ms = 0;
    assert_eq!(
        idle(&mut f, &s, &c, &d.0),
        Err("user is busy, nothing was sent")
    );
    assert_eq!(f.now, 2107);
    c.cancel.store(true, SeqCst);
    assert_eq!(idle(&mut f, &s, &c, &d.0), Err("cancelled"))
}
#[test]
fn missing_panel_before_journal_does_not_break_look() {
    let _serial = lock(&SERIAL);
    let d = Temp::new();
    let mut w = worker(&d.0);
    w.panel = Some(display::Supervisor::missing());
    assert!(
        w.execute(&job("x.exe"))
            .unwrap_err()
            .contains("cannot start deskleash-panel")
    );
    assert!(!d.0.dir.join("plans.json").exists());
    assert_eq!(w.backend.runs, 0);
    let look = Job {
        id: None,
        args: json!({}),
        ..job("x.exe")
    };
    assert!(w.execute(&look).is_ok());
}

#[test]
fn replay_crash_storage_failure_and_private_journal() {
    let _serial = lock(&SERIAL);
    assert_eq!(
        service::digest(b"abc").unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let d = Temp::new();
    let mut w = worker(&d.0);
    let j = job("x.exe");
    let first = w.execute(&j).unwrap();
    assert!(first.to_string().contains("idle_wait_ms=2000"));
    assert!(w.execute(&j).unwrap().to_string().contains("stored result"));
    assert_eq!(w.execute(&job("y.exe")).unwrap_err(), history::DIFFERENT);
    assert_eq!(w.backend.runs, 1);
    let mut restarted = worker(&d.0);
    assert!(
        restarted
            .execute(&j)
            .unwrap()
            .to_string()
            .contains("stored result")
    );
    assert_eq!(restarted.backend.runs, 0);
    let file = d.0.dir.join("plans.json");
    let raw = fs::read_to_string(&file).unwrap();
    for secret in ["super-private", "private-title", "x.exe", "steps", "text"] {
        assert!(!raw.contains(secret))
    }
    assert_eq!(
        serde_json::from_str::<Value>(&raw).unwrap()[0]
            .as_object()
            .unwrap()
            .len(),
        4
    );
    fs::write(&file, raw.replace("done", "started")).unwrap();
    assert!(
        restarted
            .execute(&j)
            .unwrap()
            .to_string()
            .contains("already started, result unknown")
    );
    fs::write(&file, "{").unwrap();
    assert!(restarted.execute(&j).is_err());
    fs::remove_file(&file).unwrap();
    fs::create_dir(d.0.dir.join(format!("plans.{}.tmp", std::process::id()))).unwrap();
    assert!(restarted.execute(&j).is_err());
    assert_eq!(restarted.backend.runs, 0)
}
#[test]
fn settings_pause_and_validation_fail_closed_before_any_action() {
    let _serial = lock(&SERIAL);
    let d = Temp::new();
    let mut w = worker(&d.0);
    let j = job("x.exe");
    let look = Job {
        id: None,
        args: json!({"app":"x.exe"}),
        ..job("x.exe")
    };
    d.0.pause().unwrap();
    assert_eq!(w.execute(&j).unwrap_err(), PAUSED);
    assert!(w.execute(&look).is_ok());
    d.0.resume().unwrap();
    fs::create_dir(d.0.dir.join("paused")).unwrap();
    assert_eq!(d.0.ready(), Err(PAUSED));
    fs::remove_dir(d.0.dir.join("paused")).unwrap();
    let path = d.0.dir.join("settings.json");
    fs::create_dir(&path).unwrap();
    assert!(w.execute(&look).is_err());
    fs::remove_dir(&path).unwrap();
    for raw in [
        "[1]",
        "{",
        r#"{"idle_ms":-1}"#,
        r#"{"blocked_apps":["*"]}"#,
        r#"{"ignored":false}"#,
        r#"{"blocked_apps":["X.EXE"]}"#,
    ] {
        fs::write(&path, raw).unwrap();
        for request in [&j, &look] {
            assert!(w.execute(request).is_err())
        }
    }
    let settings = d.0.settings().unwrap();
    for cmd in [
        "move --name Test",
        "click --at 1,2",
        "scroll --amount 1",
        "key ctrl+n",
        "type test",
    ] {
        let args = format!("{cmd} --app x.exe");
        let req = crate::input::parse(
            &args
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(settings.allow(&req.app).is_err(), "{cmd}");
    }
    for cmd in ["open --app x.exe", "screenshot --app x.exe --out test.png"] {
        let (plan, _, _) =
            plan::command(&cmd.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap();
        assert!(settings.apps(&plan.apps).is_err(), "{cmd}");
    }
    // Foreground window/tree and list entries use the resolved process basename.
    assert!(settings.allow("x.exe").is_err());
    assert!(settings.allow("other.exe").is_ok());
    assert!(
        settings
            .apps(&["other.exe".into(), "x.exe".into()])
            .is_err()
    );
    fs::remove_file(&path).unwrap();
    for bad in [
        json!({"do":"screenshot","file":"x.png"}),
        json!({"do":"screenshot","area":"screen","allow_unchecked":true}),
        json!({"do":"key","chord":"ctrl"}),
    ] {
        let mut p = job("x.exe");
        p.args["plan"]["steps"].as_array_mut().unwrap().push(bad);
        assert!(w.execute(&p).unwrap_err().contains("step 2"))
    }
    assert_eq!(w.backend.runs, 0);
}
#[test]
fn png_limits_and_base64() {
    for (s, expected) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64(s.as_bytes()), expected)
    }
    assert_eq!(base64(&[255, 239]), "/+8=");
    let steps = vec![json!({"do":"screenshot"}); 6];
    let p = plan::read(json!({"app":"x.exe","steps":steps}).to_string().as_bytes()).unwrap();
    let mut r = plan::Report::new(&p);
    for i in 0..6 {
        r.fake_image(i, vec![i as u8])
    }
    r.fake_image(1, vec![0; 8 * 1024 * 1024]);
    let output = report(&r, 42).unwrap();
    let parts = output["content"].as_array().unwrap();
    assert_eq!(parts.len(), 5);
    assert_eq!(parts[2]["data"], "Ag==");
    for n in [2, 6] {
        assert!(
            parts[0]["text"]
                .as_str()
                .unwrap()
                .contains(&format!("dropped screenshot step {n}"))
        )
    }
}

#[test]
fn result_picture_reserves_bytes_and_an_image_slot() {
    let steps = vec![json!({"do":"screenshot"}); 5];
    let p = plan::read_mcp(json!({"app":"x.exe","steps":steps}).to_string().as_bytes()).unwrap();
    let mut r = plan::Report::new(&p);
    r.picture = Some(plan::Picture {
        png: Some(vec![9]),
        png_bytes: 1,
        ..Default::default()
    });
    for i in 0..5 {
        r.fake_image(i, vec![i as u8]);
    }
    r.fake_image(1, vec![0; plan::shot::IMAGE_BYTES]);
    let output = report(&r, 0).unwrap();
    assert_eq!(output["isError"], false);
    let parts = output["content"].as_array().unwrap();
    assert_eq!(parts.len(), 5);
    assert_eq!(parts[4]["data"], "CQ==");
    let summary = parts[0]["text"].as_str().unwrap();
    for n in [2, 5] {
        assert!(summary.contains(&format!("dropped screenshot step {n}")));
    }
    assert!(summary.contains("picture mapping="));
}

// An in-memory duplex connection lets a test wait for a particular reply
// before sending cancellation or EOF without relying on thread scheduling.
struct Pipe(mpsc::Receiver<Vec<u8>>);
impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Ok(bytes) = self.0.recv() else {
            return Ok(0);
        };
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}
struct Sink(mpsc::Sender<Value>, Vec<u8>);
impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.1.extend(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0
            .send(serde_json::from_slice(&self.1).unwrap())
            .unwrap();
        self.1.clear();
        Ok(())
    }
}
#[test]
fn server_responsive_during_run_cancel_eof_and_panic_recovery() {
    let _serial = lock(&SERIAL);
    for cancel in [true, false] {
        let dir = Temp::new();
        let data = dir.0.clone();
        let (tx, input) = mpsc::channel();
        let (output, rx) = mpsc::channel();
        let server = thread::spawn(move || {
            transport::serve(
                BufReader::new(Pipe(input)),
                Sink(output, vec![]),
                data,
                Fake::default,
                || false,
            )
        });
        let send = |v: Value| tx.send(format!("{v}\n").into_bytes()).unwrap();
        let recv = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        send(init("2025-06-18"));
        recv();
        send(ready());
        send(call(1, "look", json!({"app":"panic.exe"})));
        assert!(recv().to_string().contains("worker panicked"));
        send(call(2, "look", json!({})));
        assert!(recv().to_string().contains("private-title"));
        send(call(3, "run_plan", job("slow.exe").args));
        let start = Instant::now();
        loop {
            send(call(4, "status", json!({})));
            let status = recv();
            assert_eq!(status["id"], 4, "{status}");
            let v: Value =
                serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(v["state"], "running");
            if v["step"] == 1 {
                break;
            }
            assert!(start.elapsed().as_secs() < 3);
            thread::sleep(Duration::from_millis(1))
        }
        send(json!({"jsonrpc":"2.0","id":5,"method":"ping"}));
        assert_eq!(recv()["id"], 5);
        send(call(6, "run_plan", job("slow.exe").args));
        assert!(recv().to_string().contains("is running"));
        send(call(7, "run_plan", job("other.exe").args));
        assert!(recv().to_string().contains("different plan"));
        send(call(8, "look", json!({})));
        assert!(recv().to_string().contains("busy"));
        if cancel {
            send(
                json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}),
            );
            assert!(recv().to_string().contains("cancelled mid-plan"))
        }
        drop(tx);
        if !cancel {
            assert!(recv().to_string().contains("cancelled mid-plan"))
        }
        server.join().unwrap().unwrap();
        assert!(rx.try_recv().is_err());
    }
}
#[test]
fn no_sensitive_diagnostics() {
    for source in [
        include_str!("mod.rs"),
        include_str!("transport.rs"),
        include_str!("history.rs"),
        include_str!("../win/service.rs"),
        include_str!("../win/plan/look.rs"),
    ] {
        for line in source
            .lines()
            .filter(|s| s.contains("print!") || s.contains("println!") || s.contains("dbg!"))
        {
            assert_eq!(
                line.trim(),
                r#"eprintln!("Type resume to enable desktop input.");"#
            )
        }
    }
}

#[test]
fn retention_and_image_expiry() {
    let d = Temp::new();
    let mut history = history::History::default();
    let hash = service::digest(b"plan").unwrap();
    let answer = json!({"content":[text("test report"),image(b"test image")],"isError":false});
    for i in 0..51 {
        let id = i.to_string();
        history.start(&d.0, &id, hash.clone()).unwrap();
        history.finish(&d.0, &id, "done", &answer).unwrap();
    }
    for i in [0, 1, 47, 48, 50] {
        let old = history
            .lookup(&d.0, &i.to_string(), &hash)
            .unwrap()
            .unwrap()
            .to_string();
        assert_eq!(old.contains("test report"), i >= 1);
        assert_eq!(old.contains("image/png"), i >= 48)
    }
}

#[test]
fn child_diagnostics_are_content_free() {
    // Run just this test in a second harness to capture OS stderr, including
    // the panic hook. The backend and directory remain synthetic throughout.
    const CHILD: &str = "DESKLEASH_DIAGNOSTIC_CHILD";
    if std::env::var_os(CHILD).is_some() {
        quiet_panics();
        let d = Temp::new();
        let mut worker = worker(&d.0);
        let look = Job {
            id: None,
            args: json!({}),
            ..job("x.exe")
        };
        assert!(
            worker
                .execute(&look)
                .unwrap()
                .to_string()
                .contains("private-title")
        );
        worker.execute(&job("x.exe")).unwrap();
        let log = fs::read_to_string(d.0.dir.join("plans.json")).unwrap();
        assert!(!log.contains("private-title") && !log.contains("super-private"));
        let _ = std::panic::catch_unwind(|| panic!("private-title super-private"));
        return;
    }
    let _serial = lock(&SERIAL);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "mcp::tests::child_diagnostics_are_content_free",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(child.status.success());
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    for bytes in [child.stderr, child.stdout] {
        let stream = String::from_utf8_lossy(&bytes);
        assert!(!stream.contains("private-title") && !stream.contains("super-private"));
    }
}

#[test]
fn tool_schemas_have_no_combined_rules_at_the_top_level() {
    // Claude's API rejects such tools, which would hide all of them.
    let tools = schema::list();
    for tool in tools["tools"].as_array().unwrap() {
        let schema = &tool["inputSchema"];
        assert_eq!(schema["type"], "object");
        for key in ["oneOf", "anyOf", "allOf", "not", "if", "then", "else"] {
            assert!(schema.get(key).is_none(), "{} {key}", tool["name"]);
        }
    }
}

#[test]
fn background_first_step_skips_the_service_gate() {
    let _serial = lock(&SERIAL);
    let d = Temp::new();
    let mut w = worker(&d.0);
    w.backend.held = true;
    let mut request = job("x.exe");
    request.args["plan"]["steps"] = json!([{"do":"wait","for":{"id":"a"}}]);
    assert!(
        w.execute(&request)
            .unwrap()
            .to_string()
            .contains("idle_wait_ms=0")
    );
    assert_eq!(w.backend.now, 0)
}
