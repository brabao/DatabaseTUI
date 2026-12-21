# mongodb: a MongoDB connection: the database, a collection's fields and indexes in the tree,
# a find with autocomplete run into the grid and shown as text, then the same database from
# the command line.
# needs: mongo
# Recorded by scripts/demos.sh (see demos/README.md).

Output docs/media/mongodb.gif
Output site/public/media/mongodb.webm
Output site/public/media/mongodb.mp4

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
# Hide the Files panel, give the result more rows and the tree more columns.
Ctrl+]
Type "1"
Ctrl+]
Type "1"
Sleep 200ms
Ctrl+]
Type "3"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "k"
Ctrl+]
Type "2"
Ctrl+]
Type "l"
Ctrl+]
Type "l"
Ctrl+]
Type "l"
Ctrl+]
Type "l"
Ctrl+]
Type "l"
Ctrl+]
Type "l"
Sleep 300ms
Show

Sleep 800ms
# The mongo connection: its databases, then shop's orders, their fields and indexes.
Down@150ms 3
Sleep 300ms
Enter
Sleep 1.2s
Down@150ms 4
Enter
Sleep 700ms
Down@150ms 2
Enter
Sleep 700ms
Down
Enter
Sleep 600ms
Down@100ms 9
Enter
Sleep 2s

# A console on mongo/shop, with the tree out of the way.
Ctrl+]
Type "2"
Sleep 200ms
Ctrl+T
Sleep 400ms
Ctrl+]
Type "6"
Sleep 600ms
Down@150ms 3
Sleep 300ms
Enter
Sleep 700ms
Enter
Sleep 600ms
Type "db.or"
Sleep 1.2s
Enter
Type `.find({status: "paid"}).sort({at: -1})`
Escape
Sleep 400ms
Ctrl+]
Type "5"
Sleep 2s

# The newest dates, then the documents as text.
Ctrl+]
Type "3"
Right@200ms 6
Sleep 1.2s
Type "t"
Sleep 2.5s

Ctrl+Q
Sleep 600ms
Type `databasetui query -c mongo "db.orders.countDocuments({status: 'open'})"`
Sleep 400ms
Enter
Sleep 2s
Screenshot docs/media/mongodb.png
Sleep 1s
