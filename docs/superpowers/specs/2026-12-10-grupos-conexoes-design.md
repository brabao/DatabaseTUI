# Grupos de conexões — Design

Data: 2026-12-10
Status: aprovado pelo usuário ("aprovado, pode seguir").
Relacionados: `2026-12-10-modo-cli-design.md` (CLI, `find_saved`, senhas por
variável de ambiente), `2026-12-10-mcp-local-design.md` (servidor MCP,
`--connections`), `2026-12-07-redesenho-icones-design.md` (ícones da árvore).

## 1. Intenção

O usuário organiza as conexões do DataGrip em pastas por empresa (Gestcom,
Localhost, Vebi, Silveira Maia…), sem subpastas. Agora que o `databasetui` tem
TUI, CLI e MCP, ele quer o mesmo aqui: um **grupo** por conexão.

Dois usos:

1. **Organizar.** A árvore de Databases mostra as conexões agrupadas.
2. **Isolar agentes.** `claude mcp add databasetui -- databasetui mcp --group Vebi`
   registra um servidor que só enxerga e só trabalha nas conexões do grupo
   Vebi. Um agente num projeto da Vebi nunca vê bancos de outra empresa. Isso é
   uma **barreira**, não um filtro de conveniência.

E, num servidor sem `--group`, o agente entende pedidos que citam o grupo:
"na cidade Sete Lagoas do grupo Gestcom veja o faturamento do mês atual" vira
uma chamada na conexão "Sete Lagoas" do grupo Gestcom, mesmo que exista outra
"Sete Lagoas" em outro grupo.

## 2. Objetivos

- Campo opcional `group` (string) em cada `[[connection]]` do
  `connections.toml`. Arquivos antigos carregam sem mudança.
- TUI: grupos como pastas no topo da árvore de Databases; seletor F6 agrupado;
  campo "Grupo" no formulário de conexão, sugerindo os grupos existentes.
- CLI: `--group` filtra `connections` e restringe a busca do `-c`.
- MCP: `--group` restringe o servidor ao(s) grupo(s), relido a cada chamada;
  `list_connections` mostra o grupo e aceita filtro; as ferramentas com
  `connection` aceitam `group` para desambiguar.
- Nomes repetidos entre grupos funcionam em todo lugar, inclusive na senha por
  variável de ambiente.

## 3. Não objetivos

- Subgrupos / pastas aninhadas (o usuário não usa).
- Configuração por grupo (cor, ordem manual, produção por grupo, grupo vazio).
- Arrastar conexões entre grupos na árvore; mover se faz editando a conexão.
- Importar pastas do DataGrip.
- Barreira no CLI: quem escreve a linha de comando é o próprio agente, que pode
  omitir `--group`. No CLI, `--group` é filtro, e o `--help` diz isso.
- Mudar o agente de IA embutido no TUI (ele já trabalha na conexão da aba).

## 4. Abordagens consideradas

**A. Campo `group` em cada conexão (escolhida pelo usuário).** Os grupos não
existem à parte: saem das conexões. Um nível só, como o usuário usa. Arquivos
antigos seguem válidos; conexão sem grupo fica solta. Custo: grupo não tem
configuração própria (cor, ordem, existir vazio), e nada pede isso.

**B. Tabelas `[[group]]` separadas listando membros.** Grupos com vida própria
(ordem, cor, vazios), mas renomear/apagar conexão mexe em dois lugares.
Descartada: complexidade sem pedido.

**C. Convenção no nome (`Vebi/Produção`).** Sem mudar o formato, mas suja o
`-c`, mistura nome com organização e dificulta a barreira. Descartada.

## 5. Formato do arquivo

```toml
[[connection]]
id = "…"
name = "Produção"
group = "Vebi"
kind = "postgres"
…
```

- `group: Option<String>` em `ConnectionConfig`, `#[serde(default,
  skip_serializing_if = "Option::is_none")]`, antes de `params` (que é
  `flatten`).
- Normalização ao carregar e ao salvar pelo formulário: `trim`; string vazia
  vira `None`.
- **Comparação de grupos ignora maiúsculas/minúsculas** (Unicode lowercase) em
  todo lugar: agrupamento na árvore, `--group`, parâmetro `group` do MCP. O
  nome exibido de um grupo é a grafia da primeira conexão do arquivo que o usa.
