"""Starts the packed server the way Claude does and checks its first answers.

Usage: python tools/smoke.py dist/DeskLeash.mcpb
It never touches the desktop. status is the only tool it calls.
"""
import json, pathlib, subprocess, sys, tempfile, zipfile

with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
    with zipfile.ZipFile(sys.argv[1]) as z:
        z.extractall(folder)
    manifest = json.loads((pathlib.Path(folder) / "manifest.json").read_text("utf-8"))
    config = manifest["server"]["mcp_config"]
    command = [part.replace("${__dirname}", folder) for part in [config["command"], *config["args"]]]
    calls = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list"},
        {"id": 3, "method": "tools/call", "params": {"name": "status", "arguments": {}}},
    ]
    server = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    answers = {}
    for call in calls:
        server.stdin.write(json.dumps({"jsonrpc": "2.0", **call}) + "\n")
        server.stdin.flush()
        if "id" in call:
            answer = json.loads(server.stdout.readline())
            answers[answer["id"]] = answer["result"]
    server.stdin.close()
    code = server.wait(timeout=30)
    info = answers[1]["serverInfo"]
    tools = sorted(t["name"] for t in answers[2]["tools"])
    print(info, tools, answers[3]["content"][0]["text"], f"exit {code}", sep="\n")
    assert info == {"name": "deskleash", "version": manifest["version"]}
    assert tools == sorted(t["name"] for t in manifest["tools"]) and code == 0
