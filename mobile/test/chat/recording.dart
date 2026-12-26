// Trimmed detail and live snapshots. Adjacent deltas of one item are joined.
const recording = r'''{
  "host": "测试主机",
  "introduction": "introduction",
  "messages": [
    {
      "id": "130218084928585728",
      "role": "user",
      "prompt": "Create a file named note.txt in the current folder with the text hello, then tell me done.",
      "sender_name": "Owner",
      "turn_id": "130218084928585728",
      "owner_id": "u"
    },
    {
      "id": "130218113663762432",
      "role": "assistant",
      "prompt": "✅ AGENTS.md loaded 🎉\n\nI’ll check the current folder and verify the exact text locally. This conversation can’t deliver attachments because files aren’t collected from the chosen directory.\n\n✅ AGENTS.md loaded 🎉\n\nDone. Verified `note.txt` contains exactly `hello`.",
      "sender_name": "测试助手",
      "turn_id": "130218084928585728",
      "owner_id": "u"
    }
  ],
  "decision": true,
  "rows": [
    {
      "sequence": 43,
      "event": {
        "item_id": "msg_0e4772c4794bc262016b2f74100afc87d0a9b6207e7b6eb428",
        "replace": false,
        "text": "✅ AGENTS.md loaded 🎉\n\nI’ll check the current folder and verify the exact text locally. This conversation can’t deliver attachments because files aren’t collected from the chosen directory.",
        "type": "text"
      }
    },
    {
      "sequence": 85,
      "event": {
        "input": "\"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -NoProfile -Command '$ErrorActionPreference='\"'Stop'; \"'$path=Join-Path (Get-Location) '\"'note.txt'; if (\"'!(Test-Path -LiteralPath $path)) { [IO.File]::WriteAllText($path,'\"'hello') }; if ([BitConverter]::ToString([IO.File]::ReadAllBytes(\"'$path)) -ne '\"'68-65-6C-6C-6F') { throw 'Different contents' }; Get-Content -LiteralPath \"'$path -Raw'",
        "item_id": "exec-d6ce8070-ff7e-4f58-b301-64d2a434bedc",
        "name": "commandExecution",
        "state": "running",
        "type": "tool"
      }
    },
    {
      "sequence": 86,
      "event": {
        "input": {
          "command": "\"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -NoProfile -Command '$ErrorActionPreference='\"'Stop'; \"'$path=Join-Path (Get-Location) '\"'note.txt'; if (\"'!(Test-Path -LiteralPath $path)) { [IO.File]::WriteAllText($path,'\"'hello') }; if ([BitConverter]::ToString([IO.File]::ReadAllBytes(\"'$path)) -ne '\"'68-65-6C-6C-6F') { throw 'Different contents' }; Get-Content -LiteralPath \"'$path -Raw'",
          "cwd": "D:\\bed\\project"
        },
        "request_id": "c1c7254a-234c-4a38-97a7-b6b6428fc125:1",
        "tool": "item/commandExecution/requestApproval",
        "type": "approval"
      }
    },
    {
      "sequence": 87,
      "event": {
        "allowed": true,
        "request_id": "c1c7254a-234c-4a38-97a7-b6b6428fc125:1",
        "type": "decision_sent"
      }
    },
    {
      "sequence": 88,
      "event": {
        "duration_ms": 237,
        "input": "\"C:\\\\WINDOWS\\\\System32\\\\WindowsPowerShell\\\\v1.0\\\\powershell.exe\" -NoProfile -Command '$ErrorActionPreference='\"'Stop'; \"'$path=Join-Path (Get-Location) '\"'note.txt'; if (\"'!(Test-Path -LiteralPath $path)) { [IO.File]::WriteAllText($path,'\"'hello') }; if ([BitConverter]::ToString([IO.File]::ReadAllBytes(\"'$path)) -ne '\"'68-65-6C-6C-6F') { throw 'Different contents' }; Get-Content -LiteralPath \"'$path -Raw'",
        "item_id": "exec-d6ce8070-ff7e-4f58-b301-64d2a434bedc",
        "name": "commandExecution",
        "output": {
          "exit_code": 0,
          "text": "hello\r\n",
          "truncated": false
        },
        "state": "finished",
        "type": "tool"
      }
    },
    {
      "sequence": 89,
      "event": {
        "item_id": "msg_0e4772c4794bc262016b2f745e2e3487d0beb484dbc953dc1c",
        "replace": false,
        "text": "✅ AGENTS.md loaded 🎉\n\nDone. Verified `note.txt` contains exactly `hello`.",
        "type": "text"
      }
    }
  ]
}''';