- Vírgula no nome do grupo não é suportada no `--group` do MCP (lista separada
  por vírgula); documentar. O TUI aceita qualquer texto.

## 6. Identificação de conexões (`find_saved`)

`headless::target::find_saved` ganha um parâmetro `group: Option<&str>`:

1. Se `group` vier, as candidatas são só as conexões desse grupo
   (case-insensitive). Grupo sem nenhuma conexão: erro "No connection group
   named 'X'." com dica para listar (`databasetui connections` /
   `list_connections`).
2. Depois, a regra de hoje sobre as candidatas: nome exato, depois nome sem
   caixa, depois id.
3. **Mudança:** nome exato repetido entre candidatas passa a ser erro de
   ambiguidade (hoje pega o primeiro em silêncio). A mensagem lista cada uma
   com o grupo: `'Produção' (Gestcom), 'Produção' (Vebi)`; a dica pede
   `--group` (CLI) ou `group` (MCP), ou o id. Mesmo tratamento para a
   ambiguidade sem caixa.

## 7. Senha por variável de ambiente

Hoje a variável é `DATABASETUI_PASSWORD_<NOME>` e, se dois nomes salvos geram a
mesma variável, ela é ignorada para ambos (`headless/password.rs`). Com nomes
repetidos entre grupos isso quebraria. Proposta (decisão do Claude):

- Conexão **com grupo**: primeiro `DATABASETUI_PASSWORD_<GRUPO>_<NOME>` (mesma
  normalização de `env_var_name`, aplicada a "grupo nome"). Se não estiver
  definida, cai na de hoje, `DATABASETUI_PASSWORD_<NOME>`, só quando ela não é
  compartilhada (compatibilidade com quem já configurou).
- Conexão **sem grupo**: como hoje.
- A detecção de colisão considera, para cada variável, todas as conexões que a
  usariam (qualificadas e não qualificadas).
- As mensagens de senha ausente (`missing`, `missing_for_mcp`) citam a variável
  qualificada para conexões com grupo.
- Nada de nomes de outras conexões nas mensagens (já é assim; manter).
- **Num servidor MCP restrito**, a detecção de colisão considera só as
  conexões visíveis: uma conexão fora da restrição não pode desligar a
  variável de uma de dentro, nem a dica pode revelar que ela existe. A CLI e o
  MCP sem restrição consideram todas.
- A dica de colisão passa a sugerir a variável qualificada pelo grupo (ou pôr
  a conexão num grupo), em vez de só "renomeie uma das conexões".

## 8. TUI

### 8.1 Árvore de Databases

```
🛢️ Databases
 📁 Gestcom
 📂 Vebi
    🐘 Produção ●
    🐘 Homologação
 📁 Silveira Maia
 🪶 scratch.db
```

- Grupos em ordem alfabética (case-insensitive), cada um uma pasta recolhível
  com ícone de pasta (📁/📂 no conjunto emoji; o equivalente nerd; nenhum em
  `icons = "none"`, como as outras pastas). Cor: `folder_color`.
- Dentro do grupo, conexões na ordem do arquivo (como hoje). Conexões sem grupo
  vêm depois de todos os grupos, no nível de cima, na ordem do arquivo.
- Novo `NodeKey::Group(String)` (chave = nome do grupo em minúsculas).
  `depth`/`conn`/`in_scope` passam a lidar com a pasta de grupo, e a
  profundidade visual de tudo abaixo de uma conexão agrupada sobe um nível
  (a profundidade deixa de ser fixa por variante; calcular a partir do
  contexto). Grupo não tem metadado: expandir/recolher não pede nada ao banco.
- Grupos começam recolhidos, como as conexões hoje (o estado da árvore não é
  salvo na sessão). Exceção: ao abrir o TUI, ou ao trocar a conexão da aba
  (F6), se a seleção ou a revelação de um nó precisar de uma conexão dentro de
  um grupo recolhido, o grupo se abre.
