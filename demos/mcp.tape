# mcp: an AI agent using `databasetui mcp`: it lists the tables, runs a query and asks
# before the write it runs with `execute`. The client is demos/mcp_agent.py (`agent` on the
# tape's PATH, see scripts/demos.sh): the questions and answers are scripted, the tool
# calls and their results are real, and so are the figures in the answers.
# Recorded by scripts/demos.sh (see demos/README.md).

Output docs/media/mcp.gif
Output site/public/media/mcp.webm
Output site/public/media/mcp.mp4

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
Show

Sleep 600ms
Type "agent"
Sleep 300ms
Enter
Sleep 1.2s
Type "Which customers spent the most?"
Sleep 400ms
Enter
Sleep 5s
Type "Add a note to order 7: priority shipping"
Sleep 400ms
Enter
Sleep 1.5s
Screenshot docs/media/mcp.png
Sleep 1s
Type "y"
Sleep 300ms
Enter
Sleep 4s
