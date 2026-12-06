# autocomplete: context-aware suggestions: tables, foreign-key joins, columns with types.
# needs: pg18
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/autocomplete.gif
Output site/public/media/autocomplete.webm
Output site/public/media/autocomplete.mp4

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
Ctrl+]
Type "6"
Sleep 500ms
Down
Sleep 300ms
Enter
Sleep 600ms
Enter
Sleep 400ms
Show

Sleep 500ms
Type "SELECT p.name, sum(oi.quantity) AS sold"
Escape
Enter
Type "FROM prod"
Sleep 1.2s
Enter
Type " p"
Escape
Enter
Type "JOIN "
Ctrl+Space
Sleep 1.8s
Screenshot docs/media/autocomplete.png
Enter
Sleep 500ms
Escape
Enter
Type "WHERE p."
Sleep 1.5s
Type "cat"
Sleep 800ms
Enter
Type " = 'lighting'"
Escape
Enter
Type "GROUP BY p.name ORDER BY sold DESC;"
Escape
Sleep 300ms
Ctrl+]
Type "5"
Sleep 2.5s
