---
title: Remapear teclas
description: "Troque qualquer atalho no config.toml: notação, conflitos e a lista de nomes configuráveis."
---

Toda ação das tabelas de atalhos pode ganhar outras teclas no `config.toml`, e também as
ações que só estão na paleta de comandos:

```toml
[keys]                       # ações globais e de fora do editor
run = ["F5", "Ctrl+Enter"]   # uma tecla ou uma lista; substitui as padrão
format = "Alt+Shift+F"
explain_analyze = []         # sem atalho (continua na paleta)
toggle_keymap = "Ctrl+Alt+K" # ações só da paleta também aceitam tecla

[keys.files]
new_file = "n"

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # ou ",", "\\", …
run = "r"                    # a tecla depois da leader
explain = "e"
explain_analyze = "E"
format = "f"
```

- **Substituir.** Definir uma ação substitui todas as teclas padrão dela naquela tabela; as
  ações que não aparecem ficam com as delas. `[]` deixa a ação sem tecla (a paleta continua
  rodando-a). A ajuda (`F12`), a paleta, a barra de status e as mensagens que citam uma
  tecla ("Tecle F5 para executar", o rodapé da aba Plan) mostram as suas teclas.
- **Notação.** A mesma que a ajuda mostra: `Ctrl+`, `Alt+` e `Shift+`, sem diferença de
  caixa, e depois um caractere, `F1`–`F12`, `Enter`, `Esc`, `Tab`, `Backspace`, `Delete`,
  `Insert`, `Home`, `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`, `Up`/`Down`/`Left`/`Right`
  (ou `↑↓←→`) ou `Space`. `Shift+Tab` é a tecla de tab reverso e `Shift+a` é `A`; com
  `Ctrl` ou `Alt`, a caixa da letra não importa (a ajuda a mostra maiúscula: `Ctrl+E`). Nas
  teclas que não são caracteres o `Shift` conta: `Alt+Shift+←` não é `Alt+←`, e `Shift+F5`
  não executa.
- **Teclas de digitação valem só fora do editor.** No `[keys]`, um caractere sem
  `Ctrl`/`Alt`, `Tab`, `Shift+Tab`, `Enter`, `Backspace`, `Delete`, `Esc`, as setas,
  `Home`/`End` e `PgUp`/`PgDn` (sozinhas ou com `Shift`) valem só com o foco num painel,
  como o `?` da ajuda: com `run = "r"` o editor continua digitando `r`. As tabelas de
  painel (`[keys.files]`, `[keys.result]`, …) valem no painel delas.
- **Conflito nunca passa em silêncio.** A mesma tecla em duas ações que podem valer ao mesmo
  tempo (uma global e qualquer outra; uma de fora do editor e a de qualquer painel; duas do
  mesmo painel) gera um aviso na inicialização com a tecla e as duas ações, e o app fica
  com o padrão. Quando a sua tecla é a padrão de outra ação, a sua é ignorada: remapeie a
  outra também (`format = "Ctrl+F"` precisa de `find = "Ctrl+G"` ou parecido). Entre duas
  teclas suas, fica ignorada a que vem depois na lista abaixo (os conflitos com as teclas
  padrão se resolvem primeiro, e uma entrada ignorada só por causa de outra que também
  foi ignorada recupera as teclas dela; os avisos descrevem o resultado final). Tabela ou
  ação desconhecida, ou tecla que não se lê, também gera aviso e deixa a ação com as
  teclas padrão; o resto do arquivo continua valendo.
- **Tecla escondida também avisa.** A sua tecla vence, com um aviso informativo, quando
  esconde uma tecla que ali faria outra coisa (as teclas padrão da própria ação nunca
  avisam):
  - uma tecla que vale num painel (qualquer tecla de uma tabela de painel, e qualquer
    tecla do `[keys]`) numa das teclas de navegação dos painéis: as setas, `PgUp`/`PgDn` e
    `Home`/`End`, sozinhas ou com `Shift`, e `Ctrl+Home`/`Ctrl+End`; com `keymap = "vim"`
    também `h`/`j`/`k`/`l`, `0`–`9`, `g`, `G`, `^`, `$` e `Ctrl+D`/`Ctrl+U`
    (`focus_up = "Up"`, ou `[keys.result] copy = "j"` com o vim);
  - no esquema padrão, uma tecla global numa das teclas de edição do editor:
    `Ctrl+Z`/`Y`/`X`/`C`/`V`/`A` e `Ctrl+Space`/`Ctrl+@` (o autocomplete).
