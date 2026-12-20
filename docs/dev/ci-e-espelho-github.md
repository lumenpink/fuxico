# CI e espelho no GitHub

Contrato permanente de como a CI do fuxico se divide entre as duas forjas.
Parte da migração de CI externa (onda 2, ticket #86), no desenho fechado
da fábrica: checks fora de casa, publicação em casa.

## Canônica

A forja canônica é a Gambi (`gambi.2lp.in/lumen/fuxico`): tickets, PRs,
ciclo cccp e releases nascem e fecham lá. O GitHub
(`github.com/lumenpink/fuxico`) é espelho público (vitrine) e runner
externo de checks, alimentado por push mirror da Gambi (conferido
sincronizado na main `fbc3618` em 2026-12-16).

Issues e PRs vivem na Gambi; merge é ato exclusivo da forja.

## Workflows

- `.forgejo/workflows/ci.yml` — workflow canônico da Gambi. Jobs de
  verificação: `test` (PHP 8.4: composer audit, Pint, fetch de clientes
  externos, PEST com cobertura, auditoria do CD e verificação do site),
  `psalm`, `security-audit` e `rust-cli-check` (cli em Rust: check,
  clippy com `-D warnings` e testes). Jobs e passos exclusivos de casa,
  que **não** vão ao espelho: `sonarqube` (usa segredo), `deploy-site`
  (`cccp package upload`), `deploy-banca` (Banca/Cloudflare, imagem
  `gost-ci-cross`), `build-and-deploy-docker` (Docker Hub/CD) e o passo
  "Deploy Documentation Site & Reports to Pages" dentro do job `test`
  (usa segredo e empurra a branch `pages`).
- `.github/workflows/ci.yml` — espelho de checks pro GitHub Actions.
  Contém **somente** os jobs de verificação acima, na mesma ordem e com
  os mesmos comandos, rodando nas imagens herméticas
  `ghcr.io/lumenpink/gost-ci-php:latest` e
  `ghcr.io/lumenpink/gost-ci-rust:latest`, sem segredos e sem nenhum
  passo de publicação ou deploy. Cada job tem a guarda
  `if: github.server_url == 'https://github.com'`: se a Forgejo ler
  este arquivo pelo fallback, o job é pulado sem custo. Logo após o
  checkout, o passo
  `git config --global --add safe.directory "$GITHUB_WORKSPACE"`
  registra o workspace pro git do contêiner (sem isso ele recusa o
  diretório por *dubious ownership*).

As imagens do workflow canônico também passam a ser lidas do GHCR
(`ghcr.io/lumenpink/gost-ci-php:latest`,
`ghcr.io/lumenpink/gost-ci-rust:latest` e
`ghcr.io/lumenpink/gost-ci-cross:latest`, mesma tag `latest`): o host
muda, a imagem é a mesma, e o publish continua em casa.

O Actions do espelho precisa estar habilitado no GitHub (repo criado
por push mirror nasce com Actions desabilitado; habilitado via API em
2026-12-16 para o ticket #86).

## Armadilha do `env` no GitHub

O compilador de workflows do GitHub não distingue maiúsculas de
minúsculas nas chaves de `env` e rejeita o arquivo inteiro quando
`no_proxy` e `NO_PROXY` aparecem juntos no mesmo mapa. O workflow
canônico atual não carrega esse par; se um dia ele entrar no canônico,
no espelho fica só o `no_proxy` minúsculo.

## Destrave do primeiro aceite (2026-12-20)

O primeiro run do espelho (Actions 49800782433, pós-merge do PR #87)
falhou no passo canônico `composer audit`: advisory
PKSA-dsy9-9bhh-pkx6 / GHSA-x3fj-vxgr-g763 no `laravel/pint` v1.32.1 do
`composer.lock`. Correção no PR #88: bump mínimo pra v1.33.0 (só o lock
muda) e guarda permanente em
`server-php/tests/Unit/DependencySecurityTest.php`, que lê o lock e
recusa pint abaixo de 1.32.2 — o audit dos dois workflows volta a ser
portão, não surpresa.

## Regra de sincronia

Quem muda os passos de verificação muda os dois arquivos no mesmo
ciclo, mantendo comandos e ordem idênticos. Publicação, Banca, Docker,
Sonar e o deploy de Pages existem só no workflow canônico. O contrato
é travado por `cli/tests/github_workflow_test.rs`, executado no job
`rust-cli-check` dos dois workflows.
