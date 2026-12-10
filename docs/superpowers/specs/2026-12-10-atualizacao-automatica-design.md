# Atualização automática — Design

Data: 2026-12-10
Status: implementado (o usuário aprovou a abordagem e delegou o resto: "agora é com você").

## 1. Intenção

As releases saem e quem já instalou o databasetui não fica sabendo. O usuário quer o
modelo do Claude CLI: o programa verifica, baixa e instala a versão nova sozinho, em
segundo plano, e só avisa algo como "databasetui 0.9.0 instalado — reinicie para usar".
O binário novo vai para o mesmo lugar onde o atual está. Uma opção do `config.toml`
desliga a instalação automática.

## 2. Objetivos

- A TUI verifica a última release em segundo plano e, havendo versão mais nova,
  baixa, confere e troca o executável que está rodando, no mesmo caminho.
- O aviso aparece na barra de status (mensagem ao chegar e um marcador fixo à direita
  até reiniciar).
- `databasetui update` atualiza na hora (ou só verifica com `--check`), mesmo com a
  atualização automática desligada.
- `updates = "auto" | "notify" | "off"` no `config.toml` (padrão `auto`).
- As mesmas garantias do `install.sh`: HTTPS, SHA-256 do `SHA256SUMS` da mesma release,
  arquivo `.tar.gz` com exatamente os membros esperados e sem links, troca atômica por
  `rename` na mesma pasta.

## 3. Não objetivos

- Windows (não há binário publicado).
- Verificar a atestação de proveniência (`gh attestation verify`): pede o `gh`; o
  checksum do mesmo release é o nível do `install.sh`.
- Reiniciar o programa sozinho ou trocar a versão no meio de um trabalho.
- Voltar para uma versão anterior (downgrade) ou canais beta.

## 4. Anti-objetivos

- Escrever qualquer coisa em stdout/stderr nos modos CLI e MCP: agentes leem essa saída.
  Esses modos nem verificam.
- Sobrescrever um binário que outra ferramenta gerencia (`cargo install`) ou um build de
  desenvolvimento (`target/debug`, `target/release`).
- Atrapalhar a abertura da TUI ou incomodar com erros de rede: falhas em segundo plano
  são silenciosas e a próxima verificação tenta de novo.
- Usar `sudo` ou gravar fora da pasta do executável e da pasta de dados.

## 5. Abordagens consideradas

1. **Atualizador próprio em Rust (escolhida).** Refaz os passos do `install.sh` com o
   `reqwest` que já está no projeto. Controle total das checagens e das mensagens.
2. **Rodar o `install.sh` (`curl | sh`) por baixo.** Descartada: roda um script baixado
   na hora sem ninguém ver, depende de `curl` e de shell e não devolve um erro tratável.
3. **Biblioteca pronta de auto-update.** Descartada: mais dependências, e as checagens do
   arquivo (membros exatos, sem links) ficariam fora do nosso controle.

## 6. Como funciona

### 6.1 Descobrir a última versão

`GET https://github.com/brabao/DatabaseTUI/releases/latest` sem seguir redirecionamento:
o GitHub responde `302` com `Location: .../releases/tag/vX.Y.Z`. Não consome a cota da
API (60 req/h por IP) nem precisa de JSON. A tag precisa ser `vMAJOR.MINOR.PATCH`; só
conta se for maior que `CARGO_PKG_VERSION` (semver).

Os downloads usam a tag descoberta (`releases/download/vX.Y.Z/...`), não `latest`, para
não misturar duas releases se uma sair no meio.

### 6.2 Onde está o executável e o que dá para fazer

`std::env::current_exe()` (o caminho real, com links simbólicos resolvidos). Classificação:

| Caso | Como se reconhece | O que acontece |
|---|---|---|
| Build de desenvolvimento | build de debug, ou caminho com `target/debug` / `target/release` | nada: nem verifica |
| `cargo install` | pasta `bin` de `$CARGO_HOME` ou `~/.cargo/bin` | só avisa: `cargo install --locked --git …` |
| Pasta sem permissão de escrita | a criação do arquivo temporário ao lado falha | só avisa, com o comando do instalador `--to <pasta>` |
| Plataforma sem binário publicado | alvo fora dos quatro do release | nada |
| Demais | — | baixa e instala |

