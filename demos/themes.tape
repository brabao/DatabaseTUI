# themes: the dark and light palettes, and single colors overridden in config.toml.
# needs: pg18
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/themes.gif
Output site/public/media/themes.webm
Output site/public/media/themes.mp4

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
Type "cd ~/config && clear"
Enter
Show

Hide
Type "cp themes/dark.toml config.toml && clear"
Enter
Sleep 300ms
Show

Type "cat config.toml"
Enter
Sleep 1.5s
Type "databasetui"
Enter
Sleep 1s
Hide
# Connect to shop once (its password is asked for once per run).
Ctrl+]
Type "2"
Down
Enter
Sleep 600ms
Type "demo"
Enter
Sleep 1.2s
Enter
Sleep 200ms
Escape
Sleep 200ms
# Open revenue.sql (and close the empty console-1).
Ctrl+]
Type "1"
Ctrl+]
Type "g"
Down
Enter
Sleep 500ms
Ctrl+]
Type "p"
Ctrl+W
Sleep 300ms
Sleep 300ms
Show

Ctrl+]
Type "5"
Sleep 2.5s
Ctrl+Q
Sleep 300ms
Hide
Type "printf '\e]11;#ffffff\a\e]10;#24292f\a\e]12;#0e7490\a'"
Enter
Type "cp themes/light.toml config.toml && clear"
Enter
Sleep 300ms
Show

Type "cat config.toml"
Enter
Sleep 1.5s
Type "databasetui"
Enter
Sleep 1s
Hide
# Connect to shop once (its password is asked for once per run).
Ctrl+]
Type "2"
Down
Enter
Sleep 600ms
Type "demo"
Enter
Sleep 1.2s
Enter
Sleep 200ms
Escape
Sleep 200ms
# Open revenue.sql.
Ctrl+]
Type "1"
Ctrl+]
Type "g"
Down
Enter
Sleep 500ms
Sleep 300ms
Show

Ctrl+]
Type "5"
Sleep 2.5s
Screenshot docs/media/themes.png
Ctrl+Q
Sleep 300ms
Hide
Type "printf '\e]111\a\e]110\a\e]112\a'"
Enter
Type "cp themes/custom.toml config.toml && clear"
Enter
Sleep 300ms
Show

Type "cat config.toml"
Enter
Sleep 1.5s
Type "databasetui"
Enter
Sleep 1s
Hide
# Connect to shop once (its password is asked for once per run).
Ctrl+]
Type "2"
Down
Enter
Sleep 600ms
Type "demo"
Enter
Sleep 1.2s
Enter
Sleep 200ms
Escape
Sleep 200ms
# Open revenue.sql.
Ctrl+]
Type "1"
Ctrl+]
Type "g"
Down
Enter
Sleep 500ms
Sleep 300ms
Show

Ctrl+]
Type "5"
Sleep 2.5s
Ctrl+Q
Sleep 300ms
Sleep 300ms
