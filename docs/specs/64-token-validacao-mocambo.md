# Spec: token de validação do Mocambo em `/api/mocambo/share`

- Ticket: [lumen/fuxico#64](https://gambi.2lp.in/lumen/fuxico/issues/64)
- Relacionado: [lumen/mocambo#55](https://gambi.2lp.in/lumen/mocambo/issues/55)
  (emissão do token no Mocambo), spec 48 (previa o PSK
  `FUXICO_MOCAMBO_SECRET`, nunca implementado)
- Status: implementando
- Data: 2026-12-12
- Autoria: Lumen Pink & Blau

## Contexto e Motivação (Natasha)

A leitura de código de 2026-12-12 (DISC-003 do ecossistema de arquivos
Tulipa) confirmou o risco: `POST /api/mocambo/share` aceitava qualquer
identidade autenticada do Fuxico — inclusive token de membra — e, se
`FUXICO_AUTH_TOKENS` estivesse vazio, qualquer `Bearer` virava admin,
porque `Config::isAuthorized` retorna `true` sem tokens configurados.
A `mocambo_stream_url` gravada era arbitrária e depois buscada pelo
stream reverso, com redirect seguido: o Fuxico, borda pública, virava
proxy aberto/SSRF para quem tivesse qualquer credencial fraca.

Decisão da Lumen: o endpoint usa um **token de validação vindo do
Mocambo**. Quem registra share é o Mocambo, não uma usuária do Fuxico;
a credencial é da integração, não de pessoa.

## Contrato

### Autenticação da integração (fail-closed)

- `POST /api/mocambo/share` e `DELETE /api/mocambo/share/{slug}` exigem
  o cabeçalho `X-Mocambo-Validation-Token` com o segredo compartilhado
  da integração, comparado em tempo constante (`hash_equals`) contra
  `FUXICO_MOCAMBO_SECRET` (env, nunca em código).
- Token de membra, token mestre do Fuxico ou `Bearer` qualquer **não**
  substituem o token de validação.
- Sem `FUXICO_MOCAMBO_SECRET` configurado, os endpoints respondem
  `503` e nada é gravado ou apagado. Sem cabeçalho ou com valor errado,
  `401` e nada é gravado ou apagado.
- O Mocambo envia o cabeçalho a partir de
  `MOCAMBO_FUXICO_VALIDATION_TOKEN`, com fallback de migração para
  `MOCAMBO_FUXICO_API_TOKEN` (mocambo#55). O valor deve ser o mesmo dos
  dois lados; o ideal é um segredo dedicado, fora de
  `FUXICO_AUTH_TOKENS`.

### Validação da `stream_url`

- A base esperada vem de `FUXICO_MOCAMBO_STREAM_BASE_URL` (env), por
  exemplo `http://mocambo:8080`. Sem base configurada, registro de
  share de arquivo é recusado com `503` (fail-closed).
- `mocambo_stream_url` precisa ser exatamente
  `{base}/api/internal/stream/{mocambo_token}`: mesmo esquema, host e
  porta da base, sem userinfo, sem query, sem fragmento, e o token do
  caminho igual ao `mocambo_token` do corpo, no formato
  `moca_tok_<sufixo>` emitido pelo Mocambo. Qualquer divergência:
  `422`, nada gravado — mesmo com token de validação válido.
- Share de arquivo exige `mocambo_token` e `mocambo_stream_url`.
  Share de pasta (`type: folder`, com `files` embutidos) pode não ter
  `stream_url`; se tiver, vale a mesma validação.
- `slug`, quando informado, precisa casar `^[A-Za-z0-9_-]+$`; slug já
  ocupado responde `409` em vez de erro interno.

### Leitura (stream reverso)

- Antes de buscar, a `stream_url` gravada é revalidada contra a base
  configurada. Item legado com URL fora da base não é buscado:
  responde `410` e o item é apagado (não vira proxy de URL velha).
- Redirect do upstream **não** é seguido.
- Upstream `404`/`410` (share revogado ou expirado no Mocambo):
  responde `410`, apaga o item e não entrega o corpo de erro como se
  fosse o arquivo. Outro erro de upstream: `502`, item preservado.
- `DELETE /api/mocambo/share/{slug}` só apaga item com
  `source = 'mocambo'`; slug nativo responde `404` e permanece.

## Migração (Natasha)

Antes de subir esta versão em produção, configurar o mesmo segredo nos
dois lados (`FUXICO_MOCAMBO_SECRET` no Fuxico,
`MOCAMBO_FUXICO_VALIDATION_TOKEN` no Mocambo — ou reaproveitar o valor
atual de `MOCAMBO_FUXICO_API_TOKEN` pelo fallback) e
`FUXICO_MOCAMBO_STREAM_BASE_URL` igual ao `MOCAMBO_INTERNAL_URL` que o
Mocambo usa para montar a `stream_url`. Sem isso, shares novos param
(fail-closed de propósito) e itens legados fora da base respondem
`410` na leitura.

## Alternativas Descartadas (Natasha)

- **Aceitar o token mestre do Fuxico como validação**: descartado.
  Mistura credencial de pessoa/admin com credencial de integração e
  mantém o buraco do `isAuthorized` sem tokens.
- **Validar só o host da `stream_url`**: descartado. Host certo com
  caminho arbitrário ainda é SSRF para outros endpoints internos do
  Mocambo; o caminho precisa ser o do stream daquele token.
- **Descobrir a base esperada a partir do payload**: descartado. Quem
  ataca controla o payload; a base é configuração da borda.

## Critérios de Aceite (DD-TDD)

- Estranho sem cabeçalho, com token de membra/mestre ou com token de
  validação errado não registra share (`401`, banco vazio).
- Sem segredo configurado, `503` e nada gravado.
- Com token válido mas `stream_url` de outro host, outro caminho,
  token divergente, query ou userinfo: `422`, nada gravado.
- Share legítimo (token válido + URL da base) cria item
  `source = 'mocambo'` e o `DELETE` com token válido o remove;
  `DELETE` sem token não remove; `DELETE` em slug nativo não remove.
- Stream de item com URL legada fora da base não busca a URL:
  `410` e item apagado.
- Suíte Pest verde e Pint limpo.
