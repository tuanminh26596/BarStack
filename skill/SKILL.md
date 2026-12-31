---
name: barstack
description: >-
  Puts entries into BarStack, the user's taskbar groups that pop up on click, through the `barstack` CLI: add a
  project's app, dev script, folder or web page to a group, create, rename or reorder groups, take over existing taskbar
  pins. Use when the user wants something they build or use to be one click away on the taskbar ("thêm vào taskbar",
  "thêm dự án này vào BarStack", "gộp icon taskbar", "tạo cụm", "cho app này vào cụm", "barstack"). Not for changing
  BarStack's own source code.
---

# BarStack

`barstack ls` shows groups, items and whether the app runs. Changes, new groups included, are on the taskbar at once; no pinning, no restart.
Items are named by id (first column of `ls`), groups by id or name. `barstack <command> --help` has the flags.

## Add a project

1. `barstack ls` and pick the group that fits. Create one (`--create`) only if none does.
2. Find what the user really starts: the built or installed program first, then the launcher script (`.bat`, `.cmd`,
   `.pyw`), then a dev command. Read the project's README or package file; do not guess.
3. Add it, one entry for each thing the user opens by hand (usually 1 to 3), with a short name (two lines of about
   12 characters are visible):

```
barstack add <group> "D:\path\app.exe" --name "My app"
barstack add <group> "E:\proj\start.bat" --name "Proj" --icon "E:\proj\assets\logo.png"
barstack add <group> --run "npm run dev" --cwd "E:\proj" --name "Proj dev"
barstack add <group> http://localhost:3000 --name "Proj web"
```

## Traps

- Same name in the same group updates the entry, so repeating a command is safe. A new name makes a second entry:
  rename with `set <id> --name`.
- `--run` opens a terminal that stays open. For a GUI program pass the program itself, not `--run`.
- Without `--icon`, scripts, terminal commands and URLs show a coloured tile with initials. Pass the project's own
  `.ico` or `.png` when it has one.
- Do not point at build output that gets cleaned (`target\debug`, temporary worktrees); prefer an installed copy or `dist`.
- Store apps: `Get-StartApps` in PowerShell gives the AppID, then `barstack add <group> "shell:AppsFolder\<AppID>" --name X`.
- `barstack pins` lists what is pinned to the taskbar; `add` with the `.lnk` path copies it.
- `launch <item>` switches to the item's window or starts it; `launch <group> --all` starts everything in the group that
  is not running. Only when the user asks: it opens windows on their screen. So do `open` and `manage`.
- `rm` and `group rm --yes` delete entries the user arranged: only when asked. The previous config is `config.json.bak`
  in `%APPDATA%\BarStack`.
