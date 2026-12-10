# Modo CLI (e, depois, MCP local) — Design

Data: 2026-12-10
Status: implementado (primeira entrega, CLI) em 2026-12-10. As emendas feitas na implementação estão na seção 17; onde o texto acima diz outra coisa, vale a seção 17. Plano: `docs/superpowers/plans/2026-12-10-modo-cli.md`
Spec geral: `docs/superpowers/specs/2026-11-28-databasetui-design.md`
Relacionados: `2026-12-06-agente-ia-design.md` (guard, ferramentas do agente)

## 1. Intenção

O `databasetui` hoje é só a TUI. O usuário quer que o mesmo binário também
funcione como ferramenta de linha de comando, no estilo do `curl`: listar as
conexões salvas, escolher uma e rodar uma query, com o resultado impresso no
terminal. O motivo principal é **agentes de IA**: um agente que tem um terminal
lê o `--help`, entende a ferramenta e passa a consultar os bancos de dados por
ela, sem integração específica.

Quem vai usar: o próprio usuário (com o Claude) e os colegas da empresa, que
usam ChatGPT, Grok e outros, sempre em versão de terminal ou app instalado
(nunca só no navegador). Os agentes rodam "em qualquer lugar": na máquina do
usuário, onde a TUI já tem conexões e senhas no keyring, e também em
servidores, CI e containers, onde não há nada disso.

A segunda entrega é um **servidor MCP local** (`databasetui mcp`), uma camada
fina sobre o mesmo núcleo (seção 13). Este documento detalha a primeira entrega
(o núcleo e a CLI) e só delineia a segunda.

## 2. Objetivos

- `databasetui` sem argumentos continua abrindo a TUI exatamente como hoje.
- Subcomandos para listar conexões, explorar a estrutura (schemas, tabelas,
  colunas) e executar uma instrução SQL.
- Seguro por padrão: somente leitura, a menos que se peça escrita
  explicitamente. Escrita em produção exige uma segunda flag explícita.
- Funcionar sem TUI configurada: conexão avulsa por URL e senha por variável
  de ambiente ou entrada padrão.
- Saída pensada para agentes (JSON estruturado, erros estruturados, códigos de
  saída distintos) e para pessoas (tabela legível no terminal).
- Um `--help` que, sozinho, ensina um agente a usar a ferramenta.

## 3. Não objetivos (desta entrega)

- MCP (vem na segunda entrega, seção 13). MCP **remoto** (HTTP, para chats no
  navegador) está fora de vez por enquanto.
- Parâmetros de query (`:id`, `${id}`) na CLI.
- Várias instruções numa mesma chamada ou numa transação que dure entre
  chamadas.
- Criar, editar ou apagar conexões salvas pela CLI.
- Responder perguntas de SSH (host desconhecido, passphrase) pela CLI.
- Tradução das mensagens da CLI (seção 12).

## 4. Anti-objetivos

O que faria a entrega fracassar mesmo funcionando:

- **Um agente escrever num banco sem ter pedido escrita**, ou escrever em
  produção sem a flag de produção.
- **Vazar senha**: aceitar senha na linha de comando, imprimi-la em erro, em
  `connections` ou no histórico.
- **Travar esperando entrada**: qualquer pergunta interativa (SSH, senha,
  confirmação). A CLI nunca lê o terminal, só stdin quando pedido.
- **Encher o contexto do agente**: um `SELECT *` numa tabela grande sem limite.
- **Mudar o comportamento da TUI** ou pesar na inicialização dela.

## 5. Abordagens consideradas

1. **Núcleo compartilhado, CLI primeiro, MCP depois.** (escolhida) Um núcleo sem
   interface com as operações e as regras; a CLI é a primeira porta, o MCP a
   segunda. Entrega algo usável logo, e o uso real da CLI informa o MCP. Custo:
   até o MCP, a única barreira contra um agente que decida passar `--write` são
   as próprias flags.
2. **CLI e MCP numa entrega só.** Traz já no início o modelo mais seguro (no MCP,
   quem configura fixa as permissões), mas atrasa a primeira entrega e gera uma
   mudança grande de revisar.
3. **MCP como invólucro da CLI** (cada chamada roda um processo `databasetui`).
   Descartada: perde a vantagem principal do MCP, que é manter conexões e túneis
   SSH abertos entre as chamadas.

O usuário escolheu a 1 e delegou as escolhas técnicas.

