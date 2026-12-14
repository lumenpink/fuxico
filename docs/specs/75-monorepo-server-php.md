# Spec 75 — Monorepo: PHP em server-php/, server-rs/ ao lado

Ticket: #75 (a partir do desenho #74). Data: 2026-12-14.

## Decisão

O monorepo do #74 se realiza com o servidor PHP em `server-php/` e o futuro
servidor Rust em `server-rs/`, no mesmo repo. A CLI `fux` (Rust em `cli/` e
Bash em `bin/`) fica onde está.

A rodada começou adiando esta movimentação por risco de deploy; a Lumen
liberou no mesmo dia: o Fuxico é software estável, sem patches previstos, e
o deployer se ajusta depois. O que vive no tulipa-infra continua intocável
por aqui — se a stack de produção referencia caminhos antigos, o ajuste lá é
pendência nomeada, não bloqueio.

## O que se moveu (git mv, histórico preservado)

`index.php`, `src/`, `compile.php`, `Caddyfile`, `Dockerfile`,
`compose.yaml`, `composer.json`, `composer.lock`, `phpunit.xml`,
`pint.json`, `psalm.xml`, `.htaccess`, `tests/` e `docker/` →
`server-php/`.

## Referências ajustadas no mesmo PR

- `server-php/Dockerfile`: o contexto de build continua sendo a **raiz do
  repo** (a CI usa `context: .`); os COPY apontam para `server-php/src/`,
  `server-php/index.php`, `server-php/Caddyfile` e o `bin/` da raiz.
- `server-php/compose.yaml`: `context: ..`, `dockerfile: server-php/Dockerfile`.
- `server-php/compile.php`: o `VERSION` canônico fica na raiz do repo;
  o compilador o procura um nível acima quando não está ao lado.
- `server-php/composer.json`: scripts que chamam a raiz usam `../scripts/…`
  e `../bin/verify-site.sh`.
- CI (`.forgejo/workflows/ci.yml`): jobs PHP rodam com
  `working-directory: server-php` (passos da raiz declaram o workspace);
  caches em `server-php/vendor`; job de site compila via
  `server-php/compile.php`; job Docker usa `file: server-php/Dockerfile`.
- `scripts/docker_publish.sh`, `scripts/dev.sh`, `scripts/build_bundles.sh`:
  caminhos do PHP via `server-php/`.
- `scripts/build_docs.php`: autoload em `server-php/vendor` (fallback antigo).
- `scripts/generate_ci_summary.php`: coverage lido de
  `server-php/coverage` quando existe.
- Testes PHP: quem lia a raiz do repo usa `dirname(__DIR__, 3)`; quem lia o
  servidor usa `dirname(__DIR__, 2)` (agora `server-php/`). A auditoria de
  CD (`server-php/tests/audit_cd_workflow.sh`) sobe dois níveis.
- `.gost/rules.toml` (KOLLONTAI-009) e `.dockerignore`: novos caminhos.

## Pendências nomeadas (fora deste repo)

- A stack de produção no tulipa-infra, se referencia `Dockerfile` ou
  caminhos da raiz antiga, precisa do ajuste correspondente lá (ticket
  próprio; este repo não o bloqueia).
- O harness da suíte e2e do mocambo#86 aponta `FUXICO_E2E_DIR` para a raiz
  do clone; a rodada real passa a apontar para `server-php/`.
