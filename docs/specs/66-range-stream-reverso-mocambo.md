# Spec: suporte a Range no stream reverso do Mocambo

- Ticket: [lumen/fuxico#66](https://gambi.2lp.in/lumen/fuxico/issues/66)
- Relacionado: [lumen/fuxico#64](https://gambi.2lp.in/lumen/fuxico/issues/64)
  (validação de URL, sem redirect, 410 em upstream morto),
  [lumen/fuxico#65](https://gambi.2lp.in/lumen/fuxico/issues/65)
  (expiração/revogação)
- Status: em implementação
- Data: 2026-12-12
- Autoria: Lumen Pink & Blau

## Contexto e Motivação (Natasha)

`streamRawFileItem` repassava o corpo inteiro do stream interno do
Mocambo (`fpassthru`), sem suporte a `Range`. Vídeo e PDF grande
compartilhados sofrem: sem seek, download interrompido recomeça do
zero.

Verificação no clone do Mocambo em 2026-12-12: o endpoint interno
`GET /api/internal/stream/{token}` (`stream_share_handler` em
`src/api/mod.rs`) **ignora o header `Range`** e sempre responde `200`
com o corpo inteiro e `Content-Length`. O `dav-server` do Mocambo
não participa desse endpoint. Logo, repassar o `Range` ao upstream
não basta hoje: a borda precisa fatiar quando o upstream responde
`200` a um pedido com range válido — e repassar fielmente se um dia
o upstream passar a responder `206`/`416`.

## A regra

1. **Range válido de faixa única** (`bytes=início-fim`,
   `bytes=início-`, `bytes=-sufixo`) é repassado ao upstream no
   header `Range`. Só sintaxe validada é repassada; nada do cliente
   vai cru para o header upstream.
2. **Upstream `206`**: a borda repassa `206`, `Content-Range` e
   `Content-Length` do upstream, com `Accept-Ranges: bytes`.
3. **Upstream `200` com range válido** (comportamento atual do
   Mocambo): a borda fatia o stream — descarta os bytes antes do
   início e entrega só a faixa, com `206`,
   `Content-Range: bytes início-fim/total`, `Content-Length` da
   faixa e `Accept-Ranges: bytes`. O total vem do `Content-Length`
   do upstream, com fallback para o tamanho gravado no item. Fim
   além do total é truncado para `total-1` (RFC 9110), não é erro.
4. **Range inválido ou insatisfazível** (sintaxe quebrada, faixa
   múltipla, início além do total, sufixo zero, início maior que o
   fim): `416` com `Content-Range: bytes */total` e
   `Accept-Ranges: bytes`. O item não é apagado e a view não conta.
   Upstream `416` é repassado como `416`.
5. **Sem `Range`**: `200` com o corpo inteiro, como antes, agora
   também anunciando `Accept-Ranges: bytes`.
6. **Proteções do #64 intactas**: URL fora da base esperada nunca é
   buscada, redirect nunca é seguido, upstream `404`/`410` vira
   `410` na borda e apaga o item órfão — inclusive em pedido com
   `Range`. Corpo de erro nunca é entregue como arquivo.
7. **Contagem**: view (e queima por `oneshot`/`max_downloads`) conta
   no download inteiro (`200`) e na faixa que começa em `0`; faixas
   seguintes de seek não contam como downloads novos.

Limitação declarada: sem total conhecido (upstream sem
`Content-Length` e item sem tamanho), não há como montar
`Content-Range`; nesse caso a borda entrega `200` inteiro. O
Mocambo atual sempre manda `Content-Length`, então é só rede de
segurança. Fatiar na borda lê e descarta os bytes anteriores ao
início — correto, mas sem economia de banda interna até o Mocambo
honrar `Range` no endpoint interno.

## Critérios de Aceite (DD-TDD)

- Upstream HTTP local imitando o Mocambo (ignora `Range`, `200`
  inteiro): range válido responde `206` com a faixa exata,
  `Content-Range`, `Content-Length` da faixa e `Accept-Ranges`, e o
  upstream recebeu o header `Range` repassado.
- Range insatisfazível e range com sintaxe inválida respondem `416`
  com `Content-Range: bytes */total`, sem apagar o item.
- Sem `Range`, continua `200` com o corpo inteiro e
  `Accept-Ranges: bytes`.
- Sufixo (`bytes=-N`) e faixa aberta (`bytes=N-`) funcionam.