## 6. Interface

### 6.1 Comandos

```
databasetui                                 # TUI (como hoje)
databasetui connections                     # conexões salvas
databasetui schemas   -c <conexão>          # schemas (ou bancos, no MySQL)
databasetui tables    -c <conexão> [schema] # tabelas e views
databasetui describe  -c <conexão> <tabela> # colunas, tipos, chaves, índices
databasetui query     -c <conexão> "<sql>"  # uma instrução
databasetui query     -c <conexão> --file consulta.sql
databasetui <comando> --help
databasetui --help | --version
```

Em `describe`, a tabela pode vir qualificada (`vendas.pedidos`). Sem schema,
vale o schema padrão da conexão (o `search_path` no PostgreSQL, o banco atual no
MySQL e `main` no SQLite). Em `query`, `-` como SQL lê o texto da entrada padrão.

### 6.2 Opções

| Opção | Comandos | Efeito |
|---|---|---|
| `-c, --connection <nome>` | todos menos `connections` | conexão salva, pelo nome (sem diferenciar maiúsculas) ou pelo id |
| `--url <url>` | idem | conexão avulsa (seção 8.2); exclusiva com `-c` |
| `-d, --database <banco>` | idem | banco diferente do padrão da conexão |
| `-f, --format <fmt>` | todos | `table`, `json`, `jsonl`, `csv`, `tsv`, `markdown`, `sql`, `html` |
| `--limit <n>` | `query` | máximo de linhas (padrão 200; `0` = sem limite) |
| `--timeout <seg>` | todos que conectam | tempo máximo de conexão + execução (padrão 30) |
| `--write` | `query` | permite escrita (seção 7) |
| `--allow-production` | `query` | com `--write`, permite escrita em produção |
| `--not-production` | com `--url` | a conexão avulsa não é de produção |
| `--password-stdin` | todos que conectam | lê a senha da primeira linha da entrada padrão |
| `--file <caminho>` | `query` | SQL vindo de um arquivo |

Em `query`, o SQL vem de exatamente uma fonte: o argumento, `-` (entrada
padrão) ou `--file`. Nenhuma ou mais de uma é erro de uso.
`--password-stdin` e `-` (SQL pela entrada padrão) não podem ser usados juntos.
Numa conexão sem senha, `--password-stdin` lê a linha e não a usa.
Uma opção que não vale para o comando é erro de uso (código 2), nunca é
ignorada em silêncio.

### 6.3 Códigos de saída

| Código | Significado |
|---|---|
| 0 | sucesso (inclusive resultado vazio) |
| 1 | erro de banco, de conexão, de SSH ou de senha ausente |
| 2 | erro de uso (opção desconhecida, argumento faltando, combinação inválida) |
| 3 | recusado pelas regras de acesso (seção 7) |
| 4 | tempo esgotado (`--timeout`) |
| 130 | interrompido (Ctrl+C), depois de cancelar no servidor |

## 7. Regras de acesso

O núcleo reusa `ai::guard::check` (`src/ai/guard.rs`), que já recusa texto
vazio, mais de uma instrução, `INTO OUTFILE`, comentários executáveis do MySQL,
mudança de configuração da sessão e controle de transação.

| Pedido | Conexão normal | Conexão de produção |
|---|---|---|
| sem `--write` | só leitura: `AgentMode::ReadOnly`, **e** sessão aberta como somente leitura (`open_session(.., read_only = true)`), em que o próprio banco recusa escrita | igual |
| `--write` | `AgentMode::Free` | recusado (código 3), com dica de `--allow-production` |
| `--write --allow-production` | igual a `--write` | `AgentMode::Free`, mas **destrutivas continuam recusadas** |

- **Destrutivas** são as que `sql::safety::destructive` já reconhece (`DROP`,
  `TRUNCATE`, `DELETE`/`UPDATE` sem `WHERE`…), as mesmas que a TUI pede para
  confirmar em produção. Na CLI não há quem confirme, então o
  `Verdict::ConfirmDestructive` vira recusa (código 3). Fora de produção, com
  `--write`, elas rodam, como no `psql`.
- `Verdict::ConfirmImplicitCommit` (MySQL/MariaDB, DDL) **roda** com `--write`:
  cada chamada começa sem transação aberta, então não há trabalho pendente que
  o commit implícito leve junto. A saída avisa que a instrução não pôde ser
  desfeita.
