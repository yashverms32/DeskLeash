use super::*;

fn plan() -> Plan {
    crate::plan::read(&br#"{"app":"x.exe","steps":[{"do":"key","chord":"ctrl+s"}]}"#[..]).unwrap()
}
fn fake() -> (Arc<Link>, mpsc::Receiver<Update>) {
    Link::channel(Arc::default())
}
#[test]
fn handshake_and_correlated_acknowledgements() {
    let (link, rx) = fake();
    let state = link.state.clone();
    assert!(state.receive(Reply::Ready { version: 0 }).is_err());
    assert!(state.receive(Reply::Shown { seq: 1 }).is_err());
    let panel = thread::spawn(move || {
        assert_eq!(rx.recv().unwrap(), Update::Hello { version: VERSION });
        state.receive(Reply::Ready { version: VERSION }).unwrap();
        let Update::Show {
            seq,
            steps,
            after,
            waiting,
        } = rx.recv().unwrap()
        else {
            panic!()
        };
        assert!(waiting);
        assert_eq!(after, "Then return to your window");
        assert_eq!(steps, ["Press Ctrl+S"]);
        state.receive(Reply::Shown { seq }).unwrap();
        let Update::Aim { seq, x, y, .. } = rx.recv().unwrap() else {
            panic!()
        };
        assert_eq!((x, y), (-300, 4));
        state.receive(Reply::Aimed { seq }).unwrap();
    });
    link.send(Update::Hello { version: VERSION });
    link.show(&plan(), true, Duration::from_secs(1), || Ok(()))
        .unwrap();
    link.aim(Point { x: -300, y: 4 }, Label::Clicking, || Ok(()))
        .unwrap();
    panel.join().unwrap();
}
#[test]
fn stale_ack_and_missing_ready_time_out() {
    for ready in [true, false] {
        let (link, _rx) = fake();
        if ready {
            link.state
                .receive(Reply::Ready { version: VERSION })
                .unwrap();
            link.state.receive(Reply::Shown { seq: 77 }).unwrap();
            link.state.receive(Reply::Shown { seq: 1 }).unwrap();
        }
        assert_eq!(
            link.show(&plan(), false, Duration::from_millis(20), || Ok(())),
            Err(if ready { SHOW } else { START })
        );
    }
}
#[test]
fn aim_timeout_and_esc_during_stall() {
    for stop in [true, false] {
        let (link, _rx) = fake();
        let start = Instant::now();
        let result = link.aim(Point { x: 0, y: 0 }, Label::Clicking, || {
            if stop && start.elapsed() >= Duration::from_millis(10) {
                Err(crate::plan::events::ESC)
            } else {
                Ok(())
            }
        });
        if stop {
            assert_eq!(result, Err(crate::plan::events::ESC));
            assert!(start.elapsed() < Duration::from_millis(150))
        } else {
            assert_eq!(result, Err(AIM));
            assert!(start.elapsed() >= Duration::from_millis(200))
        }
    }
}
#[test]
fn crash_mid_plan_restarts_but_quit_is_permanent() {
    for quit in [false, true] {
        let (link, _rx) = fake();
        let mut supervisor = Supervisor {
            current: Some(Connection {
                link: link.clone(),
                first: false,
                _job: None,
            }),
            quit: link.state.quit.clone(),
            launch: |_| Err("restart attempted"),
        };
        let control = Control::default();
        assert!(control.panel.set(link.clone()).is_ok());
        assert!(control.check().is_ok());
        if quit {
            link.state.receive(Reply::Quit {}).unwrap()
        }
        link.state.dead.store(true, SeqCst);
        assert_eq!(control.check(), Err(if quit { CLOSED } else { LOST }));
        assert_eq!(
            supervisor.open(
                &Control::default(),
                &plan(),
                &Data::at("target".into()),
                false
            ),
            Err(if quit { CLOSED } else { "restart attempted" })
        );
    }
}
#[test]
fn shown_precedes_journaling_and_replays_never_show() {
    use crate::mcp::{
        lock,
        tests::{SERIAL, Temp, job, worker},
    };
    let _serial = lock(&SERIAL);
    for crash in [false, true] {
        let temp = Temp::new();
        let mut worker = worker(&temp.0);
        let (link, rx) = fake();
        let state = link.state.clone();
        worker.panel = Some(Supervisor {
            current: Some(Connection {
                link,
                first: false,
                _job: None,
            }),
            quit: state.quit.clone(),
            launch: |_| Err(START),
        });
        let file = temp.0.dir.join("plans.json");
        let app = if crash { "slow.exe" } else { "x.exe" };
        let request = job(app);
        let control = request.control.clone();
        state.receive(Reply::Ready { version: VERSION }).unwrap();
        let child = thread::spawn(move || {
            let report = worker.execute(&request).unwrap();
            assert!(
                worker
                    .execute(&job(app))
                    .unwrap()
                    .to_string()
                    .contains("stored result")
            );
            report
        });
        let Update::Show { seq, .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!()
        };
        assert!(!file.exists());
        state.receive(Reply::Shown { seq }).unwrap();
        if crash {
            let until = Instant::now() + Duration::from_secs(2);
            while control.step.load(SeqCst) == 0 {
                assert!(Instant::now() < until);
                thread::sleep(Duration::from_millis(1));
            }
            state.dead.store(true, SeqCst);
        }
        let report = child.join().unwrap().to_string();
        assert_eq!(report.contains(LOST), crash);
        assert_eq!(
            rx.try_recv().unwrap(),
            Update::Activity {
                foreground: true,
                waiting: true,
                keyboard: true
            }
        );
        let Update::Finished { outcome, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            outcome,
            if crash {
                Outcome::Stopped
            } else {
                Outcome::Done
            }
        );
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn typing_moves_the_pointer_once_without_waiting() {
    let (link, rx) = fake();
    let start = Instant::now();
    for _ in 0..200 {
        link.follow(Point { x: 5, y: 6 })
    }
    assert!(start.elapsed() < Duration::from_millis(100));
    assert!(matches!(rx.try_recv(), Ok(Update::Aim { x: 5, y: 6, .. })));
    assert!(rx.try_recv().is_err());
    assert!(link.check().is_ok());
}
#[test]
fn unshown_plan_does_not_finish_the_previous_one() {
    let (link, rx) = fake();
    link.state
        .receive(Reply::Ready { version: VERSION })
        .unwrap();
    link.state.shown.store(7, SeqCst);
    let control = Control::default();
    assert!(control.panel.set(link.clone()).is_ok());
    let card = Display::new(&control);
    let refused = link.show(&plan(), false, Duration::from_secs(1), || Err("cancelled"));
    assert_eq!(refused, Err("cancelled"));
    drop(card);
    assert!(rx.try_recv().is_err());
}

fn question(rx: &mpsc::Receiver<Update>) -> u64 {
    let Update::Ask { seq, steps, .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!()
    };
    assert_eq!(steps, [1]);
    seq
}
#[test]
fn only_a_current_answer_counts_and_silence_is_no() {
    let risks = [(1, Risk::Terminal), (1, Risk::press("send"))];
    for allow in [true, false] {
        let (link, rx) = fake();
        let state = link.state.clone();
        state.receive(Reply::Ready { version: VERSION }).unwrap();
        state
            .receive(Reply::Answer {
                seq: 1,
                allow: true,
            })
            .unwrap();
        let panel = thread::spawn(move || {
            let seq = question(&rx);
            state
                .receive(Reply::Answer {
                    seq: seq + 1,
                    allow: !allow,
                })
                .unwrap();
            state.receive(Reply::Answer { seq, allow }).unwrap();
            state.receive(Reply::Answer { seq, allow: !allow }).unwrap();
        });
        let result = link.ask_within(&risks, Duration::from_secs(2), || Ok(()));
        assert_eq!(result, if allow { Ok(()) } else { Err(risk::DENIED) });
        panel.join().unwrap();
    }
    let (link, _rx) = fake();
    assert_eq!(
        link.ask_within(&risks, Duration::from_millis(30), || Ok(())),
        Err(risk::SILENT)
    );
    assert!(link.check().is_ok());
    assert_eq!(link.ask(&risks, || Err("cancelled")), Err("cancelled"));
}
#[test]
fn signing_in_waits_for_continue() {
    for (answer, want) in [
        (Some(true), Ok(())),
        (Some(false), Err(risk::DECLINED)),
        (None, Err(risk::UNSIGNED)),
    ] {
        let (link, rx) = fake();
        let state = link.state.clone();
        state.receive(Reply::Ready { version: VERSION }).unwrap();
        let panel = thread::spawn(move || {
            let Update::Ask {
                seq,
                question,
                steps,
                sign_in,
            } = rx.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!()
            };
            assert!(sign_in && steps == [2] && question.contains("sign in to github.com,"));
            if let Some(allow) = answer {
                state.receive(Reply::Answer { seq, allow }).unwrap()
            }
            rx
        });
        let limit = Duration::from_millis(if answer.is_some() { 2000 } else { 100 });
        assert_eq!(link.sign_in_within(2, "github.com", limit, || Ok(())), want);
        drop(panel.join().unwrap());
    }
}
#[test]
fn risky_plans_ask_before_the_journal() {
    use crate::mcp::{
        lock,
        tests::{SERIAL, Temp, job, worker},
    };
    let _serial = lock(&SERIAL);
    // Without a panel there is nobody to ask.
    let temp = Temp::new();
    let why = worker(&temp.0).execute(&job("cmd.exe")).unwrap_err();
    assert_eq!(why, risk::UNAVAILABLE);
    for allow in [false, true] {
        let temp = Temp::new();
        let mut worker = worker(&temp.0);
        let (link, rx) = fake();
        let state = link.state.clone();
        worker.panel = Some(Supervisor {
            current: Some(Connection {
                link,
                first: false,
                _job: None,
            }),
            quit: state.quit.clone(),
            launch: |_| Err(START),
        });
        state.receive(Reply::Ready { version: VERSION }).unwrap();
        let request = job("cmd.exe");
        let control = request.control.clone();
        let child = thread::spawn(move || worker.execute(&request));
        let Update::Show { seq, .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!()
        };
        state.receive(Reply::Shown { seq }).unwrap();
        let seq = question(&rx);
        let file = temp.0.dir.join("plans.json");
        assert!(!file.exists());
        state.receive(Reply::Answer { seq, allow }).unwrap();
        let result = child.join().unwrap();
        assert_eq!(result.is_ok(), allow);
        assert_eq!(file.exists(), allow);
        assert_eq!(control.allowed().is_empty(), !allow);
        if !allow {
            assert_eq!(result.unwrap_err(), risk::DENIED)
        }
    }
}

#[test]
fn bounded_queue_fails_closed() {
    let (link, _rx) = fake();
    for _ in 0..100 {
        link.send(Update::Pointer {
            label: Label::Looking,
        })
    }
    assert_eq!(link.check(), Err(LOST))
}
