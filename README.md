# DeskLeash

DeskLeash lets Claude work in your Windows apps while you watch. You ask for something in a chat, and Claude opens the app, clicks, types and checks the result on your PC. A card shows each step, and Esc stops it.

![How DeskLeash works](docs/how-it-works.png)

**This is a beta.** It has been used on one Windows 11 laptop. It can click the wrong thing, so don't use it for anything you can't undo.

## What you need

- Windows 11, 64-bit. Windows 10 from version 2004 might work, but nobody has tested it.
- The [Claude desktop app](https://claude.com/download).
- The WebView2 runtime from Microsoft. Windows 11 already has it. [Download it here](https://developer.microsoft.com/microsoft-edge/webview2/) if the card doesn't appear.

You don't need administrator rights.

## Install

1. Download `DeskLeash.mcpb` from the [releases page](https://github.com/yashverms32/DeskLeash/releases).
2. In the Claude app, open **Settings**, then **Extensions**, then **Advanced settings**, and choose **Install Extension**.
3. Pick the file and confirm. A DeskLeash icon appears near the clock.
4. Ask Claude: "Use DeskLeash to open Calculator and work out 12 times 8."

The programs aren't code signed yet, so Windows may warn you about an unknown publisher. To check your download, compare the result of this command with `SHA256SUMS.txt` on the releases page:

```powershell
Get-FileHash .\DeskLeash.mcpb
```

The releases page also has `deskleash-skill.zip`. It is optional. It gives Claude longer advice on writing good plans, and you can upload it in Claude's settings as a skill.

## Stay in control

- **Stop:** press Esc in any window. DeskLeash stops and stays paused until you choose **Resume** in the menu of the icon near the clock.
- **Approve:** the card asks before a plan uses a terminal, drags files in File Explorer, or presses a button with a word like Send, Buy, Delete or Accept. Only a real mouse click on the card counts.
- **Sign in yourself:** Claude can open a login page, but you type the password. DeskLeash reads nothing until you click Continue.
- **Block an app:** choose **Blocked apps** in the same menu.

That menu also has these choices:

| Choice | At first | What it does |
| --- | --- | --- |
| Work in front | on | Keeps the app that Claude uses in front, so you can watch |
| Slow pointer | on | Moves the blue pointer slowly enough to follow |
| Show in recordings | off | Lets screen recordings show the card and the pointer |

## What it sees, and where that goes

Claude gets text and pictures of the windows it works in, and they become part of your chat. Anthropic handles them like anything else you send to Claude. Close private windows first.

DeskLeash has no account, no ads and no tracking, and it has no network code of its own. Your settings and the IDs and results of the last 200 plans are in `%USERPROFILE%\.deskleash`.

Password fields are blacked out in window pictures. Windows of the password managers it knows are never read or used. [SECURITY.md](SECURITY.md) explains what this does and doesn't protect.

## Limits

- The list of risky words is English. On a Windows in another language, the card asks before every named button instead. A foreign page on an English Windows isn't covered.
- It doesn't notice a risky button that has no name, such as some icons.
- It can't use programs that run as administrator, or the password managers it knows.
- It can't open Windows Settings, but it can use a Settings window that is already open.
- It works best with apps that name their buttons for screen readers. Games and drawing areas need coordinates from a picture, which is less exact.
- It is careful, not fast. A calculation takes about 10 seconds.

## Compared with Skydive

These are times from a first, small test against OpenAI's Skydive, on one laptop in December 2026. DeskLeash had 6 runs and Skydive had 3. DeskLeash ran with Claude Opus 5.6 and Sonnet 5.6.

| | DeskLeash | Skydive |
| --- | --- | --- |
| Calculator | 10 to 12 s | 4 to 8 s |
| Web form with six fields | 17 to 22 s | about 8 s |
| Correct results | 6 of 6 | 3 of 3 |
| Wrong actions on the way | 0 | 1 |

Skydive is faster. That is too few runs to say more. You can repeat the test with [bench/run.py](bench/run.py).

## Update and remove

- **Update:** install the new `.mcpb` file the same way.
- **Remove:** uninstall DeskLeash under Settings, Extensions in the Claude app. Then delete the folder `%USERPROFILE%\.deskleash`. A small cache named `local.deskleash.panel` can stay in the Claude app's own data.

## If something doesn't work

| What you see | What to do |
| --- | --- |
| The install window closes and nothing happens | This is a [known problem](https://github.com/modelcontextprotocol/mcpb/issues/281) in some versions of the Claude app. Rename the file to `DeskLeash.zip`, unpack it, and choose **Install Unpacked Extension** in the same place |
| `paused by the user` | Choose **Resume** in the menu of the icon near the clock |
| `cannot start deskleash-panel.exe` | Install WebView2 (see above) and restart the Claude app |
| `user is busy` | Leave the mouse and keyboard alone for two seconds |
| `password manager window` | This is on purpose. Do that step yourself |

Anything else: [open an issue](https://github.com/yashverms32/DeskLeash/issues). Issues are public, so leave out private text and pictures.

## Use it in Claude Code

Unpack the `.mcpb` file as a zip, keep both programs together, and run:

```powershell
claude mcp add deskleash -- C:\path\to\server\deskleash.exe mcp
```

## Build it yourself

You need [Rust](https://rustup.rs) with the Visual Studio C++ build tools, and Python 3.11 or newer.

```powershell
cargo test --workspace
python tools/package.py
```

The finished files are in `dist`. `tools\live-tests.ps1` runs more tests on your real desktop and takes about two minutes, hands off. [MCP.md](MCP.md) describes every step a plan can have and how the parts work together.

DeskLeash is written in Rust. The card and pointer use Tauri. Most of the code was written with AI coding tools (Claude and Codex), under the author's direction and testing.

## License

[MIT](LICENSE). DeskLeash is an independent project. It isn't made or endorsed by Anthropic, OpenAI or Microsoft.
