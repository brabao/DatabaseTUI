# mouse: the mouse: files, tabs, result cells, ranges, dividers and the wheel.
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/mouse.gif
Output site/public/media/mouse.webm
Output site/public/media/mouse.mp4

Set Shell bash
Set FontFamily "JetBrains Mono"
Set FontSize 16
Set Width 1280
Set Height 720
Set Padding 16
Set TypingSpeed 40ms
Set CursorBlink false
Set Theme { "name": "databasetui-dark", "background": "#13151b", "foreground": "#d0d4dc", "cursor": "#56b6c2", "selection": "#1f4a7a", "black": "#16181d", "red": "#f7768e", "green": "#9ece6a", "yellow": "#e0af68", "blue": "#7aa2f7", "magenta": "#e06c9f", "cyan": "#56b6c2", "white": "#d0d4dc", "brightBlack": "#585b63", "brightRed": "#f7768e", "brightGreen": "#9ece6a", "brightYellow": "#e0af68", "brightBlue": "#7aa2f7", "brightMagenta": "#e06c9f", "brightCyan": "#56b6c2", "brightWhite": "#ffffff" }
Env COLORTERM truecolor

Hide
Type "export HOME=$DATABASETUI_HOME PS1='$ ' && cd && clear"
Enter
Type "databasetui"
Enter
Sleep 1.5s
# Open top-customers.sql (and close the empty console-1).
Ctrl+]
Type "1"
Ctrl+]
Type "g"
Down
Down
Enter
Sleep 500ms
Ctrl+]
Type "p"
Ctrl+W
Sleep 300ms
Ctrl+]
Type "5"
Sleep 500ms
Show

Sleep 1s
# Double click a file, run it with ▶ on the editor's header, click a tab.
Ctrl+]
Type@0ms "mC 6 2."
Sleep 1.2s
Ctrl+]
Type@0ms "mc 39 2."
Sleep 1.5s
Ctrl+]
Type@0ms "mc 40 1."
Sleep 1.2s
# A cell, a range, the viewer of a value.
Ctrl+]
Type@0ms "mc 32 23."
Sleep 700ms
Ctrl+]
Type@0ms "md 32 23 58 27."
Sleep 1.2s
Ctrl+]
Type@0ms "mC 58 25."
Sleep 1.8s
Escape
Sleep 600ms
# ⤓ (Export) of the result opens the export dialog.
Ctrl+]
Type@0ms "mc 41 20."
Sleep 1.8s
Escape
Sleep 600ms
# Two dividers, the wheel.
Ctrl+]
Type@0ms "md 70 20 70 11."
Sleep 1s
Ctrl+]
Type@0ms "md 26 8 34 8."
Sleep 1s
Ctrl+]
Type@0ms "mw 60 24."
Sleep 300ms
Ctrl+]
Type@0ms "mw 60 24."
Sleep 1s
# The Output tab, and its entry opened in a new console.
Ctrl+]
Type@0ms "mc 112 11."
Sleep 1.5s
Screenshot docs/media/mouse.png
Ctrl+]
Type@0ms "mC 60 12."
Sleep 2s
# + of the tab bar opens a new tab.
Ctrl+]
Type@0ms "mc 95 1."
Sleep 1.5s