- Filtro `/`: o nome do grupo também casa; casar um grupo mostra o grupo e as
  suas conexões. Durante o filtro, as **linhas de conexão de grupos
  recolhidos entram na busca** (só as linhas de conexão; o que está abaixo de
  uma conexão continua dependendo de ela estar expandida, como hoje). Casar
  uma conexão mostra o grupo dela (`with_ancestors`). Ao sair do filtro, o
  grupo da linha selecionada fica expandido, para a seleção continuar
  visível; os demais voltam ao estado anterior.
- Ações sobre a linha de um grupo: Enter/→ expande, ← recolhe, como pastas.
  Ações de conexão (editar, testar, conectar, novo console…) não se aplicam a
  um grupo; a barra de ícones e os atalhos ficam inertes/ocultos nessa linha.
- O status/tooltip de uma conexão agrupada mostra "Grupo › Nome" quando
  couber; a borda do editor continua só com o nome (o redesenho pediu menos
  texto).

### 8.2 Seletor de conexão (F6)

- Mesma ordem da árvore. Cabeçalho de grupo como linha não selecionável
  (estilo `dim`, ex.: `Vebi`), conexões indentadas abaixo. Sem grupos no
  arquivo, o seletor fica idêntico ao de hoje.
- As setas pulam os cabeçalhos.

### 8.3 Formulário de conexão

- Novo `FormField::Group`, logo após `Name`, rótulo "Grupo"/"Group" (i18n),
  campo de texto livre.
- Sugestão de grupos existentes para evitar "Vebi" e "vebi" virarem grafias
  diferentes: ao digitar, mostrar em `dim` o resto do primeiro grupo existente
  que começa com o texto (sem caixa); Tab ou → no fim do texto aceita. O
  mecanismo exato fica com o implementador, desde que seja leve e não abra
  modal.
- "Novo" a partir de uma linha de grupo ou de dentro dele pré-preenche o grupo.
- Duplicar conexão mantém o grupo.

## 9. CLI

- Opção global `--group <nome>` nos comandos que usam conexão salva
  (`connections`, `schemas`, `tables`, `describe`, `query`).
- `connections --group X`: só o grupo X; grupo inexistente é erro com dica
  (como em `-c`). Sem `--group`: todas, na ordem da
  árvore (grupos alfabéticos, sem grupo por último).
- `connections`: nova coluna/campo `group` em todos os formatos. JSON: `"group":
  "Vebi"` ou `"group": null`.
- `-c <nome> --group X`: busca só no grupo X (seção 6).
- `--group` com `--url`: erro de uso.
- `--help` (geral e por comando): descreve `--group` e diz que no CLI ele é um
  filtro; para isolar um agente, usar `databasetui mcp --group`.
- Exemplos no help: `databasetui query -c "Sete Lagoas" --group Gestcom "…"`.

## 10. MCP

### 10.1 Servidor restrito (`databasetui mcp --group Vebi`)

- `--group` aceita lista separada por vírgula e pode ser repetido; os grupos se
  somam. Comparação case-insensitive.
- Na partida, cada grupo pedido precisa ter ao menos uma conexão; senão sai com
  código 2: `--group: no connection group named 'Vebbi'` (como
  `--connections` faz com nomes).
- A restrição vale **a cada chamada** (`Server::visible` já relê o arquivo):
  conexão criada depois no grupo aparece; conexão tirada do grupo some.
  Guardar os nomes dos grupos (minúsculos), não ids.
- Com `--group` e `--connections` juntos, valem as conexões que atendem aos
  dois. Na partida, os grupos são resolvidos primeiro e os nomes de
  `--connections` são procurados **dentro** dos grupos pedidos (seção 6 com o
  escopo do `--group`), então `--group Vebi --connections Produção` acha a
  Produção da Vebi mesmo havendo outra em outro grupo. Sem `--group`, nome
  ambíguo em `--connections` é erro na partida e pede o id. Os ids
  resultantes são guardados, como hoje.
- Conexão fora da restrição responde exatamente como uma que não existe
  ("No saved connection named 'X'."). Nenhuma mensagem, dica ou instrução cita
  nomes de conexões ou grupos fora da restrição. Atenção:
  `Visible::names` hoje traz **todos** os nomes salvos (usado só para detectar
  colisão de variável de senha); garantir que nada dele vaze em texto.
- As instruções do servidor (texto de `initialize`) dizem quais grupos o
  servidor vê, ex.: "This server sees only the connections of group Vebi."

