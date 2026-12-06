# session: quit and come back: tabs, text, connections, cursors and panels restored.
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/session.gif
Output site/public/media/session.webm
Output site/public/media/session.mp4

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
# Open monthly.sql.
Ctrl+]
Type "1"
Ctrl+]
Type "g"
Enter
Sleep 500ms
Down@50ms 4
Ctrl+]
Type "e"
Ctrl+T
Sleep 300ms
Ctrl+]
Type "6"
Sleep 500ms
Sleep 300ms
Enter
Sleep 600ms
Type "-- scratch: kept by the session, no file needed"
Escape
Enter
Type "SELECT * FROM customers LIMIT 5;"
Escape
Show

Sleep 1.2s
# Hide Files, give the bottom dock more room, then quit.
Ctrl+]
Type "1"
Sleep 300ms
Ctrl+]
Type "1"
Sleep 600ms
Ctrl+]
Type "k"
Sleep 120ms
Ctrl+]
Type "k"
Sleep 120ms
Ctrl+]
Type "k"
Sleep 120ms
Ctrl+]
Type "k"
Sleep 120ms
Ctrl+]
Type "k"
Sleep 120ms
Sleep 600ms
Ctrl+Q
Sleep 1.5s
Type "databasetui"
Sleep 300ms
Enter
Sleep 2.2s
Screenshot docs/media/session.png
Ctrl+]
Type "p"
Sleep 1s
Ctrl+]
Type "p"
Sleep 1.5s
