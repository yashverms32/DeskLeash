# DeskLeash over stdio

Start `deskleash mcp` with pipes for stdin and stdout. Send one UTF-8 JSON-RPC message per line. The client sends `initialize`, waits for the reply, then sends `notifications/initialized`. Supported protocol versions are 2025-06-18, 2025-03-26 and 2024-11-05. An unsupported version gets 2025-06-18. Input lines are limited to 1 MiB. Batches can contain up to 64 requests. Responses are correlated by JSON-RPC request ID.

## Build and panel

Build both Windows executables with `cargo build --release --workspace`. Keep `deskleash.exe` and `deskleash-panel.exe` together in the same directory. The panel uses the installed WebView2 runtime and bundled HTML, CSS and JavaScript. No web server or package manager is needed. Plain `cargo test` selects the core package. Use `cargo test --workspace` to include the panel.

MCP initialization starts a hidden panel. Each new plan shows a card with the actual parsed steps, including while waiting for inactivity. Text previews show up to 80 characters with the total for longer values. Enter and Tab are called out even beyond the preview. A blue pointer indicates the current action. A plan without risky steps can start as soon as the card is visible and the idle gate passes. Finished plans stay on the card as tabs, newest on the left, until the user closes them. The last five are kept, and Past plans holds the last 20. Replays do not show a card. CLI desktop commands run without a panel.

Each server owns its panel through a kill-on-close job. A versioned hello and ready exchange runs over inherited anonymous stdin/stdout pipes. Messages are newline-delimited JSON, limited to 512 KiB including the newline. The server checks for a matching shown sequence before recording an ID. It allows 10 seconds for the first plan on a fresh panel and 2 seconds thereafter. A missing sibling executable, startup failure, incompatible or disconnected panel, failed capture exclusion, or missing confirmation refuses the plan before reservation. Fix the installation and retry with the same ID. Status and look remain available.

During execution a lost panel stops the plan at the next checkpoint. A new plan starts a replacement. Before moving the mouse the runner waits up to 200 ms for confirmation that the card is clear. A missing confirmation stops the plan. The pointer animation runs independently. Normal hit testing still applies. Treat any interruption after reservation as potentially partial and look before deciding what to do next.

The card can be dragged by its title or any empty part. It stays on the screen and keeps that place until the panel restarts. If it covers a target it moves to a free corner for that plan. You can drag the card and use its tabs while background steps run. During foreground work, input including a drag stops the plan. Stop works in either mode.

### Text on the screen

Outlined white text at the top center appears only when the user should do or know something: an approval is waiting, a request to pause for the mouse or keyboard, hands off after 1.5 seconds of foreground work, a stop, a pause, and the end of a plan that showed text before. The wording is fixed in `panel/src/model.rs`. It lets clicks through, is excluded from pictures unless Show in recordings is on, and moves to the bottom when a target is behind it.

### Approvals

A plan waits for the user when it opens or uses a terminal, clicks or sets a control whose name contains a risky word (sending, money, deleting, agreeing or installing), or drags or presses Delete in File Explorer. The word list is in `src/plan/risk.rs`. The card marks those steps, shows their text in full and asks once, before the ID is recorded. A long text has to be scrolled to its end first. Enter alone needs approval only in terminals.

Clicks, both ends of a drag, controls changed by set, and Enter or Space on a focused control are checked against the real control at runtime. If the name is risky and was not part of the approval, the plan pauses at that step and asks. A step that already sent input is never repeated.

Allow once needs a physical mouse click on the card, at least 0.7 seconds after the question appeared. Injected clicks do not count. It covers those steps of that plan only. No answer within 60 seconds is a no. Time spent waiting for the user does not count against the plan's 60 seconds.

After approval `open` can start cmd.exe, powershell.exe, pwsh.exe and windowsterminal.exe without arguments or administrator rights. All other blocked programs stay blocked. If Windows Terminal is the default terminal, open windowsterminal.exe, because the other shells then appear inside it.

Limits: the words are English, unnamed icons and items in open menus chosen with Enter are not recognized, and an approved command can do anything the user's account can. CLI plans have no card, so they cannot open terminals and are not asked about buttons.

### Opening a web page

`{"do":"open","app":"chrome.exe","url":"https://example.com/","private":true}` loads the address in a new window of Chrome, Edge or Brave. The steps after it work in that window, and `after: close` can close it. `private` uses an incognito or InPrivate window. Only plain http and https addresses are accepted, without a user name in front of the site, because the address becomes part of the browser's command line. The card shows the address. Loading takes time, so follow it with a `wait` for something on the page.

### Signing in

