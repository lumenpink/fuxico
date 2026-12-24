# fuxico-server-rs

O Fuxico em Rust, no mesmo repo do Fuxico PHP (`server-php/`) — monorepo do
desenho #74. A regra de ouro: **a interface é a do PHP, intacta**. Mesmas
rotas, mesmos corpos, mesmos status; a paridade é provada por testes contra
o PHP real, não por promessa.

Estado: fatias 1 (#76), 2 (#77), 3 (#78) e 4 (#80) cobertas. A
fatia 5 (#79) teve todas as sub-fatias de porte entregues em PRs
separados: a página de planilha compartilhada, o renderer
Markdown, os fluxos de documento/zine (upload com marca `doc`,
GET de doc com rebake, rebake no PATCH e PDF via Joaju) e os
fluxos de gist (a última sub-fatia de porte). O #79 segue aberto
só pelo fechamento (restante da suíte, mutação ph7 completa e
laudo ph9). Da fatia 1: raiz (banner de
texto e Web UI em pt/en, com modo público e tamanho máximo da
configuração), 401 do `/list`, 404 de item e de card OG, 405 na raiz.

Da fatia 2 (#77, grupo uploads e downloads — protocolos em
`docs/PROTOCOLS.md` §§1–2), sobre o **mesmo banco SQLite e a mesma pasta
de arquivos do PHP** (`FUXICO_DATA_DIR`, padrão `data/` ao lado do
binário):

- `POST /` — upload multipart (`file`, ou o campo `oneshot` do
  rustypaste) e por cabeçalhos (`expire`, `oneshot`, `filename`), com
  `secret`, `expires`/`expire`, slug customizado
  (`customName`/`custom_name`/`name` ou cabeçalho `filename`), validação
  de extensão/MIME e teto de tamanho idênticos ao `MimeValidator` do PHP,
  resposta com a URL e o cabeçalho `x-token`; encurtamento `shorten`/`url`
  nativo. Sem ficha válida em instância privada: o 401 exato do PHP;
  lista de fichas vazia não autentica ninguém (fail-closed, #84).
- `GET /<slug>` — download de arquivo com `Range` (200/206/416 como o
  `Storage::streamFile` do PHP), página de pré-download para navegador,
  bruto com `?raw`/`?r`/`?download` ou cliente de terminal, sub-rota
  `/raw` e `/r`, redirecionamento de item `url` (302), queima de
  oneshot/max_downloads após a entrega e purga de expirados a cada
  pedido.
- Gestão 0x0: `POST /<slug>` com `token` (o X-Token do item) apaga
  (`delete`) ou atualiza a expiração (`expires`); `DELETE /<slug>` com
  o X-Token, a ficha mestre ou a usuária dona.
- `GET /list` autenticada com itens: o JSON do PHP (pretty, sem
  oneshots, só itens `file`, teto de 500), com filtro por usuária para
  fichas de membros da tabela `users`.

Da fatia 3 (#78, painel e APIs do dashboard), sobre o mesmo banco:

- `GET /painel` — a página do painel administrativo, byte a byte como o
  `Views::renderDashboardUI` do PHP (capturada verbatim em pt/en, com
  `IS_PUBLIC_MODE` da configuração); método fora do GET: o 405 do PHP.
- `GET /api/me` — o contexto de quem chamou (`resolveAuth` do PHP:
  ficha mestre vira `admin`/`mestre`, usuária da tabela `users` com o
  seu papel), com os 401 do PHP em instância privada e em modo público.
- `GET/POST /api/users`, `POST /api/users/<id>/token`,
  `DELETE /api/users/<id>` — gestão de usuárias, só para `admin`, com
  as mensagens, validações e códigos (400/403/404/409) do PHP.
- `GET /api/stats` — os totais do `Database::getStats` (membro vê só
  os próprios itens).
- `GET /api/items` — lista do dashboard com busca, tipo, faixa de
  datas, filtro de usuária e paginação, no formato do PHP (com o campo
  `author` da junção com `users` e a `url` montada por item);
  `DELETE /api/items/<slug>` (dona, membro só apaga o que é seu),
  `POST /api/items/bulk-delete` (só admin) e
  `PATCH|PUT /api/items/<slug>` (expiração, cota de downloads,
  oneshot, nome, URL alvo, hash — com recálculo do arquivo —, tema e
  conteúdo, com as permissões do PHP).
- `POST /api/mocambo/share` e `DELETE /api/mocambo/share/<slug>` — a
  integração com o Mocambo dos tickets #64/#65, autenticada pela ficha
  de validação (`X-Mocambo-Validation-Token` contra
  `FUXICO_MOCAMBO_SECRET`): sem segredo configurado, 503 e nada é
  gravado; ficha errada ou ausente, 401 (fail-closed). Share de
  arquivo exige `mocambo_token` e `mocambo_stream_url`, e a URL só é
  aceita se for exatamente o stream interno daquele token na base de
  `FUXICO_MOCAMBO_STREAM_BASE_URL` (igualdade exata: host, caminho,
  userinfo, query ou fragmento arbitrários são recusados com 422).
  Prevalece a expiração mais cedo entre o `ttl` local e o `expires_at`
  do Mocambo; `expires_at` já vencido é 422. Pasta (`type: folder`)
  dispensa token/stream e guarda a lista de arquivos em `data`.
- Stream reverso dos itens de origem Mocambo: `GET /<slug>` (e
  `/raw`/`/r`) de item `file` do Mocambo revalida a URL gravada a cada
  pedido — URL fora da base apaga o item e responde 410, sem nunca
  buscar o endereço adulterado; o upstream é buscado **sem seguir
  redirects**; 404/410 do Mocambo apagam o item e viram 410 na borda
  (revogação mata o stream); falha de conexão ou status inesperado é
  502; `Range` do cliente é reconstruído e repassado, 206 do upstream
  é repassado fiel, 200 é fatiado na borda e sintaxe de Range quebrada
  é 416 (contrato dos tickets #64/#65/#66/#67). Itens `folder`
  ganham a página de pasta do PHP (`Views::renderFolderView`) e o
  download `/<slug>/zip` com as mesmas entradas e conteúdos do ZIP do
  PHP (o carimbo DOS e o método de compressão de cada entrada podem
  divergir: o PHP usa DEFLATE quando o conteúdo comprime, o server-rs
  grava STORE; os arquivos extraídos são idênticos).

Da fatia 4 (#80, integração joaju-planilhas como biblioteca interna —
ponto tipado), o render de planilhas ganha o ponto de integração que a
fatia de planilhas (#79) vai ligar à página:

- `src/render.rs` é o contrato: a trait `PlanilhaRenderer`
  (`render_fragment(&self, xlsx: &[u8]) -> Result<String, RenderError>`)
  e os tetos do PHP (`SpreadsheetRenderer`): entrada vazia ou acima de
  25 MiB e fragmento acima de 8 MiB devolvem
  `RenderError::PlanilhaInvalida` — quem chama degrada para o
  pré-download, como o PHP degrada quando o render devolve `null`.
- A implementação é a biblioteca: `RenderizadorBiblioteca` abre os
  bytes com a crate `joaju-planilhas` (`Planilha::abrir_xlsx_bytes`,
  com o nome `planilha`, como o CLI de referência) e renderiza com
  `renderizar_html` nos `LimitesRender` padrão da crate (500 linhas ×
  50 colunas por aba, com aviso de truncamento) — o mesmo fragmento
  escapado que o binário `joaju-planilhas render` escreve no stdout e
  que o PHP injeta na página do share (#67). Nada de processo externo
  no server-rs: `FUXICO_PLANILHA_BIN` é coisa do PHP.
- A crate é consumida **só do registro da Gambi**: o
  `server-rs/.cargo/config.toml` declara `[registries.lumen]`
  (`sparse+https://gambi.2lp.in/api/packages/lumen/cargo/`) e o
  `Cargo.toml` pede `joaju-planilhas = { version = "=0.1.0-dev.4", registry = "lumen" }`
  — nunca do crates.io. O nome do registro é `lumen` porque as
  dependências da própria crate (`ironcalc`/`ironcalc_base`) o
  declaram assim. A prova está em `tests/parity_planilha_test.rs`:
  fragmento da biblioteca byte a byte igual ao do binário de
  referência sobre planilhas geradas pela API da crate.

Da fatia 5 (#79, paridade gist, zine/markdown e planilhas —
todas as sub-fatias de porte entregues; o fechamento do ticket
segue pendente), o contrato é, sobre o mesmo banco e a mesma
pasta de arquivos:

- Gists multifiles (**entregue**): `POST /` com `files[]` ou `type=gist`
  (`Storage::storeGistFiles` em `<slug>_gist/`, título do
  `customName` ou do primeiro arquivo, HTML assado do
  `GistRenderer::render` em `<slug>.html`, item `type=gist` com
  `file_path=<slug>.zip`, mime `application/zip` e tamanho = soma dos
  arquivos; erros exatos do PHP: 400 sem arquivos e 413 acima do
  teto) e `POST /api/gist` (JSON ou multipart, com o 401 JSON de
  instância privada sem ficha, os erros JSON exatos de
  files ausente/vazio/acima do teto e a resposta
  `{slug,url,raw_url,zip_url,x_token,files,total_bytes}` em JSON
  pretty ou `<url>\n` em texto, sempre com o cabeçalho `x-token`).
  `GET /<slug>` de gist conta view e queima oneshot/cota como o PHP;
  bruto (Accept sem `text/html` ou `?raw`) devolve o conteúdo puro
  (1 arquivo) ou os blocos `=== File: <nome> ===` (vários); com
  `text/html`, serve o `<slug>.html` assado — rebake pelo
  `GistRenderer` se o arquivo não existir, sem `default_theme`.
  Sub-rotas: `/<slug>/raw[/<nome>]` e `/<slug>/r` (arquivo pedido ou
  o primeiro, content-type por extensão), `/<slug>/zip`
  (`Storage::getGistZip`, nome de download do `original_name`
  sanitizado) e `/<slug>/embed.js` (`GistRenderer::renderEmbedJs`;
  para `file`, o mesmo widget com o arquivo único).
  Detalhes do gist lidos do PHP (sub-fatia gist, a última de porte
  do #79): o rebake do GET é **só por ausência** do `<slug>.html`,
  como no doc, mas **sem** `default_theme` (o assado de rebake sai
  sempre `zine`; o tema `acad` só entra no assado da criação, via
  POST) e com título `original_name ?: slug` e o `created_at`
  gravado no item. A queima (oneshot/cota) apaga arquivos e item
  **antes** de servir, como no doc — com a queima, o bruto sai
  vazio e o HTML sai a página reassada com zero arquivos (quirk do
  PHP, provado na suíte). `Storage::getGistFiles` usa
  `RecursiveIteratorIterator` **sem ordenação explícita**: a ordem
  observável é a ordem de leitura do diretório (recursiva, folhas
  primeiro), e é ela que manda no "primeiro arquivo" do
  `/raw`, na ordem dos blocos do bruto multifiles, nas entradas do
  ZIP e na lista do `embed.js` — o porte replica a ordem, sem
  "corrigir"; quem ordena é só o `GistRenderer::render` (README
  primeiro, depois `strcasecmp`), nas abas/panes/opções da página.
  `storeGistFiles` limpa cada nome (`../` e `..\` removidos,
  `[^\w\-.\/]` vira `_`, subpastas preservadas). `raw` de nome
  inexistente e `zip` de gist sem arquivos **caem para o fluxo GET
  normal** do item (o PHP não retorna ali). O `embed.js` monta a
  base do `REQUEST_SCHEME`/`Host` do pedido (não do
  `getBaseUrl`), aceita `?file=`/`?theme=` e responde os 404
  exatos de tipo não suportado e de nenhum arquivo. O ZIP do gist
  é o `getGistZip`: o `<slug>.zip` em cache quando existe; senão o
  `SimpleZip` sobre os arquivos na ordem do iterador, gravado em
  cache (aqui, o `montar_zip` em STORE, como no ZIP de pasta).
  O porte é o módulo `gist` (página e widget em moldes verbatim
  com sentinelas, `assets/pagina_gist.html` e
  `assets/embed_gist.js`; fragmentos de aba/pane transcritos dos
  heredocs) sobre o renderer Markdown portado, provado byte a
  byte nos cruzamentos RS×PHP pela `parity_gist_doc_test`
  (upload, API JSON/multipart, página, bruto, raw, ZIP por
  entradas/conteúdos via python, embed.js, rebake e oneshot).
  Duas declarações desta sub-fatia: (1) o `embed.js` de item
  `file` é um **fatal do PHP** — o `App.php` chama
  `Storage::getFileContent`, método que não existe; o RS
  responde o mesmo 500 de corpo vazio, provado na suíte; (2) a
  base do embed.js sai do `REQUEST_SCHEME ?? 'https'` do PHP —
  sem a variável (o caso do `php -S`), a base é `https` mesmo em
  pedido `http` (quirk provado na suíte; aqui, o sinal é o
  `X-Forwarded-Proto`, com `https` de padrão).
- Documentos Markdown (tipo `doc`) (**entregue**): upload `POST /` com marca de
  documento (`doc` presente no POST ou na query, `render` em
  {true,1,md,markdown,doc}, `type=doc` ou cabeçalho `Fuxico-Doc`
  verdadeiro no `filter_var` do PHP) e arquivo Markdown (extensão
  `md` ou mime em {text/markdown, text/x-markdown, text/plain})
  assa o HTML do `MarkdownRenderer::render` em `<slug>.html`
  (tema `acad` só quando o POST pede `acad`, senão `zine`; o
  `created_at` das opções é o `time()` do pedido), apaga o
  `<slug>.pdf` em cache, guarda cada `assets[]` em
  `<slug>_assets/` pelo nome base e responde a URL **sem**
  extensão; o item guarda mime `text/markdown`, tamanho do `.md`
  gravado e `data={"theme":...}`. `GET /<slug>` de doc conta a
  view e queima oneshot/cota **antes** de servir, apagando
  arquivos e item — com a queima, o stream responde o 404
  `File Not Found` do `Storage::streamFile` (quirk do PHP,
  provado na suíte); sem queima: bruto (Accept sem `text/html` ou
  `?raw`) faz stream do `.md` como `text/plain; charset=UTF-8`
  com o nome original (ou `<slug>.md`); com `text/html`, serve o
  assado com nome de exibição `<nome>.html`. O rebake do GET é
  só por ausência: o PHP regenera o `<slug>.html` **somente se o
  arquivo não existir** (não há regra de mtime no GET), com o
  `created_at` gravado no item e o tema de `data.theme`. O
  `MarkdownRenderer` portado cobre frontmatter YAML simples,
  placeholders de código/math/HTML antes de qualquer substituição,
  headings, listas, tabelas, blockquotes, callouts Obsidian,
  wikilinks, embeds, imagens/links com prefixo de assets, footnotes,
  `==mark==` e diagramas Joaju (URL de render; sem o serviço, a
  degradação é a do PHP). `PATCH /api/items/<slug>` ganha o
  rebake, com os três gatilhos do PHP e as diferenças entre eles:
  virar `doc` (de `file`) assa o `<slug>.html` **sem** tocar no
  PDF em cache; `rebake` não vazio ou troca de tema em item `doc`
  assam e apagam o `<slug>.pdf`; editar `content` de item `doc`
  (ou virando `doc` no mesmo pedido) assa a partir do conteúdo
  novo e apaga o PDF; virar `file` apaga o `<slug>.html`. O tema
  do assado é o do pedido, senão o de `data.theme`, senão `zine`;
  título e `created_at` são os do item gravado. PDF de doc:
  `/<slug>/pdf` e `/<slug>.pdf` compilam via Joaju
  (`App::compileDocToPdf`: `POST <FUXICO_JOAJU_URL>/compile`,
  timeout de 60 s, sem seguir redirects) com cache em
  `<slug>.pdf` — o cache vale se o PDF existe, tem tamanho > 0,
  `mtime >= mtime` do `.md` e nenhum arquivo de `<slug>_assets/`
  é mais novo que ele; sem assets, o payload é o JSON
  `{"markdown": ...}` do `json_encode` padrão; com assets, é um
  ZIP (o `SimpleZip` do PHP; aqui o `montar_zip` em STORE, como
  no ZIP de pasta) com `main.md`, `attachments/<nome>` e `<nome>`
  por asset, em ordem alfabética. A resposta do Joaju só vira
  cache se for 200, tiver mais de 100 bytes e começar com
  `%PDF-`. Servir o PDF não conta view: cabeçalhos
  `application/pdf`, `Content-Disposition: inline` com
  `<nome-sem-extensão>.pdf`, `Content-Length` e
  `Cache-Control: public, max-age=86400`. Falha na compilação:
  `/<slug>/pdf` responde o 502 `Erro ao compilar PDF via
  Joaju.`; `/<slug>.pdf` **cai para o GET normal do doc** (o PHP
  só serve o PDF dali se a compilação tiver sucesso). Dois
  registros da prova desta sub-fatia: (1) a suíte roda o PHP com
  `display_errors=0`, como em produção — com ele ligado, o GET
  de um doc oneshot devolve 200 com os warnings do
  `file_get_contents` vazados pro corpo (a queima apaga a fonte
  antes do rebake), artefato do servidor de desenvolvimento,
  não contrato; (2) o `montar_zip` (compartilhado com o ZIP de
  pasta da fatia 3) gravava o registro central do ZIP com um
  campo zero a mais (48 em vez de 46 bytes por registro) e
  leitores estritos recusavam o arquivo — corrigido aqui, sem
  mudar entradas nem conteúdos.
- Página de planilha compartilhada (**entregue**): `GET /<slug>`
  de `file` planilha (`SpreadsheetRenderer::isSpreadsheet`: mime
  XLSX ou extensão `.xlsx`) com Accept `text/html` de navegador
  serve `SpreadsheetRenderer::renderPage` com o fragmento do ponto
  tipado do #80 (`RenderizadorBiblioteca` — biblioteca interna, sem
  processo externo; a divergência de meio contra o binário do PHP é
  a decisão do #80, com o fragmento provado byte a byte). Acima do
  teto de 25 MiB, fragmento inválido ou falha de leitura degradam
  para o pré-download; share do Mocambo revalida a `stream_url`
  (fora da base: apaga o item e 410; 404/410 do upstream: apaga e
  410; outro status/falha: degrada). Ver a página não conta view
  nem queima oneshot — quem conta é o download.
- Renderer Markdown como biblioteca (sub-fatia do #79,
  **entregue** em pouso parcial como o da planilha): o
  `MarkdownRenderer` do PHP
  (~2.243 linhas) virou o módulo `markdown` do server-rs —
  `analisar` (o `parse`), `renderizar_pagina` (o `render`, com a
  página em molde verbatim capturado da saída do PHP em
  `assets/pagina_markdown.html`, com sentinelas) e
  `renderizar_inline`, sem nenhuma rota nova: quem consome o
  renderer são os fluxos doc/gist acima — os de doc pousaram na
  sub-fatia seguinte à do renderer e os de gist na última
  sub-fatia de porte do ticket. Os padrões PCRE com
  lookbehind/lookahead (`renderInline` inteiro, os splits de
  título de callout) viram scanners manuais equivalentes, sem
  trocar a engine de regex; cada quirk do PHP vira caso da suíte
  `tests/parity_markdown_test.rs`, que compara **byte a byte**
  contra o PHP real sobre um corpus representativo (frontmatter
  YAML simples, headings e `slugify` com a transliteração do
  `iconv //TRANSLIT` do build do PHP, listas e tarefas, tabelas,
  blockquotes, callouts Obsidian com os splits de título, código
  cercado e indentado, math de bloco e inline, footnotes,
  comentários `%%`, wikilinks/embeds e diagramas Joaju via HTTP
  contra um dublê local — inclusive o eco do payload JSON, que
  prova a codificação `JSON_UNESCAPED_SLASHES|UNICODE`).
  Divergência declarada: footnote com id numérico puro (`[^1]`)
  mata o `parse` do PHP com `TypeError` (a chave vira `int` no
  array e o `htmlspecialchars` estoura sob `strict_types`); o
  porte renderiza o id como texto em vez de quebrar.

Da adoção Cara-Crachá (#91, tokens de serviço — **não** é paridade
com o PHP: é a camada nova da Forma Tulipa de Autenticar, que o PHP
não implementa), o server-rs passa a ser dono dos seus tokens de
serviço pela crate compartilhada:

- A dependência é `cara-cracha = { version = "=0.1.0-dev.1", registry = "lumen" }`,
  consumida **só do registro da Gambi** (o mesmo `[registries.lumen]`
  da `joaju-planilhas`), com as features padrão `sqlite` e `axum`.
  O serviço é `fuxico` e o prefixo dos tokens é `fuxi_svc_`.
- O catálogo de escopos é declarado no código (`catalogo_servico`)
  e publicado em `GET /api/service-tokens/catalog`:

  | Escopo | Risco | O que permite no Fuxico |
  | --- | --- | --- |
  | `files.read` | leitura | `GET /list` (a lista rustypaste de arquivos) |
  | `files.write` | escrita | `POST /` (upload de arquivo, doc, gist ou encurtamento) e `POST /api/gist` |
  | `admin` | admin | tudo o que os dois anteriores permitem, mais o painel de APIs: usuárias, itens (listar/editar/excluir, inclusive em massa), estatísticas e `GET /api/me` como administradora |

  Nenhum escopo aceita restrição (`restricoes: []`): o Fuxico não
  tem ACL por recurso para credenciais gerais — o capability por
  item é o X-Token do item, que **não** é token de serviço e segue
  intocado. Declarar restrição sem aplicá-la seria mentir no
  catálogo.
- Gestão: as rotas do contrato (`GET/POST /api/service-tokens`,
  `DELETE /api/service-tokens/{id}`, `GET /api/service-tokens/catalog`)
  e a página `GET /tokens` vêm do adaptador axum da crate, montadas
  na raiz por `merge` — a Web UI atual não muda em nada. A gestão
  usa a sessão da Authelia (`Remote-User`/`Remote-Groups`, grupo
  admin `admin`) e as identidades de serviço gerenciáveis por admin
  são `blau` e `agy`, declaradas no código.
- Armazenamento: o adaptador SQLite da crate, nas tabelas
  `cara_cracha_*`. O lugar é configuração do app: por padrão, o
  **mesmo** `fuxico.sqlite` da pasta de dados (as tabelas da crate
  coexistem com as do Fuxico, como o desenho da crate prevê);
  `FUXICO_TOKENS_DB_PATH` aponta outro arquivo quando presente.
- Validação local: um segundo núcleo da crate sobre a **mesma**
  loja confere os tokens no `resolve_auth`, **antes** das fichas
  legadas. Token com o prefixo `fuxi_svc_` é audiência do Fuxico:
  válido vira identidade de máquina com os escopos do token;
  inválido, expirado ou revogado **não cai** para ficha mestre nem
  usuária — é 401 nas superfícies privadas, sem fallback. Token
  válido fora do escopo exigido é 403. Cada uso autenticado de
  token de serviço é registrado pela auditoria da crate (rota e
  alvo; nunca o token).
- O que **não** muda: as fichas humanas (`FUXICO_AUTH_TOKENS` e a
  tabela `users`, com os papéis `admin`/`member`), o X-Token por
  item, o segredo próprio da integração Mocambo
  (`FUXICO_MOCAMBO_SECRET` — a API `api/mocambo/*` segue com a
  validação dela, fora dos escopos) e nenhuma rota, corpo ou
  status do PHP.
- CLI de emergência no host, sobre a mesma loja e o mesmo
  catálogo (o binário do servidor, sem subir o HTTP):
  `fuxico-server-rs tokens list <dona>`,
  `fuxico-server-rs tokens create <dona> <nome> <escopos-separados-por-vírgula> <validade_dias>`
  (imprime o token em claro **uma única vez**, nesta saída) e
  `fuxico-server-rs tokens revoke <dona> <id>`.
- Prova: `tests/service_tokens_test.rs` sobe o server-rs real e
  faz o ciclo do aceite — criar pela API de gestão (com sessão
  Authelia simulada por cabeçalhos) → usar o token em `GET /list`
  e no upload → revogar → o uso seguinte é 401; catálogo
  respondendo com os três escopos; token fora de escopo com 403;
  e a suíte de paridade inteira segue verde (a interface do PHP
  intacta).

Fora desta fatia (respondem 501 até a fatia própria):
`POST /api/git` e Git HTTP (#81) e busca remota
(`remote`/`fetch`, resenha).

Rodar:

```sh
cargo run --release
# escuta em 127.0.0.1:8080; ajuste com FUXICO_RS_ADDR
```

Configuração pelas mesmas variáveis do PHP (`FUXICO_PUBLIC_MODE`,
`FUXICO_MAX_UPLOAD_SIZE`, `FUXICO_LANG`, `FUXICO_AUTH_TOKENS`,
`FUXICO_DATA_DIR`, `FUXICO_BASE_URL`, `FUXICO_SLUG_LENGTH`,
`FUXICO_SECRET_SLUG_LENGTH`, `FUXICO_MOCAMBO_SECRET`,
`FUXICO_MOCAMBO_STREAM_BASE_URL`, `FUXICO_JOAJU_URL`,
`FUXICO_DISABLE_PLANILHA`), mais `FUXICO_RS_ADDR` e
`FUXICO_TOKENS_DB_PATH` (#91).

Testes:

```sh
cargo test            # unitários + paridade (fatias 1, 2, 3 e o ponto de planilhas)
cargo test --test parity_test   # paridade da fatia 1 contra o PHP real (pede php no PATH)
cargo test --test parity_uploads_test   # paridade da fatia 2 (uploads/downloads)
cargo test --test parity_api_test   # paridade da fatia 3 (painel, APIs e share do Mocambo)
cargo test --test parity_planilha_test   # ponto tipado do render (#80): biblioteca × binário de referência (JOAJU_PLANILHAS_BIN aponta outro binário)
cargo test --test parity_gist_doc_test   # paridade da fatia 5 (#79): gists, documentos Markdown e página de planilha contra o PHP real
```

A primeira compilação baixa a `joaju-planilhas` (e o IronCalc dela)
do registro da Gambi declarado em `.cargo/config.toml` — é a única
dependência fora do crates.io.
