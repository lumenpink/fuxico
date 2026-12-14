# Spec 84 — Autenticação fail-closed nas duas stacks

Ticket: #84. Data: 2026-12-14. Ordem da Lumen: "arruma isso nas duas".

## O defeito

`Config::isAuthorized()` (`server-php/src/Config.php`) devolve `true` para
qualquer ficha apresentada quando `FUXICO_AUTH_TOKENS` está vazio ou não
configurado. Via `App::resolveAuth()`, qualquer token vira **mestre/admin**
nessa condição. O server-rs espelhava o comportamento por paridade
(`list_any`, com comentário registrando a observação no PR #83).

## Semântica conferida no código (antes de corrigir)

- `isAuthorized` é a checagem de **ficha mestre** apenas. Usuárias do banco
  autenticam por `Database::findUserByToken`, caminho independente.
- O **modo público** é outra chave: `Config::$publicMode`
  (`FUXICO_PUBLIC_MODE`). É ele quem abre upload sem ficha
  (`App::handleUpload`) e leitura pública de stats/itens na API
  (`App::handleApi`). `isAuthorized` não participa dessas decisões.
- `isAuthorized` também é usado no cadastro/edição de usuárias para
  recusar ficha que colida com uma mestre (409). Com a lista vazia, hoje
  **toda** ficha escolhida colide (409 sempre); com a correção, nenhuma
  colide — comportamento coerente.

## A correção

Nas duas stacks, a mesma regra:

- Lista de fichas vazia ⇒ nenhuma ficha autentica como mestre
  (fail-closed). Rotas que exigem autenticação respondem 401.
- Lista com fichas ⇒ só as que conferem (comparação estrita, prefixo
  `Bearer ` removido, como hoje).
- Modo público intacto: o que é público por desenho continua público
  pelas regras de `publicMode`, nunca por aceitar ficha qualquer.

## Impacto operacional

Instância sem `FUXICO_AUTH_TOKENS` e sem usuárias cadastradas no banco
fica sem nenhum acesso autenticado até configurar ao menos uma ficha
mestre. É o comportamento pretendido e declarado no laudo do #84.

## Testes

- PHP (Pest, `tests/Unit/ConfigTest.php`): com lista vazia,
  `isAuthorized` é falso para ficha qualquer, `null` e vazio.
- Rust (unitário em `server-rs/src/lib.rs`): a função de aceite de ficha
  cobre lista vazia (rejeita tudo), ficha certa, ficha errada e vazia.
- Paridade (`server-rs/tests/parity_test.rs`): os dois servidores sobem
  com `FUXICO_AUTH_TOKENS=ficha-paridade`; os casos de `/list` passam a
  ser: sem ficha → 401; ficha errada → 401; ficha configurada → `[]`.
  Status, content-type e corpo byte a byte nos dois lados.