`{"do":"sign_in","site":"github.com"}` hands the page to the user. The plan brings the app's window to the front and the card says "Please sign in to github.com, then click Continue. Check the address first." Continue needs a physical click on the card, like Allow once. Stop ends the plan without pausing DeskLeash. Esc ends it and pauses.

While the card waits, the runner has no session on the window. It reads nothing, takes no picture and sends no input. The user can use the mouse and keyboard, a password manager or a phone code. After two minutes the plan ends and nothing after the step has run. The wait does not count against the plan's 60 seconds, but it counts against the overall limit of 170 seconds.

Afterwards the window stays in front until the plan ends, because Chrome shows a page to other programs only while the page is at least partly visible. Ordinary input is still fine during background steps. At the end the window from before the sign-in returns, unless the user has clicked or switched windows since.

Continue only means that the user is finished. A `wait` or `expect` has to follow directly, for something that shows only when signed in. A plan can hold one sign_in. The site is only a label on the card, limited to an address, and DeskLeash does not compare it with the browser. CLI plans have no card, so they refuse this step.

Password managers belong to the user. DeskLeash knows Bitwarden, 1Password, LastPass, Dashlane, KeePass, Proton Pass, NordPass, Enpass, RoboForm, Keeper, iCloud Passwords and the password pages built into browsers. It never reads or uses their windows. It refuses a click on a control that has one of those names in its name, its ID or the name of something around it. In browsers it also refuses the default shortcuts of Bitwarden, 1Password, KeePassXC and LastPass that fill or open something. Changed shortcuts, other managers and controls without such a name are not recognized. Password pages in a browser that is not in English are recognized only when the title has one of these names.

The approval card uses a list of English words to find risky buttons. When Windows itself is in another language, it asks before every named control instead. A page in another language on an English Windows is not covered.

To try it without a real account, serve `examples/test-login.html` on localhost.

### Checking text

`{"do":"expect","for":{"id":"status"},"text_contains":"Saved"}` reads a text box, a document or a plain label. A plain label is a Text control without a text pattern, such as the Calculator display, and its name is its text. Password fields are never read.

### Dragging

`{"do":"drag","path":[[120,300],[240,300]],"over":{"name":"Canvas"}}` holds the left button and follows a path in physical screen pixels. Use 2 to 200 points, up to 7500 pixels in total, with distinct neighboring points. Optional `over` describes the starting hit. The whole path must be visible inside the pinned window. Both endpoints are checked for approval, and File Explorer drags always need approval. A stopped drag releases the button and reports the last confirmed pointer position.

### Setting a control

`{"do":"set","target":{"name":"Font size"},"value":"24"}` changes one slider, spinner, drop-down or short single-line edit in the foreground. The target needs a name or ID. Use 1 to 200 characters with no control characters. A drop-down item must match exactly. The report gives the displayed value when readable and distinguishes verified, unreadable and mismatched results.

### Tray and Stop

One panel per Windows session owns the tray icon. Another takes over when that panel exits. The state line shows Ready, Working or Paused by you. Pause and the card's Stop button write the shared pause marker directly, even if the server is blocked. Resume requires recent physical mouse or keyboard input verified by both hooks. If the hooks cannot establish its origin, use the interactive CLI. Marker changes are polled every 350 ms.

Blocked apps opens settings.json in Notepad and creates the defaults only if the file does not exist. Past plans shows the tray owner's latest 20 finished plans in memory, newest first. This can include sensitive text. The card, pointer and history window request Windows capture exclusion. This does not prevent people looking at the desktop from reading them.

Quit DeskLeash closes the tray owner's panel. Quitting during work also pauses input. The associated server refuses new plans with `panel closed by the user` until restarted. Other chats retain their own panels. The pause marker persists across restarts.

## Tool descriptions as returned by tools/list

### status

Get state, version, current plan id and step, last outcome and user activity within 2 seconds. No window content.

### look

List visible windows with list=true (alone), or inspect the foreground, an app (frontmost match) or a listed window without activation. Default text. Use under for one unique text subtree, not with what=picture. App views include owned popups. A window handle for a popup shows just that popup. Pictures include PNG and physical coordinates = origin + pixel * scale. Screen includes other windows. Monitor is zero-based from left and needs area=screen. Only window pictures permit allow_unchecked for incomplete password scans.

### run_plan

