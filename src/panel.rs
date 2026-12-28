//! The panel's entire interface to core. No plan parser or desktop access here.
use crate::{
    data::{Data, Settings},
    input::Check,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{BufRead, Read, Write},
    path::PathBuf,
};

pub const VERSION: u32 = 4;
pub use crate::data::Switch;
const MAX: u64 = 512 * 1024;
const BAD: &str = "invalid panel message";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Looking,
    Clicking,
    Scrolling,
    Typing,
    Waiting,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    Stopped,
    Refused,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Update {
    Hello {
        version: u32,
    },
    Show {
        seq: u64,
        steps: Vec<String>,
        after: String,
        waiting: bool,
    },
    /// Steps are one-based. The panel marks them and waits for the user.
    Ask {
        seq: u64,
        question: String,
        steps: Vec<usize>,
        /// The user does something first, so the buttons are Stop and Continue.
        sign_in: bool,
    },
    Resumed {},
    Activity {
        foreground: bool,
        waiting: bool,
        keyboard: bool,
    },
    Glide {
        x: i32,
        y: i32,
        /// How long the pointer takes to get there.
        ms: u32,
        label: Label,
    },
    Started {
        number: usize,
    },
    Completed {
        number: usize,
    },
    Aim {
        seq: u64,
        x: i32,
        y: i32,
        ms: u32,
        label: Label,
    },
    Pointer {
        label: Label,
    },
    Finished {
        outcome: Outcome,
        sentence: String,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Ready { version: u32 },
    Shown { seq: u64 },
    Aimed { seq: u64 },
    Answer { seq: u64, allow: bool },
    Quit {},
}

pub fn read<T: DeserializeOwned>(input: &mut impl BufRead) -> Check<T> {
    let mut line = Vec::new();
    Read::take(input, MAX + 1)
        .read_until(b'\n', &mut line)
        .map_err(|_| BAD)?;
    if line.len() as u64 > MAX || line.last() != Some(&b'\n') {
        return Err(BAD);
    }
    serde_json::from_slice(&line).map_err(|_| BAD)
}
pub fn write(output: &mut impl Write, message: &impl Serialize) -> Check<()> {
    let mut line = serde_json::to_vec(message).map_err(|_| BAD)?;
    line.push(b'\n');
    if line.len() as u64 > MAX {
        return Err(BAD);
    }
    output
        .write_all(&line)
        .and_then(|_| output.flush())
        .map_err(|_| "panel pipe closed")
}

pub struct Marker(Data);
impl Marker {
    pub fn open() -> Check<Self> {
        Data::server().map(Self)
    }
    pub fn paused(&self) -> bool {
        self.0.ready().is_err()
    }
    pub fn pause(&self) -> Check<()> {
        self.0.pause()
    }
    pub fn resume(&self) -> Check<()> {
        self.0.resume()
    }
    pub fn on(&self, switch: Switch) -> bool {
        self.0.on(switch)
    }
    pub fn set(&self, switch: Switch, on: bool) -> Check<()> {
        self.0.set(switch, on)
    }
    pub fn settings_file(&self) -> Check<PathBuf> {
        settings_file(&self.0)
    }
}
fn settings_file(data: &Data) -> Check<PathBuf> {
    let err = "cannot prepare settings";
    fs::create_dir_all(&data.dir).map_err(|_| err)?;
    let path = data.dir.join("settings.json");
    match fs::File::create_new(&path) {
        Ok(file) => serde_json::to_writer_pretty(file, &Settings::default()).map_err(|_| err)?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(err),
    }
    path.canonicalize().map_err(|_| err)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_frames() {
        for mut bytes in [
            &b"{\"type\":\"later\"}\n"[..],
            b"{\"type\":\"quit\",\"extra\":0}\n",
            b"{\"type\":\"quit\"}",
        ] {
            assert!(read::<Reply>(&mut bytes).is_err());
        }
        assert!(read::<Update>(&mut &b"{\"type\":\"unknown\"}\n"[..]).is_err());
        assert!(read::<Update>(&mut &vec![b' '; MAX as usize + 1][..]).is_err());
        let msg = Update::Show {
            seq: 42,
            after: String::new(),
            steps: vec!["<>&\n".into()],
            waiting: true,
        };
        let mut buf = vec![];
        write(&mut buf, &msg).unwrap();
        assert_eq!(read::<Update>(&mut buf.as_slice()), Ok(msg));
    }
    #[test]
    fn settings_created_once() {
        let data = Data::at(format!("target/default-settings-{}", std::process::id()).into());
        let path = settings_file(&data).unwrap();
        assert_eq!(data.settings().unwrap().idle_ms, 2000);
        assert!(data.settings().unwrap().in_front);
        for on in [false, false, true, true] {
            data.set(Switch::InFront, on).unwrap();
            let settings = data.settings().unwrap();
            assert_eq!((settings.in_front, settings.slow_pointer), (on, true));
            data.set(Switch::SlowPointer, on).unwrap();
            assert_eq!(data.settings().unwrap().slow_pointer, on);
            data.set(Switch::SlowPointer, true).unwrap();
        }
        // Recordings leave the panel out until the user asks for it.
        assert!(!data.on(Switch::InRecordings));
        for on in [true, true, false, false] {
            data.set(Switch::InRecordings, on).unwrap();
            assert_eq!(data.on(Switch::InRecordings), on);
        }
        fs::write(&path, "custom").unwrap();
        assert_eq!(
            fs::read_to_string(settings_file(&data).unwrap()).unwrap(),
            "custom"
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(data.dir).unwrap();
    }
}
