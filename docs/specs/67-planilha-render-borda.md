# Spec: planilha compartilhada com render na borda e download

- Ticket: [lumen/fuxico#67](https://gambi.2lp.in/lumen/fuxico/issues/67)
- Relacionado: [lumen/joaju-planilhas#6](https://gambi.2lp.in/lumen/joaju-planilhas/issues/6)
  (CLI de render), SPEC-002/DISC-003 do ecossistema de arquivos
  Tulipa, [lumen/fuxico#64](https://gambi.2lp.in/lumen/fuxico/issues/64)
  (validação do stream do Mocambo),
  [lumen/fuxico#66](https://gambi.2lp.in/lumen/fuxico/issues/66)
  (Range no stream reverso)
- Status: implementado
- Data: 2026-12-12
- Autoria: Lumen Pink & Blau

## Contexto e Motivação (Natasha)

XLSX compartilhado era só download: no navegador caía na página de
pré-download, como qualquer arquivo. Decisão da Lumen (2026-12-12):
render na borda **e** download, como os Markdown.

## Caminho de renderização escolhido, e por quê

Verificado no código em 2026-12-12: diagramas Joaju são renderizados
por **serviço HTTP** — `MarkdownRenderer::renderJoajuDiagram` faz
`POST {FUXICO_JOAJU_URL}/render` (JSON `code`+`engine`, devolve
SVG/HTML) e o PDF vai por `POST /compile`. Não é CLI nem FFI no PHP.

Esse caminho não serve hoje para planilha: o Joaju
(`lumen/joaju`) ainda não tem engine de planilhas
(`src/engine/` sem `planilhas.rs`) e nenhuma rota recebe XLSX
binário. Inventar rota/serviço novo está fora do escopo.

Alternativa mínima adotada, sem infra nova: binário pequeno na crate
`joaju-planilhas` (0.1.0-dev.3, só no registro local da Gambi;
artefato em release na Gambi) —

```text
joaju-planilhas render [--max-linhas N] [--max-colunas N]
```

lê os bytes do XLSX por stdin e devolve fragmento HTML (abas
visíveis, valores calculados formatados pt-BR agrupados, escape de
todo texto, limites com aviso de truncamento). O Fuxico chama o
binário como processo externo (`proc_open` com argv em array, sem
shell; bytes por stdin, sem arquivo temporário), no mesmo espírito
de "renderização fora do PHP" dos diagramas. Quando o Joaju ganhar
a engine de planilhas, troca-se o processo pelo serviço sem mudar a
página.

Configuração: `FUXICO_PLANILHA_BIN` aponta o binário (padrão:
`joaju-planilhas` no `PATH`); `FUXICO_DISABLE_PLANILHA=1` desliga o
render. **Deploy**: o binário precisa estar instalado na imagem/host
do Fuxico (artefato da release da crate); sem ele, a página degrada
para o pré-download atual — igual ao diagrama que degrada quando o
serviço Joaju não responde. Nada quebra sem o binário.

## A regra

1. **Quem renderiza**: item `file` cuja extensão é `.xlsx` ou cujo
   MIME é o de planilha OOXML
   (`application/vnd.openxmlformats-officedocument.spreadsheetml.sheet`),
   em `GET /<slug>` de navegador (`Accept: text/html`, não terminal,
   sem `?raw`/`?r`/`?download`). Vale para item nativo e para share
   do Mocambo.
2. **Página**: tabela(s) renderizada(s) + botão de download do
   original (`/<slug>/r`, o stream existente — com Range e proteções
   do #64/#66 intactos). Nome do arquivo escapado na página.
3. **Bytes para renderizar**: nativo lê do storage; Mocambo busca no
   `stream_url` com as mesmas proteções do stream reverso (URL só é
   buscada se for exatamente o stream interno esperado, redirect
   nunca é seguido, upstream `404`/`410` vira `410` na borda e apaga
   o item órfão). Teto de 25 MiB para renderizar: acima disso, ou em
   qualquer falha (binário ausente, erro, timeout de 15 s, saída
   grande demais), degrada para a página de pré-download — download
   sempre continua disponível.
4. **Segurança**: planilha é conteúdo de terceiro. O fragmento já vem
   escapado da crate (célula e nome de aba); o PHP não injeta texto
   da planilha fora do fragmento. Nada é executado além do cálculo
   do IronCalc dentro do binário. Limites de exibição da crate:
   500 linhas e 50 colunas por aba, com aviso de truncamento na
   página e download do inteiro.
5. **Contagem**: ver a página renderizada **não** conta view nem
   queima `oneshot`/`max_downloads` (como o pré-download): quem
   conta é o download pelo stream. Queimar na exibição mataria o
   download que a decisão manda manter.
6. **Sem mudança** para curl/terminal, `?raw`, `?download`,
   `/<slug>/r` e demais tipos de arquivo.

## Critérios de Aceite (DD-TDD)

- XLSX nativo em navegador: página com a tabela renderizada
  (valores pt-BR vindos do binário) e link de download; download
  entrega os bytes originais.
- XLSX do Mocambo (upstream local imitando o stream interno):
  renderiza a partir dos bytes do stream; upstream `410` responde
  `410` e apaga o item, sem renderizar corpo de erro.
- Binário ausente/falhando ou `FUXICO_DISABLE_PLANILHA=1`: página de
  pré-download atual, sem erro 5xx.
- Arquivo que não é planilha e pedido raw/terminal: comportamento
  atual intacto.
- Texto de célula com HTML aparece escapado na página (a crate
  escapa; o teste da borda usa binário dublê que devolve fragmento
  escapado e confere que o PHP não o desfaz nem injeta o nome cru).