- `Rejection::OutsideTransaction` (como `CREATE INDEX CONCURRENTLY` e `VACUUM`)
  continua recusada. É uma limitação documentada desta entrega.
- `--allow-production` sem `--write` é erro de uso (código 2), para não dar a
  impressão de que algo foi liberado.
- Toda recusa diz, em uma linha, o motivo e o que fazer (`Rejection::message`
  já tem esse texto para o agente), por exemplo: "This statement writes; run
  again with --write to allow writes."

## 8. Conexões e credenciais

### 8.1 Conexão salva (`-c`)

Lida do `connections.toml` do diretório de configuração. O `DATABASETUI_HOME`
(que já existe) aponta para outra pasta, o que permite levar o arquivo (que não
guarda senhas) para outra máquina ou versioná-lo. A busca é primeiro pelo nome
exato, depois pelo nome sem diferenciar maiúsculas, depois pelo id. Se houver
ambiguidade, é erro e a mensagem lista os candidatos. Se nada for encontrado, a
mensagem sugere `databasetui connections`.

### 8.2 Conexão avulsa (`--url`)

Aceita `postgres://`, `postgresql://`, `mysql://`, `mariadb://` e
`sqlite:<caminho>`, com usuário, host, porta, banco e o parâmetro de TLS
(`sslmode` ou `ssl-mode`) na query string. Vira um `ConnectionConfig` em
memória, que nunca é salvo.

- É de **produção por padrão**: escrever nela exige `--write
  --allow-production`, a menos que se passe `--not-production`.
- **Senha dentro da URL é recusada** (código 2), com a mensagem apontando
  `DATABASETUI_PASSWORD` ou `--password-stdin`. A senha numa URL fica visível no
  `ps` e no histórico do shell.
- Sem SSH nesta entrega (o túnel exige uma conexão salva com bloco `ssh`).

### 8.3 Senha

Para conexões com senha (`PasswordMode::Keyring` ou `Ask`), a CLI usa a
primeira fonte que tiver uma senha:

1. `--password-stdin`: a primeira linha da entrada padrão, sem o fim de linha.
2. A variável `DATABASETUI_PASSWORD_<NOME>`, em que `<NOME>` é o nome da conexão
   em maiúsculas, com cada sequência de caracteres que não sejam letras ou
   dígitos ASCII trocada por `_` ("Vendas Prod" vira `VENDAS_PROD`). Se dois
   nomes de conexão gerarem a mesma variável, a variável é recusada para os dois
   e a mensagem pede para renomear um deles.
3. `DATABASETUI_PASSWORD`: só para `--url`.
4. O keyring do sistema (só `PasswordMode::Keyring`), como a TUI faz.

Sem senha, o erro (código 1) diz exatamente qual variável definir.

A senha é injetada pelo `Secrets` já existente (em memória, sem tocar o
keyring), para que `open_session` continue igual. Os nomes de variável
`PGPASSWORD` e afins continuam ignorados, como hoje (`LIBPQ_ENV` em `main.rs`).

### 8.4 SSH

Usa `ConnectContext::headless`: túneis funcionam com chave que não pede nada
(ssh-agent ou chave sem passphrase) e hosts já conhecidos, ou com
`StrictHostKeyChecking accept-new`. Qualquer pergunta é recusada pelo
`DenyPrompter`, e o erro (código 1) diz o que configurar, sem nunca ficar
esperando.

## 9. Execução

- Cada chamada abre uma sessão, executa uma instrução e fecha a sessão.
- **Leitura:** sessão somente leitura (seção 7). Não há o que confirmar.
- **Escrita:** sessão em `TxMode::Manual`. Executa, faz `commit` se der certo e
  `rollback` se der erro, tempo esgotado ou interrupção. Nenhuma transação
  sobrevive à chamada.
- **Linhas:** lê até `limit + 1` linhas para saber se houve corte. Ao passar do
  limite, para de ler e cancela o resto no servidor (o mesmo caminho de
  liberação do worker).
- **Tempo:** `--timeout` cobre conexão e execução. Esgotado o tempo, cancela no
  servidor pelo `CancelHandle`, desfaz se for escrita e sai com 4.
- **Ctrl+C:** cancela no servidor, desfaz e sai com 130.
- O runtime tokio é criado só para o comando. A TUI não é inicializada (sem
  raw mode, sem tela alternativa, sem leitura de teclado).

## 10. Saída

