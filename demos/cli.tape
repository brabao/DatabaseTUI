# cli: the command line: the tables of a saved connection, a query read from a file and
# printed as Markdown, and a write refused by the read-only default (exit code 3).
# Recorded by scripts/demos.sh (see demos/README.md).

Output docs/media/cli.gif
Output site/public/media/cli.webm
Output site/public/media/cli.mp4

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
Type "export HOME=$DATABASETUI_HOME PS1='$ ' && cd"
Enter
Type `printf '%s\n' 'select c.name, round(sum(o.total), 2) as spent' 'from orders o join customers c on c.id = o.customer_id' 'group by c.id order by spent desc limit 5' > top.sql && clear`
Enter
Show

Sleep 600ms
Type "databasetui tables -c local"
Sleep 300ms
Enter
Sleep 1.5s
Type "cat top.sql"
Sleep 300ms
Enter
Sleep 1.2s
Type "databasetui query -c local --file top.sql --format markdown"
Sleep 400ms
Enter
Sleep 2.5s
Screenshot docs/media/cli.png
Sleep 1s
Type `databasetui query -c local "delete from orders"; echo "exit $?"`
Sleep 400ms
Enter
Sleep 4s