### 10.2 Servidor sem restrição, e em geral

- `list_connections`: cada item ganha `group` (string ou null); novo parâmetro
  opcional `group` que filtra. Grupo inexistente é erro "No connection group
  named 'X'." com dica para chamar `list_connections` sem `group` (pega typos).
  Num servidor restrito, um grupo fora da restrição recebe **o mesmo erro**,
  como se não existisse.
- `list_schemas`, `list_tables`, `describe_table`, `query`, `execute`: novo
  parâmetro opcional `group` ("Group (company/client folder) of the
  connection, as list_connections shows it; needed when two connections share
  a name."). Resolução pela seção 6.
- As instruções do servidor explicam que as conexões são organizadas em grupos
  (normalmente uma empresa ou cliente) e que, quando o usuário cita um grupo,
  o agente deve passá-lo em `group`, e listar com `list_connections` em caso
  de dúvida sobre o nome.
- Sessões abertas (`mcp/sessions.rs`) continuam chaveadas pelo id da conexão;
  nada muda.
- Snapshots de `tools/list` e das instruções são atualizados.

## 11. Documentação

- `docs/pt-BR` e `docs/en`: guia de conexões (campo grupo, formato TOML),
  guia do CLI (`--group`, variável de senha qualificada), guia do MCP
  (`--group` como barreira, exemplo com `claude mcp add`, parâmetro `group`).
- `--help` do CLI e do `mcp`.
- CHANGELOG.

## 12. Testes (orientação)

- Config: carregar arquivo sem `group`; com `group`; `group = ""` e com espaços
  vira `None`/trim; round-trip sem escrever `group` quando ausente.
- `find_saved`: com/sem grupo; grupo inexistente; nome repetido entre grupos
  (erro sem grupo, ok com grupo); id ainda funciona.
- Senha: variável qualificada; fallback para a não qualificada; colisão.
- Árvore: ordem dos grupos e das soltas; expandir grupo; profundidades; filtro
  por nome de grupo; ações inertes na linha de grupo; snapshots com e sem
  grupos.
- F6: cabeçalhos, navegação pulando cabeçalhos.
- Formulário: campo novo, sugestão, pré-preenchimento.
- CLI: `connections --group`, colunas novas em cada formato, `-c … --group`,
  `--group` com `--url`.
- MCP: partida com grupo inexistente; restrição relida após editar o arquivo;
  conexão fora do grupo = não encontrada, sem vazamento de nomes;
  `list_connections` com `group`; `group` nas ferramentas; instruções.

## 13. Decisões do usuário

- Grupos em um nível, string livre, no arquivo de conexões; exibidos agrupados
  no TUI.
- Abordagem A.
- No MCP, `--group` isola: o servidor só vê e só trabalha nas conexões do
  grupo.
- Sem `--group`, o agente deve entender pedidos que citam o grupo.
- Aprovou as propostas da mensagem de abordagens (MCP com vários grupos,
  case-insensitive, erro na partida, fora do grupo = inexistente,
  `list_connections` com grupo, interseção com `--connections`; CLI como
  filtro; TUI com pastas alfabéticas, soltas depois, F6 agrupado, campo com
  sugestão).

## 14. Decisões do Claude (o usuário pode revisar)

- Variável de senha qualificada `DATABASETUI_PASSWORD_<GRUPO>_<NOME>` com
  fallback (seção 7).
- Nome exato repetido sem grupo passa a ser erro de ambiguidade (seção 6).
- Grupos começam recolhidos, abrindo sozinhos só para revelar a conexão em uso
  (seção 8.1).
- Borda do editor sem o grupo; o grupo aparece no tooltip/status (seção 8.1).
- Ordem das conexões dentro do grupo: a do arquivo.
- Grupo inexistente é erro (CLI `connections`, `list_connections`, `-c`), e
  num servidor restrito um grupo de fora recebe o mesmo erro.
- `mcp --connections` resolve nomes dentro dos grupos de `--group` (seção
  10.1).
- Num servidor restrito, colisão de variável de senha considera só as
  conexões visíveis (seção 7).
- Filtro `/` busca conexões dentro de grupos recolhidos (seção 8.1).
