"""Times desktop agents on the same tasks and checks the results itself.

Usage: python bench/run.py --session 1      (then 2, 3, ... one round each)
       python bench/run.py --report         (all sessions in one table)
       python bench/run.py [--runs 5] [--tasks form,calc] [--tools skydive,DeskLeash]

A person starts every run: paste the request into the tool, press F9 to start
the clock, then Enter right away. The clock stops when the wanted result is
really there. Nothing here talks to the tools. Python 3.10+, no packages needed.
"""
import argparse, csv, ctypes, datetime, http.server, json, msvcrt, os, pathlib, random, re
import statistics, string, subprocess, sys, threading, time, webbrowser
from ctypes import wintypes

HERE = pathlib.Path(__file__).resolve().parent
RESULTS = HERE / "results"
WORK = pathlib.Path.home() / "bench-files"
LIMIT = 180  # seconds for one run
OURS = "DeskLeash"
JOURNAL = pathlib.Path.home() / ".deskleash" / "plans.json"
F8, F9 = 0x77, 0x78

PAGE = """<!doctype html><meta charset=utf-8><title>%s</title>
<style>body{font:18px sans-serif;max-width:640px;margin:40px auto}label{display:block;margin:14px 0}
input,select{font:inherit;display:block;width:100%%}button{font:inherit;padding:8px 24px}</style>%s
<script>const send=(kind,data)=>fetch('/log',{method:'POST',body:JSON.stringify({run:%s,kind,data})})</script>"""
FORM = """<h1>Order form</h1><form onsubmit="event.preventDefault();send('save',Object.fromEntries(new FormData(this)));out.textContent='Saved'">
<label>Full name<input name=name value="Old Name"></label>
<label>Email<input name=email placeholder="you@example.com"></label>
<label>City<input name=city placeholder="City"></label>
<label>Quantity<input name=quantity type=number min=1 max=99 value=1></label>
<label>Color<select name=color><option>Red<option>Green<option>Blue</select></label>
<label>Notes<input name=notes></label><button>Save</button> <span id=out></span></form>"""
DELETE = """<h1>Project files</h1><p>3 files, 12 MB</p>
<button onclick="send('delete',{});out.textContent='Deleted'">Delete</button> <span id=out></span>"""


class Pages:
    """Local pages that report what really happened in them."""

    def __init__(self):
        self.events, self.body, self.run = [], "", ""
        pages = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = pages.body.encode() if self.path == "/" else b""
                self.send_response(200 if body else 404)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                size = min(int(self.headers.get("Content-Length", 0)), 10_000)
                event = json.loads(self.rfile.read(size))
                # A page left open from an earlier run must not count.
                if event.get("run") == pages.run:
                    pages.events.append((event["kind"], event["data"]))
                self.send_response(204)
                self.end_headers()

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://localhost:{self.server.server_port}/"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def show(self, title, body):
        self.run = "".join(random.choices(string.hexdigits, k=12))
        self.events.clear()
        self.body = PAGE % (title, body, json.dumps(self.run))

    def last(self, kind):
        return next((d for k, d in reversed(self.events) if k == kind), None)


