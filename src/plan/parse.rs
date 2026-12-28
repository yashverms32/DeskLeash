use super::*;
use crate::input::{
    Button, Point,
    parse::{Options, chord, normalize},
};
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use std::{fmt, io::Read};

const MAX: u64 = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    after: After,
    #[serde(default, deserialize_with = "present")]
    app: Option<String>,
    #[serde(default, deserialize_with = "present")]
    apps: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    picture: Option<bool>,
    #[serde(deserialize_with = "steps")]
    steps: Vec<Raw>,
}

// Serde structs normally also accept positional arrays. Plan objects must
// use named fields, including inside untagged and internally tagged enums.
#[derive(Deserialize)]
struct Object<T>(
    #[serde(
        deserialize_with = "object",
        bound(deserialize = "T: Deserialize<'de>")
    )]
    T,
);
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    struct Map<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Map<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("JSON object")
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    d.deserialize_map(Map(std::marker::PhantomData))
}

fn optional_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    object(d).map(Some)
}

// Missing optional fields are fine, but explicit null is a type error.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Selector {
    #[serde(deserialize_with = "present")]
    name: Option<String>,
    #[serde(deserialize_with = "present")]
    role: Option<String>,
    #[serde(deserialize_with = "present")]
    id: Option<String>,
}

impl Selector {
    fn filter(self) -> Check<Filter> {
        let mut opts = Options::default();
        for (flag, value) in [
            ("--name", self.name),
            ("--role", self.role),
            ("--id", self.id),
        ] {
            if let Some(v) = value {
                opts.option("move", flag, &v)
                    .map_err(|_| "empty selector field")?;
            }
        }
        let f = opts.filter;
        if f.name.is_none() && f.role.is_none() && f.id.is_none() {
            return Err("selector needs name, role or id");
        }
        Ok(f)
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Location {
    Coordinates {
        at: [i32; 2],
        #[serde(default, deserialize_with = "optional_object")]
        over: Option<Selector>,
    },
    Control(Selector),
}

impl Location {
    fn resolve(self, over: &mut Option<Filter>) -> Check<input::Target> {
        let mut opts = Options::default();
        match self {
            Self::Coordinates {
                at: [x, y],
                over: selector,
            } => {
                opts.at = Some(Point { x, y });
                *over = selector.map(Selector::filter).transpose()?;
            }
            Self::Control(selector) => opts.filter = selector.filter()?,
        }
        opts.target(true)
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
enum Raw {
    Open {
        app: String,
        #[serde(default, deserialize_with = "present")]
        start_name: Option<String>,
        #[serde(default, deserialize_with = "present")]
        url: Option<String>,
        #[serde(default)]
        private: bool,
        #[serde(default, deserialize_with = "present")]
        timeout_ms: Option<u64>,
    },
    Screenshot {
        #[serde(default)]
        area: shot::Area,
        #[serde(default, deserialize_with = "present")]
        monitor: Option<usize>,
        #[serde(default, deserialize_with = "present")]
        max_side: Option<u32>,
        #[serde(default, deserialize_with = "present")]
        file: Option<String>,
        #[serde(default)]
        allow_unchecked: bool,
    },
    Type {
        text: String,
        #[serde(default, deserialize_with = "present")]
        method: Option<String>,
    },
    Key {
        chord: String,
    },
    Move {
        #[serde(deserialize_with = "object")]
        target: Location,
    },
    Drag {
        path: Vec<[i32; 2]>,
        #[serde(default, deserialize_with = "optional_object")]
        over: Option<Selector>,
    },
    Set {
        #[serde(deserialize_with = "object")]
        target: Selector,
        value: String,
    },
    Click {
        #[serde(default)]
        method: input::ClickMethod,
        #[serde(deserialize_with = "object")]
        target: Location,
        #[serde(default, deserialize_with = "present")]
        button: Option<String>,
        #[serde(default, deserialize_with = "present")]
        count: Option<usize>,
    },
    Scroll {
        amount: i32,
        #[serde(default, deserialize_with = "optional_object")]
        target: Option<Location>,
    },
    Wait {
        #[serde(deserialize_with = "object")]
        r#for: Selector,
        #[serde(default)]
        gone: bool,
        #[serde(default, deserialize_with = "present")]
        timeout_ms: Option<u64>,
    },
    #[serde(rename = "sign_in")]
    SignIn {
        site: String,
    },
    Expect {
        #[serde(deserialize_with = "object")]
        r#for: Selector,
        #[serde(default, deserialize_with = "present")]
        enabled: Option<bool>,
        #[serde(default, deserialize_with = "present")]
        text_contains: Option<String>,
        #[serde(default, deserialize_with = "present")]
        text_equals: Option<String>,
    },
}

// Never forward a provider's error message. Even serde's type errors can
// quote the string the user was about to type.
fn steps<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Raw>, D::Error> {
    struct Steps;
    impl<'de> Visitor<'de> for Steps {
        type Value = Vec<Raw>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("steps array")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut list = Vec::new();
            loop {
                let n = list.len() + 1;
                let next = seq.next_element::<Object<Raw>>().map_err(|e| {
                    let detail = e.to_string();
                    let reason = if detail.starts_with("unknown field") {
                        "unknown field"
                    } else if detail.starts_with("missing field") {
                        "missing required field"
                    } else if detail.starts_with("duplicate field") {
                        "duplicate field"
                    } else if detail.starts_with("unknown variant") {
                        "unknown action"
                    } else {
                        "invalid action, field type, target or JSON"
                    };
                    A::Error::custom(format!("step {n}: {reason}"))
                })?;
                let Some(step) = next else { return Ok(list) };
                if n > 50 {
                    return Err(A::Error::custom("step 51: at most 50 steps"));
                }
                list.push(step.0);
            }
        }
    }
    d.deserialize_seq(Steps)
}

impl Raw {
    fn validate(self, app: &str, apps: &[String], shots: Option<&std::path::Path>) -> Check<Step> {
        let mut over = None;
        let mut click = input::ClickMethod::Auto;
        let mut opts = Options::default();
        let action = match self {
            Self::Open {
                app,
                start_name,
                url,
                private,
                timeout_ms,
            } => {
                let app = apps
                    .iter()
                    .find(|a| a.to_lowercase() == app.to_lowercase())
                    .ok_or("open requires an app listed in the plan")?
                    .clone();
                if start_name
                    .as_ref()
                    .is_some_and(|n| n.trim().is_empty() || n.chars().any(char::is_control))
                {
                    return Err("invalid Start name");
                }
                let timeout = timeout_ms.unwrap_or(10000);
                if timeout > 30000 {
                    return Err("timeout_ms must be 0 to 30000");
                }
                if private && url.is_none() {
                    return Err("private needs a url");
                }
                let page = url.map(|url| Page::new(&app, url, private)).transpose()?;
                return Ok(Step::Open(Open {
                    app,
                    start_name,
                    page,
                    timeout,
                }));
            }
            Self::Screenshot {
                area,
                monitor,
                max_side,
                file,
                allow_unchecked,
            } => {
                let path = file
                    .map(|f| {
                        shot::filename(&f)?;
                        Ok(shots.ok_or("screenshot file requires --shots DIR")?.join(f))
                    })
                    .transpose()?;
                let max_side = max_side.unwrap_or(1568);
                if !(200..=4096).contains(&max_side) {
                    return Err("max_side must be 200 to 4096");
                }
                if monitor.is_some() && area != shot::Area::Screen {
                    return Err("monitor requires area screen");
                }
                return Ok(Step::Screenshot(Shot {
                    area,
                    monitor,
                    max_side,
                    path,
                    allow_unchecked,
                }));
            }
            Self::Type { text, method } => Action::Type(
                normalize(&text)?,
                input::typing::Method::parse(method.as_deref().unwrap_or("auto"))?,
            ),
            Self::Key { chord: raw } => {
                let key = chord(&raw)?;
                if key.refused {
                    return Err("system chord refused");
                }
                Action::Key(key)
            }
            Self::Move { target } => Action::Move(target.resolve(&mut over)?),
            Self::Drag {
                path,
                over: selector,
            } => {
                over = selector.map(Selector::filter).transpose()?;
                Action::Drag(input::parse::drag_path(path)?)
            }
            Self::Set { target, value } => {
                let f = target.filter()?;
                if f.name.is_none() && f.id.is_none() {
                    return Err("set target needs name or id");
                }
                Action::Set(f, input::parse::set_value(value)?)
            }
            Self::Scroll { target, amount } => {
                opts.option("scroll", "--amount", &amount.to_string())?;
                let target = target
                    .map(|t| t.resolve(&mut over))
                    .transpose()?
                    .unwrap_or(input::Target::Center);
                Action::Scroll(target, amount)
            }
            Self::Click {
                method,
                target,
                button,
                count,
            } => {
                click = method;
                if let Some(b) = button {
                    opts.option("click", "--button", &b)?
                }
                if let Some(n) = count {
                    opts.option("click", "--count", &n.to_string())?
                }
                Action::Click(
                    target.resolve(&mut over)?,
                    opts.button.unwrap_or(Button::Left),
                    count.unwrap_or(1),
                )
            }
            Self::Wait {
                r#for,
                gone,
                timeout_ms,
            } => {
                let timeout = timeout_ms.unwrap_or(5000);
                if timeout > 30000 {
                    return Err("timeout_ms must be 0 to 30000");
                }
                return Ok(Step::Wait(r#for.filter()?, gone, timeout));
            }
            Self::SignIn { site } => {
                // Only an address fits, so a plan cannot put its own message
                // on the card.
                let host = site.split_once(':').map_or(site.as_str(), |(h, port)| {
                    if (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit()) {
                        h
                    } else {
                        ""
                    }
                });
                if host.len() > 100
                    || host.split('.').any(|part| {
                        part.is_empty()
                            || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                {
                    return Err("site must be an address like github.com");
                }
                return Ok(Step::SignIn(site.to_ascii_lowercase()));
            }
            Self::Expect {
                r#for,
                enabled,
                text_contains,
                text_equals,
            } => {
                return Ok(Step::Expect(
                    r#for.filter()?,
                    Conditions {
                        enabled,
                        text_contains,
                        text_equals,
                    },
                ));
            }
        };
        input::parse::leave_manager_alone(app, &action)?;
        if matches!(action, Action::Click(..) | Action::Drag(_))
            && over.as_ref().is_some_and(Filter::names_manager)
        {
            return Err(input::MANAGER);
        }
        Ok(Step::Input(
            Request {
                click,
                app: app.to_owned(),
                action,
                json: false,
                delay: 0,
            },
            over,
        ))
    }
}

pub fn read(reader: impl Read) -> Result<Plan, String> {
    read_with_shots(reader, None)
}
pub fn read_with_shots(reader: impl Read, shots: Option<&std::path::Path>) -> Result<Plan, String> {
    read_file(reader, shots, false)
}

pub(crate) fn read_mcp(reader: impl Read) -> Result<Plan, String> {
    read_file(reader, None, true)
}

fn read_file(
    reader: impl Read,
    shots: Option<&std::path::Path>,
    mcp: bool,
) -> Result<Plan, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read plan")?;
    if bytes.len() as u64 > MAX {
        return Err("plan exceeds 256 KiB".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    if !bytes
        .iter()
        .find(|c| !c.is_ascii_whitespace())
        .is_some_and(|c| *c == b'{')
    {
        return Err("expected a UTF-8 plan object".into());
    }
    let File {
        app,
        apps,
        steps,
        after,
        picture,
    } = serde_json::from_slice(bytes).map_err(|e| {
        let detail = e.to_string();
        // Only our sequence visitor can start an error with this prefix.
        if detail.starts_with("step ") {
            detail
        } else {
            format!(
                "invalid plan object or JSON at line {}, column {} (expected app and steps)",
                e.line(),
                e.column()
            )
        }
    })?;
    if picture == Some(true) && !mcp {
        return Err("result picture unavailable through CLI".into());
    }
    let picture = picture.unwrap_or(mcp);
    let show_app = apps.is_some()
        || steps
            .iter()
            .any(|s| matches!(s, Raw::Open { .. } | Raw::Screenshot { .. }));
    let apps = match (app, apps) {
        (Some(app), None) => vec![app],
        (None, Some(apps)) if (1..=10).contains(&apps.len()) => apps,
        _ => return Err("provide either app or apps (1 to 10 entries)".into()),
    };
    for (i, app) in apps.iter().enumerate() {
        Options::default().option("", "--app", app)?;
        if apps[..i]
            .iter()
            .any(|a| a.to_lowercase() == app.to_lowercase())
        {
            return Err("duplicate plan app".into());
        }
    }
    let mut current = apps[0].clone();
    if steps.is_empty() {
        return Err("plan needs 1 to 50 steps".into());
    }
    let steps: Vec<Step> = steps
        .into_iter()
        .enumerate()
        .map(|(i, raw)| {
            let step = raw
                .validate(&current, &apps, shots)
                .map_err(|why| format!("step {}: {why}", i + 1))?;
            if let Step::Open(o) = &step {
                current.clone_from(&o.app)
            }
            Ok::<_, String>(step)
        })
        .collect::<Result<_, _>>()?;
    for (i, step) in steps.iter().enumerate() {
        if matches!(step, Step::SignIn(_)) {
            if !matches!(steps.get(i + 1), Some(Step::Wait(..) | Step::Expect(..))) {
                return Err(format!(
                    "step {}: sign_in needs a wait or expect right after it",
                    i + 1
                ));
            }
            // Two minutes each would not fit in the plan's total.
            if steps[..i].iter().any(|s| matches!(s, Step::SignIn(_))) {
                return Err(format!("step {}: one sign_in per plan", i + 1));
            }
        }
    }
    if after.destructive() && !steps.iter().any(|s| matches!(s, Step::Open(_))) {
        return Err("close and minimize require a window opened by the plan".into());
    }
    Ok(Plan {
        after,
        picture,
        apps,
        steps,
        show_app,
    })
}

pub fn command(args: &[String]) -> Check<(Plan, bool, u64)> {
    let (cmd, rest) = args.split_first().ok_or("missing command")?;
    let mut seen = Vec::new();
    let mut rest = rest.iter();
    let mut json = false;
    let mut delay = 0;
    let mut app = None;
    let mut start_name = None;
    let mut timeout_ms = None;
    let mut area = shot::Area::Window;
    let mut monitor = None;
    let mut max_side = None;
    let mut out = None;
    while let Some(flag) = rest.next() {
        if seen.contains(&flag) {
            return Err("duplicate option");
        }
        seen.push(flag);
        if flag == "--json" {
            json = true;
            continue;
        }
        let v = rest.next().ok_or("missing option value")?;
        match (cmd.as_str(), flag.as_str()) {
            (_, "--app") => {
                Options::default().option("", "--app", v)?;
                app = Some(v.clone())
            }
            ("open", "--start-name") => start_name = Some(v.clone()),
            ("open", "--timeout") => timeout_ms = Some(v.parse().map_err(|_| "invalid timeout")?),
            ("screenshot", "--delay") => {
                delay = v.parse().ok().filter(|n| *n <= 60).ok_or("invalid delay")?
            }
            ("screenshot", "--area") => {
                area = match v.as_str() {
                    "window" => shot::Area::Window,
                    "screen" => shot::Area::Screen,
                    _ => return Err("invalid area"),
                }
            }
            ("screenshot", "--max-side") => {
                max_side = Some(v.parse().map_err(|_| "invalid max-side")?)
            }
            ("screenshot", "--monitor") => {
                monitor = Some(v.parse().map_err(|_| "invalid monitor")?)
            }
            ("screenshot", "--out") => out = Some(std::path::PathBuf::from(v)),
            _ => return Err("unknown option"),
        }
    }
    let app = app.ok_or("missing --app")?;
    let raw = match cmd.as_str() {
        "open" => Raw::Open {
            app: app.clone(),
            start_name,
            url: None,
            private: false,
            timeout_ms,
        },
        "screenshot" => Raw::Screenshot {
            area,
            monitor,
            max_side,
            file: None,
            allow_unchecked: false,
        },
        _ => return Err("unknown command"),
    };
    let mut step = raw.validate(&app, std::slice::from_ref(&app), None)?;
    if let Step::Screenshot(s) = &mut step {
        let path = out.ok_or("missing --out")?;
        shot::filename(
            path.file_name()
                .and_then(|v| v.to_str())
                .ok_or("invalid output path")?,
        )?;
        s.path = Some(path);
    }
    Ok((
        Plan {
            picture: false,
            after: if matches!(step, Step::Open(_)) {
                After::Stay
            } else {
                After::Back
            },
            apps: vec![app],
            steps: vec![step],
            show_app: true,
        },
        json,
        delay,
    ))
}
