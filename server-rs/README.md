# fuxico-server-rs

O Fuxico em Rust, no mesmo repo do Fuxico PHP (`server-php/`) — monorepo do
desenho #74. A regra de ouro: **a interface é a do PHP, intacta**. Mesmas
rotas, mesmos corpos, mesmos status; a paridade é provada por testes contra
o PHP real, não por promessa.

Estado: esqueleto da fatia 1 (ticket #76, spec em
`docs/specs/76-server-rs-esqueleto.md`). Cobertos: raiz (banner de texto e
Web UI em pt/en, com modo público e tamanho máximo da configuração), 401 do
`/list`, 404 de item e de card OG, 405 na raiz. O resto responde 501 até a
sua fatia chegar: uploads/downloads #77, painel e APIs #78, gist/zine/
planilhas #79, joaju-planilhas como biblioteca interna #80, Git HTTP #81.

Rodar:

```sh
cargo run --release
# escuta em 127.0.0.1:8080; ajuste com FUXICO_RS_ADDR
```

Configuração pelas mesmas variáveis do PHP (`FUXICO_PUBLIC_MODE`,
`FUXICO_MAX_UPLOAD_SIZE`, `FUXICO_LANG`, `FUXICO_AUTH_TOKENS`), mais
`FUXICO_RS_ADDR`.

Testes:

```sh
cargo test            # unitários
cargo test --test parity_test   # paridade contra o PHP real (pede php no PATH)
```
