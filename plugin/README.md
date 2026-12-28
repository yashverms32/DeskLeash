# DeskLeash as a Claude plugin

Most people should use `DeskLeash.mcpb` from the releases page. This folder is for a plugin that runs a `deskleash.exe` you installed yourself.

1. Put `deskleash.exe` and `deskleash-panel.exe` in one folder.
2. Run `python tools/package.py --plugin C:\path\to\deskleash.exe`. The path is written into the plugin.
3. Upload `dist/DeskLeash-plugin.zip` in Claude under Customize, Plugins.

To update the programs, turn the plugin off, copy both new files into the folder and turn it on again.
