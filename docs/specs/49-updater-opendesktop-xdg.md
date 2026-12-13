# Especificação — Ticket #49: mecanismo de atualização XDG e distribuição na Banca

- **Ticket**: [#49](https://gambi.2lp.in/lumen/fuxico/issues/49)
- **Data**: 2026-12-13
- **Referência de padrão**: `lumen/mocambo#12` (spec
  `docs/specs/12-xdg-config-updater.md` no repo do mocambo; PRs
  mocambo#82/#84) e o contrato de manifesto v1 exposto pela Banca
  (banca#73/#74).

## Adaptações ao Fuxico (decisões registradas)

O ticket foi migrado do Codeberg com o texto-modelo do mocambo e nomeia
`fuxico update`, `$XDG_CONFIG_HOME/fuxico/config.toml` e
`~/.local/bin/fuxico`. No Fuxico real, quem é distribuído à usuária final
e roda no terminal é a **CLI `fux`** (Rust, em `cli/`; há também o cliente
Bash `bin/fux`). O servidor PHP (`fuxico.php`) é instalado por
container/bundle no servidor, não se auto-atualiza pela Banca. Logo:

1. Os subcomandos vivem no binário `fux`: `fux config ...`,
   `fux check-update`, `fux update`, `fux generate-manifest`.
2. A configuração do updater entra no **arquivo de configuração
   unificado que a CLI já usa**, `$XDG_CONFIG_HOME/fux/config.toml`
   (fallback `~/.config/fux/config.toml`) — o mesmo arquivo de
   `server`/`token`/`dialect`. Dividir a config da mesma CLI em dois
   arquivos (`fux/` e `fuxico/`) só criaria confusão; o diretório segue
   o nome do binário, como no mocambo (binário e diretório homônimos).
3. Estado em `$XDG_STATE_HOME/fux/update_check.json` (fallback
   `~/.local/state/fux/update_check.json`).
4. Destino da atualização atômica: `~/.local/bin/fux` (override de
   teste: `FUX_INSTALL_PATH`).
5. O **projeto** no manifesto da Banca é `fuxico` (é assim que a Banca
   cataloga o app): `https://banca.2lp.in/downloads/fuxico/<canal>.json`,
   artefatos `fux-<versão>-<plataforma>` (binário puro).
6. O cliente Bash (`bin/fux`) não ganha updater próprio nesta fatia:
   ele é um script distribuído junto do bundle; quem tem canal de
   atualização é o binário nativo. Fica nomeado como possível fatia
   futura, sem promessa.

Todo o resto segue o ticket e o padrão do mocambo sem desvio.

## Configuração XDG (`user_config`)

Módulo `cli/src/user_config.rs`:

- Caminhos OpenDesktop/XDG com a regra da especificação: valor relativo
  de `XDG_CONFIG_HOME`/`XDG_STATE_HOME` é ignorado.
- Chaves novas no `config.toml` (as existentes são preservadas —
  gravação via tabela TOML, sem apagar `server`/`token`/etc.):
  - `channel = "stable" | "nightly"` (padrão `stable`)
  - `pinned = true | false` (padrão `false`)
  - `pin = "<versão>"` (opcional)
  - `auto_check = true | false` (padrão `true`)
  - `check_interval_hours = 24` (padrão 24)
  - `auto_update = true | false` (padrão `false`)
- Arquivo ausente = padrões; TOML inválido = erro explícito nos
  subcomandos `config`/`check-update`/`update`, sem sobrescrever.
  Gravação atômica (tmp + rename no mesmo diretório).
- Precedência de canal: flag `--channel` > env `FUXICO_CHANNEL` >
  `config.toml` > `stable`.
- Travamento: `pinned = true` ou `pin = "<versão>"` bloqueia `update`
  sem `--force` e silencia o alerta de startup.
- Subcomandos: `fux config show`, `fux config get [chave]`,
  `fux config pin [<versão>]` (sem versão, fixa a atual),
  `fux config unpin`, `fux config set-auto-check <true|false>`,
  `fux config set-channel <stable|nightly>`,
  `fux config set-auto-update <true|false>`. Nenhum faz upload nem
  lê stdin.

## Manifesto da Banca (contrato v1, idêntico ao do mocambo)

Um JSON por canal: `https://banca.2lp.in/downloads/fuxico/<canal>.json`
(`stable.json` / `nightly.json`). Base configurável por `--base-url` ou
env `FUXICO_UPDATE_BASE_URL` (testes usam `file://`).

```json
{
  "schema_version": 1,
  "project": "fuxico",
  "channel": "stable",
  "version": "0.3.0",
  "published_at": "2026-12-13T18:00:00Z",
  "artifacts": [
    {
      "platform": "linux-amd64",
      "name": "fux-0.3.0-linux-amd64",
      "url": "https://banca.2lp.in/downloads/fuxico/stable/fux-0.3.0-linux-amd64",
      "sha256": "<hex>",
      "size": 1234567
    }
  ]
}
```

- `platform`: `linux-amd64` | `linux-arm64` | `windows-amd64`.
  O artefato é o **binário puro** da CLI; os pacotes `.tar.gz`/`.zip`
  continuam para instalação manual.
- `url` pode ser relativa à base do canal. `sha256` e `size` são
  obrigatórios: o updater confere os dois **antes** de instalar.
- Geração: `fux generate-manifest --channel <canal> --version <versão>
  --dir <dir> [--base-url <url>] [--published-at <rfc3339>]` varre
  `<dir>` por `fux-<versão>-<plataforma>`, calcula sha256/tamanho e
  escreve `<canal>.json` no mesmo diretório.

## Comparação de versões

Mesma regra do mocambo: núcleo numérico componente a componente;
sufixo `-dev.<n>` ordena antes da release do mesmo núcleo e entre devs
pelo `<n>`; metadado de build (`+...`) ignorado. Suficiente para o
versionamento CCCP deste repo; não é SemVer completo.

## `check-update`

`fux check-update [--channel <canal>] [--force] [--base-url <url>]`:

- Resolve o canal pela precedência, baixa o manifesto, compara com a
  versão compilada (`CARGO_PKG_VERSION`) e grava
  `$XDG_STATE_HOME/fux/update_check.json` (atômico):
  `checked_at_unix`, `channel`, `current_version`, `latest_version`,
  `update_available`, `pinned`.
- Pinado sem `--force`: registra `update_available = false` e avisa
  que o pin bloqueia. Não baixa artefato.

## `update` atômico

`fux update [--channel <canal>] [--force] [--base-url <url>]`:

- Pin bloqueia sem `--force` (erro). Sem versão mais nova, não faz nada.
- Baixa o artefato da plataforma atual, confere `size` e `sha256`
  antes de tocar no destino; divergência aborta sem alterar nada.
- Instala: temporário no mesmo diretório do destino, chmod 755 (Unix),
  backup do binário atual em `fux.bak`, rename sobre o destino e
  sanidade pós-instalação (`<destino> --version`). Qualquer falha
  depois do backup restaura o backup (rollback) e remove o temporário.

## Startup

Nos comandos normais da CLI (não nos subcomandos acima): se
`auto_check` ligado, não pinado e o intervalo `check_interval_hours`
desde o último `update_check.json` venceu, uma thread destacada faz a
checagem (timeout curto, erros engolidos), grava o estado e, havendo
versão mais nova, emite **um** alerta discreto em stderr. Com
`auto_update = true`, a mesma thread aplica o update — o processo em
execução não é afetado; vale para o próximo arranque. Nada bloqueia o
comando. A checagem pode ser desligada também por `FUX_NO_UPDATE_CHECK=1`.

## CI/CD — publicação na Banca (neste repo)

Novo job `deploy-banca` em `.forgejo/workflows/ci.yml`, no padrão do
mocambo#84:

- Roda no runner soberano (imagem `gost-ci-cross`), em push para `main`
  (canal `nightly`, versão `<VERSION>-dev.<data>.<hash>`) e em tags
  `v*` (canal `stable`, versão da tag).
- Compila a CLI para `linux-amd64`, `linux-arm64` e `windows-amd64`,
  empacota `.tar.gz`/`.zip` para instalação manual, copia os binários
  puros como `fux-<versão>-<plataforma>`, gera o manifesto do canal com
  `fux generate-manifest` e publica tudo com `cccp package upload`
  (pacotes genéricos da Gambi), como o restante da esteira já faz.
- Nenhuma publicação de binários no Codeberg é adicionada; a esteira
  atual já roda só no runner soberano.

## Fora deste repo (passo nomeado)

- **Registro do fuxico na Banca**: o app ainda não consta do catálogo
  (`DEFAULT_APPS` em `scripts/rotate-downloads.py` da banca, nem
  `site/downloads/fuxico/`). A Banca já tem o mecanismo genérico do
  manifesto de canal v1 (banca#73: conversor + sync no pipeline
  curador + retenção 5 stable / 10 nightly nas duas camadas). Falta
  registrar o fuxico lá e o `repository_dispatch: release-published`
  passar a incluir os binários puros da CLI — mudança no repo da
  Banca, fora desta frente. Sem isso, o updater não encontra manifesto
  em produção, mas todo o caminho é exercitável com `file://`.
- Retenção 5 stable / 10 nightly: vive na Banca/R2 (já implementada
  genericamente), não neste repo — igual ao mocambo#12.

## Validação

- Testes Rust em `cli/` (unitários + integração de ponta a ponta com
  `XDG_CONFIG_HOME`/`XDG_STATE_HOME` temporários e manifesto `file://`):
  caminhos XDG (com/sem env, relativo ignorado), roundtrip das chaves
  novas preservando as existentes, precedência de canal, pin,
  comparação de versões, manifesto (parse/geração/sha256), check-update
  gravando estado, update atômico com rollback em sha divergente.
- `cargo test`, `cargo clippy -- -D warnings` e `cargo fmt --check`
  na CLI; suíte PHP (Pest) sem alteração de comportamento.