### 10.1 Formato padrão

`table` quando a saída padrão é um terminal (`std::io::IsTerminal`) e `json`
quando não é (redirecionada, que é o caso de um agente). Um `--format` explícito
sempre vence.

### 10.2 `query`

- **`json`**: um objeto único:
  ```json
  {"columns":[{"name":"id","type":"int4"}],
   "rows":[{"id":1}],
   "row_count":1,"truncated":false,
   "rows_affected":null,"elapsed_ms":12}
  ```
  `rows_affected` é preenchido em escritas. Os valores seguem a mesma conversão
  do export para JSON (números como números, NULL como `null`, binário em hex).
- **`csv`, `tsv`, `jsonl`, `markdown`, `sql`, `html`**: o `export::Writer`
  existente, sem alteração. O aviso de corte vai para a saída de erro (stderr),
  para não corromper o arquivo.
- **`table`**: grade de texto alinhada, com cabeçalho. Células longas cortadas
  com `…` (largura máxima por coluna é decisão do implementador) e uma linha
  final como "12 rows (truncated at 200; use --limit)".
- Escrita sem linhas: `table` imprime "3 rows affected". Os outros formatos de
  tabela não imprimem nada na saída padrão (o resumo vai para stderr), e o
  `json` usa o objeto acima com `rows` vazio.

### 10.3 Estrutura e conexões

- `connections`: nome, id, tipo de banco, destino (host:porta ou arquivo),
  banco, produção, via SSH e modo de senha. **Nunca a senha.** O `json` é uma
  lista de objetos com essas chaves.
- `schemas`, `tables`, `describe`: o mesmo conteúdo que as ferramentas do
  agente embutido devolvem (`ai::tools::format_*`), só que estruturado. Em
  `json`, `describe` traz colunas (nome, tipo, nulo, padrão, chave primária),
  chaves estrangeiras (de e para) e índices, quando o banco os informa.
- Os formatos de tabela (`csv`, `markdown`…) valem para esses comandos
  tratando cada item como uma linha. `sql` e `html` são erro de uso fora de
  `query`.

### 10.4 Erros

Em `json` (inclusive o `json` padrão quando a saída é redirecionada), o erro vai
para a **saída padrão** como `{"error":{"code":"read_only","message":"…","hint":"…"}}`,
além do código de saída, para que o agente sempre leia um JSON válido. Nos
outros formatos, uma linha `databasetui: <mensagem>` vai para stderr. Os
códigos são estáveis: `usage`, `read_only`, `production`, `destructive`,
`rejected`, `connection`, `password_required`, `ssh`, `database`, `timeout`,
`interrupted`.

## 11. Histórico

Toda execução de `query` é gravada no histórico da TUI (painel Output), com uma
nova origem `RunSource::Cli` (`source = 'cli'`), conexão, SQL, duração, linhas e
erro. Comandos de estrutura não são gravados. O histórico é um SQLite com
`busy_timeout`, então a TUI aberta ao mesmo tempo não atrapalha. Se a gravação
falhar, o comando não falha: sai um aviso de uma linha em stderr. A TUI mostra a
origem `cli` como já mostra `agent`.

Conexão avulsa (`--url`) grava com o nome `url:<host>/<banco>`, sem senha.

## 12. Ajuda e mensagens

- `databasetui --help` ganha a lista de comandos, as regras de acesso em três
  linhas, as variáveis de senha e dois exemplos. Escrito à mão, pensado para um
  agente ler de uma vez.
- `databasetui <comando> --help` detalha o comando, com exemplos e os códigos
  de saída.
- Mensagens da CLI **só em inglês**: elas são lidas por agentes e por scripts e
  precisam ser estáveis, e as chaves do JSON são em inglês de qualquer jeito. A
  documentação é bilíngue como o resto.
- O parser continua escrito à mão (`src/cli.rs`), sem biblioteca, como hoje.

## 13. Segunda entrega: MCP local (esboço)

`databasetui mcp [--write [--allow-production]] [--connections a,b]`, servidor
MCP via stdio (SDK oficial `rmcp`, sobre o tokio já usado). Expõe
`list_connections`, `list_schemas`, `list_tables`, `describe_table` e `run_sql`,
com as descrições do agente embutido. As permissões são fixadas por quem
configura o servidor (o agente não as amplia), e `--connections` limita quais
conexões ele enxerga. Sessões e túneis ficam abertos entre as chamadas. Terá
design próprio, que parte do que se aprender com a CLI.

