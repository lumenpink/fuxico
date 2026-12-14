# Spec 76 — server-rs: esqueleto e paridade fatia 1

Ticket: #76 (a partir do desenho #74). Data: 2026-12-14.

## Decisões desta rodada

- **Monorepo com o PHP em `server-php/`.** A reestruturação foi entregue
  antes desta fatia, no ticket #75 (PR #82): o servidor PHP mora em
  `server-php/` com histórico preservado e todas as referências do repo
  ajustadas, e o `server-rs/` nasce ao lado. A rodada chegou a adiar a
  movimentação por risco de deploy; a Lumen liberou no mesmo dia (Fuxico
  estável, sem patches previstos, o deployer se ajusta depois).
- **Interface intacta é requisito, não aspiração.** A versão Rust reproduz o
  comportamento visível do PHP: mesmas rotas, mesmos corpos, mesmos status.
  Sugestões de melhoria de interface, quando existirem, entram como sugestão
  registrada em ticket — nunca como alteração silenciosa.

## Escopo da fatia 1

Rotas sem estado (banco vazio), com paridade provada por teste contra o PHP
real (ver `server-rs/tests/parity_test.rs`):

| Rota | Comportamento |
|---|---|
| `GET /` (Accept sem `text/html`) | banner de texto do PHP, com a URL base derivada do Host como o PHP faz |
| `GET /` (Accept com `text/html`) | a Web UI (`Views::renderWebUI`) byte a byte, em pt e en, com modo público e tamanho máximo vindos da configuração |
| `GET /list` sem ficha | 401 com o JSON exato do PHP |
| `GET /list` com ficha aceita | `[]` (estado vazio), como o PHP — a aceitação espelha o `Config::isAuthorized`. **Atualização (#84, 2026-12-14):** o comportamento herdado descrito originalmente aqui (sem fichas configuradas, qualquer ficha valia como mestre) era um fail-open e foi corrigido nas duas stacks: lista vazia não autentica ninguém. Ver `docs/specs/84-auth-fail-closed.md`. A listagem com itens é o #77 |
| `GET /<slug inexistente>` | 404 texto ou página HTML de erro, idênticos ao PHP |
| `GET /og/<slug inexistente>` | 404 de texto exato do PHP |
| método fora de GET/POST na raiz | 405 `Method Not Allowed` |

Idioma segue a mesma detecção do `I18n` do PHP: `?lang=pt|en`, variável
`FUXICO_LANG`, cabeçalho `Accept-Language` (primeiro `pt*` vence), padrão `en`.

## Como a Web UI é reproduzida

Os arquivos `server-rs/assets/webui_{pt,en}.html` e
`error404_{pt,en}.html` são os templates renderizados pelo próprio PHP
(`renderWebUI`/`renderErrorPage`) sob a configuração padrão, capturados
verbatim. Os únicos pontos dinâmicos dessas páginas viram marcadores:

- `{{PUBLIC_NOTICE}}` — aviso de modo público (vazio com `FUXICO_PUBLIC_MODE`
  desligado);
- `{{IS_PUBLIC_MODE}}` — `true`/`false` conforme `FUXICO_PUBLIC_MODE`;
- `{{MAX_SIZE_MB}}` — `FUXICO_MAX_UPLOAD_SIZE / 1048576` (padrão 500).

Quando uma fatia futura portar o `Views.php` de verdade, estes templates são
o gabarito dela. Até lá, qualquer mudança de interface entra primeiro no PHP
e os templates são recapturados — a fonte da interface continua sendo o PHP.

## Fora desta fatia (tickets próprios)

- Uploads e downloads com estado, gestão 0x0, `/list` autenticada: #77.
- `/painel` e `/api/*` (inclui `/api/mocambo/*`): #78.
- Gist, zine/Markdown e planilhas: #79.
- joaju-planilhas como biblioteca interna: #80. Nesta fatia, o ponto de
  integração nasce tipado em `server-rs/src/render.rs` (trait
  `PlanilhaRenderer`), sem implementação — nada de gambiarra.
- Git HTTP smart protocol: #81.

Rotas ainda não portadas respondem `501` com texto próprio do server-rs,
para ninguém confundir esqueleto com paridade.

## Testes de paridade

`server-rs/tests/parity_test.rs` sobe o PHP real (`php -S` a partir de
`server-php/`, `FUXICO_DATA_DIR` temporário) e o server-rs, dispara os
mesmos pedidos nos dois e compara status e corpo byte a byte (Content-Type
comparado sem caixa/espaços, porque o `php -S` e o Axum formatam o
cabeçalho de formas diferentes). Sem `php` no PATH, o teste se ignora
sozinho, no espírito da rodada real do mocambo#86.
