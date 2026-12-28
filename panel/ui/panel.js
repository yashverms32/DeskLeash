"use strict";
const { invoke } = window.__TAURI__.core;
const find = selector => document.querySelector(selector);
const make = (tag, text) => {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
};
const results = { done: "Done", stopped: "Stopped", refused: "Refused" };
let sequence = 0;
let revision = 0;
let height = 0;
let question = 0;
let ready = false;
let view = null;
const ended = new Map();

function button(label, style, action) {
  const node = make("button", label);
  node.type = "button";
  node.tabIndex = -1;
  node.className = style;
  // Stop reacts on press. The rest need a complete click.
  node.addEventListener(style === "stop" ? "pointerdown" : "click", event => {
    event.preventDefault();
    if (event.button === 0) action();
  });
  return node;
}
const tab = (action, seq = 0) => invoke("tab", { action, seq });

function tabs(list, selected) {
  const nav = find("nav");
  nav.hidden = list.length < 2 && !list.some(t => t.result);
  nav.replaceChildren(...list.map(t => {
    const node = make("div");
    node.className = "tab " + (t.result || "running") + (t.seq === selected ? " selected" : "");
    const pick = button(t.time.slice(0, 5), "pick", () => tab("select", t.seq));
    pick.prepend(make("i"));
    pick.setAttribute("aria-label", t.time.slice(0, 5) + ", " + (results[t.result] || "Running"));
    node.append(pick);
    if (t.result && t.seq === selected) {
      const close = button("\u00d7", "close", () => tab("close", t.seq));
      close.setAttribute("aria-label", "Close this plan");
      node.append(close);
    }
    return node;
  }));
  nav.querySelector(".selected")?.scrollIntoView({ inline: "nearest", block: "nearest" });
}

// A long command has to be scrolled to its end before it can be allowed.
function readToEnd() {
  const list = find("ol");
  return list.scrollTop + list.clientHeight >= list.scrollHeight - 2;
}
function gate() {
  const allow = find(".allow");
  if (!allow || !view.card.ask) return;
  // Continue approves nothing, so there is nothing that has to be read first.
  const read = view.card.ask.sign_in || readToEnd();
  allow.disabled = !ready || !read;
  note(ready && !read ? "Scroll to the end to allow this." : "");
}
function note(text) {
  find("#note").hidden = !text;
  find("#note").textContent = text;
}
async function answer(allow) {
  const seq = view.card.ask?.seq;
  if (seq && !await invoke("answer", { seq, allow }))
    note(`That didn't count. Click ${view.card.ask?.sign_in ? "Continue" : "Allow once"} with your own mouse.`);
}

function footer(m) {
  const c = m.card;
  const nodes = [];
  if (c.ask) {
    const allow = button(c.ask.sign_in ? "Continue" : "Allow once", "allow", () => answer(true));
    allow.disabled = true;
    nodes.push(button(c.ask.sign_in ? "Stop" : "Don't allow", "plain", () => answer(false)), allow);
  } else if (m.working) {
    const stop = button("Stop", "stop", () => invoke("stop"));
    stop.append(" ", make("small", "Esc"));
    nodes.push(stop);
  } else {
    // Moving toward Stop already ends the plan. Keep a pause button under
    // the mouse for a moment, so that click still does what was meant.
    const left = 3000 - (Date.now() - ended.get(c.seq));
    if (c.result === "stopped" && !m.paused && left > 0) {
      nodes.push(button("Pause DeskLeash", "stop", () => invoke("stop")));
      setTimeout(refresh, left + 20);
    } else {
      if (m.tabs.length > 1) nodes.push(button("Close all", "plain", () => tab("close_all")));
      nodes.push(button("Close", "primary", () => tab("close", c.seq)));
    }
  }
  find("footer").replaceChildren(...nodes);
}

