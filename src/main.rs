use deskleash::{input, mcp, model::Limits, plan, render, win};
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
    thread,
    time::Duration,
};

const USAGE: &str = "Usage:
  deskleash mcp|pause|resume
  deskleash run PLAN.json|- [--json] [--delay SECONDS] [--shots DIR]
  deskleash open --app PROCESS.exe [--start-name TEXT] [--timeout MS] [--json]
  deskleash screenshot --app PROCESS.exe --out FILE.png [--area window|screen] [--monitor INDEX] [--max-side N] [--json] [--delay SECONDS]
  deskleash window [--json] [--delay SECONDS]
  deskleash tree [--json] [--delay SECONDS] [--max-depth N] [--max-nodes N]
  deskleash move --app PROCESS.exe TARGET
  deskleash click --app PROCESS.exe TARGET [--button left|right|middle] [--count 1|2]
  deskleash type TEXT --app PROCESS.exe [--method auto|keys|set]
  deskleash key CHORD --app PROCESS.exe
  deskleash scroll --amount N --app PROCESS.exe [TARGET]

TARGET is --at X,Y or --name TEXT and/or --id ID with optional --role ROLE.
All input commands accept --json and --delay SECONDS. Scroll accepts -50..50 except 0.

Delay 0-60 seconds (default 0), depth 1-50 (default 30), nodes 1-5000 (default 500).";

#[derive(Debug)]
struct Args {
    json: bool,
    delay: u64,
    limits: Option<Limits>,
}

fn parse(args: &[String]) -> Result<Option<Args>, String> {
    let Some(command) = args.first() else {
        return Ok(None);
    };
    let mut limits = match command.as_str() {
        "--help" if args.len() == 1 => return Ok(None),
        "window" => None,
        "tree" => Some(Limits::default()),
        _ => return Err(format!("invalid command {command:?}")),
    };
    let mut json = false;
    let mut delay = 0;
    let mut seen = Vec::new();
    let mut iter = args[1..].iter();
    while let Some(flag) = iter.next() {
        if seen.contains(&flag) {
            return Err(format!("duplicate option {flag}"));
        }
        seen.push(flag);
        let (min, max) = match flag.as_str() {
            "--json" => {
                json = true;
                continue;
            }
            "--delay" => (0, 60),
            "--max-depth" if limits.is_some() => (1, 50),
            "--max-nodes" if limits.is_some() => (1, 5000),
            _ => return Err(format!("unknown option {flag:?} for {command}")),
        };
        let raw = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        let value = raw
            .parse::<usize>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("{flag} requires an integer from {min} to {max}"))?;
        if flag == "--delay" {
            delay = value as u64;
        } else if let Some(tree) = &mut limits {
            if flag == "--max-depth" {
                tree.max_depth = value;
            } else {
                tree.max_nodes = value;
            }
        }
    }
    Ok(Some(Args {
        json,
        delay,
        limits,
    }))
}

fn run(args: Args) -> Result<String, String> {
    win::initialize().map_err(|e| e.to_string())?;
    thread::sleep(Duration::from_secs(args.delay));
    let capture = win::capture(args.limits).map_err(|e| e.to_string())?;
    if args.json {
        serde_json::to_string(&capture).map_err(|e| format!("serialize JSON: {e}"))
    } else {
        Ok(render::text(&capture))
    }
}

