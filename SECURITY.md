# Security

DeskLeash lets an AI use your mouse and keyboard. This page says what holds it back and what doesn't.

## Report a problem

Please don't open a public issue. Use **Report a vulnerability** on the repository's Security tab. Only the maintainer can read it. This is a one-person project, so an answer can take a few days. Only the newest version gets fixes.

The most useful reports show a way to:

- press a button that the card should have asked about
- answer the card without a real mouse click
- read a password field or a password manager's window
- keep going after Esc

## What protects you

- **You see it.** Every plan from a chat shows its steps on the card before it starts. If the card can't appear, the plan doesn't run.
- **You can stop it.** Esc stops a plan and pauses DeskLeash until you resume it.
- **It asks.** Terminals, drags in File Explorer and buttons with risky words need your click. Clicks made by software don't count.
- **It checks.** A step runs only in the window it was planned for. If the window, program or control changes, the plan stops.
- **Passwords are left out.** Password fields are blacked out, and a picture is refused when the search for them can't finish, unless Claude asks for an unchecked window picture. Windows of known password managers aren't read.
- **Plans can't open some programs**, such as Registry Editor, Task Manager and Windows Settings. If one is already open, this block doesn't apply.

## What it can't protect you from

- **Tricks on the screen.** A web page or message can contain text written to mislead an AI. Claude is told to treat screen text as data, but that isn't a guarantee.
- **Risky steps it doesn't recognize.** The check is a list of words. It misses icons without a name, unusual labels, and foreign words on an English Windows.
- **Private things on the screen.** Anything visible in a window that Claude reads can end up in your chat, including secrets shown as normal text.
- **What you approve.** After you allow a terminal, a command can do anything your Windows account can.
- **Other software on your PC.** A program that already runs as you can change DeskLeash's files and settings.
- **Password managers it doesn't know**, and changed shortcuts of those it knows. The known ones are listed in [MCP.md](MCP.md#signing-in).

## Good habits

- Close windows with private information before you start.
- Stay at the computer while a plan runs, and read the card before you click Allow once.
- Block apps it should never touch, such as your bank's.
- Download DeskLeash only from this repository's releases page, and compare the checksum.