Run once per id. Plan (256 KiB, 60 s active, 170 s total) starts on app or apps[0]. Optional after is back (default), stay, minimize or close. Only newly opened windows may be minimized or closed. Optional picture defaults to true and returns an app PNG when available. Each step uses do. Use open with app (optional start_name, timeout_ms) to activate or launch and switch apps. Add url (http or https, optional private) to load a page in a new Chrome, Edge or Brave window, and the following steps work there. Use move/click with target (button, count, method auto/mouse/control for click), scroll with amount and optional target, type with text (method auto/keys/set), or key with chord like ctrl+s. Use drag with path (2–200 physical points, at most 7500 pixels) and optional over. Use set with a named target and value (1–200 characters). Use wait with for (gone, timeout_ms) or expect with a unique for selector (enabled, text_contains, text_equals). Use sign_in with site (like github.com, once per plan, wait or expect right after) to have the user sign in on the page in front and click Continue, up to 2 minutes. Use screenshot with optional area, monitor, max_side and window-only allow_unchecked. Select by exact name/id and optional role, or at [physical x,y] with optional over selector. Wait/expect also accept role alone. Reuse id only with the identical plan. Example

```json
{"id":"edit-01","plan":{"app":"notepad.exe","steps":[{"do":"open","app":"notepad.exe"},{"do":"wait","for":{"role":"Document"}},{"do":"expect","for":{"role":"Document"},"enabled":true,"text_equals":""},{"do":"type","text":"Hello"}]}}
```

## Pictures with plan results

MCP plans return one picture up to 800 pixels on the longest side, before `after` restores, minimizes or closes windows. Set `"picture":false` to skip it. CLI plans default to false and refuse true. Plans that sent input can spend up to 750 ms waiting for the image to settle. The whole picture adds at most 3 seconds of waiting within the existing plan limits. If the picture fails, the summary says `picture=unavailable` and the plan outcome stays the same.

Window pictures combine the main window and its frontmost eight visible same-process owned popups. Gray fills gaps in the frame union. `popups_missing` counts omitted popups. Windows are captured individually and password fields are blacked out even if a popup covers them. Blocked apps and password managers are excluded. A window with an incomplete password scan is refused or omitted. Only explicit window screenshots and `look` accept `allow_unchecked`. Settling frames are discarded in memory. Result pictures are omitted on user stops, approval refusal or timeout, password-field or password-manager refusals, secure desktops, unsuccessful plans that started sign-in, plans with no pinned window, and when the last successful step already took a window screenshot.

## Working alongside a plan

MCP picks the frontmost window of each app on first use, or the one selected by `open`. Later steps stay with that window and its owned windows. Closing it or losing its identity stops the plan. Use a separate plan to work in another window of the same app.

* A single left click defaults to `"method":"auto"`. It can invoke a control, toggle a checkbox, select a tab, list item or radio button, or expand or collapse a menu or combo box. It also checks nearby ancestors, so a label inside a button can work. Text boxes, sliders, scroll bars and old-style Win32 menus and toolbars always use the mouse. For those menus Windows would move the real mouse itself. The blue pointer moves independently of the real mouse. Prefer a unique selector for a covered window. A covered coordinate cannot identify a background control.
* Use `"method":"control"` to refuse if the control route is unavailable. Use `"method":"mouse"` to require the mouse. Auto uses the mouse for other buttons, double clicks and missing patterns. The report gives the method. An accepted control call is `not_verified`. Some apps report success without reacting. Use wait or expect to check the effect. A failed or timed-out call may still take effect and is reported as partial with result unknown. There is no second click.
* Control clicks, direct text setting in a proven empty field, wait, expect and window screenshots can run in the background. Window capture works through a covering window but refuses a minimized window. Direct set needs a verifiable focused control in the app. Automatic typing considers direct set from 100 characters. Use `"method":"set"` to require it. If the field cannot be proven in the background, set runs in the foreground instead. Background setting never sends a caret shortcut.
* **Work in front** in the tray menu is on by default. A plan then brings its window forward at the first step, after the usual pause in your input, keeps it there between steps, and returns your window at the end. Background steps still use no mouse, and your own input does not stop them. Turn it off to have those steps run behind your window. The choice is a file named `behind` next to `settings.json`.
* **Slow pointer** in the tray menu is on by default. Before a click, a `set` or the start of a drag, the blue pointer glides to the target in 400 ms and rests there for 200 ms. This time does not count against the plan's 60 seconds or the reported times, but it does count against the 170 seconds. The target is checked again afterwards. Turn it off for long plans. The choice is a file named `quick` next to `settings.json`.
* **Show in recordings** in the tray menu is off by default, so screenshots and screen recordings leave out the card, the blue pointer and the text at the top. Turn it on to record a demo, and off again afterwards. While it is on, the card also appears in whole-screen pictures sent to Claude and can cover part of the screen there. Window pictures are not affected. The card can show text from the plan. Past plans always stays hidden. The choice is a file named `recordable` next to `settings.json`.
* A page opened with `url` always stays in front until the plan ends, because Chrome hides a covered page from other programs.
* Ordinary input is fine during background work. If you are using the same app, changes wait for inactivity. Reads continue. Esc always stops a monitored plan and sets the pause marker. DeskLeash turns off the UI Automation default that focuses a control before pressing it, because that brought apps such as Calculator to the front. Some apps may still come forward by themselves. The runner attempts to return focus once. An app that was just opened often comes forward again when it has loaded, so that is corrected up to three times in the first three seconds. After the last step a plan that opened an app waits up to a second for this, and a plan that ends with a background press waits 150 ms.
* Real mouse and keyboard input, screen screenshots and opening an app that needs activation use the foreground. The runner waits for inactivity and remembers your window before activation. Consecutive foreground steps share that turn. User input stops them. Before returning to background work the runner tries to restore your window if it still exists and you have not switched away.
* The 60-second execution budget excludes waits for you, including approvals. The overall limit is 170 seconds including those waits, because the chat gives up on a call after 180 seconds and restarts the server. Provider calls already in progress can finish later.

