# ssh-tunnel: a connection through an SSH bastion: ~/.ssh/config, host key, test.
# needs: ssh
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/ssh-tunnel.gif
Output site/public/media/ssh-tunnel.webm
Output site/public/media/ssh-tunnel.mp4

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

Sleep 600ms
Ctrl+]
Type "2"
Sleep 300ms
Type "a"
Sleep 600ms
Type "warehouse"
Tab
Right
Sleep 300ms
Tab
Type "pg18"
Tab
Tab
Type "demo"
Tab
Type "demo"
Tab
Right
Tab
Type "dbtui"
Tab@100ms 4
Right
Sleep 400ms
Tab
Type "bastion"
Sleep 2s
Ctrl+T
Sleep 3s
Type "y"
Sleep 1.5s
Screenshot docs/media/ssh-tunnel.png
Sleep 1.5s
Enter
Sleep 800ms
Ctrl+]
Type "G"
Sleep 300ms
Enter
Sleep 1.2s
Down
Enter
Sleep 600ms
Down
Down
Enter
Sleep 2.5s