function card(m) {
  view = m;
  const c = m.card;
  if (!c) return;
  const fresh = sequence !== c.seq;
  sequence = c.seq;
  if (c.result && !ended.has(c.seq)) ended.set(c.seq, Date.now());
  find("#card").hidden = false;
  find("#card").classList.toggle("asking", Boolean(c.ask));
  tabs(m.tabs, c.seq);
  find("h1").textContent = c.ask ? c.ask.question : results[c.result] ||
    (c.waiting ? "Waiting for you to pause" : "Claude is working");
  find("#count").textContent = c.ask ? "" : (c.current || 1) + " of " + c.steps.length;
  const list = find("ol");
  const position = list.scrollTop;
  const current = (c.current || 1) - 1;
  const rows = c.steps.map((sentence, index) => {
    const row = make("li");
    const text = make("p", sentence);
    if (c.ask?.steps.includes(index + 1)) row.className = "risky";
    else if (index === current && c.result && c.result !== "done") {
      row.className = "failed";
      text.prepend(make("strong", c.reason));
    } else if (index < c.completed) row.className = "completed";
    else if (index === current && !c.waiting && !c.ask && !c.result) row.className = "current";
    row.append(make("i"), text);
    return row;
  });
  list.replaceChildren(...rows, make("li", c.after));
  note("");
  footer(m);
  const asked = c.ask?.seq || 0;
  if (asked && asked !== question) {
    if (c.ask.sign_in) rows[current].scrollIntoView({ block: "nearest" });
    else list.scrollTop = 0;
    ready = false;
    setTimeout(() => { ready = true; gate(); }, 800);
  } else if (asked) list.scrollTop = position;
  else rows[current].scrollIntoView({ block: "nearest" });
  question = asked;
  gate();
  const gaps = 42 + 16 * (find("nav").hidden ? 2 : 3);
  const wanted = gaps + (find("nav").hidden ? 0 : find("nav").offsetHeight) + 46 +
    find("header").offsetHeight + list.scrollHeight;
  if (fresh || wanted !== height) {
    height = wanted;
    invoke("measured", { seq: sequence, height });
  }
}

function historyView(history) {
  const list = find("#history");
  list.hidden = false;
  list.replaceChildren();
  if (!history.length) list.append(make("p", "No plans yet this session."));
  for (const c of history) {
    const entry = make("article");
    entry.append(make("h2", c.time + " · " + results[c.result]));
    for (const step of c.steps) entry.append(make("p", step));
    entry.append(make("p", c.after));
    if (c.result !== "done") entry.append(make("strong", c.reason));
    list.append(entry);
  }
}
async function refresh(initial) {
  const token = ++revision;
  const m = await invoke("view", { initial: initial === true });
  if (token !== revision) return;
  if (m.kind === "card") card(m);
  if (m.kind === "history") historyView(m.history);
  if (m.kind === "notice") {
    const node = find("#notice");
    node.hidden = false;
    node.classList.toggle("on", Boolean(m.text));
    if (m.text) node.textContent = m.text;
  }
  if (m.kind === "pointer" && m.label) {
    const pointer = find("#pointer");
    pointer.hidden = false;
    pointer.classList.toggle("above", m.above);
    pointer.classList.toggle("left", m.left);
    find("#pointer span").textContent = "Claude is " + m.label;
  }
}
window.confirmPaint = () => {
  const seq = sequence;
  requestAnimationFrame(() => requestAnimationFrame(() => {
    if (!document.hidden && seq === sequence && find("#card").offsetHeight > 0)
      invoke("painted", { seq });
  }));
};
find("ol").addEventListener("scroll", gate);

// Drag by the title or any empty part. Buttons and the list keep their use.
let moving = false;
let queued = false;
find("#card").addEventListener("pointerdown", event => {
  if (event.button !== 0 || event.target.closest("button, ol")) return;
  moving = true;
  find("#card").setPointerCapture(event.pointerId);
  find("#card").classList.add("moving");
  invoke("drag", { phase: "start" });
});
find("#card").addEventListener("pointermove", () => {
  if (!moving || queued) return;
  queued = true;
  requestAnimationFrame(() => {
    queued = false;
    if (moving) invoke("drag", { phase: "move" });
  });
});
for (const end of ["pointerup", "pointercancel", "lostpointercapture"])
  find("#card").addEventListener(end, () => {
    if (!moving) return;
    moving = false;
    find("#card").classList.remove("moving");
    invoke("drag", { phase: "end" });
  });
window.addEventListener("resize", gate);
document.addEventListener("contextmenu", event => event.preventDefault());
window.refresh = refresh;
refresh(true);