The plan's optional `after` choice appears on the card. The default `back` returns to your window and leaves the plan's windows open. Use `stay` to show the last window. On success only, `minimize` or `close` can affect the exact last window if the plan opened it. A plan without an open step cannot request either. An existing window, including one that gained a tab, or an unproven launch is skipped and reported. Close posts one WM_CLOSE and waits up to two seconds. A remaining window or save question is left alone. Stops and failures use back.

CLI `run` uses the same click and after choices. It keeps the foreground requirement and input stops throughout.

## Settings and control

A missing `%USERPROFILE%\.deskleash\settings.json` uses these defaults.

```json
{"blocked_apps":[],"idle_ms":2000,"idle_wait_ms":30000}
```

Use executable base names such as `example.exe`. The server reloads settings per call and refuses desktop work on invalid settings. The CLI shares the application block list. Only MCP plans wait for user inactivity. The initial gate applies only to a first foreground step. It checks every 50 ms or sooner at the deadline. It checks held keys and buttons even when the requested idle time is zero. An input event during journal or COM setup can still prevent dispatch.

Use `deskleash pause` to set the persistent marker. A user Esc stop during a monitored plan also sets it. The server continues to accept `status` and `look`. To clear it, choose Resume from the tray or run `deskleash resume` in an interactive console and type `resume`. Pause is cooperative. Other programs, edits to the data directory, a changed user or environment, and older binaries are outside its control. If the marker cannot be written after Esc, the process stays paused but other processes might miss it.

## Replays and cancellation

A tool's plan ID is separate from its JSON-RPC request ID. Use the latter for `notifications/cancelled`. Cancellation and EOF stop future batches at the runner's checkpoints. Windows may still deliver an accepted batch or complete an in-flight call. Inspect the desktop before deciding what to do next.

The plan mutex serializes execution. A separate journal mutex protects atomic replacement of `plans.json`. The server records the ID, CNG SHA-256 of the JSON plan with sorted keys, Unix start time in milliseconds and outcome. A durable started record is required before dispatch. With that record but no completion, the server refuses to repeat the action. Validation failures and an initial idle timeout precede reservation.

The last 50 reports are cached in memory, with images for the newest three. Reports include up to four images totalling at most 8 MiB of PNG bytes before base64 encoding. The result picture reserves room in that budget and appears as the last image. Only the last 200 IDs are retained on disk. An evicted ID can be reused once it is also absent from memory. Deleting or replacing the journal loses that protection. Use a unique ID for each intended operation and never put private text in an ID.

## Opt-in desktop tests

Run only on an idle interactive desktop in a debug build. Build with `cargo build --workspace` first. The `live_side_` fixtures cover clicks, focus, untagged input, Esc, text selection by drag, set readback, and a simulated launch handoff with a real close request and save question. The seven `live_panel_` tests require both executables and no plan running in another chat. They use the real desktop, mouse and screen capture.

```powershell
cargo test --test live_mcp live_mcp_ -- --ignored --test-threads=1 --nocapture
cargo test --test live_mcp live_panel_ -- --ignored --test-threads=1 --nocapture
```

The tests create two dialogs, focus a test edit, list visible windows, inspect and photograph the background fixture, type into the foreground fixture, capture it, check replay, simulate Esc and exercise cancellation and EOF. They print elapsed times. The debug-only `DESKLEASH_TEST_HWND` selects an existing temporary `target/live-mcp-<HWND>` directory and restricts plans to the test window. The server checks that the window belongs to a live_mcp test binary under the debug profile. The real pause marker and settings remain read-only safeguards. The test writes its journal and simulated pause only in the temporary directory. Use `powershell -ExecutionPolicy Bypass -File tools\live-tests.ps1` to run every live test with the progress shown on the screen. The original fixture tests can explicitly opt out of the panel with `DESKLEASH_TEST_NO_PANEL=1` only alongside a validated fixture HWND. Release builds ignore both settings.