- **Vim.** Com `keymap = "vim"`, uma tecla global sua num `Ctrl` que o vim usa
  (`Ctrl+D/U/R/V/O/I/A/X/N/P/E/Y/W/H/T/B/F`) gera um aviso informativo: a sua tecla vence
  o vim, como as globais padrão (veja [Modo vim](../guides/vim-mode.md)). O `[keys.vim]` define a
  leader, um caractere sem `Ctrl`/`Alt` (quando não é o espaço, o espaço anda um caractere
  para a direita, como no vim), e as teclas depois dela, caracteres distintos.
- **Não são remapeáveis**, por serem as convenções de cada esquema: as teclas de edição no
  editor (setas, `Ctrl+C`/`V`/`Z` do esquema padrão, movimentos e operadores do vim), as
  teclas de navegação dos painéis, as da lista do autocomplete e as dos diálogos. Sequências
  de teclas (`Ctrl+K Ctrl+C`) não existem, e uma mudança só vale depois de reiniciar.

## Nomes configuráveis

Os nomes, por tabela (a ordem da lista decide entre duas teclas suas):

| Tabela | Nome | Ação |
|---|---|---|
| `[keys]` | `run` | Executar |
| `[keys]` | `explain` | Explain |
| `[keys]` | `explain_analyze` | Explain analyze |
| `[keys]` | `format` | Formatar SQL |
| `[keys]` | `cancel` | Cancelar execução |
| `[keys]` | `commit` | Commit |
| `[keys]` | `rollback` | Rollback |
| `[keys]` | `choose_connection` | Escolher conexão |
| `[keys]` | `new_console` | Novo console |
| `[keys]` | `close_tab` | Fechar aba |
| `[keys]` | `next_tab` | Próxima aba |
| `[keys]` | `prev_tab` | Aba anterior |
| `[keys]` | `save` | Salvar |
| `[keys]` | `quit` | Sair |
| `[keys]` | `help` | Ajuda |
| `[keys]` | `toggle_files` | Arquivos: mostrar, focar, ocultar |
| `[keys]` | `toggle_databases` | Bancos: mostrar, focar, ocultar |
| `[keys]` | `toggle_result` | Resultado: mostrar, focar, ocultar |
| `[keys]` | `toggle_output` | Saída: mostrar, focar, ocultar |
| `[keys]` | `fullscreen` | Editor em tela cheia |
| `[keys]` | `focus_next` | Focar o próximo painel |
| `[keys]` | `focus_prev` | Focar o painel anterior |
| `[keys]` | `focus_left` | Focar o painel à esquerda |
| `[keys]` | `focus_right` | Focar o painel à direita |
| `[keys]` | `focus_up` | Focar o painel acima |
| `[keys]` | `focus_down` | Focar o painel abaixo |
| `[keys]` | `resize_left` | Mover divisória para a esquerda |
| `[keys]` | `resize_right` | Mover divisória para a direita |
| `[keys]` | `resize_up` | Mover divisória para cima |
| `[keys]` | `resize_down` | Mover divisória para baixo |
| `[keys]` | `reset_layout` | Restaurar tamanhos dos painéis |
| `[keys]` | `back_to_editor` | Voltar ao editor |
| `[keys]` | `command_palette` | Paleta de comandos |
| `[keys]` | `find` | Buscar |
| `[keys]` | `replace` | Substituir |
| `[keys]` | `toggle_keymap` | Alternar teclado padrão/vim |
| `[keys]` | `toggle_buttons` | Mostrar/ocultar botões |
| `[keys]` | `toggle_tx_mode` | Alternar autocommit/manual |
| `[keys]` | `reload_snippets` | Recarregar snippets |
| `[keys]` | `show_javascript` | Mostrar o JavaScript gerado |
| `[keys]` | `toggle_ai` | IA: mostrar, focar, ocultar |
| `[keys]` | `set_ai_key` | IA: configurar a chave de API |
| `[keys]` | `choose_ai_model` | IA: escolher o modelo |
| `[keys.files]` | `open` | Abrir arquivo / expandir pasta |
| `[keys.files]` | `new_file` | Novo arquivo |
| `[keys.files]` | `new_folder` | Nova pasta |
| `[keys.files]` | `rename` | Renomear |
| `[keys.files]` | `delete` | Excluir arquivo |
| `[keys.files]` | `filter` | Filtrar árvore |
| `[keys.databases]` | `filter` | Filtrar árvore |
| `[keys.databases]` | `toggle` | Expandir / recolher nó |
| `[keys.databases]` | `new_connection` | Nova conexão |
| `[keys.databases]` | `edit_connection` | Editar conexão |
| `[keys.databases]` | `delete_connection` | Excluir conexão |
| `[keys.databases]` | `new_console` | Novo console nesta conexão |
| `[keys.databases]` | `reload` | Recarregar metadados |
| `[keys.result]` | `view_cell` | Ver valor |
| `[keys.result]` | `prev_tab` | Resultado anterior |
| `[keys.result]` | `next_tab` | Próximo resultado |
| `[keys.result]` | `copy` | Copiar seleção |
| `[keys.result]` | `copy_as` | Copiar como… |
| `[keys.result]` | `export` | Exportar… |
| `[keys.result]` | `select_all` | Selecionar tudo |
| `[keys.result]` | `select_column` | Selecionar coluna inteira |
| `[keys.result]` | `search` | Buscar na grade |
| `[keys.result]` | `next_match` | Próxima ocorrência |
| `[keys.result]` | `prev_match` | Ocorrência anterior |
| `[keys.result]` | `text` | Resultado: grade ou texto |
| `[keys.plan]` | `prev_tab` | Resultado anterior |
| `[keys.plan]` | `next_tab` | Próximo resultado |
| `[keys.plan]` | `toggle` | Expandir / recolher nó do plano |
| `[keys.plan]` | `collapse` | Recolher nó / ir ao pai (bruto: rolar ←) |
| `[keys.plan]` | `expand` | Expandir nó do plano (bruto: rolar →) |
| `[keys.plan]` | `details` | Detalhes do nó do plano |
| `[keys.plan]` | `raw` | Plano: árvore / texto bruto |
| `[keys.plan]` | `copy_raw` | Copiar texto do plano |
| `[keys.output]` | `filter` | Filtro: todas / aba / conexão da aba |
| `[keys.output]` | `search` | Pesquisar no histórico |
| `[keys.output]` | `go_to_error` | Ir para o erro |
| `[keys.output]` | `reopen` | Abrir SQL em novo console |
| `[keys.output]` | `view_sql` | Ver SQL completo |
| `[keys.output]` | `copy_sql` | Copiar SQL |
| `[keys.ai]` | `send` | IA: enviar a pergunta |
| `[keys.ai]` | `new_conversation` | IA: nova conversa |
| `[keys.ai]` | `toggle_mode` | IA: alternar modo Leitura / Livre |
| `[keys.ai]` | `expand_call` | IA: expandir / recolher a chamada |
| `[keys.ai]` | `copy_sql` | IA: copiar o SQL da chamada |
| `[keys.ai]` | `open_in_console` | IA: abrir o SQL da chamada num console novo |
| `[keys.vim]` | `leader` | A leader (`Space` por padrão) |
| `[keys.vim]` | `run` | Executar a consulta |
| `[keys.vim]` | `explain` | EXPLAIN da consulta |
| `[keys.vim]` | `explain_analyze` | EXPLAIN ANALYZE da consulta |
| `[keys.vim]` | `format` | Formatar SQL (o arquivo ou a seleção) |