O alvo é o do próprio build (`x86_64`/`aarch64` + Linux musl ou macOS). Termux usa o
binário Linux aarch64 musl, como o instalador.

### 6.3 Baixar, conferir e trocar

1. Cria `.databasetui.<aleatório>` na pasta do executável (`create_new`); se falhar por
   permissão, cai no caso "sem permissão" antes de baixar qualquer coisa.
2. Baixa `databasetui-<alvo>.tar.gz` e `SHA256SUMS` (redirecionamentos só para HTTPS,
   no máximo 5; limite de 200 MiB).
3. Confere o SHA-256 contra a única linha daquele nome no `SHA256SUMS`.
4. Lê o `.tar.gz`: só os membros que o release empacota sob `databasetui-<alvo>/`, cada
   um uma vez, só arquivos e pastas (sem links); extrai só o binário.
5. Grava no temporário, `chmod 755`, roda `temporário --version` (limite de 10 s) e exige
   `databasetui X.Y.Z` — garante que roda nesta máquina.
6. `rename` por cima do executável. O processo em execução continua com o arquivo antigo
   até reiniciar. Qualquer falha apaga o temporário.

Antes de baixar, roda o executável do disco com `--version`: se ele já é a versão nova
(outra instância atualizou), só avisa "instalado".

### 6.4 Quando verifica

- Só a TUI, numa tarefa em segundo plano iniciada depois do primeiro quadro.
- Primeira verificação 5 s depois de abrir, se a última (de qualquer instância) foi há
  mais de 1 h; depois a cada 6 h enquanto a TUI estiver aberta.
- O horário da última verificação fica em `<pasta de dados>/update.json`.
- Com `updates = "off"` a tarefa nem é criada.

### 6.5 Avisos na TUI

- **Instalada:** mensagem (Info) "databasetui 0.9.0 instalado — reinicie para usar a
  nova versão" e marcador fixo à direita "↑ 0.9.0 · reinicie".
- **Disponível** (modo `notify`, `cargo install`, pasta sem permissão): mensagem com o
  que fazer e marcador "↑ 0.9.0 disponível".
- Erros (rede, checksum, …): nada na tela.

### 6.6 `databasetui update`

- `databasetui update` — verifica e instala agora, ignorando `updates` e o intervalo.
  Mensagens de progresso em stderr, no estilo do `install.sh`.
- `databasetui update --check` — só diz se há versão nova.
- Códigos de saída: 0 atualizado ou já na última versão; 1 erro ou atualização que não
  pode ser feita aqui (cargo, build de desenvolvimento, pasta sem permissão), com o
  comando a rodar.

## 7. Configuração

```toml
# auto (padrão): baixa e instala sozinho, avisa para reiniciar
# notify: só avisa que há versão nova
# off: nunca verifica
updates = "auto"
```

## 8. Testes

- Unitários: parse da tag no `Location`, comparação de versões, classificação do caminho,
  linha do `SHA256SUMS`, membros do `.tar.gz` (extras, links, `..`, duplicados), `config`.
- Integração com servidor HTTP local (sem TLS nos testes): descobrir, baixar, conferir,
  trocar um "binário" de teste (script `#!/bin/sh` que imprime a versão) numa pasta
  temporária; checksum errado não troca nada; pasta sem permissão vira aviso.

## 9. Decisões tomadas por Claude

- `Location` do `releases/latest` em vez da API do GitHub (sem cota, sem JSON).
- Intervalos (5 s, 1 h, 6 h), limite de 200 MiB e o `--version` do binário novo como
  sanidade.
- Uma chave só, `updates`, com três valores, em vez de duas booleanas.
- Build de desenvolvimento nunca verifica (também protege os testes que abrem a TUI).
