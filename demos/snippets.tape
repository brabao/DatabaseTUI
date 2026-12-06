# snippets: snippets with fields to fill in, and completion inside the fields.
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/snippets.gif
Output site/public/media/snippets.webm
Output site/public/media/snippets.mp4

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
Ctrl+]
Type "6"
Sleep 500ms
Sleep 300ms
Enter
Sleep 600ms
Show

# The list offers the snippet; Tab expands it and selects its first field.
Sleep 500ms
Type "selw"
Sleep 1.2s
Tab
Sleep 1.2s
# In a field, Ctrl+Space lists the names that fit, Tab takes one, and the
# next Tab moves to the next field.
Type "ord"
Sleep 300ms
Ctrl+Space
Sleep 900ms
Tab
Sleep 300ms
Tab
Sleep 400ms
Type "total > 440"
Sleep 600ms
Tab
Sleep 600ms
Type "id, total, no"
Sleep 300ms
Ctrl+Space
Sleep 900ms
Tab
Sleep 300ms
Tab
Sleep 500ms
Ctrl+]
Type "5"
Sleep 1.5s
Ctrl+]
Type "G"
Escape
Enter
Enter
Type "grp"
Sleep 1s
Tab
Sleep 1s
Type "ord"
Sleep 300ms
Ctrl+Space
Sleep 900ms
Tab
Sleep 300ms
Tab
Sleep 400ms
Type "customer_"
Sleep 300ms
Ctrl+Space
Sleep 1.2s
Screenshot docs/media/snippets.png
Tab
Sleep 400ms
Tab
Sleep 500ms
Ctrl+]
Type "5"
Sleep 2.5s
