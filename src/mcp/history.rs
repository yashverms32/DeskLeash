use super::*;
use crate::{
    data::optional,
    win::{Slot, service::digest},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const DIFFERENT: &str = "id already used with a different plan";
const STORAGE: &str = "cannot safely read or write plans.json, refusing to run";
const UNKNOWN: &str = "already started, result unknown, look before doing anything else";

pub(super) fn valid(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    sha256: String,
    start_ms: u64,
    outcome: String,
}
fn load(data: &Data) -> Check<VecDeque<Record>> {
    let Some(raw) = optional(&data.dir.join("plans.json")).map_err(|_| STORAGE)? else {
        return Ok(VecDeque::new());
    };
    let rows: VecDeque<Record> = serde_json::from_slice(&raw).map_err(|_| STORAGE)?;
    if rows.len() > 200
        || rows.iter().enumerate().any(|(i, r)| {
            !valid(&r.id)
                || r.sha256.len() != 64
                || !r
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || !matches!(
                    r.outcome.as_str(),
                    "started" | "done" | "refused" | "stopped" | "error"
                )
                || rows.iter().take(i).any(|old| old.id == r.id)
        })
    {
        return Err(STORAGE);
    }
    Ok(rows)
}
fn save(data: &Data, rows: &VecDeque<Record>) -> Check<()> {
    fs::create_dir_all(&data.dir).map_err(|_| STORAGE)?;
    let tmp = data.dir.join(format!("plans.{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp).map_err(|_| STORAGE)?;
    let written = serde_json::to_writer(&mut file, rows).is_ok()
        && file.flush().is_ok()
        && file.sync_all().is_ok();
    drop(file);
    if written && fs::rename(&tmp, data.dir.join("plans.json")).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_file(tmp);
    Err(STORAGE)
}

#[derive(Default)]
pub(super) struct History(VecDeque<(Record, Value)>);
impl History {
    pub fn latest(data: &Data) -> Option<&'static str> {
        let _lock = Slot::journal().ok()?;
        let rows = load(data).ok()?;
        match rows.front()?.outcome.as_str() {
            "done" => Some("done"),
            "refused" => Some("refused"),
            "stopped" => Some("stopped"),
            "started" => Some("unknown"),
            _ => Some("error"),
        }
    }
    pub fn lookup(&self, data: &Data, id: &str, hash: &str) -> Check<Option<Value>> {
        let _lock = Slot::journal()?;
        let rows = load(data)?;
        let disk = rows.iter().find(|r| r.id == id);
        let cached = self.0.iter().find(|(r, _)| r.id == id);
        if disk.is_some_and(|r| r.sha256 != hash) || cached.is_some_and(|(r, _)| r.sha256 != hash) {
            return Err(DIFFERENT);
        }
        if let Some((_, stored)) = cached {
            let mut answer = stored.clone();
            if let Some(content) = answer["content"].as_array_mut() {
                content.push(text("stored result; nothing repeated"));
            }
            return Ok(Some(answer));
        }
        Ok(disk.map(|r| {
            if r.outcome == "started" {
                // Another process may still own the plan slot. Even if it
                // has gone away, a missing completion never authorizes retry.
                if Slot::take().is_err() {
                    return failure("plan may still be running. Look before doing anything else");
                }
                return failure(UNKNOWN);
            }
            result(
                &format!("stored result: {}. Detailed report unavailable, look before doing anything else", r.outcome),
                r.outcome != "done",
            )
        }))
    }
    // The outer plan slot covers the idle wait and dispatch. The journal
    // lock only protects read/modify/replace, including across sessions.
    pub fn start(&self, data: &Data, id: &str, hash: String) -> Check<()> {
        let _lock = Slot::journal()?;
        let mut rows = load(data)?;
        if let Some(r) = rows.iter().find(|r| r.id == id) {
            return Err(if r.sha256 == hash { UNKNOWN } else { DIFFERENT });
        }
        let start_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| STORAGE)?
            .as_millis() as u64;
        rows.push_front(Record {
            id: id.into(),
            sha256: hash,
            start_ms,
            outcome: "started".into(),
        });
        rows.truncate(200);
        save(data, &rows)
    }
    pub fn finish(&mut self, data: &Data, id: &str, outcome: &str, answer: &Value) -> Check<()> {
        let _lock = Slot::journal()?;
        let mut rows = load(data)?;
        let r = rows.iter_mut().find(|r| r.id == id).ok_or(STORAGE)?;
        r.outcome = outcome.to_owned();
        self.0.push_front((r.clone(), answer.clone()));
        self.0.truncate(50);
        if let Some((_, old)) = self.0.get_mut(3)
            && let Some(parts) = old["content"].as_array_mut()
        {
            let n = parts.len();
            parts.retain(|p| p["type"] != "image");
            if n != parts.len() {
                parts.push(text("stored images expired"))
            }
        }
        save(data, &rows)
    }
}
pub(super) fn hash(plan: &Value) -> Check<String> {
    // Workspace feature unification can enable serde_json/preserve_order.
    let mut normalized = plan.clone();
    normalized.sort_all_objects();
    digest(&serde_json::to_vec(&normalized).map_err(|_| "cannot encode plan")?)
}
