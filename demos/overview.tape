# overview: editor, result, autocomplete and EXPLAIN ANALYZE on PostgreSQL.
# needs: pg18
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/overview.gif
Output site/public/media/overview.webm
Output site/public/media/overview.mp4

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
# Open the shop schema in the tree.
Down
Enter
Sleep 500ms
Down
Down
Enter
Sleep 500ms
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
Show

Sleep 1.5s
# Run the query with [▶ Run F5] on the editor's border.
Ctrl+]
Type@0ms "mc 30 19."
Sleep 2.5s

Ctrl+T
Sleep 400ms
Ctrl+]
Type "6"
Sleep 500ms
Down
Sleep 300ms
Enter
Sleep 600ms
Enter
Sleep 400ms
Type "SELECT c.name, count(*) AS orders, sum(o.total) AS spent"
Escape
Enter
Type "FROM customers c"
Escape
Enter
Type "JOIN "
Ctrl+Space
Sleep 1.5s
Enter
Sleep 400ms
Escape
Enter
Type "GROUP BY c.name"
Escape
Enter
Type "ORDER BY spent DESC LIMIT 10;"
Escape
Sleep 300ms
Ctrl+]
Type "5"
Sleep 2.5s

Alt+E
Sleep 2s
Screenshot docs/media/overview.png
Ctrl+]
Type "3"
Sleep 500ms
Down
Sleep 500ms
Down
Sleep 500ms
Down
Sleep 2.5s
