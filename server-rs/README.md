# fuxico-server-rs

O Fuxico em Rust, no mesmo repo do Fuxico PHP (`server-php/`) — monorepo do
desenho #74. A regra de ouro: **a interface é a do PHP, intacta**. Mesmas
rotas, mesmos corpos, mesmos status; a paridade é provada por testes contra
o PHP real, não por promessa.

Estado: fatias 1 (#76) e 2 (#77) cobertas. Da fatia 1: raiz (banner de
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

Fora desta fatia (respondem 501 até a fatia própria): painel e APIs
(#78), gist/zine/documentos Markdown renderizados/planilhas e os tipos
`doc`/`gist`/`git`/`folder` no download (#79/#81), busca remota
(`remote`/`fetch`, resenha) e itens de origem Mocambo (stream reverso).
Upload com marca de documento (`doc`/`render`/`type=doc`) ainda
diverge: o server-rs o guarda como arquivo comum até a fatia #79
portar a renderização de documentos.

Rodar:

```sh
cargo run --release
# escuta em 127.0.0.1:8080; ajuste com FUXICO_RS_ADDR
```

Configuração pelas mesmas variáveis do PHP (`FUXICO_PUBLIC_MODE`,
`FUXICO_MAX_UPLOAD_SIZE`, `FUXICO_LANG`, `FUXICO_AUTH_TOKENS`,
`FUXICO_DATA_DIR`, `FUXICO_BASE_URL`, `FUXICO_SLUG_LENGTH`,
`FUXICO_SECRET_SLUG_LENGTH`), mais `FUXICO_RS_ADDR`.

Testes:

```sh
cargo test            # unitários + paridade (fatias 1 e 2)
cargo test --test parity_test   # paridade da fatia 1 contra o PHP real (pede php no PATH)
cargo test --test parity_uploads_test   # paridade da fatia 2 (uploads/downloads)
```
