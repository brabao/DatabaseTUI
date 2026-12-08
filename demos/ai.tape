# ai: the AI agent finds why a query is slow, proposes an index, creates it in Free mode, measures again; you commit.
# needs: ai
# The model's side is replayed by demos/ai_replay.py from demos/ai/index-advice.json
# (no API key); the queries run for real on pg18, so every figure shown is real.
# Recorded by scripts/demos.sh (see demos/README.md). `Ctrl+]` followed by
# a code is a key VHS cannot type, sent by demos/keys.py: `1`-`9` = F1-F9,
# `p`/`n` = Ctrl+PgUp/PgDn, `g`/`G` = Ctrl+Home/End, `e` = End,
# `J`/`K`/`H`/`L` = Shift+arrows, `j`/`k`/`h`/`l` = Alt+Shift+arrows,
# `F` = Alt+Shift+F, `m….` = a mouse event.

Output docs/media/ai.gif
Output site/public/media/ai.webm
Output site/public/media/ai.mp4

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
# The slow query in console-1, run once on shop (its password is asked for
# once per run).
Type "SELECT kind, count(*) FROM order_events WHERE order_id = 4242 GROUP BY kind;"
Sleep 300ms
Ctrl+]
Type "5"
Sleep 800ms
Down
Enter
Sleep 800ms
Type "demo"
Enter
Sleep 1.2s
# The database: dbtui.
Enter
Sleep 2s
# A taller bottom dock for the conversation: its top border dragged up.
Ctrl+]
Type@0ms "md 70 20 70 13."
Sleep 500ms
Show

Sleep 1.2s
# The AI tab of the bottom dock.
Ctrl+]
Type@0ms "mc 119 13."
Sleep 1.2s
Type "Why is this query slow? Suggest an index."
Sleep 500ms
Enter
Sleep 1.5s
# The notice of what leaves the machine: [Confirm Enter].
Ctrl+]
Type@0ms "mc 26 19."
Sleep 14s
# Free mode with the ◐ button on the AI border, then the go-ahead.
Ctrl+]
Type@0ms "mc 35 13."
Sleep 1.5s
Type "Go ahead, create it and measure again."
Sleep 500ms
Enter
Sleep 10s
Screenshot docs/media/ai.png
Sleep 1.5s
# The ✓ (Commit) of the AI border: the index becomes permanent.
Ctrl+]
Type@0ms "mc 38 13."
Sleep 3s