fn main() -> ExitCode {
    let raw: Vec<_> = env::args_os().skip(1).collect();
    if raw.len() == 1
        && let Some(cmd @ ("mcp" | "pause" | "resume")) = raw[0].to_str()
    {
        return match mcp::command(cmd) {
            Ok(()) => ExitCode::SUCCESS,
            Err(reason) => {
                eprintln!("{reason}");
                ExitCode::FAILURE
            }
        };
    }
    if raw.first().is_some_and(|s| s == "run") {
        return run_file(&raw[1..]);
    }
    if matches!(
        raw.first().and_then(|s| s.to_str()),
        Some("open" | "screenshot" | "move" | "click" | "type" | "key" | "scroll")
    ) {
        // Lossy conversion could silently type different text or select another control.
        let Ok(args) = raw
            .into_iter()
            .map(|s| s.into_string())
            .collect::<Result<Vec<_>, _>>()
        else {
            eprintln!("invalid Unicode in input arguments");
            return ExitCode::from(2);
        };
        if matches!(args[0].as_str(), "open" | "screenshot") {
            return match plan::command(&args) {
                Ok((plan, json, delay)) => run_steps(plan, json, delay),
                Err(e) => {
                    eprintln!("{e}\n{USAGE}");
                    ExitCode::from(2)
                }
            };
        }
        return run_input(&args);
    }
    let args: Vec<_> = raw
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let output = match parse(&args) {
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
        Ok(None) => Ok(USAGE.to_string()),
        Ok(Some(args)) => run(args),
    };
    match output.and_then(|s| {
        writeln!(io::stdout().lock(), "{s}").map_err(|e| format!("write stdout: {e}"))
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

type RunArgs<'a> = (&'a std::ffi::OsStr, bool, u64, Option<&'a std::path::Path>);
fn plan_args(args: &[std::ffi::OsString]) -> Result<RunArgs<'_>, &'static str> {
    let (path, flags) = args.split_first().ok_or("missing plan path")?;
    if path.is_empty() || path.to_string_lossy().starts_with("--") {
        return Err("missing plan path");
    }
    let mut json = false;
    let mut delay = None;
    let mut shots = None;
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        match flag.to_str() {
            Some("--shots") if shots.is_none() => {
                shots = Some(std::path::Path::new(
                    flags
                        .next()
                        .filter(|f| !f.is_empty() && !f.to_string_lossy().starts_with("--"))
                        .ok_or("missing shots directory")?,
                ))
            }
            Some("--json") if !json => json = true,
            Some("--delay") if delay.is_none() => {
                delay = Some(
                    flags
                        .next()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.parse().ok())
                        .filter(|n| *n <= 60)
                        .ok_or("delay must be 0 to 60 seconds")?,
                )
            }
            _ => return Err("unknown or duplicate run option"),
        }
    }
    Ok((path, json, delay.unwrap_or(0), shots))
}

fn run_file(args: &[std::ffi::OsString]) -> ExitCode {
    let (path, json, delay, shots) = match plan_args(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let parsed = if path == "-" {
        plan::read_with_shots(io::stdin().lock(), shots)
    } else {
        std::fs::File::open(path)
            .map_err(|_| String::from("cannot open plan"))
            .and_then(|file| plan::read_with_shots(file, shots))
    };
    let plan = match parsed {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    run_steps(plan, json, delay)
}
fn run_steps(plan: plan::Plan, json: bool, delay: u64) -> ExitCode {
    let report = win::run_plan(&plan, delay);
    if report
        .render(json)
        .and_then(|s| writeln!(io::stdout().lock(), "{s}").map_err(|_| "write failed"))
        .is_err()
    {
        eprintln!("cannot write plan report, input may already have been sent");
        return ExitCode::FAILURE;
    }
    if report.status == "done" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_input(args: &[String]) -> ExitCode {
    let request = match input::parse(args) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("{message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    thread::sleep(Duration::from_secs(request.delay));
    let report = win::perform(&request);
    let output = report.render(request.json).and_then(|line| {
        writeln!(io::stdout().lock(), "{line}")
            .map_err(|_| "could not write input report".to_string())
    });
    if let Err(message) = output {
        eprintln!("{message}, input may already have been sent");
        return ExitCode::FAILURE;
    }
    if report.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cli(line: &str) -> Result<Option<Args>, String> {
        parse(
            &line
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
    }
    #[test]
    fn run_arguments() {
        for line in [
            "-",
            "a.json --delay 0 --json",
            "a --json --delay 60",
            "a --shots output --json",
        ] {
            let args = line
                .split_whitespace()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>();
            assert!(plan_args(&args).is_ok());
        }
        for line in [
            "",
            "--json",
            "a b",
            "a --delay",
            "a --delay -1",
            "a --delay 61",
            "a --shots",
            "a --shots out --shots out",
            "a --json --json",
            "a --delay 0 --delay 1",
        ] {
            let args = line
                .split_whitespace()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>();
            assert!(plan_args(&args).is_err());
        }
    }
    #[test]
    fn defaults_and_endpoints() {
        for s in ["", "--help"] {
            assert!(cli(s).unwrap().is_none());
        }
        let args = cli("tree").unwrap().unwrap();
        let l = args.limits.unwrap();
        assert_eq!((args.delay, l.max_depth, l.max_nodes), (0, 30, 500));
        let args = cli("tree --max-depth 50 --json --delay 60 --max-nodes 5000")
            .unwrap()
            .unwrap();
        let l = args.limits.unwrap();
        assert!(args.json);
        assert_eq!((args.delay, l.max_depth, l.max_nodes), (60, 50, 5000));
        assert!(cli("tree --delay 0 --max-nodes 1 --max-depth 1").is_ok());
        assert!(cli("window --json").unwrap().unwrap().limits.is_none());
    }
    #[test]
    fn bad_usage() {
        for s in [
            "other",
            "window --max-depth 1",
            "window --max-nodes 2",
            "window --delay -1",
            "window --delay 61",
            "tree --delay",
            "tree --delay --json",
            "tree --max-depth 0",
            "tree --max-depth 51",
            "tree --max-nodes 0",
            "tree --max-nodes 5001",
            "tree --max-nodes bad",
            "tree --max-depth",
            "tree --unknown",
            "tree --json --json",
            "window --delay 0 --delay 1",
            "tree --max-depth 1 --max-depth 2",
            "tree --max-nodes 1 --max-nodes 2",
        ] {
            assert!(cli(s).is_err(), "{s}");
        }
    }
}
