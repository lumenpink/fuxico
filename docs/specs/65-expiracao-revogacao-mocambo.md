# Spec: regra de expiração e revogação Fuxico × Mocambo

- Ticket: [lumen/fuxico#65](https://gambi.2lp.in/lumen/fuxico/issues/65)
- Relacionado: [lumen/mocambo#57](https://gambi.2lp.in/lumen/mocambo/issues/57)
  (lado Mocambo), [lumen/fuxico#64](https://gambi.2lp.in/lumen/fuxico/issues/64)
  (token de validação e stream)
- Status: implementando
- Data: 2026-12-12
- Autoria: Lumen Pink & Blau

## Contexto e Motivação (Natasha)

O item na borda (Fuxico) e o token de share no depósito (Mocambo) têm
expirações próprias. Antes desta regra, o comportamento era emergente
e torto: o Mocambo repassava o `ttl` ao Fuxico mas gravava o share com
`expires_at = NULL` — o token interno nunca expirava — e a falha do
`DELETE` no Fuxico durante a revogação era ignorada em silêncio. Quem
manda quando os dois lados divergem precisa estar escrito.

## A regra

1. **Prevalece a expiração mais cedo.** O Mocambo é a autoridade do
   prazo: calcula `expires_at` (Unix, segundos) a partir do `ttl`,
   grava no share, envia ao Fuxico no registro, e o item da borda
   expira no menor valor entre o `ttl` interpretado localmente e o
   `expires_at` recebido. `ttl` inválido é recusado na origem
   (`400` no Mocambo); `expires_at` já vencido é recusado na borda
   (`422`, nada gravado).
2. **O Mocambo é a fonte da verdade do conteúdo.** Revogar ou expirar
   no Mocambo mata o stream na hora, mesmo que o item continue
   existindo no Fuxico: na leitura, upstream `404`/`410` vira `410`
   na borda, o item órfão é apagado e o corpo de erro nunca é
   entregue como arquivo.
3. **Revogação no Mocambo não depende do Fuxico.** A revogação local
   acontece primeiro; o `DELETE` na borda é best-effort e o resultado
   é declarado na resposta (`fuxico_revoked`). Se a borda não
   confirmar, vale o item 2: o link órfão responde `410` na primeira
   leitura e some.
4. **Revogar ou expirar só no Fuxico mata o endereço público, não o
   token.** Item apagado, expirado ou queimado por cota
   (`oneshot`/`max_downloads`) na borda não revoga o share no
   Mocambo, e nada ressuscita o link sozinho: só um novo registro do
   Mocambo (com token de validação, #64) cria endereço novo.
   Revogação completa, dos dois lados, é sempre pelo Mocambo.
5. **Sem webhook de retorno por enquanto.** O webhook
   Fuxico → Mocambo previsto na spec 48 continua não implementado;
   a regra acima não depende dele. Se um dia existir, ele só acelera
   a limpeza do item 4, sem mudar quem manda.

## Tabela de divergências

| Situação | Link público | Stream | Limpeza |
| --- | --- | --- | --- |
| Expira nos dois (prazo comum) | `404` na borda | `410` no Mocambo | item purgado na leitura |
| Token expira/revoga antes do item | `410` na primeira leitura | `410` | item apagado na leitura |
| Item expira/revoga antes do token | `404` | continua ativo, sem endereço | share fica no Mocambo até expirar/revogar lá |
| Revogação no Mocambo, Fuxico fora do ar | `410` na primeira leitura | `410` | item apagado na leitura; `fuxico_revoked: false` declarado |

## Implementação

- Mocambo (mocambo#57): parse de `ttl` nos mesmos formatos que o
  Fuxico aceita (relativo `10m`/`2h`/`7d`/`1w`, horas numéricas,
  epoch em segundos/milissegundos), `expires_at` gravado, enviado ao
  Fuxico e devolvido na resposta; revogação local primeiro com
  `fuxico_revoked` na resposta.
- Fuxico: `expires_at` do payload entra no cálculo do menor prazo e
  fica registrado em `mocambo_meta.mocambo_expires_at`; comportamento
  de stream do item 2 já veio no #64 e ganha teste com upstream real.

## Critérios de Aceite (DD-TDD)

- Item nasce com o menor prazo entre `ttl` e `expires_at` do Mocambo,
  nos dois sentidos; `expires_at` vencido não registra nada.
- Stream com upstream `410` responde `410` e apaga o item; upstream
  `200` entrega os bytes e mantém o item.
- No Mocambo: `ttl` vira `expires_at` gravado/enviado/devolvido,
  `ttl` inválido é `400` sem chamar o Fuxico, share expirado responde
  `410` no stream, e revogar com o Fuxico falhando mantém a revogação
  local com `fuxico_revoked: false`.
