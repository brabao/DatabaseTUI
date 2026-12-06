# connections: adding a PostgreSQL connection, testing it and browsing its schema.
# needs: pg18
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/connections.gif
Output site/public/media/connections.webm
Output site/public/media/connections.mp4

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
Show

Sleep 800ms
Ctrl+]
Type "2"
Sleep 400ms
Type "a"
Sleep 800ms
Type "analytics"
Tab
Right
Sleep 400ms
Tab
Type "localhost"
Tab
Backspace@60ms 4
Type "54318"
Tab
Type "demo"
Tab
Type "demo"
Tab
Right
Sleep 300ms
Tab
Type "dbtui"
Tab
Sleep 400ms
Ctrl+T
Sleep 2s
Screenshot docs/media/connections.png
Enter
Sleep 800ms
Ctrl+]
Type "G"
Sleep 300ms
Enter
Sleep 1s
Down
Enter
Sleep 700ms
Down
Down
Enter
Sleep 700ms
Down
Enter
Sleep 700ms
Down
Enter
Sleep 2.5s