## 14. Testes

- **Parser** (`src/cli.rs`): cada comando, cada opção, combinações inválidas e o
  código 2.
- **Regras** (seção 7): a tabela inteira como testes de unidade (leitura,
  escrita, produção, destrutiva, implícito, fora de transação).
- **Senha** (seção 8.3): ordem das fontes, normalização do nome e colisão. O
  ambiente é passado como parâmetro, sem tocar em `std::env`.
- **Fluxo com SQLite** (`tests/cli_flow.rs`): roda o binário de verdade com
  `DATABASETUI_HOME` temporário e um banco de fixtures. Cobre cada comando, cada
  formato (snapshots `insta`), corte por `--limit`, escrita com e sem `--write`,
  recusa em produção, erro em JSON e gravação no histórico.
- **Rede**: um teste de `query` e um de `describe` em `net_pg.rs` e
  `net_mysql.rs`, e um com túnel em `net_ssh.rs`, usando a infraestrutura
  Docker que já existe.
- **TUI**: o teste de inicialização (`startup_bench.rs`) continua passando sem
  regressão.

## 15. Documentação

- Página nova `docs/en/guides/cli.md` e `docs/pt-BR/guides/cli.md`: comandos,
  regras, senhas, formatos, uso com agentes (com um exemplo de instrução para o
  `CLAUDE.md`/`AGENTS.md` de um projeto) e o aviso de que a variável de
  ambiente esconde a senha do `ps`, mas não do agente: isolamento de verdade é
  um usuário de banco com permissões mínimas.
- Linha nova em "What's inside" do README (e do README pt-BR).
- CHANGELOG.

## 16. Decisões tomadas pelo arquiteto (não revisadas pelo usuário)

- Ordem das fontes de senha: entrada padrão, variável, keyring. Na conversa
  apareceu primeiro o keyring. A fonte explícita vence a implícita, e não se
  consulta o keyring (que pode demorar sem D-Bus num servidor) quando a senha
  já foi dada.
- Senha dentro de `--url` é recusada.
- Padrões: `--limit 200`, `--timeout 30`, `json` quando a saída não é um
  terminal.
- Commit implícito do MySQL é permitido com `--write`. Instruções que não rodam
  em transação ficam recusadas nesta entrega.
- Códigos de saída 3 e 4. Erros em JSON vão para a saída padrão.
- Origem `cli` no histórico.
- Mensagens só em inglês.
- Comandos de estrutura não vão para o histórico.

## 17. Emendas da implementação

- **Leitura sempre em sessão somente leitura.** Uma instrução que só lê roda numa
  sessão somente leitura mesmo com `--write`, e mesmo em produção sem
  `--allow-production`. A recusa `production` vale só para o que escreve.
- **`DROP` no MySQL em produção.** O guard responde "commit implícito" antes de olhar
  se a instrução é destrutiva. A CLI checa as destrutivas de novo nesse caso.
- **Limite numa escrita.** Ao atingir `--limit` numa escrita que devolve linhas
  (`RETURNING`), a execução não é cancelada, o que desfaria a escrita: o resto é
  descartado e a transação é confirmada.
- **Senha em `--url`.** Uma conexão `--url` sem fonte de senha tenta conectar sem
  senha (servidores com `trust` ou `peer`). Se o servidor recusar, a dica aponta
  `DATABASETUI_PASSWORD`.
- **Recusas fora do histórico.** Instruções recusadas pelas regras (código 3) não
  chegam ao banco e não vão para o histórico.
- **Entrada padrão.** `--password-stdin` e `-` recusam a entrada padrão quando ela é
  um terminal: a CLI nunca lê o terminal.
- **Saída interrompida.** Uma saída cortada pelo leitor (`| head`) termina com 0, em
  silêncio.
- **`describe`.**
  - Em `table` e `markdown`, mostra a grade de colunas e depois as chaves
    estrangeiras, as tabelas que referenciam esta e os índices.
  - Em `csv`, `tsv` e `jsonl`, mostra só a grade de colunas.
  - Em `json`, `referenced_by` vem ao lado de `foreign_keys`.
- **Rodapé da tabela.** O formato `table` de `query` termina sempre com a linha
  "N rows".
- **Testes de rede.** Ficam em `tests/net_cli.rs`, porque exercitam o binário, e não
  os drivers.