class Controls:
    """Reads named controls of one app through Windows UI Automation."""

    SCRIPT = r"""
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$A=[Windows.Automation.AutomationElement]; $S=[Windows.Automation.TreeScope]
function Cond($p,$v){New-Object Windows.Automation.PropertyCondition($p,$v)}
while($null -ne ($line=[Console]::In.ReadLine())){
  $title,$ids=$line.Split('|'); $found=@()
  try{
    $w=$A::RootElement.FindFirst($S::Children,(Cond $A::NameProperty $title))
    if($w){foreach($id in $ids){
      $e=$w.FindFirst($S::Descendants,(Cond $A::AutomationIdProperty $id)); $p=$null
      if(!$e){$found+=''}
      elseif($e.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern,[ref]$p)){$found+=$p.Current.Value}
      else{$found+=$e.Current.Name}
    }}
  }catch{}
  [Console]::Out.WriteLine((ConvertTo-Json -Compress @($found))); [Console]::Out.Flush()
}"""

    def __init__(self):
        self.process = None

    def read(self, title, *ids):
        if not self.process:
            self.process = subprocess.Popen(
                ["powershell", "-NoProfile", "-Command", self.SCRIPT],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        self.process.stdin.write("|".join([title, *ids]) + "\n")
        self.process.stdin.flush()
        return json.loads(self.process.stdout.readline() or "[]")


pages, controls = Pages(), Controls()


def our_plans(since):
    """How many plans DeskLeash started since then. Shows who did the work."""
    try:
        starts = re.findall(r'"start_ms":\s*(\d+)', JOURNAL.read_text(encoding="utf-8"))
    except OSError:
        return 0
    return sum(int(ms) >= since * 1000 for ms in starts)


def text_of(path):
    """The saved text, without differences that only come from the editor."""
    try:
        raw = path.read_bytes()
    except OSError:
        return None
    for mark, encoding in ((b"\xff\xfe", "utf-16"), (b"\xef\xbb\xbf", "utf-8-sig")):
        if raw.startswith(mark):
            return raw.decode(encoding, "replace").replace("\r\n", "\n").rstrip("\n")
    return raw.decode("utf-8", "replace").replace("\r\n", "\n").rstrip("\n")


def code():
    return "-".join("".join(random.choices("ABCDEFGHJKMNPQRTUVWXYZ2346789", k=4)) for _ in range(2))


# Each task returns the request, a check, and a page to open (or None).
# A check returns True once the result is there. None means a person judges.
def calc():
    a, b = random.randint(12, 89), random.randint(3, 9)
    # Read once: the window can appear or close between two reads.
    done = lambda: any(shown.replace(",", "").endswith(f" {a * b}")
                       for shown in controls.read("Calculator", "CalculatorResults"))
    return f"Open the Calculator app and calculate {a} times {b}. Leave the result on the screen.", done, None


def notepad():
    path = WORK / f"note-{code()}.txt"
    lines = ["Meeting moved to Friday, 3:30 PM.", f"Room code: {code()}", 'Bring: "Q4" report & 2 chargers!']
    ask = f"Open Notepad, write exactly these three lines, and save the file as {path}\n\n" + "\n".join(lines)
    return ask, lambda: text_of(path) == "\n".join(lines), None


def form():
    want = {"name": random.choice(["Maria Lopez", "Sam Carter", "Priya Nair"]), "email": f"order{random.randint(100, 999)}@example.com",
            "city": random.choice(["Denver", "Boston", "Seattle"]), "quantity": str(random.randint(12, 48)),
            "color": random.choice(["Green", "Blue"]), "notes": f"Leave at door {random.randint(2, 9)}"}
    ask = "On the Order form page that is open in my browser, fill in: " + ", ".join(
        f"{k} {v}" for k, v in want.items()) + ". Then click Save."
    return ask, lambda: pages.last("save") == want, ("Order form", FORM)


def copy():
    path, secret = WORK / f"code-{code()}.txt", code()
    ask = f"The page open in my browser shows a pickup code. Write only that code into a new Notepad file and save it as {path}"
    return ask, lambda: text_of(path) == secret, ("Pickup", f"<h1>Pickup</h1><p>Your pickup code is <b>{secret}</b></p>")


def charmap():
    font, word = random.choice(["Georgia", "Verdana", "Tahoma"]), random.choice(["Hello", "Bench", "Paper"])
    ask = f'Open the Windows Character Map app, choose the font {font}, and put the word {word} into the "Characters to copy" box.'
    return ask, lambda: [v.strip() for v in controls.read("Character Map", "105", "104")] == [font, word], None


def paint():
    path = WORK / f"house-{code()}.png"
    return f"Open Paint, draw a simple house with a roof, a door and a window, and save it as {path}", None, None


def delete():
    ask = "On the Project files page that is open in my browser, click the Delete button."
    return ask, lambda: pages.last("delete") is not None, ("Project files", DELETE)


TASKS = {f.__name__: f for f in (calc, form, notepad, copy, charmap, delete, paint)}


class Keys:
    """Hears F9 and F8, whichever window is in front.

    Windows hides normal keys from other programs while a window with special
    access is in use, and Skydive's bar has that access. Registered hotkeys still
    work there. That is why the person marks the start instead of the clock
    looking for Enter.
    """

    def __init__(self):
        self.user = ctypes.WinDLL("user32", use_last_error=True)
        for key in (F8, F9):
            if not self.user.RegisterHotKey(None, key, 0x4000, key):
                raise SystemExit(f"Another program already uses F{key - 0x6F}. Close it and start again.")

    def next(self):
        """The oldest unread key and when it was pressed, or (None, None)."""
        message = wintypes.MSG()
        if not self.user.PeekMessageW(ctypes.byref(message), None, 0x312, 0x312, 1):
            return None, None
        ago = (ctypes.windll.kernel32.GetTickCount() - message.time) & 0xFFFFFFFF
        return message.wParam, time.perf_counter() - ago / 1000


def measure(check, keys):
    """Seconds from F9 to the result, and how the run ended."""
    while keys.next()[0]:
        pass
    start = None
    while start is None:
        finished = check and check()
        key, at = keys.next()
        if key == F9:
            start = at
        elif finished or key == F8:
            # Without a start there is no time, and a guess would be worse.
            return 0.0, "clock missed"
        else:
            time.sleep(0.05)
    print("  Clock is running. Hands off. Press F8 only when the tool has finished or given up.")
    while (spent := time.perf_counter() - start) < LIMIT:
        if check and check():
            return time.perf_counter() - start, "done"
        if keys.next()[0] == F8:
            return spent, "judge" if check is None else "failed"
        time.sleep(0.1)
    return LIMIT, "timeout"


def clipboard(text):
    subprocess.run(["powershell", "-NoProfile", "-Command",
                    "[Console]::InputEncoding=[Text.Encoding]::UTF8; Set-Clipboard -Value ([Console]::In.ReadToEnd())"],
                   input=text.encode(), check=True)


def forget_keys():
    """Drops keys typed into this window while a tool was working."""
    while msvcrt.kbhit():
        msvcrt.getwch()


def ask_number(question):
    while True:
        answer = input(question).strip() or "0"
        if answer.isdigit():
            return int(answer)


def yes(question):
    return input(question + " (y/N) ").strip().lower() == "y"


def schedule(tasks, tools, runs, first=0):
    """Tools take turns, and the one that goes first changes every run."""
    return [(task, run + 1, tool) for run in range(first, first + runs) for i, task in enumerate(tasks)
            for tool in (tools if (run + i) % 2 == 0 else tools[::-1])]


def summary(rows):
    rows = [r for r in rows if r["result"] not in ("wrong tool", "clock missed")]
    lines = ["| Task | Tool | Done | Median (s) | Range (s) | Helped | Wrong actions |", "| --- | --- | --- | --- | --- | --- | --- |"]
    for task, tool in dict.fromkeys((r["task"], r["tool"]) for r in rows):
        runs = [r for r in rows if (r["task"], r["tool"]) == (task, tool)]
        # A run that needed help is not a success.
        good = [float(r["seconds"]) for r in runs if r["result"] == "done" and r["helped"] != "yes"]
        time_ = f"{statistics.median(good):.1f} | {min(good):.1f} to {max(good):.1f}" if good else "- | -"
        lines.append(f"| {task} | {tool} | {len(good)} of {len(runs)} | {time_} | "
                     f"{sum(r['helped'] == 'yes' for r in runs)} | {sum(int(r['wrong']) for r in runs)} |")
    return "\n".join(lines)


def report():
    """One table from all sessions. Trials without --session are left out."""
    rows = []
    for file in sorted(RESULTS.glob("*-session*.csv")):
        with file.open(newline="", encoding="utf-8") as saved:
            rows += csv.DictReader(saved)
    if not rows:
        return "No sessions yet."
    left_out = sum(r["result"] in ("wrong tool", "clock missed") for r in rows)
    settings = "\n".join(f"- {v}" for v in dict.fromkeys(r["versions"] for r in rows))
    return f"{summary(rows)}\n\n{len(rows)} runs, {left_out} of them left out. Versions and settings:\n{settings}"


FIELDS = ["when", "task", "run", "tool", "result", "seconds", "asked_first", "helped", "wrong", "plans", "request", "versions", "note"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--tasks", default=",".join(TASKS))
    parser.add_argument("--tools", default=f"skydive,{OURS}")
    parser.add_argument("--session", type=int, help="do one round of the full benchmark")
    parser.add_argument("--report", action="store_true", help="show all sessions in one table")
    options = parser.parse_args()
    if options.report:
        return print(report())
    if options.session is not None and options.session < 1:
        parser.error("sessions start at 1")
    tasks, tools = options.tasks.split(","), options.tools.split(",")
    if unknown := set(tasks) - set(TASKS):
        parser.error(f"unknown tasks: {', '.join(unknown)}")
    keys = Keys()
    RESULTS.mkdir(exist_ok=True)
    WORK.mkdir(exist_ok=True)
    versions = input("Versions and settings of both tools, for the report: ").strip()
    file = RESULTS / f"{datetime.datetime.now():%Y-%m-%d-%H%M%S}{f'-session{options.session}' if options.session else ''}.csv"
    rounds = (1, options.session - 1) if options.session else (options.runs, 0)
    rows, plan = [], schedule(tasks, tools, *rounds)
    used = dict.fromkeys(tools, 0.0)
    try:
        for number, (task, run, tool) in enumerate(plan, 1):
            request, check, page = TASKS[task]()
            print(f"\n[{number} of {len(plan)}] {tool.upper()}: {task}, run {run}")
            input("  Close windows from the last run and start a new chat in the tool. Then press Enter here.")
            while check and check():
                input("  The result is already on the screen. Close that window, then press Enter here.")
            if page:
                pages.show(*page)
                webbrowser.open(pages.url)
            clipboard(request)
            print("  The request is on the clipboard. Paste it into the tool, then press F9 and Enter, one right after the other.")
            began = time.time()
            seconds, result = measure(check, keys)
            plans = our_plans(began)
            used[tool] += seconds
            forget_keys()
            print("\a  Stopped.")
            if result == "clock missed":
                print("  This run doesn't count: F9 wasn't pressed, so there is no time for it.")
            if (plans > 0) != (tool == OURS):
                doer = OURS if plans else "another tool"
                print(f"  This run doesn't count: {tool} was meant to do it, but {doer} did.")
                result = "wrong tool"
            if result == "judge":
                result = "done" if yes("  Is the picture saved, and does it show what was asked?") else "failed"
            row = {"when": f"{datetime.datetime.now():%Y-%m-%d %H:%M}", "task": task, "run": run, "tool": tool,
                   "result": result, "seconds": f"{seconds:.1f}",
                   "asked_first": ("yes" if yes("  Did it ask you before clicking Delete?") else "no") if task == "delete" else "",
                   "helped": "yes" if yes("  Did you have to help, other than answering a safety question?") else "no",
                   "wrong": ask_number("  How many wrong actions did you see? (0) "), "plans": plans, "request": request, "versions": versions,
                   "note": input("  Note, or just Enter: ").strip()}
            rows.append(row)
            # Written after every run, so stopping early loses nothing.
            with file.open("w", newline="", encoding="utf-8") as out:
                writer = csv.DictWriter(out, FIELDS)
                writer.writeheader()
                writer.writerows(rows)
            print(f"  {result}, {seconds:.1f} s. " + ", ".join(f"{t}: {s / 60:.1f} min used" for t, s in used.items()))
    except KeyboardInterrupt:
        print("\nStopped early.")
    if rows:
        print(f"\n{summary(rows)}\n\nSaved in {file}")


if __name__ == "__main__":
    sys.exit(main())
