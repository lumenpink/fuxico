//! Porte do `MarkdownRenderer` do PHP pro server-rs (sub-fatia
//! markdown do #79).
//!
//! O comportamento observável é o do PHP, quirk por quirk:
//! placeholders de código/math/HTML antes de qualquer substituição
//! no inline, splits heurísticos de título de callout, `slugify`
//! com o mapa de acentos + a transliteração do `iconv
//! //TRANSLIT//IGNORE` do build do PHP e diagramas Joaju via HTTP
//! com degradação pro bloco de código. A página do `render` sai
//! do molde verbatim capturado da saída do PHP
//! (`assets/pagina_markdown.html`, com sentinelas), como a página
//! de planilha do #79.
//!
//! Desenho do porte: onde o PHP usa PCRE com lookbehind/lookahead
//! (o `renderInline` inteiro, o math inline, os itálicos com
//! proteção intra-palavra, os splits de título de callout), a
//! crate `regex` não alcança — cada padrão virou um **scanner
//! manual** equivalente, documentado no ponto. Nenhuma engine de
//! regex nova entra no server-rs por esta fatia.
//!
//! Quem consome o renderer são os fluxos doc/gist do #79, que
//! seguem pendentes no ticket: aqui o módulo é a entrega, no
//! mesmo molde do ponto tipado do #80.

use std::time::Duration;

use crate::render::escapar_html;

/// As opções do `MarkdownRenderer` do PHP (`title`, `slug`,
/// `original_name`, `default_theme`, `created_at`, `joaju_url`,
/// `joaju_timeout`, `disable_diagrams`). Campo ausente = chave
/// ausente no array do PHP.
#[derive(Debug, Clone, Default)]
pub struct OpcoesMarkdown {
    pub titulo: Option<String>,
    pub slug: Option<String>,
    pub nome_original: Option<String>,
    pub tema_padrao: Option<String>,
    pub criado_em: Option<i64>,
    pub url_joaju: Option<String>,
    pub timeout_joaju: Option<u64>,
    pub desabilitar_diagramas: bool,
}

/// O retorno do `parse` do PHP: o HTML do corpo e a meta do
/// frontmatter (pares chave/valor na ordem de inserção, como o
/// array associativo do PHP).
#[derive(Debug, Clone, PartialEq)]
pub struct AnaliseMarkdown {
    pub html: String,
    pub meta: Vec<(String, String)>,
}

/// O `trim()` do PHP: apara espaço, `\t`, `\n`, `\r`, `\0` e
/// `\x0B` das pontas (sem `\f`, com `\0` — diferente do `\s`).
fn aparar(texto: &str) -> &str {
    texto.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\0' | '\u{b}'))
}

/// A classe `\s` do PCRE (modo byte, sem UCP): espaço, `\t`, `\n`,
/// `\r`, `\x0B` e `\x0C`.
fn eh_espaco_pcre(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// A classe `\s` do PCRE sobre `char` (padrões com `/u`).
fn eh_espaco_pcre_char(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// A classe `\w` do PCRE (modo byte): `[A-Za-z0-9_]`.
fn eh_palavra(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// O `htmlspecialchars(..., ENT_NOQUOTES, 'UTF-8')` do PHP: só
/// `&`, `<` e `>` escapam.
fn escapar_sem_aspas(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// O `strtr` do PHP com array: varredura única, chave mais longa
/// primeiro em cada posição, sem revarrer o que já substituiu.
fn substituir_tudo(texto: &str, mapa: &[(String, String)]) -> String {
    let mut pares: Vec<&(String, String)> = mapa.iter().collect();
    pares.sort_by_key(|(chave, _)| std::cmp::Reverse(chave.len()));
    let bytes = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < bytes.len() {
        let mut trocou = false;
        for (chave, valor) in &pares {
            if bytes[i..].starts_with(chave.as_bytes()) {
                out.extend_from_slice(valor.as_bytes());
                i += chave.len();
                trocou = true;
                break;
            }
        }
        if !trocou {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("strtr preserva UTF-8 válido")
}

/// Procura `agulha` em `palheiro` a partir de `inicio` (posição em
/// bytes).
fn achar(palheiro: &[u8], inicio: usize, agulha: &[u8]) -> Option<usize> {
    if inicio > palheiro.len() || agulha.is_empty() || palheiro.len() < agulha.len() {
        return None;
    }
    palheiro[inicio..]
        .windows(agulha.len())
        .position(|janela| janela == agulha)
        .map(|rel| inicio + rel)
}

/// O `preg_replace_callback` preguiçoso com delimitadores: casa
/// `abre` … `fecha` com o conteúdo mínimo, da esquerda pra
/// direita, como os padrões `/```[\s\S]*?```/` e `/%%.*?%%/s` do
/// `parse`. Sem fechamento, o delimitador de abertura fica
/// literal e a varredura anda um byte — a semântica do PCRE.
fn substituir_preguicoso(
    texto: &str,
    abre: &str,
    fecha: &str,
    mut f: impl FnMut(&str) -> String,
) -> String {
    let bytes = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(abre.as_bytes()) {
            let busca = i + abre.len();
            if let Some(fim_rel) = achar(bytes, busca, fecha.as_bytes()) {
                let fim = fim_rel + fecha.len();
                let trecho = &texto[i..fim];
                out.extend_from_slice(f(trecho).as_bytes());
                i = fim;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// O `basename` do PHP no Linux: apara as barras finais e fica
/// com o trecho depois da última `/`.
fn nome_base(caminho: &str) -> &str {
    let sem_barras = caminho.trim_end_matches('/');
    match sem_barras.rfind('/') {
        Some(pos) => &sem_barras[pos + 1..],
        None => sem_barras,
    }
}

/// Insere ou substitui no lugar, como o array associativo do PHP
/// (a chave repetida mantém a posição da primeira inserção).
fn mapa_definir(mapa: &mut Vec<(String, String)>, chave: String, valor: String) {
    if let Some(par) = mapa.iter_mut().find(|(k, _)| *k == chave) {
        par.1 = valor;
    } else {
        mapa.push((chave, valor));
    }
}

fn mapa_obter<'a>(mapa: &'a [(String, String)], chave: &str) -> Option<&'a str> {
    mapa.iter()
        .find(|(k, _)| k == chave)
        .map(|(_, v)| v.as_str())
}

// ─── renderInline ────────────────────────────────────────────────
//
// Cada passo é uma passada completa sobre o texto, na ordem do
// PHP: o que um passo gera, o seguinte enxerga. Os placeholders
// (`\x1B` + nome + contador + `X` + `\x1B`) são os mesmos do PHP
// e voltam por `strtr` ao fim, na ordem HTML, código, math.

/// Passo 0 do PHP: protege o código inline (`` `...` ``) dos
/// asteriscos e underscores. O padrão é /`([^`]+)`/: conteúdo de
/// 1+ caracteres sem crase — scanner de crase em crase.
fn passo_codigo(texto: &str, guardados: &mut Vec<(String, String)>) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'`' {
            if let Some(fim) = achar(b, i + 1, b"`") {
                if fim > i + 1 {
                    let chave = format!("\u{1b}CODE{}X\u{1b}", guardados.len());
                    let valor = format!("<code>{}</code>", escapar_html(&texto[i + 1..fim]));
                    guardados.push((chave.clone(), valor));
                    out.extend_from_slice(chave.as_bytes());
                    i = fim + 1;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("crases ASCII preservam UTF-8")
}

/// Passo 0.1 do PHP: protege o math inline (`$...$`). O padrão é
/// /(?<!\\\\)\$(?!\$)(.*?)(?<!\\\\)\$/s — os dois lookarounds
/// viram checagens do byte vizinho: a abertura não pode ser
/// precedida de `\` nem seguida de `$`; o fechamento é o primeiro
/// `$` não precedido de `\`.
fn passo_math(texto: &str, guardados: &mut Vec<(String, String)>) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        let abre =
            b[i] == b'$' && (i == 0 || b[i - 1] != b'\\') && (i + 1 >= b.len() || b[i + 1] != b'$');
        if abre {
            let mut j = i + 1;
            let mut fechou = None;
            while j < b.len() {
                if b[j] == b'$' && b[j - 1] != b'\\' {
                    fechou = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(fim) = fechou {
                let chave = format!("\u{1b}MATH{}X\u{1b}", guardados.len());
                let valor = format!("${}$", escapar_sem_aspas(&texto[i + 1..fim]));
                guardados.push((chave.clone(), valor));
                out.extend_from_slice(chave.as_bytes());
                i = fim + 1;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("cifrões ASCII preservam UTF-8")
}

/// Passo 1 do PHP: imagens wikilink `![[nome|alt]]`.
fn passo_wiki_imagem(texto: &str, prefixo: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"![[") {
            if let Some(fim) = achar(b, i + 3, b"]]") {
                let conteudo = &texto[i + 3..fim];
                let mut partes = conteudo.split('|');
                let src = aparar(partes.next().unwrap_or(""));
                let alt = match partes.next() {
                    Some(a) => aparar(a).to_string(),
                    None => nome_base(src).to_string(),
                };
                let limpo = format!("{prefixo}{}", nome_base(src));
                out.extend_from_slice(
                    format!(
                        "<img src=\"{}\" alt=\"{}\" loading=\"lazy\">",
                        escapar_html(&limpo),
                        escapar_html(&alt)
                    )
                    .as_bytes(),
                );
                i = fim + 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// O coração dos padrões `[(.*?)\]\((.*?)\)` do PHP (imagem e
/// link): dado o início do conteúdo, devolve `(fim, rotulo,
/// destino)` — o primeiro `](` cujo `)` existe depois, com o
/// destino até o primeiro `)`. É o backtracking do PCRE escrito
/// à mão.
fn achar_rotulo_destino(texto: &str, inicio_conteudo: usize) -> Option<(usize, &str, &str)> {
    let b = texto.as_bytes();
    let mut k = inicio_conteudo;
    while k + 1 < b.len() {
        if b[k] == b']' && b[k + 1] == b'(' {
            if let Some(fecha) = achar(b, k + 2, b")") {
                return Some((fecha + 1, &texto[inicio_conteudo..k], &texto[k + 2..fecha]));
            }
        }
        k += 1;
    }
    None
}

/// Passo 2 do PHP: imagens padrão `![alt](url)`, com o prefixo de
/// assets pras URLs relativas (só o nome base conta).
fn passo_imagem(texto: &str, prefixo: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"![") {
            if let Some((fim, alt, destino)) = achar_rotulo_destino(texto, i + 2) {
                let bruto = aparar(destino);
                let src = if bruto.starts_with("http://")
                    || bruto.starts_with("https://")
                    || bruto.starts_with("data:")
                    || bruto.starts_with('/')
                {
                    bruto.to_string()
                } else {
                    format!("{prefixo}{}", nome_base(bruto))
                };
                out.extend_from_slice(
                    format!(
                        "<img src=\"{}\" alt=\"{}\" loading=\"lazy\">",
                        escapar_html(&src),
                        escapar_html(alt)
                    )
                    .as_bytes(),
                );
                i = fim;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 3 do PHP: wikilinks `[[alvo|rótulo]]`.
fn passo_wikilink(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"[[") {
            if let Some(fim) = achar(b, i + 2, b"]]") {
                let conteudo = &texto[i + 2..fim];
                let mut partes = conteudo.split('|');
                let alvo = aparar(partes.next().unwrap_or(""));
                let rotulo = match partes.next() {
                    Some(r) => aparar(r).to_string(),
                    None => alvo.to_string(),
                };
                out.extend_from_slice(
                    format!(
                        "<a href=\"{}\">{}</a>",
                        escapar_html(alvo),
                        escapar_html(&rotulo)
                    )
                    .as_bytes(),
                );
                i = fim + 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 4 do PHP: links padrão `[texto](url)`.
fn passo_link(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'[' {
            if let Some((fim, rotulo, destino)) = achar_rotulo_destino(texto, i + 1) {
                out.extend_from_slice(
                    format!(
                        "<a href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">{}</a>",
                        escapar_html(aparar(destino)),
                        escapar_html(rotulo)
                    )
                    .as_bytes(),
                );
                i = fim;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 5 do PHP: referências de footnote `[^id]`.
fn passo_nota_ref(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"[^") {
            if let Some(fim) = achar(b, i + 2, b"]") {
                if fim > i + 2 {
                    let id = escapar_html(aparar(&texto[i + 2..fim]));
                    out.extend_from_slice(
                        format!(
                            "<sup class=\"footnote-ref\"><a href=\"#fn-{id}\" id=\"fnref-{id}\">[{id}]</a></sup>"
                        )
                        .as_bytes(),
                    );
                    i = fim + 1;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 6 do PHP: marca de realce Obsidian `==texto==`.
fn passo_marca(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"==") {
            if let Some(fim) = achar(b, i + 2, b"==") {
                out.extend_from_slice(
                    format!("<mark>{}</mark>", escapar_html(&texto[i + 2..fim])).as_bytes(),
                );
                i = fim + 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo protetor do PHP: esconde as tags HTML geradas (e as
/// cruas) dos padrões de asterisco/underscore. O padrão é
/// /<[^>]+>/s: `<`, 1+ caracteres sem `>`, `>`.
fn passo_proteger_html(texto: &str, guardados: &mut Vec<(String, String)>) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            if let Some(fim) = achar(b, i + 1, b">") {
                if fim > i + 1 {
                    let chave = format!("\u{1b}HTML{}X\u{1b}", guardados.len());
                    guardados.push((chave.clone(), texto[i..=fim].to_string()));
                    out.extend_from_slice(chave.as_bytes());
                    i = fim + 1;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 7 do PHP: negrito `**texto**` ou `__texto__`, com o
/// fechamento sendo a próxima ocorrência do mesmo delimitador
/// (o `\1` do padrão /(\*\*|__)(.*?)\1/).
fn passo_negrito(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        let delim = if b[i..].starts_with(b"**") {
            Some(&b"**"[..])
        } else if b[i..].starts_with(b"__") {
            Some(&b"__"[..])
        } else {
            None
        };
        if let Some(delim) = delim {
            if let Some(fim) = achar(b, i + 2, delim) {
                out.extend_from_slice(b"<strong>");
                out.extend_from_slice(&b[i + 2..fim]);
                out.extend_from_slice(b"</strong>");
                i = fim + 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passos 8 do PHP: itálico `*texto*` e `_texto_`, com a proteção
/// intra-palavra dos lookarounds /(?<!\w)\*([^\*\s]+.*?)\*(?!\w)/
/// (e o gêmeo de `_`). Scanner: a abertura exige byte anterior
/// fora de `\w`; o conteúdo começa com 1+ caracteres fora do
/// delimitador e de `\s`; o fechamento é o primeiro delimitador
/// cujo byte seguinte está fora de `\w`.
fn passo_italico(texto: &str, delim: u8) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        let abre = b[i] == delim && (i == 0 || !eh_palavra(b[i - 1]));
        if abre {
            let j = i + 1;
            if j < b.len() && b[j] != delim && !eh_espaco_pcre(b[j]) {
                let mut m = j + 1;
                let mut fechou = None;
                while m < b.len() {
                    if b[m] == delim && (m + 1 >= b.len() || !eh_palavra(b[m + 1])) {
                        fechou = Some(m);
                        break;
                    }
                    m += 1;
                }
                if let Some(fim) = fechou {
                    out.extend_from_slice(b"<em>");
                    out.extend_from_slice(&b[j..fim]);
                    out.extend_from_slice(b"</em>");
                    i = fim + 1;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// Passo 9 do PHP: riscado `~~texto~~`.
fn passo_riscado(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"~~") {
            if let Some(fim) = achar(b, i + 2, b"~~") {
                out.extend_from_slice(b"<del>");
                out.extend_from_slice(&b[i + 2..fim]);
                out.extend_from_slice(b"</del>");
                i = fim + 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("delimitadores ASCII preservam UTF-8")
}

/// O `MarkdownRenderer::renderInline` do PHP, passo a passo.
pub fn renderizar_inline(texto: &str, opcoes: &OpcoesMarkdown) -> String {
    let slug = aparar(opcoes.slug.as_deref().unwrap_or(""));
    let prefixo = if slug.is_empty() {
        "assets/".to_string()
    } else {
        format!("/{slug}/assets/")
    };

    let mut codigos: Vec<(String, String)> = Vec::new();
    let texto = passo_codigo(texto, &mut codigos);
    let mut matematicas: Vec<(String, String)> = Vec::new();
    let texto = passo_math(&texto, &mut matematicas);
    let texto = passo_wiki_imagem(&texto, &prefixo);
    let texto = passo_imagem(&texto, &prefixo);
    let texto = passo_wikilink(&texto);
    let texto = passo_link(&texto);
    let texto = passo_nota_ref(&texto);
    let texto = passo_marca(&texto);
    let mut htmls: Vec<(String, String)> = Vec::new();
    let texto = passo_proteger_html(&texto, &mut htmls);
    let texto = passo_negrito(&texto);
    let texto = passo_italico(&texto, b'*');
    let texto = passo_italico(&texto, b'_');
    let texto = passo_riscado(&texto);
    let texto = substituir_tudo(&texto, &htmls);
    let texto = substituir_tudo(&texto, &codigos);
    substituir_tudo(&texto, &matematicas)
}

// ─── parse ───────────────────────────────────────────────────────

/// O `parseSimpleYaml` do PHP: pares `chave: valor` linha a
/// linha, chave em minúsculas, valor aparado e sem aspas das
/// pontas, comentários `#` e linhas vazias fora.
fn analisar_yaml_simples(yaml: &str) -> Vec<(String, String)> {
    let mut meta: Vec<(String, String)> = Vec::new();
    for linha in yaml.split('\n') {
        let linha = aparar(linha);
        if linha.is_empty() || linha.starts_with('#') {
            continue;
        }
        if let Some(pos) = linha.find(':') {
            let chave = aparar(&linha[..pos]).to_ascii_lowercase();
            let valor = aparar(&linha[pos + 1..])
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string();
            mapa_definir(&mut meta, chave, valor);
        }
    }
    meta
}

/// O motor de diagrama de uma linguagem de cerca, com o rótulo
/// da figura — a tabela `$diagramEngines` do `parse` do PHP.
fn motor_diagrama(lang: &str) -> Option<(&'static str, &'static str)> {
    Some(match lang {
        "pedtools" => ("pedtools", "HEREDOGRAMA (PEDTOOLS)"),
        "kinship2" => ("kinship2", "HEREDOGRAMA (KINSHIP2)"),
        "openchemlib" => ("openchemlib", "QUÍMICA (OPENCHEMLIB)"),
        "openbabel" => ("openbabel", "QUÍMICA (OPENBABEL)"),
        "table" => ("table", "TABELA ACADÊMICA"),
        "d2" => ("d2", "DIAGRAMA D2"),
        "plantuml" => ("plantuml", "PLANTUML"),
        "graphviz" => ("graphviz", "GRAPHVIZ"),
        "mermaid" => ("mermaid", "MERMAID"),
        _ => return None,
    })
}

/// A cerca de código de uma linha: /^```(\w*)/ — devolve a
/// linguagem crua (só caracteres de palavra depois das crases).
fn linguagem_da_cerca(linha: &str) -> Option<String> {
    let b = linha.as_bytes();
    if !b.starts_with(b"```") {
        return None;
    }
    let mut pos = 3;
    while pos < b.len() && eh_palavra(b[pos]) {
        pos += 1;
    }
    Some(linha[3..pos].to_string())
}

/// O cabeçalho de callout Obsidian:
/// /^>\s*\[!(\w+)\]([+-]?)(?:[ \t]*(.*))?$/ — devolve (tipo em
/// minúsculas, sinal de colapso, resto da linha sem o espaço).
fn cabecalho_callout(linha: &str) -> Option<(String, String, String)> {
    let b = linha.as_bytes();
    if b.first() != Some(&b'>') {
        return None;
    }
    let mut pos = 1;
    while pos < b.len() && eh_espaco_pcre(b[pos]) {
        pos += 1;
    }
    if !b[pos..].starts_with(b"[!") {
        return None;
    }
    pos += 2;
    let inicio = pos;
    while pos < b.len() && eh_palavra(b[pos]) {
        pos += 1;
    }
    if pos == inicio || b.get(pos) != Some(&b']') {
        return None;
    }
    let tipo = linha[inicio..pos].to_ascii_lowercase();
    pos += 1;
    let mut sinal = "";
    if pos < b.len() && (b[pos] == b'+' || b[pos] == b'-') {
        sinal = &linha[pos..pos + 1];
        pos += 1;
    }
    while pos < b.len() && (b[pos] == b' ' || b[pos] == b'\t') {
        pos += 1;
    }
    Some((tipo, sinal.to_string(), linha[pos..].to_string()))
}

/// Tira o `>` e um espaço opcional do começo da linha citada
/// (o /^>\s?/ do PHP).
fn tirar_maior(linha: &str) -> &str {
    let b = linha.as_bytes();
    let mut pos = 1;
    if pos < b.len() && eh_espaco_pcre(b[pos]) {
        pos += 1;
    }
    &linha[pos..]
}

/// Split de título de callout por delimitador (`?` ou `:`):
/// /^(.*?\?)\s+(.+)$/us — o menor prefixo terminado no
/// delimitador, seguido de espaço e de corpo com 1+ caracteres
/// (o `\s+` guloso devolve espaço pro corpo quando precisa).
fn dividir_por_delimitador(texto: &str, delim: char) -> Option<(String, String)> {
    let chars: Vec<char> = texto.chars().collect();
    for p in 0..chars.len() {
        if chars[p] != delim {
            continue;
        }
        let resto = &chars[p + 1..];
        if resto.is_empty() || !eh_espaco_pcre_char(resto[0]) {
            continue;
        }
        let mut corrida = 0;
        while corrida < resto.len() && eh_espaco_pcre_char(resto[corrida]) {
            corrida += 1;
        }
        let consumo = corrida.min(resto.len() - 1);
        if consumo >= 1 {
            return Some((
                chars[..=p].iter().collect(),
                resto[consumo..].iter().collect(),
            ));
        }
    }
    None
}

/// Split de título de callout pelo negrito:
/// /^(.*?)\s+(\*\*.*)$/us — o menor prefixo depois do qual, após
/// o espaço, vem um `**`.
fn dividir_por_negrito(texto: &str) -> Option<(String, String)> {
    let chars: Vec<char> = texto.chars().collect();
    for i in 0..chars.len() {
        if !eh_espaco_pcre_char(chars[i]) {
            continue;
        }
        let mut j = i;
        while j < chars.len() && eh_espaco_pcre_char(chars[j]) {
            j += 1;
        }
        if chars[j..].starts_with(&['*', '*']) {
            return Some((chars[..i].iter().collect(), chars[j..].iter().collect()));
        }
    }
    None
}

/// Split de título de callout pela palavra-chave acadêmica:
/// /^([A-ZÀ-Ú].{5,55}?)\s+((?:Em|No|Na|...)\s+.*)$/us — prefixo
/// preguiçoso de 6–56 caracteres começando em maiúscula, depois
/// espaço e uma das palavras de abertura, na ordem da
/// alternância do PCRE.
fn dividir_por_palavra_chave(texto: &str) -> Option<(String, String)> {
    const PALAVRAS: [&str; 17] = [
        "Em",
        "No",
        "Na",
        "Nos",
        "Nas",
        "Restringiu-se",
        "Adotou-se",
        "Observou-se",
        "Trata-se",
        "Para",
        "Com",
        "Este",
        "Esta",
        "Esse",
        "Essa",
        "Conforme",
        "Segundo",
    ];
    let chars: Vec<char> = texto.chars().collect();
    let primeira = *chars.first()?;
    if !(primeira.is_ascii_uppercase() || ('\u{c0}'..='\u{da}').contains(&primeira)) {
        return None;
    }
    for comp in 6..=56usize {
        if comp >= chars.len() {
            break;
        }
        if !eh_espaco_pcre_char(chars[comp]) {
            continue;
        }
        let mut j = comp;
        while j < chars.len() && eh_espaco_pcre_char(chars[j]) {
            j += 1;
        }
        for palavra in PALAVRAS {
            let pc: Vec<char> = palavra.chars().collect();
            if chars[j..].starts_with(&pc) {
                let depois = j + pc.len();
                if depois < chars.len() && eh_espaco_pcre_char(chars[depois]) {
                    return Some((chars[..comp].iter().collect(), chars[j..].iter().collect()));
                }
            }
        }
    }
    None
}

/// Título de seção: /^(#{1,6})\s+(.*)$/ com o `trim` do PHP
/// sobre o texto — devolve (nível, texto aparado).
fn titulo_de_secao(linha: &str) -> Option<(usize, String)> {
    let b = linha.as_bytes();
    let mut nivel = 0;
    while nivel < b.len() && b[nivel] == b'#' {
        nivel += 1;
    }
    if nivel == 0 || nivel > 6 {
        return None;
    }
    if nivel >= b.len() || !eh_espaco_pcre(b[nivel]) {
        return None;
    }
    let mut pos = nivel;
    while pos < b.len() && eh_espaco_pcre(b[pos]) {
        pos += 1;
    }
    Some((nivel, aparar(&linha[pos..]).to_string()))
}

/// A linha é régua horizontal? /^(\-{3,}|\*{3,}|_{3,})$/ sobre a
/// linha aparada.
fn eh_regua(linha: &str) -> bool {
    let t = aparar(linha);
    t.len() >= 3
        && (t.bytes().all(|b| b == b'-')
            || t.bytes().all(|b| b == b'*')
            || t.bytes().all(|b| b == b'_'))
}

/// Item de lista: /^(\s*)[*+-]\s+(.*)$/ ou /^(\s*)\d+\.\s+(.*)$/
/// — devolve (ordenada?, conteúdo).
fn item_de_lista(linha: &str) -> Option<(bool, String)> {
    let b = linha.as_bytes();
    let mut pos = 0;
    while pos < b.len() && eh_espaco_pcre(b[pos]) {
        pos += 1;
    }
    if pos < b.len() && matches!(b[pos], b'*' | b'+' | b'-') {
        let mut p2 = pos + 1;
        if p2 < b.len() && eh_espaco_pcre(b[p2]) {
            while p2 < b.len() && eh_espaco_pcre(b[p2]) {
                p2 += 1;
            }
            return Some((false, linha[p2..].to_string()));
        }
    }
    let mut p3 = pos;
    while p3 < b.len() && b[p3].is_ascii_digit() {
        p3 += 1;
    }
    if p3 > pos && p3 < b.len() && b[p3] == b'.' {
        let mut p4 = p3 + 1;
        if p4 < b.len() && eh_espaco_pcre(b[p4]) {
            while p4 < b.len() && eh_espaco_pcre(b[p4]) {
                p4 += 1;
            }
            return Some((true, linha[p4..].to_string()));
        }
    }
    None
}

/// Item de tarefa sobre o conteúdo da lista:
/// /^\[([ xX])\]\s+(.*)$/ — devolve (marcada?, texto).
fn item_de_tarefa(conteudo: &str) -> Option<(bool, String)> {
    let b = conteudo.as_bytes();
    if b.len() >= 3 && b[0] == b'[' && matches!(b[1], b' ' | b'x' | b'X') && b[2] == b']' {
        let mut pos = 3;
        if pos < b.len() && eh_espaco_pcre(b[pos]) {
            while pos < b.len() && eh_espaco_pcre(b[pos]) {
                pos += 1;
            }
            return Some((b[1] == b'x' || b[1] == b'X', conteudo[pos..].to_string()));
        }
    }
    None
}

/// A linha indentada do bloco de código (4 espaços ou 1 tab):
/// /^(?: {4}|\t)(.*)$/ — devolve o conteúdo sem o primeiro
/// nível de indentação.
fn conteudo_indentado(linha: &str) -> Option<&str> {
    if let Some(resto) = linha.strip_prefix("    ") {
        return Some(resto);
    }
    linha.strip_prefix('\t')
}

fn comeca_indentada(linha: &str) -> bool {
    linha.starts_with("    ") || linha.starts_with('\t')
}

/// A linha “parece diagrama” do bloco indentado:
/// /(-->|->|--+|\x5c|\/|\||\[.*?\])/ — qualquer uma das marcas,
/// ou um `[` com um `]` depois.
fn parece_diagrama(texto: &str) -> bool {
    if texto.contains("-->")
        || texto.contains("->")
        || texto.contains("--")
        || texto.contains('\\')
        || texto.contains('/')
        || texto.contains('|')
    {
        return true;
    }
    let b = texto.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'[' {
            return b[i + 1..].contains(&b']');
        }
    }
    false
}

/// A versão sem colchetes, aplicada ao código **já escapado**
/// pelo PHP: /(-->|->|--+|\x5c|\/|\|)/.
fn parece_diagrama_ascii(texto_escapado: &str) -> bool {
    texto_escapado.contains("-->")
        || texto_escapado.contains("->")
        || texto_escapado.contains("--")
        || texto_escapado.contains('\\')
        || texto_escapado.contains('/')
        || texto_escapado.contains('|')
}

/// O prefixo que interrompe parágrafo e continua footnote:
/// /^(#{1,6}\s|>\s|```|\-{3,}|\*{3,}|\||[*+-]\s|\d+\.\s|\$\$|\[\^)/
/// — com ` {4}` e `\t` a mais na versão do parágrafo.
fn prefixo_de_bloco(linha: &str, com_indentado: bool) -> bool {
    let b = linha.as_bytes();
    // #{1,6}\s
    let mut cercas = 0;
    while cercas < b.len() && b[cercas] == b'#' {
        cercas += 1;
    }
    if (1..=6).contains(&cercas) && cercas < b.len() && eh_espaco_pcre(b[cercas]) {
        return true;
    }
    // >\s
    if b.len() >= 2 && b[0] == b'>' && eh_espaco_pcre(b[1]) {
        return true;
    }
    // ```
    if linha.starts_with("```") {
        return true;
    }
    // -{3,} e *{3,}
    if linha.starts_with("---") || linha.starts_with("***") {
        return true;
    }
    // \|
    if b.first() == Some(&b'|') {
        return true;
    }
    // [*+-]\s
    if b.len() >= 2 && matches!(b[0], b'*' | b'+' | b'-') && eh_espaco_pcre(b[1]) {
        return true;
    }
    // \d+\.\s
    let mut d = 0;
    while d < b.len() && b[d].is_ascii_digit() {
        d += 1;
    }
    if d >= 1 && d + 1 < b.len() && b[d] == b'.' && eh_espaco_pcre(b[d + 1]) {
        return true;
    }
    // \$\$
    if linha.starts_with("$$") {
        return true;
    }
    // \[\^
    if linha.starts_with("[^") {
        return true;
    }
    //  {4} e \t (só no parágrafo)
    if com_indentado && comeca_indentada(linha) {
        return true;
    }
    false
}

/// Definição de footnote: /^\[\^([^\]]+)\]:\s*(.*)$/ — devolve
/// (chave aparada, primeira linha do corpo).
fn definicao_footnote(linha: &str) -> Option<(String, String)> {
    if !linha.starts_with("[^") {
        return None;
    }
    let b = linha.as_bytes();
    let fecha = (2..b.len()).find(|&i| b[i] == b']')?;
    if fecha == 2 || b.get(fecha + 1) != Some(&b':') {
        return None;
    }
    let chave = aparar(&linha[2..fecha]).to_string();
    let mut pos = fecha + 2;
    while pos < b.len() && eh_espaco_pcre(b[pos]) {
        pos += 1;
    }
    Some((chave, linha[pos..].to_string()))
}

/// O `renderTable` do PHP: a segunda linha dá os alinhamentos;
/// com menos de 2 linhas, devolve vazio.
fn renderizar_tabela(linhas: &[String], opcoes: &OpcoesMarkdown) -> String {
    if linhas.len() < 2 {
        return String::new();
    }
    let celulas = |linha: &str| -> Vec<String> {
        linha
            .trim_matches('|')
            .split('|')
            .map(aparar)
            .map(str::to_string)
            .collect()
    };
    let cabecalhos = celulas(&linhas[0]);
    let alinhamentos: Vec<&str> = celulas(&linhas[1])
        .iter()
        .map(|a| {
            if a.starts_with(':') && a.ends_with(':') {
                "center"
            } else if a.ends_with(':') {
                "right"
            } else {
                "left"
            }
        })
        .collect();
    let estilo = |idx: usize| -> String {
        match alinhamentos.get(idx) {
            Some(a) => format!(" style=\"text-align:{a};\""),
            None => String::new(),
        }
    };
    let mut html = String::from("<div class=\"table-wrapper\"><table><thead><tr>");
    for (idx, h) in cabecalhos.iter().enumerate() {
        html.push_str(&format!(
            "<th{}>{}</th>",
            estilo(idx),
            renderizar_inline(h, opcoes)
        ));
    }
    html.push_str("</tr></thead><tbody>");
    for linha in &linhas[2..] {
        html.push_str("<tr>");
        for (idx, c) in celulas(linha).iter().enumerate() {
            html.push_str(&format!(
                "<td{}>{}</td>",
                estilo(idx),
                renderizar_inline(c, opcoes)
            ));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table></div>");
    html
}

/// O `MarkdownRenderer::parse` do PHP: HTML do corpo + meta do
/// frontmatter.
pub fn analisar(markdown: &str, opcoes: &OpcoesMarkdown) -> AnaliseMarkdown {
    let mut meta: Vec<(String, String)> = Vec::new();
    let markdown = markdown.replace("\r\n", "\n").replace('\r', "\n");

    // 0. Comentários Obsidian (%% ... %%) com os blocos de
    // código cercados protegidos antes — e restaurados depois.
    let mut protegidos: Vec<(String, String)> = Vec::new();
    let markdown = substituir_preguicoso(&markdown, "```", "```", |trecho| {
        let chave = format!("___FUXICO_CB_{}___", protegidos.len());
        protegidos.push((chave.clone(), trecho.to_string()));
        chave
    });
    let markdown = substituir_preguicoso(&markdown, "%%", "%%", |_| String::new());
    let markdown = if protegidos.is_empty() {
        markdown
    } else {
        substituir_tudo(&markdown, &protegidos)
    };

    let mut footnotes: Vec<(String, String)> = Vec::new();

    // 1. Frontmatter YAML.
    let mut resto = markdown.as_str();
    if resto.starts_with("---\n") {
        if let Some(fim) = achar(resto.as_bytes(), 4, b"\n---\n") {
            let yaml = &resto[4..fim];
            meta = analisar_yaml_simples(yaml);
            resto = &resto[fim + 5..];
        }
    }

    let linhas: Vec<&str> = resto.split('\n').collect();
    let total = linhas.len();
    let mut saidas: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut em_lista = false;
    let mut tipo_lista = "ul";

    while i < total {
        let linha = linhas[i];

        // 2. Bloco de código cercado e diagramas Joaju.
        if let Some(lang_bruta) = linguagem_da_cerca(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            // O `$matches[1] ?: 'text'` do PHP: cerca sem
            // linguagem é `text`.
            let lang_min = if lang_bruta.is_empty() {
                "text".to_string()
            } else {
                lang_bruta.to_ascii_lowercase()
            };
            let lang = escapar_html(&lang_min);
            let mut codigo_linhas: Vec<&str> = Vec::new();
            i += 1;
            while i < total && !linhas[i].starts_with("```") {
                codigo_linhas.push(linhas[i]);
                i += 1;
            }
            let codigo = codigo_linhas.join("\n");
            let codigo_esc = escapar_html(&codigo);
            let svg = motor_diagrama(&lang_min)
                .and_then(|(motor, _)| renderizar_diagrama_joaju(&codigo, motor, opcoes));
            if let (Some(svg), Some((motor, rotulo))) = (&svg, motor_diagrama(&lang_min)) {
                let rotulo_esc = escapar_html(rotulo);
                saidas.push(format!(
                    "<figure class=\"diagram-figure diagram-{motor}\" data-engine=\"{motor}\"><div class=\"diagram-header\"><span class=\"diagram-badge\">⚡ {rotulo_esc}</span><div class=\"diagram-actions\"><button type=\"button\" class=\"btn-diagram-action\" onclick=\"toggleDiagramSource(this)\">Código</button><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div></div><div class=\"diagram-viewport\">{svg}</div><div class=\"diagram-source\" style=\"display:none;\"><pre><code class=\"language-{lang}\">{codigo_esc}</code></pre></div></figure>"
                ));
            } else {
                let maiuscula = lang.to_ascii_uppercase();
                saidas.push(format!(
                    "<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>{maiuscula}</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-{lang}\">{codigo_esc}</code></pre></div>"
                ));
            }
            i += 1;
            continue;
        }

        // 2.1 Math de exibição ($$ ... $$).
        if aparar(linha).starts_with("$$") {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let aparada = aparar(linha);
            let unica = aparada.len() > 4 && aparada.starts_with("$$") && aparada.ends_with("$$");
            if unica {
                let conteudo = aparar(&aparada[2..aparada.len() - 2]);
                saidas.push(format!(
                    "<div class=\"math-block\">$${}$$</div>",
                    escapar_sem_aspas(conteudo)
                ));
                i += 1;
                continue;
            }
            let mut math_linhas: Vec<&str> = Vec::new();
            i += 1;
            while i < total && !aparar(linhas[i]).starts_with("$$") {
                math_linhas.push(linhas[i]);
                i += 1;
            }
            saidas.push(format!(
                "<div class=\"math-block\">$$\n{}\n$$</div>",
                escapar_sem_aspas(&math_linhas.join("\n"))
            ));
            if i < total {
                i += 1;
            }
            continue;
        }

        // 3. Callout Obsidian (> [!TIPO][+-]? Título).
        if let Some((tipo, sinal, primeira)) = cabecalho_callout(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let primeira_aparada = aparar(&primeira).to_string();
            let mut corpo_linhas: Vec<String> = Vec::new();
            i += 1;
            while i < total && linhas[i].starts_with('>') {
                corpo_linhas.push(tirar_maior(linhas[i]).to_string());
                i += 1;
            }
            let mut titulo = primeira_aparada.clone();
            if !primeira_aparada.is_empty() && primeira_aparada.len() > 40 {
                let divisao = dividir_por_delimitador(&primeira_aparada, '?')
                    .or_else(|| dividir_por_negrito(&primeira_aparada))
                    .or_else(|| dividir_por_delimitador(&primeira_aparada, ':'))
                    .or_else(|| dividir_por_palavra_chave(&primeira_aparada));
                if let Some((t, corpo)) = divisao {
                    titulo = t;
                    corpo_linhas.insert(0, corpo);
                }
            }
            if titulo.is_empty() {
                let mut chars = tipo.chars();
                titulo = match chars.next() {
                    Some(c) => c.to_ascii_uppercase().to_string() + chars.as_str(),
                    None => tipo.clone(),
                };
            }
            let titulo_html = renderizar_inline(&titulo, opcoes);
            let corpo_html = if corpo_linhas.is_empty() {
                String::new()
            } else {
                analisar(&corpo_linhas.join("\n"), opcoes).html
            };
            let icone = icone_callout(&tipo);
            let dobra = "<span class=\"callout-fold\"><svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m6 9 6 6 6-6\"/></svg></span>";
            let miolo = if corpo_html.is_empty() {
                String::new()
            } else {
                format!("<div class=\"callout-content\">{corpo_html}</div>")
            };
            if sinal == "+" {
                saidas.push(format!(
                    "<details open class=\"callout callout-{tipo}\"><summary class=\"callout-title\"><span class=\"callout-icon\">{icone}</span><span class=\"callout-title-text\">{titulo_html}</span>{dobra}</summary>{miolo}</details>"
                ));
            } else if sinal == "-" {
                saidas.push(format!(
                    "<details class=\"callout callout-{tipo}\"><summary class=\"callout-title\"><span class=\"callout-icon\">{icone}</span><span class=\"callout-title-text\">{titulo_html}</span>{dobra}</summary>{miolo}</details>"
                ));
            } else {
                saidas.push(format!(
                    "<div class=\"callout callout-{tipo}\"><div class=\"callout-title\"><span class=\"callout-icon\">{icone}</span><span class=\"callout-title-text\">{titulo_html}</span></div>{miolo}</div>"
                ));
            }
            continue;
        }

        // 4. Blockquote comum.
        if linha.starts_with('>') {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let mut citacao: Vec<&str> = Vec::new();
            while i < total && linhas[i].starts_with('>') {
                citacao.push(tirar_maior(linhas[i]));
                i += 1;
            }
            let conteudo = renderizar_inline(&citacao.join("<br>"), opcoes);
            saidas.push(format!("<blockquote>{conteudo}</blockquote>"));
            continue;
        }

        // 5. Títulos de seção.
        if let Some((nivel, titulo)) = titulo_de_secao(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let id = slugificar(&titulo);
            let html = renderizar_inline(&titulo, opcoes);
            saidas.push(format!("<h{nivel} id=\"{id}\">{html}</h{nivel}>"));
            i += 1;
            continue;
        }

        // 6. Régua horizontal.
        if eh_regua(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            saidas.push("<hr>".to_string());
            i += 1;
            continue;
        }

        // 7. Tabelas pipe.
        let aparada = aparar(linha);
        if aparada.starts_with('|') && aparada.ends_with('|') {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let mut tabela: Vec<String> = Vec::new();
            while i < total {
                let t = aparar(linhas[i]);
                if t.starts_with('|') && t.ends_with('|') {
                    tabela.push(t.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            saidas.push(renderizar_tabela(&tabela, opcoes));
            continue;
        }

        // 8. Listas (comuns, ordenadas e de tarefas).
        if let Some((ordenada, conteudo)) = item_de_lista(linha) {
            let atual = if ordenada { "ol" } else { "ul" };
            if !em_lista {
                saidas.push(format!("<{atual}>"));
                em_lista = true;
                tipo_lista = atual;
            } else if tipo_lista != atual {
                saidas.push(format!("</{tipo_lista}><{atual}>"));
                tipo_lista = atual;
            }
            if let Some((marcada, texto)) = item_de_tarefa(&conteudo) {
                let checked = if marcada { "checked" } else { "" };
                let item = renderizar_inline(&texto, opcoes);
                saidas.push(format!(
                    "<li class=\"task-list-item\"><input type=\"checkbox\" {checked} disabled> {item}</li>"
                ));
            } else {
                let item = renderizar_inline(&conteudo, opcoes);
                saidas.push(format!("<li>{item}</li>"));
            }
            i += 1;
            continue;
        }

        // Linha vazia fecha a lista aberta.
        if em_lista && aparar(linha).is_empty() {
            saidas.push(format!("</{tipo_lista}>"));
            em_lista = false;
            i += 1;
            continue;
        }

        // 8.5 Bloco de código indentado (4 espaços ou tab).
        if let Some(primeiro) = conteudo_indentado(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let mut codigo_linhas: Vec<String> = vec![primeiro.to_string()];
            i += 1;
            while i < total {
                if let Some(conteudo) = conteudo_indentado(linhas[i]) {
                    codigo_linhas.push(conteudo.to_string());
                    i += 1;
                } else if aparar(linhas[i]).is_empty() {
                    let mut k = i + 1;
                    while k < total && aparar(linhas[k]).is_empty() {
                        k += 1;
                    }
                    if k < total && comeca_indentada(linhas[k]) {
                        while i < k {
                            codigo_linhas.push(String::new());
                            i += 1;
                        }
                    } else {
                        break;
                    }
                } else {
                    let mut tem_indentada_depois = false;
                    let mut k = i + 1;
                    while k < total && !aparar(linhas[k]).is_empty() {
                        if comeca_indentada(linhas[k]) {
                            tem_indentada_depois = true;
                            break;
                        }
                        k += 1;
                    }
                    if tem_indentada_depois || parece_diagrama(linhas[i]) {
                        codigo_linhas.push(linhas[i].to_string());
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            let codigo = escapar_html(&codigo_linhas.join("\n"));
            let rotulo = if parece_diagrama_ascii(&codigo) {
                "DIAGRAMA"
            } else {
                "TEXT"
            };
            saidas.push(format!(
                "<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>{rotulo}</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>{codigo}</code></pre></div>"
            ));
            continue;
        }

        // 8.8 Definição de footnote ([^id]: conteúdo).
        if let Some((chave, primeira)) = definicao_footnote(linha) {
            if em_lista {
                saidas.push(format!("</{tipo_lista}>"));
                em_lista = false;
            }
            let mut corpo: Vec<String> = vec![primeira];
            i += 1;
            while i < total {
                if let Some(conteudo) = conteudo_indentado(linhas[i]) {
                    corpo.push(conteudo.to_string());
                    i += 1;
                } else if !aparar(linhas[i]).is_empty() && !prefixo_de_bloco(linhas[i], false) {
                    corpo.push(linhas[i].to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            mapa_definir(&mut footnotes, chave, corpo.join(" "));
            continue;
        }

        // 9. Parágrafos.
        if aparar(linha).is_empty() {
            i += 1;
            continue;
        }
        let mut paragrafo: Vec<&str> = Vec::new();
        while i < total && !aparar(linhas[i]).is_empty() && !prefixo_de_bloco(linhas[i], true) {
            paragrafo.push(linhas[i]);
            i += 1;
        }
        if !paragrafo.is_empty() {
            let texto = renderizar_inline(&paragrafo.join(" "), opcoes);
            saidas.push(format!("<p>{texto}</p>"));
        } else {
            i += 1;
        }
    }

    if em_lista {
        saidas.push(format!("</{tipo_lista}>"));
    }

    if !footnotes.is_empty() {
        let mut secao = String::from("<section class=\"footnotes\"><hr><ol>");
        for (id, texto) in &footnotes {
            let id_esc = escapar_html(id);
            let conteudo = renderizar_inline(texto, opcoes);
            secao.push_str(&format!(
                "<li id=\"fn-{id_esc}\">{conteudo} <a href=\"#fnref-{id_esc}\" class=\"footnote-backref\">↩</a></li>"
            ));
        }
        secao.push_str("</ol></section>");
        saidas.push(secao);
    }

    AnaliseMarkdown {
        html: saidas.join("\n"),
        meta,
    }
}

// ─── slugify ─────────────────────────────────────────────────────

/// O mapa de acentos do `slugify` do PHP (o `strtr` antes do
/// iconv).
fn mapa_acentos(c: char) -> Option<char> {
    Some(match c {
        'á' | 'à' | 'ã' | 'â' | 'ä' | 'Á' | 'À' | 'Ã' | 'Â' | 'Ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
        'ó' | 'ò' | 'õ' | 'ô' | 'ö' | 'Ó' | 'Ò' | 'Õ' | 'Ô' | 'Ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
        'ç' | 'Ç' => 'c',
        'ñ' | 'Ñ' => 'n',
        _ => return None,
    })
}

/// A transliteração do `iconv('UTF-8', 'ASCII//TRANSLIT//IGNORE')`
/// **do build do PHP desta casa**, sondada caractere a caractere
/// sobre os blocos latinos, de símbolos e de emoji (694
/// entradas). O que o iconv sondado descarta (grego, cirílico,
/// CJK e o resto fora dos blocos sondados) não está na tabela e
/// some aqui também — é o `//IGNORE`.
fn transliteracao(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{00a0}' => " ",
        '\u{00a1}' => "!",
        '\u{00a2}' => "c",
        '\u{00a3}' => "lb",
        '\u{00a5}' => "yen",
        '\u{00a6}' => "|",
        '\u{00a7}' => "SS",
        '\u{00a8}' => "\"",
        '\u{00a9}' => "(c)",
        '\u{00aa}' => "a",
        '\u{00ab}' => "<<",
        '\u{00ac}' => "not",
        '\u{00ad}' => "-",
        '\u{00ae}' => "(R)",
        '\u{00b0}' => "^0",
        '\u{00b1}' => "+/-",
        '\u{00b2}' => "^2",
        '\u{00b3}' => "^3",
        '\u{00b4}' => "'",
        '\u{00b5}' => "u",
        '\u{00b6}' => "P",
        '\u{00b7}' => ".",
        '\u{00b8}' => ",",
        '\u{00b9}' => "^1",
        '\u{00ba}' => "o",
        '\u{00bb}' => ">>",
        '\u{00bc}' => " 1/4 ",
        '\u{00bd}' => " 1/2 ",
        '\u{00be}' => " 3/4 ",
        '\u{00bf}' => "?",
        '\u{00c0}' => "`A",
        '\u{00c1}' => "'A",
        '\u{00c2}' => "^A",
        '\u{00c3}' => "~A",
        '\u{00c4}' => "\"A",
        '\u{00c5}' => "A",
        '\u{00c6}' => "AE",
        '\u{00c7}' => "C",
        '\u{00c8}' => "`E",
        '\u{00c9}' => "'E",
        '\u{00ca}' => "^E",
        '\u{00cb}' => "\"E",
        '\u{00cc}' => "`I",
        '\u{00cd}' => "'I",
        '\u{00ce}' => "^I",
        '\u{00cf}' => "\"I",
        '\u{00d0}' => "D",
        '\u{00d1}' => "~N",
        '\u{00d2}' => "`O",
        '\u{00d3}' => "'O",
        '\u{00d4}' => "^O",
        '\u{00d5}' => "~O",
        '\u{00d6}' => "\"O",
        '\u{00d7}' => "x",
        '\u{00d8}' => "O",
        '\u{00d9}' => "`U",
        '\u{00da}' => "'U",
        '\u{00db}' => "^U",
        '\u{00dc}' => "\"U",
        '\u{00dd}' => "'Y",
        '\u{00de}' => "Th",
        '\u{00df}' => "ss",
        '\u{00e0}' => "`a",
        '\u{00e1}' => "'a",
        '\u{00e2}' => "^a",
        '\u{00e3}' => "~a",
        '\u{00e4}' => "\"a",
        '\u{00e5}' => "a",
        '\u{00e6}' => "ae",
        '\u{00e7}' => "c",
        '\u{00e8}' => "`e",
        '\u{00e9}' => "'e",
        '\u{00ea}' => "^e",
        '\u{00eb}' => "\"e",
        '\u{00ec}' => "`i",
        '\u{00ed}' => "'i",
        '\u{00ee}' => "^i",
        '\u{00ef}' => "\"i",
        '\u{00f0}' => "d",
        '\u{00f1}' => "~n",
        '\u{00f2}' => "`o",
        '\u{00f3}' => "'o",
        '\u{00f4}' => "^o",
        '\u{00f5}' => "~o",
        '\u{00f6}' => "\"o",
        '\u{00f7}' => ":",
        '\u{00f8}' => "o",
        '\u{00f9}' => "`u",
        '\u{00fa}' => "'u",
        '\u{00fb}' => "^u",
        '\u{00fc}' => "\"u",
        '\u{00fd}' => "'y",
        '\u{00fe}' => "th",
        '\u{00ff}' => "\"y",
        '\u{0100}' => "A",
        '\u{0101}' => "a",
        '\u{0102}' => "A",
        '\u{0103}' => "a",
        '\u{0104}' => "A",
        '\u{0105}' => "a",
        '\u{0106}' => "'C",
        '\u{0107}' => "'c",
        '\u{0108}' => "^C",
        '\u{0109}' => "^c",
        '\u{010a}' => "C",
        '\u{010b}' => "c",
        '\u{010c}' => "C",
        '\u{010d}' => "c",
        '\u{010e}' => "D",
        '\u{010f}' => "d",
        '\u{0110}' => "D",
        '\u{0111}' => "d",
        '\u{0112}' => "E",
        '\u{0113}' => "e",
        '\u{0114}' => "E",
        '\u{0115}' => "e",
        '\u{0116}' => "E",
        '\u{0117}' => "e",
        '\u{0118}' => "E",
        '\u{0119}' => "e",
        '\u{011a}' => "E",
        '\u{011b}' => "e",
        '\u{011c}' => "^G",
        '\u{011d}' => "^g",
        '\u{011e}' => "G",
        '\u{011f}' => "g",
        '\u{0120}' => "G",
        '\u{0121}' => "g",
        '\u{0122}' => "G",
        '\u{0123}' => "g",
        '\u{0124}' => "^H",
        '\u{0125}' => "^h",
        '\u{0126}' => "H",
        '\u{0127}' => "h",
        '\u{0128}' => "~I",
        '\u{0129}' => "~i",
        '\u{012a}' => "I",
        '\u{012b}' => "i",
        '\u{012c}' => "I",
        '\u{012d}' => "i",
        '\u{012e}' => "I",
        '\u{012f}' => "i",
        '\u{0130}' => "I",
        '\u{0131}' => "i",
        '\u{0132}' => "IJ",
        '\u{0133}' => "ij",
        '\u{0134}' => "^J",
        '\u{0135}' => "^j",
        '\u{0136}' => "K",
        '\u{0137}' => "k",
        '\u{0139}' => "L",
        '\u{013a}' => "l",
        '\u{013b}' => "L",
        '\u{013c}' => "l",
        '\u{013d}' => "L",
        '\u{013e}' => "l",
        '\u{013f}' => "L",
        '\u{0140}' => "l",
        '\u{0141}' => "L",
        '\u{0142}' => "l",
        '\u{0143}' => "'N",
        '\u{0144}' => "'n",
        '\u{0145}' => "N",
        '\u{0146}' => "n",
        '\u{0147}' => "N",
        '\u{0148}' => "n",
        '\u{0149}' => "'n",
        '\u{014c}' => "O",
        '\u{014d}' => "o",
        '\u{014e}' => "O",
        '\u{014f}' => "o",
        '\u{0150}' => "\"O",
        '\u{0151}' => "\"o",
        '\u{0152}' => "OE",
        '\u{0153}' => "oe",
        '\u{0154}' => "'R",
        '\u{0155}' => "'r",
        '\u{0156}' => "R",
        '\u{0157}' => "r",
        '\u{0158}' => "R",
        '\u{0159}' => "r",
        '\u{015a}' => "'S",
        '\u{015b}' => "'s",
        '\u{015c}' => "^S",
        '\u{015d}' => "^s",
        '\u{015e}' => "S",
        '\u{015f}' => "s",
        '\u{0160}' => "S",
        '\u{0161}' => "s",
        '\u{0162}' => "T",
        '\u{0163}' => "t",
        '\u{0164}' => "T",
        '\u{0165}' => "t",
        '\u{0166}' => "T",
        '\u{0167}' => "t",
        '\u{0168}' => "~U",
        '\u{0169}' => "~u",
        '\u{016a}' => "U",
        '\u{016b}' => "u",
        '\u{016c}' => "U",
        '\u{016d}' => "u",
        '\u{016e}' => "U",
        '\u{016f}' => "u",
        '\u{0170}' => "\"U",
        '\u{0171}' => "\"u",
        '\u{0172}' => "U",
        '\u{0173}' => "u",
        '\u{0174}' => "^W",
        '\u{0175}' => "^w",
        '\u{0176}' => "^Y",
        '\u{0177}' => "^y",
        '\u{0178}' => "\"Y",
        '\u{0179}' => "'Z",
        '\u{017a}' => "'z",
        '\u{017b}' => "Z",
        '\u{017c}' => "z",
        '\u{017d}' => "Z",
        '\u{017e}' => "z",
        '\u{017f}' => "s",
        '\u{0192}' => "f",
        '\u{01c4}' => "DZ",
        '\u{01c5}' => "Dz",
        '\u{01c6}' => "dz",
        '\u{01c7}' => "LJ",
        '\u{01c8}' => "Lj",
        '\u{01c9}' => "lj",
        '\u{01ca}' => "NJ",
        '\u{01cb}' => "Nj",
        '\u{01cc}' => "nj",
        '\u{01f1}' => "DZ",
        '\u{01f2}' => "Dz",
        '\u{01f3}' => "dz",
        '\u{0218}' => "S",
        '\u{0219}' => "s",
        '\u{021a}' => "T",
        '\u{021b}' => "t",
        '\u{1e02}' => "B",
        '\u{1e03}' => "b",
        '\u{1e0a}' => "D",
        '\u{1e0b}' => "d",
        '\u{1e1e}' => "F",
        '\u{1e1f}' => "f",
        '\u{1e40}' => "M",
        '\u{1e41}' => "m",
        '\u{1e56}' => "P",
        '\u{1e57}' => "p",
        '\u{1e60}' => "S",
        '\u{1e61}' => "s",
        '\u{1e6a}' => "T",
        '\u{1e6b}' => "t",
        '\u{1e80}' => "`W",
        '\u{1e81}' => "`w",
        '\u{1e82}' => "'W",
        '\u{1e83}' => "'w",
        '\u{1e84}' => "\"W",
        '\u{1e85}' => "\"w",
        '\u{2002}' => " ",
        '\u{2003}' => " ",
        '\u{2004}' => " ",
        '\u{2005}' => " ",
        '\u{2006}' => " ",
        '\u{2008}' => " ",
        '\u{2009}' => " ",
        '\u{200a}' => " ",
        '\u{2010}' => "-",
        '\u{2011}' => "-",
        '\u{2012}' => "-",
        '\u{2013}' => "-",
        '\u{2014}' => "-",
        '\u{2015}' => "-",
        '\u{2018}' => "'",
        '\u{2019}' => "'",
        '\u{201a}' => "'",
        '\u{201b}' => "'",
        '\u{201c}' => "\"",
        '\u{201d}' => "\"",
        '\u{201e}' => "\"",
        '\u{201f}' => "\"",
        '\u{2020}' => "+",
        '\u{2022}' => "o",
        '\u{2024}' => ".",
        '\u{2025}' => "..",
        '\u{2026}' => "...",
        '\u{2030}' => "o/oo",
        '\u{2032}' => "'",
        '\u{2033}' => "''",
        '\u{2034}' => "'''",
        '\u{2039}' => "<",
        '\u{203a}' => ">",
        '\u{203c}' => "!!",
        '\u{2044}' => "/",
        '\u{2047}' => "??",
        '\u{2048}' => "?!",
        '\u{2049}' => "!?",
        '\u{2057}' => "''''",
        '\u{20a8}' => "Rs",
        '\u{20ac}' => "EUR",
        '\u{2100}' => "a/c",
        '\u{2101}' => "a/s",
        '\u{2102}' => "C",
        '\u{2103}' => "^0C",
        '\u{2105}' => "c/o",
        '\u{2106}' => "c/u",
        '\u{2109}' => "^0F",
        '\u{210a}' => "g",
        '\u{210b}' => "H",
        '\u{210c}' => "H",
        '\u{210d}' => "H",
        '\u{210e}' => "h",
        '\u{210f}' => "h",
        '\u{2110}' => "I",
        '\u{2111}' => "I",
        '\u{2112}' => "L",
        '\u{2113}' => "l",
        '\u{2115}' => "N",
        '\u{2116}' => "No",
        '\u{2119}' => "P",
        '\u{211a}' => "Q",
        '\u{211b}' => "R",
        '\u{211c}' => "R",
        '\u{211d}' => "R",
        '\u{2121}' => "TEL",
        '\u{2122}' => "TM",
        '\u{2124}' => "Z",
        '\u{2126}' => "Ohm",
        '\u{2128}' => "Z",
        '\u{212c}' => "B",
        '\u{212d}' => "C",
        '\u{212e}' => "e",
        '\u{212f}' => "e",
        '\u{2130}' => "E",
        '\u{2131}' => "F",
        '\u{2133}' => "M",
        '\u{2134}' => "o",
        '\u{2139}' => "i",
        '\u{213b}' => "FAX",
        '\u{2145}' => "D",
        '\u{2146}' => "d",
        '\u{2147}' => "e",
        '\u{2148}' => "i",
        '\u{2149}' => "j",
        '\u{2153}' => " 1/3 ",
        '\u{2154}' => " 2/3 ",
        '\u{2155}' => " 1/5 ",
        '\u{2156}' => " 2/5 ",
        '\u{2157}' => " 3/5 ",
        '\u{2158}' => " 4/5 ",
        '\u{2159}' => " 1/6 ",
        '\u{215a}' => " 5/6 ",
        '\u{215b}' => " 1/8 ",
        '\u{215c}' => " 3/8 ",
        '\u{215d}' => " 5/8 ",
        '\u{215e}' => " 7/8 ",
        '\u{215f}' => " 1/",
        '\u{2160}' => "I",
        '\u{2161}' => "II",
        '\u{2162}' => "III",
        '\u{2163}' => "IV",
        '\u{2164}' => "V",
        '\u{2165}' => "VI",
        '\u{2166}' => "VII",
        '\u{2167}' => "VIII",
        '\u{2168}' => "IX",
        '\u{2169}' => "X",
        '\u{216a}' => "XI",
        '\u{216b}' => "XII",
        '\u{216c}' => "L",
        '\u{216d}' => "C",
        '\u{216e}' => "D",
        '\u{216f}' => "M",
        '\u{2170}' => "i",
        '\u{2171}' => "ii",
        '\u{2172}' => "iii",
        '\u{2173}' => "iv",
        '\u{2174}' => "v",
        '\u{2175}' => "vi",
        '\u{2176}' => "vii",
        '\u{2177}' => "viii",
        '\u{2178}' => "ix",
        '\u{2179}' => "x",
        '\u{217a}' => "xi",
        '\u{217b}' => "xii",
        '\u{217c}' => "l",
        '\u{217d}' => "c",
        '\u{217e}' => "d",
        '\u{217f}' => "m",
        '\u{2190}' => "<-",
        '\u{2191}' => "^",
        '\u{2192}' => "->",
        '\u{2193}' => "V",
        '\u{2194}' => "<->",
        '\u{21d0}' => "<=",
        '\u{21d2}' => "=>",
        '\u{21d4}' => "<=>",
        '\u{2460}' => "(1)",
        '\u{2461}' => "(2)",
        '\u{2462}' => "(3)",
        '\u{2463}' => "(4)",
        '\u{2464}' => "(5)",
        '\u{2465}' => "(6)",
        '\u{2466}' => "(7)",
        '\u{2467}' => "(8)",
        '\u{2468}' => "(9)",
        '\u{2469}' => "(10)",
        '\u{246a}' => "(11)",
        '\u{246b}' => "(12)",
        '\u{246c}' => "(13)",
        '\u{246d}' => "(14)",
        '\u{246e}' => "(15)",
        '\u{246f}' => "(16)",
        '\u{2470}' => "(17)",
        '\u{2471}' => "(18)",
        '\u{2472}' => "(19)",
        '\u{2473}' => "(20)",
        '\u{2474}' => "(1)",
        '\u{2475}' => "(2)",
        '\u{2476}' => "(3)",
        '\u{2477}' => "(4)",
        '\u{2478}' => "(5)",
        '\u{2479}' => "(6)",
        '\u{247a}' => "(7)",
        '\u{247b}' => "(8)",
        '\u{247c}' => "(9)",
        '\u{247d}' => "(10)",
        '\u{247e}' => "(11)",
        '\u{247f}' => "(12)",
        '\u{2480}' => "(13)",
        '\u{2481}' => "(14)",
        '\u{2482}' => "(15)",
        '\u{2483}' => "(16)",
        '\u{2484}' => "(17)",
        '\u{2485}' => "(18)",
        '\u{2486}' => "(19)",
        '\u{2487}' => "(20)",
        '\u{2488}' => "1.",
        '\u{2489}' => "2.",
        '\u{248a}' => "3.",
        '\u{248b}' => "4.",
        '\u{248c}' => "5.",
        '\u{248d}' => "6.",
        '\u{248e}' => "7.",
        '\u{248f}' => "8.",
        '\u{2490}' => "9.",
        '\u{2491}' => "10.",
        '\u{2492}' => "11.",
        '\u{2493}' => "12.",
        '\u{2494}' => "13.",
        '\u{2495}' => "14.",
        '\u{2496}' => "15.",
        '\u{2497}' => "16.",
        '\u{2498}' => "17.",
        '\u{2499}' => "18.",
        '\u{249a}' => "19.",
        '\u{249b}' => "20.",
        '\u{249c}' => "(a)",
        '\u{249d}' => "(b)",
        '\u{249e}' => "(c)",
        '\u{249f}' => "(d)",
        '\u{24a0}' => "(e)",
        '\u{24a1}' => "(f)",
        '\u{24a2}' => "(g)",
        '\u{24a3}' => "(h)",
        '\u{24a4}' => "(i)",
        '\u{24a5}' => "(j)",
        '\u{24a6}' => "(k)",
        '\u{24a7}' => "(l)",
        '\u{24a8}' => "(m)",
        '\u{24a9}' => "(n)",
        '\u{24aa}' => "(o)",
        '\u{24ab}' => "(p)",
        '\u{24ac}' => "(q)",
        '\u{24ad}' => "(r)",
        '\u{24ae}' => "(s)",
        '\u{24af}' => "(t)",
        '\u{24b0}' => "(u)",
        '\u{24b1}' => "(v)",
        '\u{24b2}' => "(w)",
        '\u{24b3}' => "(x)",
        '\u{24b4}' => "(y)",
        '\u{24b5}' => "(z)",
        '\u{24b6}' => "(A)",
        '\u{24b7}' => "(B)",
        '\u{24b8}' => "(C)",
        '\u{24b9}' => "(D)",
        '\u{24ba}' => "(E)",
        '\u{24bb}' => "(F)",
        '\u{24bc}' => "(G)",
        '\u{24bd}' => "(H)",
        '\u{24be}' => "(I)",
        '\u{24bf}' => "(J)",
        '\u{24c0}' => "(K)",
        '\u{24c1}' => "(L)",
        '\u{24c2}' => "(M)",
        '\u{24c3}' => "(N)",
        '\u{24c4}' => "(O)",
        '\u{24c5}' => "(P)",
        '\u{24c6}' => "(Q)",
        '\u{24c7}' => "(R)",
        '\u{24c8}' => "(S)",
        '\u{24c9}' => "(T)",
        '\u{24ca}' => "(U)",
        '\u{24cb}' => "(V)",
        '\u{24cc}' => "(W)",
        '\u{24cd}' => "(X)",
        '\u{24ce}' => "(Y)",
        '\u{24cf}' => "(Z)",
        '\u{24d0}' => "(a)",
        '\u{24d1}' => "(b)",
        '\u{24d2}' => "(c)",
        '\u{24d3}' => "(d)",
        '\u{24d4}' => "(e)",
        '\u{24d5}' => "(f)",
        '\u{24d6}' => "(g)",
        '\u{24d7}' => "(h)",
        '\u{24d8}' => "(i)",
        '\u{24d9}' => "(j)",
        '\u{24da}' => "(k)",
        '\u{24db}' => "(l)",
        '\u{24dc}' => "(m)",
        '\u{24dd}' => "(n)",
        '\u{24de}' => "(o)",
        '\u{24df}' => "(p)",
        '\u{24e0}' => "(q)",
        '\u{24e1}' => "(r)",
        '\u{24e2}' => "(s)",
        '\u{24e3}' => "(t)",
        '\u{24e4}' => "(u)",
        '\u{24e5}' => "(v)",
        '\u{24e6}' => "(w)",
        '\u{24e7}' => "(x)",
        '\u{24e8}' => "(y)",
        '\u{24e9}' => "(z)",
        '\u{24ea}' => "(0)",
        '\u{2661}' => "/<3",
        '\u{2665}' => "/<3",
        '\u{2764}' => "/<3",
        '\u{ff01}' => "!",
        '\u{ff02}' => "\"",
        '\u{ff03}' => "#",
        '\u{ff04}' => "$",
        '\u{ff05}' => "%",
        '\u{ff06}' => "&",
        '\u{ff07}' => "'",
        '\u{ff08}' => "(",
        '\u{ff09}' => ")",
        '\u{ff0a}' => "*",
        '\u{ff0b}' => "+",
        '\u{ff0c}' => ",",
        '\u{ff0d}' => "-",
        '\u{ff0e}' => ".",
        '\u{ff0f}' => "/",
        '\u{ff10}' => "0",
        '\u{ff11}' => "1",
        '\u{ff12}' => "2",
        '\u{ff13}' => "3",
        '\u{ff14}' => "4",
        '\u{ff15}' => "5",
        '\u{ff16}' => "6",
        '\u{ff17}' => "7",
        '\u{ff18}' => "8",
        '\u{ff19}' => "9",
        '\u{ff1a}' => ":",
        '\u{ff1b}' => ";",
        '\u{ff1c}' => "<",
        '\u{ff1d}' => "=",
        '\u{ff1e}' => ">",
        '\u{ff1f}' => "?",
        '\u{ff20}' => "@",
        '\u{ff21}' => "A",
        '\u{ff22}' => "B",
        '\u{ff23}' => "C",
        '\u{ff24}' => "D",
        '\u{ff25}' => "E",
        '\u{ff26}' => "F",
        '\u{ff27}' => "G",
        '\u{ff28}' => "H",
        '\u{ff29}' => "I",
        '\u{ff2a}' => "J",
        '\u{ff2b}' => "K",
        '\u{ff2c}' => "L",
        '\u{ff2d}' => "M",
        '\u{ff2e}' => "N",
        '\u{ff2f}' => "O",
        '\u{ff30}' => "P",
        '\u{ff31}' => "Q",
        '\u{ff32}' => "R",
        '\u{ff33}' => "S",
        '\u{ff34}' => "T",
        '\u{ff35}' => "U",
        '\u{ff36}' => "V",
        '\u{ff37}' => "W",
        '\u{ff38}' => "X",
        '\u{ff39}' => "Y",
        '\u{ff3a}' => "Z",
        '\u{ff3b}' => "[",
        '\u{ff3c}' => "\\",
        '\u{ff3d}' => "]",
        '\u{ff3e}' => "^",
        '\u{ff3f}' => "_",
        '\u{ff40}' => "`",
        '\u{ff41}' => "a",
        '\u{ff42}' => "b",
        '\u{ff43}' => "c",
        '\u{ff44}' => "d",
        '\u{ff45}' => "e",
        '\u{ff46}' => "f",
        '\u{ff47}' => "g",
        '\u{ff48}' => "h",
        '\u{ff49}' => "i",
        '\u{ff4a}' => "j",
        '\u{ff4b}' => "k",
        '\u{ff4c}' => "l",
        '\u{ff4d}' => "m",
        '\u{ff4e}' => "n",
        '\u{ff4f}' => "o",
        '\u{ff50}' => "p",
        '\u{ff51}' => "q",
        '\u{ff52}' => "r",
        '\u{ff53}' => "s",
        '\u{ff54}' => "t",
        '\u{ff55}' => "u",
        '\u{ff56}' => "v",
        '\u{ff57}' => "w",
        '\u{ff58}' => "x",
        '\u{ff59}' => "y",
        '\u{ff5a}' => "z",
        '\u{ff5b}' => "{",
        '\u{ff5c}' => "|",
        '\u{ff5d}' => "}",
        '\u{ff5e}' => "~",
        '\u{1f493}' => "/<3",
        '\u{1f494}' => "/<//3",
        '\u{1f496}' => "/<3",
        '\u{1f497}' => "/<3",
        '\u{1f499}' => "/<3",
        '\u{1f49a}' => "/<3",
        '\u{1f49b}' => "/<3",
        '\u{1f49c}' => "/<3",
        '\u{1f5a4}' => "/<3",
        '\u{1f600}' => ":-D",
        '\u{1f601}' => ":-D",
        '\u{1f602}' => ":'D",
        '\u{1f603}' => ":-D",
        '\u{1f604}' => ":-D",
        '\u{1f605}' => ":-D",
        '\u{1f606}' => ":-D",
        '\u{1f607}' => "O:-)",
        '\u{1f608}' => "/>:)",
        '\u{1f609}' => ";-)",
        '\u{1f60a}' => ":-)",
        '\u{1f60b}' => ":-P",
        '\u{1f60c}' => ":-)",
        '\u{1f60d}' => ":-*",
        '\u{1f60e}' => "B-)",
        '\u{1f60f}' => ";-)",
        '\u{1f610}' => ":-|",
        '\u{1f611}' => ":-|",
        '\u{1f612}' => ":-|",
        '\u{1f613}' => ":'-|",
        '\u{1f614}' => ":-|",
        '\u{1f615}' => ":-//",
        '\u{1f616}' => ":-S",
        '\u{1f617}' => ":-*",
        '\u{1f618}' => ":-*",
        '\u{1f619}' => ":-*",
        '\u{1f61a}' => ":-*",
        '\u{1f61b}' => ":-P",
        '\u{1f61c}' => ";-P",
        '\u{1f61d}' => "X-P",
        '\u{1f61e}' => ":-(",
        '\u{1f61f}' => ":-(",
        '\u{1f620}' => "/>:-(",
        '\u{1f621}' => ":-(",
        '\u{1f622}' => ":'-(",
        '\u{1f623}' => "X-(",
        '\u{1f626}' => ":-O",
        '\u{1f627}' => ":-O",
        '\u{1f628}' => ":-O",
        '\u{1f629}' => ":-O",
        '\u{1f62d}' => ":\"-(",
        '\u{1f62e}' => ":-O",
        '\u{1f62f}' => ":-O",
        '\u{1f630}' => ":'-O",
        '\u{1f631}' => ":-O",
        '\u{1f632}' => ":-O",
        '\u{1f638}' => ":-3",
        '\u{1f639}' => ":'-3",
        '\u{1f63a}' => ":-3",
        '\u{1f63b}' => ":-3",
        '\u{1f63c}' => ";-3",
        '\u{1f63d}' => ":-3",
        '\u{1f641}' => ":-(",
        '\u{1f642}' => ":-)",
        '\u{1f643}' => "(-:",
        _ => return None,
    })
}

/// O `strip_tags` do PHP: some com tags (respeitando aspas
/// dentro delas), comentários `<!-- -->` e blocos `<? ?>`, e
/// mantém o texto entre elas. Tag sem fechamento engole o resto.
fn tirar_tags(texto: &str) -> String {
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            if texto[i..].starts_with("<!--") {
                match texto[i + 4..].find("-->") {
                    Some(rel) => {
                        i += 4 + rel + 3;
                        continue;
                    }
                    None => break,
                }
            }
            if texto[i..].starts_with("<?") {
                match texto[i + 2..].find("?>") {
                    Some(rel) => {
                        i += 2 + rel + 2;
                        continue;
                    }
                    None => break,
                }
            }
            let mut j = i + 1;
            let mut aspa: Option<u8> = None;
            let mut fechou = false;
            while j < b.len() {
                match aspa {
                    Some(q) => {
                        if b[j] == q {
                            aspa = None;
                        }
                    }
                    None => {
                        if b[j] == b'"' || b[j] == b'\'' {
                            aspa = Some(b[j]);
                        } else if b[j] == b'>' {
                            fechou = true;
                            break;
                        }
                    }
                }
                j += 1;
            }
            if !fechou {
                break;
            }
            i = j + 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("strip_tags preserva UTF-8")
}

/// O `slugify` do PHP: strip_tags, mapa de acentos, iconv
/// //TRANSLIT//IGNORE, minúsculas ASCII e corridas de
/// não-`[a-z0-9-]` virando um `-` só, sem `-` nas pontas.
pub fn slugificar(texto: &str) -> String {
    let sem_tags = tirar_tags(texto);
    let mut etapa = String::with_capacity(sem_tags.len());
    for c in sem_tags.chars() {
        etapa.push(mapa_acentos(c).unwrap_or(c));
    }
    let mut transliterada = String::with_capacity(etapa.len());
    for c in etapa.chars() {
        if c.is_ascii() {
            transliterada.push(c);
        } else if let Some(t) = transliteracao(c) {
            transliterada.push_str(t);
        }
    }
    let minusculas = transliterada.to_ascii_lowercase();
    let mut out = String::new();
    let mut em_corrida = false;
    for c in minusculas.chars() {
        if c.is_ascii_alphanumeric() || c == '-' {
            out.push(c);
            em_corrida = false;
        } else if !em_corrida {
            out.push('-');
            em_corrida = true;
        }
    }
    out.trim_matches('-').to_string()
}

// ─── callouts ────────────────────────────────────────────────────

/// O `getCalloutIcon` do PHP: o SVG de cada tipo de callout
/// Obsidian (verbatim do PHP); tipo desconhecido cai no `note`.
pub fn icone_callout(tipo: &str) -> &'static str {
    match tipo {
        "note" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg>",
        "abstract" | "summary" | "tldr" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\"/><path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\"/><path d=\"M12 11h4\"/><path d=\"M12 16h4\"/><path d=\"M8 11h.01\"/><path d=\"M8 16h.01\"/></svg>",
        "info" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M12 16v-4\"/><path d=\"M12 8h.01\"/></svg>",
        "todo" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/><path d=\"m9 12 2 2 4-4\"/></svg>",
        "tip" | "hint" | "important" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z\"/></svg>",
        "success" | "check" | "done" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m9 12 2 2 4-4\"/></svg>",
        "question" | "help" | "faq" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3\"/><path d=\"M12 17h.01\"/></svg>",
        "warning" | "caution" | "attention" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z\"/><line x1=\"12\" x2=\"12\" y1=\"9\" y2=\"13\"/><line x1=\"12\" x2=\"12.01\" y1=\"17\" y2=\"17\"/></svg>",
        "failure" | "fail" | "missing" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m15 9-6 6\"/><path d=\"m9 9 6 6\"/></svg>",
        "danger" | "error" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><polygon points=\"13 2 3 14 12 14 11 22 21 10 12 10 13 2\"/></svg>",
        "bug" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m8 2 1.88 1.88\"/><path d=\"M14.12 3.88 16 2\"/><path d=\"M9 7.13v-1a3.003 3.003 0 1 1 6 0v1\"/><path d=\"M12 20c-3.3 0-6-2.7-6-6v-3a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v3c0 3.3-2.7 6-6 6\"/><path d=\"M12 20v-9\"/><path d=\"M6.53 9C4.6 8.8 3 7.1 3 5\"/><path d=\"M6 13H2\"/><path d=\"M3 21c0-2.1 1.7-3.9 3.8-4\"/><path d=\"M20.97 5c0 2.1-1.6 3.8-3.5 4\"/><path d=\"M22 13h-4\"/><path d=\"M17.2 17c2.1.1 3.8 1.9 3.8 4\"/></svg>",
        "example" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><line x1=\"8\" x2=\"21\" y1=\"6\" y2=\"6\"/><line x1=\"8\" x2=\"21\" y1=\"12\" y2=\"12\"/><line x1=\"8\" x2=\"21\" y1=\"18\" y2=\"18\"/><line x1=\"3\" x2=\"3.01\" y1=\"6\" y2=\"6\"/><line x1=\"3\" x2=\"3.01\" y1=\"12\" y2=\"12\"/><line x1=\"3\" x2=\"3.01\" y1=\"18\" y2=\"18\"/></svg>",
        "quote" | "cite" => "<svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M3 21c3 0 7-1 7-8V5c0-1.25-.756-2.017-2-2H4c-1.25 0-2 .75-2 1.972V11c0 1.25.75 2 2 2 1 0 1 0 1 1v1c0 1-1 2-2 2s-1 .008-1 1.031V20c0 1 0 1 1 1z\"/><path d=\"M15 21c3 0 7-1 7-8V5c0-1.25-.757-2.017-2-2h-4c-1.25 0-2 .75-2 1.972V11c0 1.25.75 2 2 2 1 0 1 0 1 1v1c0 1-1 2-2 2s-1 .008-1 1.031V20c0 1 0 1 1 1z\"/></svg>",
        _ => icone_callout("note"),
    }
}

// ─── diagramas Joaju ─────────────────────────────────────────────

/// O `buildJoajuRenderUrl` do PHP: URL base aparada, da opção
/// ou do ambiente ou o padrão da casa, sem barras finais e com
/// `/render` garantido.
pub fn url_render_joaju(bruta: &str) -> String {
    let mut url = aparar(bruta).to_string();
    if url.is_empty() {
        let ambiente = std::env::var("FUXICO_JOAJU_URL").unwrap_or_default();
        url = if aparar(&ambiente).is_empty() {
            "https://joaju.lumen.pink".to_string()
        } else {
            aparar(&ambiente).to_string()
        };
    }
    let url = url.trim_end_matches('/');
    if url.ends_with("/render") {
        url.to_string()
    } else {
        format!("{url}/render")
    }
}

/// O escape de string do `json_encode` do PHP com
/// `JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE`: aspas e
/// barra invertida escapadas, controles nos atalhos ou em
/// `\u00xx`, U+2028/U+2029 escapados (o padrão do PHP), o resto
/// em UTF-8 cru.
fn escapar_json_php(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Um valor JSON mínimo pro `json_decode(..., true)` da resposta
/// do Joaju: só o que o `renderJoajuDiagram` lê (objeto com
/// chaves de texto), mas com a gramática inteira pra pular o que
/// não interessa sem tropeçar.
#[derive(Debug, PartialEq)]
enum JsonValor {
    Nulo,
    Logico(bool),
    Numero(f64),
    Texto(String),
    Lista(Vec<JsonValor>),
    Objeto(Vec<(String, JsonValor)>),
}

impl JsonValor {
    /// A chave do objeto — no `json_decode` associativo, a
    /// última ocorrência da chave é a que vale.
    fn obter(&self, chave: &str) -> Option<&JsonValor> {
        match self {
            JsonValor::Objeto(pares) => {
                pares.iter().rev().find(|(k, _)| k == chave).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    fn como_texto(&self) -> Option<&str> {
        match self {
            JsonValor::Texto(t) => Some(t),
            _ => None,
        }
    }
}

struct AnalisadorJson<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> AnalisadorJson<'a> {
    fn novo(texto: &'a str) -> Self {
        AnalisadorJson {
            bytes: texto.as_bytes(),
            pos: 0,
        }
    }

    fn pular_espaco(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn espiar(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn valor(&mut self) -> Option<JsonValor> {
        self.pular_espaco();
        match self.espiar()? {
            b'{' => {
                self.pos += 1;
                let mut pares = Vec::new();
                self.pular_espaco();
                if self.espiar() == Some(b'}') {
                    self.pos += 1;
                    return Some(JsonValor::Objeto(pares));
                }
                loop {
                    self.pular_espaco();
                    let chave = match self.valor_texto()? {
                        JsonValor::Texto(t) => t,
                        _ => return None,
                    };
                    self.pular_espaco();
                    if self.espiar() != Some(b':') {
                        return None;
                    }
                    self.pos += 1;
                    let valor = self.valor()?;
                    pares.push((chave, valor));
                    self.pular_espaco();
                    match self.espiar()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(JsonValor::Objeto(pares));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut itens = Vec::new();
                self.pular_espaco();
                if self.espiar() == Some(b']') {
                    self.pos += 1;
                    return Some(JsonValor::Lista(itens));
                }
                loop {
                    let valor = self.valor()?;
                    itens.push(valor);
                    self.pular_espaco();
                    match self.espiar()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(JsonValor::Lista(itens));
                        }
                        _ => return None,
                    }
                }
            }
            b'"' => self.valor_texto(),
            b't' => self.literal("true", JsonValor::Logico(true)),
            b'f' => self.literal("false", JsonValor::Logico(false)),
            b'n' => self.literal("null", JsonValor::Nulo),
            b'-' | b'0'..=b'9' => self.numero(),
            _ => None,
        }
    }

    fn literal(&mut self, esperado: &str, valor: JsonValor) -> Option<JsonValor> {
        if self.bytes[self.pos..].starts_with(esperado.as_bytes()) {
            self.pos += esperado.len();
            Some(valor)
        } else {
            None
        }
    }

    fn numero(&mut self) -> Option<JsonValor> {
        let inicio = self.pos;
        if self.espiar() == Some(b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.pos += 1;
        }
        let trecho = std::str::from_utf8(&self.bytes[inicio..self.pos]).ok()?;
        trecho.parse::<f64>().ok().map(JsonValor::Numero)
    }

    fn valor_texto(&mut self) -> Option<JsonValor> {
        if self.espiar() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let b = self.espiar()?;
            self.pos += 1;
            match b {
                b'"' => return Some(JsonValor::Texto(out)),
                b'\\' => {
                    let esc = self.espiar()?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let alto = self.hex4()?;
                            if (0xD800..0xDC00).contains(&alto) {
                                // Par de substituição: \uXXXX baixo.
                                if self.espiar() == Some(b'\\') {
                                    self.pos += 1;
                                    if self.espiar() == Some(b'u') {
                                        self.pos += 1;
                                        let baixo = self.hex4()?;
                                        let cp =
                                            0x10000 + ((alto - 0xD800) << 10) + (baixo - 0xDC00);
                                        out.push(char::from_u32(cp)?);
                                    } else {
                                        return None;
                                    }
                                } else {
                                    return None;
                                }
                            } else if (0xDC00..0xE000).contains(&alto) {
                                return None;
                            } else {
                                out.push(char::from_u32(alto)?);
                            }
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Byte cru: copia a sequência UTF-8 inteira.
                    let inicio = self.pos - 1;
                    let mut fim = self.pos;
                    while fim < self.bytes.len() && (self.bytes[fim] & 0xC0) == 0x80 {
                        fim += 1;
                    }
                    out.push_str(std::str::from_utf8(&self.bytes[inicio..fim]).ok()?);
                    self.pos = fim;
                }
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let trecho = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
        let valor = u32::from_str_radix(trecho, 16).ok()?;
        self.pos += 4;
        Some(valor)
    }
}

/// O `json_decode($resposta, true)` do PHP: lixo depois do
/// valor invalida, como no PHP.
fn analisar_json(texto: &str) -> Option<JsonValor> {
    let mut analisador = AnalisadorJson::novo(texto);
    let valor = analisador.valor()?;
    analisador.pular_espaco();
    if analisador.pos != analisador.bytes.len() {
        return None;
    }
    Some(valor)
}

/// Tira o prólogo XML e o DOCTYPE de um SVG, como os dois
/// `preg_replace` do `renderJoajuDiagram` (/<\?xml[^>]*\?>/i e
/// /<!DOCTYPE[^>]*>/i, scanners porque `[^>]*` não cruza `>`).
fn limpar_svg(svg: &str) -> String {
    let sem_xml = remover_declaracao(svg, "<?xml", true);
    remover_declaracao(&sem_xml, "<!doctype", false)
}

/// Remove as declarações `abre ... fecha` em que `[^>]*` casa até
/// o primeiro `>`: com `exige_interrogacao`, o `>` tem que ser
/// precedido de `?` (o `\?>` do prólogo XML).
fn remover_declaracao(texto: &str, abre: &str, exige_interrogacao: bool) -> String {
    let minusculas = texto.to_ascii_lowercase();
    let mb = minusculas.as_bytes();
    let b = texto.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(texto.len());
    let mut i = 0;
    while i < b.len() {
        if mb[i..].starts_with(abre.as_bytes()) {
            if let Some(gt) = achar(b, i + abre.len(), b">") {
                if !exige_interrogacao || (gt > i && b[gt - 1] == b'?') {
                    i = gt + 1;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("remoção ASCII preserva UTF-8")
}

/// O `MarkdownRenderer::renderJoajuDiagram` do PHP: POST JSON
/// pro Joaju, segue redirects (o `CURLOPT_FOLLOWLOCATION`),
/// timeout total da opção (10s) e de conexão de 4s. `None` é o
/// `null` do PHP: quem chama degrada pro bloco de código.
pub fn renderizar_diagrama_joaju(
    codigo: &str,
    motor: &str,
    opcoes: &OpcoesMarkdown,
) -> Option<String> {
    if std::env::var("FUXICO_DISABLE_DIAGRAMS").is_ok_and(|v| v == "1")
        || opcoes.desabilitar_diagramas
    {
        return None;
    }
    let bruta = match &opcoes.url_joaju {
        Some(u) => u.clone(),
        None => std::env::var("FUXICO_JOAJU_URL").unwrap_or_default(),
    };
    let url = url_render_joaju(&bruta);
    let aparado = aparar(codigo);
    if aparado.is_empty() {
        return None;
    }
    let embrulhado = if aparado.starts_with("```") {
        aparado.to_string()
    } else {
        format!("```{motor}\n{aparado}\n```")
    };
    let payload = format!(
        "{{\"code\":\"{}\",\"engine\":\"{}\"}}",
        escapar_json_php(&embrulhado),
        escapar_json_php(motor)
    );
    let timeout = opcoes.timeout_joaju.unwrap_or(10);
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(4)));
    if timeout > 0 {
        config = config.timeout_global(Some(Duration::from_secs(timeout)));
    }
    let agente = ureq::Agent::new_with_config(config.build());
    let mut resposta = agente
        .post(&url)
        .header("Content-Type", "application/json")
        .send(payload.as_str())
        .ok()?;
    if resposta.status().as_u16() != 200 {
        return None;
    }
    let corpo = resposta.body_mut().read_to_vec().ok()?;
    let texto = String::from_utf8(corpo).ok()?;
    let dados = analisar_json(&texto)?;
    // O `empty()` do PHP: "" e "0" contam como vazio.
    if let Some(html) = dados.obter("html").and_then(JsonValor::como_texto) {
        if !html.is_empty() && html != "0" {
            return Some(aparar(html).to_string());
        }
    }
    let svg = dados.obter("svg").and_then(JsonValor::como_texto)?;
    if svg.is_empty() || svg == "0" {
        return None;
    }
    Some(aparar(&limpar_svg(svg)).to_string())
}

// ─── render (a página) ───────────────────────────────────────────

/// O molde da página de documento, capturado verbatim da saída
/// do `MarkdownRenderer::render` do PHP com valores-sentinela
/// (`FXTEMA9`, `FXBASE9`, `FXTITULO9`, `FXSLUG9`, `FXNOME9`,
/// `FXDATA9`, `FXPDF9` e o corpo `FXCORPO9`).
const PAGINA_MARKDOWN: &str = include_str!("../assets/pagina_markdown.html");

/// O `date('Y-m-d H:i:s', $epoch)` do PHP em UTC (o PHP do
/// ambiente roda em UTC): conversão civil a partir dos dias
/// desde a época (algoritmo de Hinnant), sem dependência nova.
/// Público para o porte do gist (#79), que formata a mesma data.
pub fn formatar_data(epoch: i64) -> String {
    let dias = epoch.div_euclid(86_400);
    let segs = epoch.rem_euclid(86_400);
    let z = dias + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let ano_base = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dia = doy - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    let ano = if mes <= 2 { ano_base + 1 } else { ano_base };
    format!(
        "{ano:04}-{mes:02}-{dia:02} {:02}:{:02}:{:02}",
        segs / 3600,
        (segs % 3600) / 60,
        segs % 60
    )
}

fn agora_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// O `MarkdownRenderer::render` do PHP: a página completa do
/// documento, com o corpo do `analisar` injetado no molde.
pub fn renderizar_pagina(markdown: &str, opcoes: &OpcoesMarkdown) -> String {
    let analise = analisar(markdown, opcoes);
    let titulo = escapar_html(
        mapa_obter(&analise.meta, "title")
            .or(opcoes.titulo.as_deref())
            .or(opcoes.nome_original.as_deref())
            .unwrap_or("Fuxico Doc"),
    );
    // No PHP, o $slug escapado é o que compõe a tag base, o
    // botão de PDF e até o nome cru de arquivo (que escapa de
    // novo) — a ordem importa e está reproduzida.
    let slug = escapar_html(opcoes.slug.as_deref().unwrap_or(""));
    let nome_cru = match &opcoes.nome_original {
        Some(nome) => nome.clone(),
        None => {
            if slug.is_empty() {
                "document.md".to_string()
            } else {
                format!("{slug}.md")
            }
        }
    };
    let nome_arquivo = escapar_html(&nome_cru);
    let tema = if opcoes
        .tema_padrao
        .as_deref()
        .or_else(|| mapa_obter(&analise.meta, "theme"))
        .unwrap_or("zine")
        == "acad"
    {
        "acad"
    } else {
        "zine"
    };
    let data = formatar_data(opcoes.criado_em.unwrap_or_else(agora_epoch));
    let base_tag = if slug.is_empty() {
        String::new()
    } else {
        format!("<base href=\"/{slug}/\">\n    ")
    };
    let botao_pdf = if slug.is_empty() {
        "<button type=\"button\" class=\"btn-tool\" onclick=\"window.print()\" title=\"Imprimir ou salvar em PDF\">📄 PDF</button>"
            .to_string()
    } else {
        format!("<a href=\"/{slug}/pdf\" class=\"btn-tool\" target=\"_blank\" title=\"Baixar PDF compilado com Joaju e Typst\">📄 PDF</a>")
    };
    let (antes, depois) = PAGINA_MARKDOWN
        .split_once("FXCORPO9")
        .expect("molde da página tem o sentinela do corpo");
    let mapa: Vec<(String, String)> = vec![
        ("FXTEMA9".to_string(), tema.to_string()),
        ("FXBASE9".to_string(), base_tag),
        ("FXTITULO9".to_string(), titulo),
        ("FXSLUG9".to_string(), slug),
        ("FXNOME9".to_string(), nome_arquivo),
        ("FXDATA9".to_string(), data),
        ("FXPDF9".to_string(), botao_pdf),
    ];
    let mut pagina = substituir_tudo(antes, &mapa);
    pagina.push_str(&analise.html);
    pagina.push_str(&substituir_tudo(depois, &mapa));
    pagina
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_joaju_normaliza_como_o_php() {
        // Os casos do MarkdownJoajuDiagramsTest do PHP.
        assert_eq!(
            url_render_joaju("https://joaju.lumen.pink/render"),
            "https://joaju.lumen.pink/render"
        );
        assert_eq!(
            url_render_joaju("https://joaju.lumen.pink/render/"),
            "https://joaju.lumen.pink/render"
        );
        assert_eq!(
            url_render_joaju("http://joaju:3000"),
            "http://joaju:3000/render"
        );
        assert_eq!(url_render_joaju(""), "https://joaju.lumen.pink/render");
    }

    #[test]
    fn data_formatada_em_utc() {
        assert_eq!(formatar_data(0), "1970-01-01 00:00:00");
        assert_eq!(formatar_data(1_735_689_600), "2025-01-01 00:00:00");
        assert_eq!(formatar_data(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(formatar_data(-1), "1969-12-31 23:59:59");
    }

    #[test]
    fn slugificar_basico() {
        assert_eq!(slugificar("Título Principal"), "titulo-principal");
        assert_eq!(slugificar("Subtítulo do Bafão"), "subtitulo-do-bafao");
        assert_eq!(slugificar("Straße"), "strasse");
        assert_eq!(slugificar("Æsop & Œuvre"), "aesop-oeuvre");
        assert_eq!(slugificar("<b>Com</b> tag"), "com-tag");
        assert_eq!(slugificar(""), "");
        assert_eq!(slugificar("---"), "");
    }

    #[test]
    fn json_php_escapa_como_o_json_encode() {
        assert_eq!(escapar_json_php("a\"b\\c/d"), "a\\\"b\\\\c/d");
        assert_eq!(escapar_json_php("çãõ"), "çãõ");
        assert_eq!(escapar_json_php("x\u{2028}y"), "x\\u2028y");
        assert_eq!(escapar_json_php("\u{1}\n"), "\\u0001\\n");
    }

    #[test]
    fn json_le_objeto_e_ultima_chave_vence() {
        let valor =
            analisar_json("{\"html\":\"<b>x</b>\",\"n\":3,\"html\":\"fim\"}").expect("json válido");
        assert_eq!(
            valor.obter("html").and_then(JsonValor::como_texto),
            Some("fim")
        );
        assert_eq!(analisar_json("{\"a\":1} lixo"), None);
        assert_eq!(analisar_json("[1,2]").unwrap().obter("html"), None);
        let texto = analisar_json("{\"s\":\"a\\u0041\\ud83d\\ude00\"}").expect("unicode");
        assert_eq!(
            texto.obter("s").and_then(JsonValor::como_texto),
            Some("aA\u{1f600}")
        );
    }

    #[test]
    fn limpar_svg_tira_prologo_e_doctype() {
        assert_eq!(
            limpar_svg("<?xml version=\"1.0\"?>\n<!DOCTYPE svg>\n<svg></svg>"),
            "\n\n<svg></svg>"
        );
        assert_eq!(limpar_svg("<svg><?xml foo</svg>"), "<svg><?xml foo</svg>");
    }

    #[test]
    fn inline_protege_codigo_do_math() {
        let opcoes = OpcoesMarkdown::default();
        assert_eq!(
            renderizar_inline("`$x$` e $y$", &opcoes),
            "<code>$x$</code> e $y$"
        );
        assert_eq!(
            renderizar_inline("a_b_c e _vai_ e *vem*", &opcoes),
            "a_b_c e <em>vai</em> e <em>vem</em>"
        );
    }
    // Reforço da ph7 (rodada 1): o `analisar` e o `renderizar_inline`
    // congelados sobre a bateria de casos do corpus de paridade
    // (saídas byte a byte iguais às do PHP 8.5 real, provadas pela
    // parity_markdown_test) — sem estes testes, nenhum mutante do
    // `analisar` era pego pelos unitários (141 perdidos na 1ª rodada).
    fn opcoes_congeladas() -> OpcoesMarkdown {
        OpcoesMarkdown {
            criado_em: Some(1_735_689_600),
            desabilitar_diagramas: true,
            ..Default::default()
        }
    }

    fn conferir(entrada: &str, html: &str, meta: &[(&str, &str)]) {
        let a = analisar(entrada, &opcoes_congeladas());
        assert_eq!(a.html, html, "html do caso: {entrada:?}");
        let meta_esperada: Vec<(String, String)> = meta
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(a.meta, meta_esperada, "meta do caso: {entrada:?}");
    }

    fn conferir_inline(entrada: &str, esperado: &str) {
        assert_eq!(
            renderizar_inline(entrada, &opcoes_congeladas()),
            esperado,
            "inline do caso: {entrada:?}"
        );
    }

    #[test]
    fn analisar_bateria_congelada() {
        // caso: frontmatter
        conferir("---\ntitle: Fofoca Acadêmica\ntheme: acad\nauthor: \"Lumen\"\n# comentário ignorado\nchave: valor com: dois pontos\nvazia:\n---\n\n# Título Principal\n\nTexto introdutório com **negrito** e *itálico*.\n\n## Subtítulo do Bafão\n", "<h1 id=\"titulo-principal\">Título Principal</h1>\n<p>Texto introdutório com <strong>negrito</strong> e <em>itálico</em>.</p>\n<h2 id=\"subtitulo-do-bafao\">Subtítulo do Bafão</h2>", &[("title", "Fofoca Acadêmica"), ("theme", "acad"), ("author", "Lumen"), ("chave", "valor com: dois pontos"), ("vazia", "")]);

        // caso: titulos
        conferir("# Um\n## Dois\n### Três\n#### Quatro\n##### Cinco\n###### Seis\n####### Sete não é título\n#SemEspaço também não\n## Título com **negrito** e `código`\n# Acentuação e Símbolos Çãõ\n", "<h1 id=\"um\">Um</h1>\n<h2 id=\"dois\">Dois</h2>\n<h3 id=\"tres\">Três</h3>\n<h4 id=\"quatro\">Quatro</h4>\n<h5 id=\"cinco\">Cinco</h5>\n<h6 id=\"seis\">Seis</h6>\n<p>####### Sete não é título #SemEspaço também não</p>\n<h2 id=\"titulo-com-negrito-e-codigo\">Título com <strong>negrito</strong> e <code>código</code></h2>\n<h1 id=\"acentuacao-e-simbolos-cao\">Acentuação e Símbolos Çãõ</h1>", &[]);

        // caso: inline-completo
        conferir("Parágrafo com **negrito forte**, __outro negrito__, *itálico*, _também itálico_, ~~riscado~~, ==marca amarela==, `código *sem* formatação`, $x^2 + y_i$ inline, conta api_v1_path preservada e [um link](https://exemplo.com/rota_a) no fim.\n", "<p>Parágrafo com <strong>negrito forte</strong>, <strong>outro negrito</strong>, <em>itálico</em>, <em>também itálico</em>, <del>riscado</del>, <mark>marca amarela</mark>, <code>código *sem* formatação</code>, $x^2 + y_i$ inline, conta api_v1_path preservada e <a href=\"https://exemplo.com/rota_a\" target=\"_blank\" rel=\"noopener noreferrer\">um link</a> no fim.</p>", &[]);

        // caso: listas
        conferir("- item um\n- item dois com **negrito**\n* item asterisco\n+ item mais\n\n1. primeiro\n2. segundo\n\n- [ ] tarefa aberta\n- [x] tarefa feita\n- [X] tarefa feita maiúscula\n\nParágrafo depois da lista.\n", "<ul>\n<li>item um</li>\n<li>item dois com <strong>negrito</strong></li>\n<li>item asterisco</li>\n<li>item mais</li>\n</ul>\n<ol>\n<li>primeiro</li>\n<li>segundo</li>\n</ol>\n<ul>\n<li class=\"task-list-item\"><input type=\"checkbox\"  disabled> tarefa aberta</li>\n<li class=\"task-list-item\"><input type=\"checkbox\" checked disabled> tarefa feita</li>\n<li class=\"task-list-item\"><input type=\"checkbox\" checked disabled> tarefa feita maiúscula</li>\n</ul>\n<p>Parágrafo depois da lista.</p>", &[]);

        // caso: citacao
        conferir("> Primeira linha da citação\n> segunda linha com *itálico*\n>\n> Outro trecho\n\nFora da citação.\n", "<blockquote>Primeira linha da citação<br>segunda linha com <em>itálico</em><br><br>Outro trecho</blockquote>\n<p>Fora da citação.</p>", &[]);

        // caso: callouts
        conferir("> [!NOTE] Aviso Importante\n> Essa nota foi compilada com Joaju.\n\n> [!warning]+\n> Callout aberto sem título.\n\n> [!DANGER]- Fechado\n> Corpo do perigo.\n\n> [!TIP]\n> Dica sem título na linha.\n\n> [!desconhecido] Tipo Novo\n> Ícone cai no note.\n", "<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Aviso Importante</span></div><div class=\"callout-content\"><p>Essa nota foi compilada com Joaju.</p></div></div>\n<details open class=\"callout callout-warning\"><summary class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z\"/><line x1=\"12\" x2=\"12\" y1=\"9\" y2=\"13\"/><line x1=\"12\" x2=\"12.01\" y1=\"17\" y2=\"17\"/></svg></span><span class=\"callout-title-text\">Warning</span><span class=\"callout-fold\"><svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m6 9 6 6 6-6\"/></svg></span></summary><div class=\"callout-content\"><p>Callout aberto sem título.</p></div></details>\n<details class=\"callout callout-danger\"><summary class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><polygon points=\"13 2 3 14 12 14 11 22 21 10 12 10 13 2\"/></svg></span><span class=\"callout-title-text\">Fechado</span><span class=\"callout-fold\"><svg viewBox=\"0 0 24 24\" width=\"16\" height=\"16\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"m6 9 6 6 6-6\"/></svg></span></summary><div class=\"callout-content\"><p>Corpo do perigo.</p></div></details>\n<div class=\"callout callout-tip\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M8.5 14.5A2.5 2.5 0 0 0 11 12c0-1.38-.5-2-1-3-1.072-2.143-.224-4.054 2-6 .5 2.5 2 4.9 4 6.5 2 1.6 3 3.5 3 5.5a7 7 0 1 1-14 0c0-1.153.433-2.294 1-3a2.5 2.5 0 0 0 2.5 2.5z\"/></svg></span><span class=\"callout-title-text\">Tip</span></div><div class=\"callout-content\"><p>Dica sem título na linha.</p></div></div>\n<div class=\"callout callout-desconhecido\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Tipo Novo</span></div><div class=\"callout-content\"><p>Ícone cai no note.</p></div></div>", &[]);

        // caso: callout-splits
        conferir("> [!NOTE] Será que este título longo funciona mesmo? O resto vira corpo do callout aqui\n> Linha seguinte do corpo.\n\n> [!INFO] Um título comprido qualquer: o que vem depois dos dois pontos é corpo\n> Corpo real.\n\n> [!ABSTRACT] Título longo de verdade **parte em negrito** e o restante segue\n> Corpo.\n\n> [!SUMMARY] Resultados preliminares do estudo Em seguida apresentamos os dados coletados\n> Corpo.\n\n> [!NOTE] Um título realmente muito longo que não casa com nenhum padrão de divisão conhecido\n> Corpo.\n", "<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Será que este título longo funciona mesmo?</span></div><div class=\"callout-content\"><p>O resto vira corpo do callout aqui Linha seguinte do corpo.</p></div></div>\n<div class=\"callout callout-info\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M12 16v-4\"/><path d=\"M12 8h.01\"/></svg></span><span class=\"callout-title-text\">Um título comprido qualquer:</span></div><div class=\"callout-content\"><p>o que vem depois dos dois pontos é corpo Corpo real.</p></div></div>\n<div class=\"callout callout-abstract\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\"/><path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\"/><path d=\"M12 11h4\"/><path d=\"M12 16h4\"/><path d=\"M8 11h.01\"/><path d=\"M8 16h.01\"/></svg></span><span class=\"callout-title-text\">Título longo de verdade</span></div><div class=\"callout-content\"><p><strong>parte em negrito</strong> e o restante segue Corpo.</p></div></div>\n<div class=\"callout callout-summary\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><rect width=\"8\" height=\"4\" x=\"8\" y=\"2\" rx=\"1\" ry=\"1\"/><path d=\"M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2\"/><path d=\"M12 11h4\"/><path d=\"M12 16h4\"/><path d=\"M8 11h.01\"/><path d=\"M8 16h.01\"/></svg></span><span class=\"callout-title-text\">Resultados preliminares do estudo</span></div><div class=\"callout-content\"><p>Em seguida apresentamos os dados coletados Corpo.</p></div></div>\n<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Um título realmente muito longo que não casa com nenhum padrão de divisão conhecido</span></div><div class=\"callout-content\"><p>Corpo.</p></div></div>", &[]);

        // caso: tabelas
        conferir("| Nome | Papel | Situação |\n| :--- | :---: | ---: |\n| Brenda | Trava **Hacker** | Ativa |\n| Safira | Produtora | Aquendada |\n\n| Simples | Sem alinhamento |\n| --- | --- |\n| a | b |\n\n| Só cabeçalho |\n\nDepois.\n", "<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">Nome</th><th style=\"text-align:center;\">Papel</th><th style=\"text-align:right;\">Situação</th></tr></thead><tbody><tr><td style=\"text-align:left;\">Brenda</td><td style=\"text-align:center;\">Trava <strong>Hacker</strong></td><td style=\"text-align:right;\">Ativa</td></tr><tr><td style=\"text-align:left;\">Safira</td><td style=\"text-align:center;\">Produtora</td><td style=\"text-align:right;\">Aquendada</td></tr></tbody></table></div>\n<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">Simples</th><th style=\"text-align:left;\">Sem alinhamento</th></tr></thead><tbody><tr><td style=\"text-align:left;\">a</td><td style=\"text-align:left;\">b</td></tr></tbody></table></div>\n\n<p>Depois.</p>", &[]);

        // caso: codigo-cercado
        conferir("Antes.\n\n```python\ndef deboche():\n    return \"babado %% não some\"\n```\n\n```\nsem linguagem %% some? não, é código\n```\n\n    \nDepois.\n", "<p>Antes.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>PYTHON</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-python\">def deboche():\n    return &quot;babado %% não some&quot;</code></pre></div>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-text\">sem linguagem %% some? não, é código</code></pre></div>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code></code></pre></div>\n<p>Depois.</p>", &[]);

        // caso: comentarios-obsidian
        conferir("Texto antes %% comentário curto %% texto depois.\n\n%%\nBloco de comentário\nmultilinha\n%%\n\nParágrafo final%%%%vazio antes.\n", "<p>Texto antes  texto depois.</p>\n<p>Parágrafo finalvazio antes.</p>", &[]);

        // caso: math
        conferir("Veja $$x + y$$ aqui no meio.\n\n$$\n\\frac{a}{b} < c\n$$\n\nInline $e = mc^2$ e escapado \\$não é math\\$ no texto.\n", "<p>Veja $$x + y$$ aqui no meio.</p>\n<div class=\"math-block\">$$\n\\frac{a}{b} &lt; c\n$$</div>\n<p>Inline $e = mc^2$ e escapado \\$não é math\\$ no texto.</p>", &[]);

        // caso: codigo-indentado
        conferir("Texto antes.\n\n    linha de código um\n    segunda linha <b>\n\n    graph TD\n    A --> B\n    B -> C\n\nDepois.\n", "<p>Texto antes.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>DIAGRAMA</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>linha de código um\nsegunda linha &lt;b&gt;\n\ngraph TD\nA --&gt; B\nB -&gt; C</code></pre></div>\n<p>Depois.</p>", &[]);

        // caso: footnotes
        conferir("Texto com nota[^um] e outra[^rotulo].\n\n[^um]: Conteúdo da **primeira** nota.\n[^rotulo]: Nota com rótulo\n    continuação indentada da nota\ncontinuação sem indentação\n\nParágrafo final.\n", "<p>Texto com nota<sup class=\"footnote-ref\"><a href=\"#fn-um\" id=\"fnref-um\">[um]</a></sup> e outra<sup class=\"footnote-ref\"><a href=\"#fn-rotulo\" id=\"fnref-rotulo\">[rotulo]</a></sup>.</p>\n<p>Parágrafo final.</p>\n<section class=\"footnotes\"><hr><ol><li id=\"fn-um\">Conteúdo da <strong>primeira</strong> nota. <a href=\"#fnref-um\" class=\"footnote-backref\">↩</a></li><li id=\"fn-rotulo\">Nota com rótulo continuação indentada da nota continuação sem indentação <a href=\"#fnref-rotulo\" class=\"footnote-backref\">↩</a></li></ol></section>", &[]);

        // caso: hr-e-paragrafos
        conferir("Primeira linha\nsegunda linha do mesmo parágrafo\nterceira linha.\n\n---\n\n***\n\n___\n\n--\n\n---x some da saída\n\nÚltimo parágrafo.\n", "<p>Primeira linha segunda linha do mesmo parágrafo terceira linha.</p>\n<hr>\n<hr>\n<hr>\n<p>--</p>\n<p>Último parágrafo.</p>", &[]);

        // caso: vazio
        conferir("", "", &[]);

        // caso: so-frontmatter
        conferir("---\ntitle: Só Meta\n---\n", "", &[("title", "Só Meta")]);

        // caso: slugify-pesado
        conferir("# Straße und Æsop\n# Œuvre Łódź Test\n# © Símbolos & Cia €\n# 日本語のタイトル\n# Emoji 😀 no Título\n# Ünïcödé Ñandú\n# Ŋada Ħal Ŧe ſta ƒino µ\n", "<h1 id=\"strasse-und-aesop\">Straße und Æsop</h1>\n<h1 id=\"oeuvre-lod-z-test\">Œuvre Łódź Test</h1>\n<h1 id=\"c-simbolos-cia-eur\">© Símbolos & Cia €</h1>\n<h1 id=\"\">日本語のタイトル</h1>\n<h1 id=\"emoji--d-no-titulo\">Emoji 😀 no Título</h1>\n<h1 id=\"unicode-nandu\">Ünïcödé Ñandú</h1>\n<h1 id=\"ada-hal-te-sta-fino-u\">Ŋada Ħal Ŧe ſta ƒino µ</h1>", &[]);

        // caso: imagens-e-links
        conferir("![[forest_plot_iniquidades_sc_2024.png]]\n![[grafico_com_multiplos_underscores.png|Legenda do Gráfico]]\n![Imagem Padrão](subpasta/minha_foto_com_underscore.png)\n[meu_link_com_underscore](https://example.com/api_v1_path)\n![Absoluta](https://cdn.exemplo.com/foto.png)\n![Dados](data:image/png;base64,iVBORw0KGgo=)\n![Raiz](/absoluto/caminho.png)\nVeja [[pagina-interna|Rótulo Bonito]] e [[outra-pagina]].\n", "<p><img src=\"assets/forest_plot_iniquidades_sc_2024.png\" alt=\"forest_plot_iniquidades_sc_2024.png\" loading=\"lazy\"> <img src=\"assets/grafico_com_multiplos_underscores.png\" alt=\"Legenda do Gráfico\" loading=\"lazy\"> <img src=\"assets/minha_foto_com_underscore.png\" alt=\"Imagem Padrão\" loading=\"lazy\"> <a href=\"https://example.com/api_v1_path\" target=\"_blank\" rel=\"noopener noreferrer\">meu_link_com_underscore</a> <img src=\"https://cdn.exemplo.com/foto.png\" alt=\"Absoluta\" loading=\"lazy\"> <img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"Dados\" loading=\"lazy\"> <img src=\"/absoluto/caminho.png\" alt=\"Raiz\" loading=\"lazy\"> Veja <a href=\"pagina-interna\">Rótulo Bonito</a> e <a href=\"outra-pagina\">outra-pagina</a>.</p>", &[]);

        // caso: cerca-diagrama
        conferir("```mermaid\ngraph TD\nA --> B\n```\n\n```graph\nA -> B\n```\n\n    sequenceDiagram\n    A->>B: oi\n\nTexto.\n", "<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>MERMAID</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-mermaid\">graph TD\nA --&gt; B</code></pre></div>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>GRAPH</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-graph\">A -&gt; B</code></pre></div>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>sequenceDiagram\nA-&gt;&gt;B: oi</code></pre></div>\n<p>Texto.</p>", &[]);

        // caso: listas-aninhadas-e-citacao-longa
        conferir("- pai\n  - filho indentado\n  - outro filho\n- pai dois\n\n> citação\n> - lista dentro da citação\n> - segundo\n\n1) parêntese não é lista\n2) nem este\n", "<ul>\n<li>pai</li>\n<li>filho indentado</li>\n<li>outro filho</li>\n<li>pai dois</li>\n</ul>\n<blockquote>citação<br>- lista dentro da citação<br>- segundo</blockquote>\n<p>1) parêntese não é lista 2) nem este</p>", &[]);

        // caso: tabela-sem-corpo-e-alinhamentos
        conferir("| A | B | C |\n| --- | --- | --- |\n\n| X |\n| :---: |\n| 1 |\n", "<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">A</th><th style=\"text-align:left;\">B</th><th style=\"text-align:left;\">C</th></tr></thead><tbody></tbody></table></div>\n<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:center;\">X</th></tr></thead><tbody><tr><td style=\"text-align:center;\">1</td></tr></tbody></table></div>", &[]);

        // caso: frontmatter-yaml-variantes
        conferir("---\ntags: [um, dois]\naninhado: valor: com: muitos: pontos\nnumero: 42\naspas simples: 'valor'\nlista:\n  - item\n---\n\nCorpo.\n", "<p>Corpo.</p>", &[("tags", "[um, dois]"), ("aninhado", "valor: com: muitos: pontos"), ("numero", "42"), ("aspas simples", "valor"), ("lista", "")]);

        // caso: crlf-titulo
        conferir("linha um\n\n## Título\n\nTexto com **negrito**.", "<p>linha um</p>\n<h2 id=\"titulo\">Título</h2>\n<p>Texto com <strong>negrito</strong>.</p>", &[]);

        conferir_inline(
            "<b>negrito html</b> e **markdown** e <a href=\"x_y\">link</a>",
            "<b>negrito html</b> e <strong>markdown</strong> e <a href=\"x_y\">link</a>",
        );
        conferir_inline(
            "`$nao_eh_math$` e $x+1$ e `$*` fim",
            "<code>$nao_eh_math$</code> e $x+1$ e <code>$*</code> fim",
        );
        conferir_inline("a_b_c e _itálico_ e *outro* e **forte** __também__ ~~risco~~ ==marca== [^n1]", "a_b_c e <em>itálico</em> e <em>outro</em> e <strong>forte</strong> <strong>também</strong> <del>risco</del> <mark>marca</mark> <sup class=\"footnote-ref\"><a href=\"#fn-n1\" id=\"fnref-n1\">[n1]</a></sup>");
        conferir_inline(
            "sem fechar **negrito e $quase math",
            "sem fechar **negrito e $quase math",
        );
        conferir_inline("![[img.png]] [[pagina|Rótulo]] [txt](http://x.y/c_d) ![alt](foto.png)", "<img src=\"assets/img.png\" alt=\"img.png\" loading=\"lazy\"> <a href=\"pagina\">Rótulo</a> <a href=\"http://x.y/c_d\" target=\"_blank\" rel=\"noopener noreferrer\">txt</a> <img src=\"assets/foto.png\" alt=\"alt\" loading=\"lazy\">");
        conferir_inline("preço \\$5 e $a\\$b$ fim", "preço \\$5 e $a\\$b$ fim");
        conferir_inline("", "");
        conferir_inline(
            "um *dois **três** quatro* cinco",
            "um <em>dois <strong>três</strong> quatro</em> cinco",
        );
        conferir_inline("==marca com *itálico* dentro== e ~~risco **forte**~~", "<mark>marca com <em>itálico</em> dentro</mark> e <del>risco <strong>forte</strong></del>");
        conferir_inline("[^a] e [^b:] e texto [link](url \"título\") fim", "<a href=\"url &quot;título&quot;\" target=\"_blank\" rel=\"noopener noreferrer\">^a] e <sup class=\"footnote-ref\"><a href=\"#fn-b:\" id=\"fnref-b:\">[b:]</a></sup> e texto [link</a> fim");
        conferir_inline("x < y & \"aspas\" 'simples'", "x < y & \"aspas\" 'simples'");
        conferir_inline(
            "$\\alpha + \\beta$ e $$não inline$$ aqui",
            "$\\alpha + \\beta$ e $$não inline$$ aqui",
        );
    }
    #[test]
    fn analisar_bateria_de_borda() {
        // caso: cerca-sem-fechar
        conferir("Antes.\n\n```python\ncodigo sem fechar\nultima linha", "<p>Antes.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>PYTHON</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code class=\"language-python\">codigo sem fechar\nultima linha</code></pre></div>", &[]);

        // caso: math-unica-curta
        conferir("$$x$$\n", "<div class=\"math-block\">$$x$$</div>", &[]);

        // caso: math-unica-vazia
        conferir("$$$$\n", "<div class=\"math-block\">$$\n\n$$</div>", &[]);

        // caso: math-unica-6
        conferir(
            "$$ab$$\n\nTexto.\n",
            "<div class=\"math-block\">$$ab$$</div>\n<p>Texto.</p>",
            &[],
        );

        // caso: math-bloco-sem-fechar
        conferir(
            "$$\nx + y\nultima",
            "<div class=\"math-block\">$$\nx + y\nultima\n$$</div>",
            &[],
        );

        // caso: callout-fim
        conferir("Texto.\n\n> [!NOTE] Fim\n> corpo final", "<p>Texto.</p>\n<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Fim</span></div><div class=\"callout-content\"><p>corpo final</p></div></div>", &[]);

        // caso: callout-titulo-curto-interrogacao
        conferir("> [!NOTE] Curto? o resto segue\n> Corpo.\n", "<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Curto? o resto segue</span></div><div class=\"callout-content\"><p>Corpo.</p></div></div>", &[]);

        // caso: callout-titulo-40
        conferir("> [!NOTE] Resultado: dados coletados no campo hoje\n> Corpo.\n", "<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Resultado: dados coletados no campo hoje</span></div><div class=\"callout-content\"><p>Corpo.</p></div></div>", &[]);

        // caso: callout-titulo-41
        conferir("> [!NOTE] Resultado: dados coletados no campo hojes\n> Corpo.\n", "<div class=\"callout callout-note\"><div class=\"callout-title\"><span class=\"callout-icon\"><svg viewBox=\"0 0 24 24\" width=\"18\" height=\"18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"><path d=\"M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z\"/><path d=\"m15 5 4 4\"/></svg></span><span class=\"callout-title-text\">Resultado:</span></div><div class=\"callout-content\"><p>dados coletados no campo hojes Corpo.</p></div></div>", &[]);

        // caso: citacao-fim
        conferir(
            "Texto.\n\n> citação um\n> citação dois",
            "<p>Texto.</p>\n<blockquote>citação um<br>citação dois</blockquote>",
            &[],
        );

        // caso: tabela-linha-solta
        conferir("| A | B |\n| --- | --- |\n| 1 | 2 |\n| solta sem fechar\nTexto depois.\n", "<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">A</th><th style=\"text-align:left;\">B</th></tr></thead><tbody><tr><td style=\"text-align:left;\">1</td><td style=\"text-align:left;\">2</td></tr></tbody></table></div>\n<p>Texto depois.</p>", &[]);

        // caso: tabela-linha-invertida
        conferir("| A |\n| --- |\nfecha |\nTexto.\n", "<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">A</th></tr></thead><tbody></tbody></table></div>\n<p>fecha | Texto.</p>", &[]);

        // caso: tabela-fim
        conferir("| A | B |\n| --- | --- |\n| 1 | 2 |", "<div class=\"table-wrapper\"><table><thead><tr><th style=\"text-align:left;\">A</th><th style=\"text-align:left;\">B</th></tr></thead><tbody><tr><td style=\"text-align:left;\">1</td><td style=\"text-align:left;\">2</td></tr></tbody></table></div>", &[]);

        // caso: indentado-com-branco
        conferir("Texto.\n\n    codigo um\n\n    codigo dois\n\nFim.\n", "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo um\n\ncodigo dois</code></pre></div>\n<p>Fim.</p>", &[]);

        // caso: indentado-intercalado
        conferir("Texto.\n\n    codigo um\nlinha comum no meio\n    codigo dois\n\nFim.\n", "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo um\nlinha comum no meio\ncodigo dois</code></pre></div>\n<p>Fim.</p>", &[]);

        // caso: indentado-diagrama-solto
        conferir("Texto.\n\n    codigo um\ngraph TD\n\nFim.\n", "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo um</code></pre></div>\n<p>graph TD</p>\n<p>Fim.</p>", &[]);

        // caso: indentado-fim
        conferir("Texto.\n\n    codigo final", "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo final</code></pre></div>", &[]);

        // caso: footnote-fim
        conferir("Texto[^a].\n\n[^a]: nota final\n    continuação indentada", "<p>Texto<sup class=\"footnote-ref\"><a href=\"#fn-a\" id=\"fnref-a\">[a]</a></sup>.</p>\n<section class=\"footnotes\"><hr><ol><li id=\"fn-a\">nota final continuação indentada <a href=\"#fnref-a\" class=\"footnote-backref\">↩</a></li></ol></section>", &[]);

        // caso: lista-espacos-fecha — linha só de espaços (4) fecha a lista
        // aberta e é consumida por esse ramo: NÃO pode virar bloco de código
        // indentado vazio na reprocessagem (mira o i += 1 do fecha-lista,
        // 1326; com *= a linha é relida e o ramo 8.5 a captura como código).
        conferir(
            "- item\n    \nDepois.\n",
            "<ul>\n<li>item</li>\n</ul>\n<p>Depois.</p>",
            &[],
        );

        // caso: lista-espacos-fim — idem com a linha de espaços no EOF.
        conferir("- item\n    ", "<ul>\n<li>item</li>\n</ul>", &[]);

        // caso: indentado-branco-no-fim — bloco indentado seguido de linha
        // em branco no EOF: a sondagem k do ramo 8.5 para em k == total sem
        // indexar linhas[k] (mira os < de 1344:29 e 1347:26; com == ou <=
        // a leitura de linhas[total] estoura).
        conferir(
            "Texto.\n\n    codigo\n\n",
            "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo</code></pre></div>",
            &[],
        );

        // caso: indentado-dois-brancos — duas linhas em branco DENTRO do
        // bloco indentado pertencem ao bloco (a sondagem k pula as duas;
        // mira 1344:29 > e o laço k += 1 de 1345:27).
        conferir(
            "Texto.\n\n    codigo um\n\n\n    codigo dois\n\nFim.\n",
            "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo um\n\n\ncodigo dois</code></pre></div>\n<p>Fim.</p>",
            &[],
        );

        // caso: indentado-comum-ate-o-fim — linhas comuns após o código até
        // o EOF, sem branco: a sondagem k de 1358:29 para em k == total
        // sem indexar linhas[k] (com <= estoura).
        conferir(
            "Texto.\n\n    codigo\nlinha comum\noutra comum",
            "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo</code></pre></div>\n<p>linha comum outra comum</p>",
            &[],
        );

        // caso: indentado-duas-comuns — duas linhas comuns seguidas após o
        // código, sem indentada depois: o bloco fecha na primeira (a
        // sondagem k de 1363:27 precisa ANDAR até o branco; com -= ela
        // volta e acha a linha de código anterior como “indentada depois”).
        conferir(
            "Texto.\n\n    codigo\nlinha um\nlinha dois\n\nFim.\n",
            "<p>Texto.</p>\n<div class=\"code-block-wrapper\"><div class=\"code-block-header\"><span>TEXT</span><button type=\"button\" class=\"btn-copy-code\" onclick=\"copyCode(this)\">Copiar</button></div><pre><code>codigo</code></pre></div>\n<p>linha um linha dois</p>\n<p>Fim.</p>",
            &[],
        );
    }
    // ─── Reforço da ph7 (rodada 2): baterias diretas das funções do
    // markdown.rs que os unitários não alcançavam. Cada bateria nasceu
    // dos mutantes perdidos do levantamento da rodada 2 (961 mutantes,
    // 201 perdidos no levantamento) — os casos são as bordas exatas que
    // distinguem cada mutante, conferidos contra o comportamento do
    // código (paridade com o PHP provada pela suíte de integração).

    #[test]
    fn escapar_sem_aspas_direto() {
        // Os braços '&' e '>' não eram exercitados por nenhum unitário.
        assert_eq!(
            escapar_sem_aspas("a & b < c > d"),
            "a &amp; b &lt; c &gt; d"
        );
        assert_eq!(escapar_sem_aspas(""), "");
    }

    #[test]
    fn escapar_json_php_espaco_nao_escapa() {
        // O guarda é `< 0x20`: o espaço (0x20) passa cru.
        assert_eq!(escapar_json_php("a b"), "a b");
    }

    #[test]
    fn achar_guardas() {
        // A guarda da linha 120: inicio além do fim, agulha vazia e
        // palheiro menor que a agulha — e o caso de igualdade de
        // tamanhos, único ponto em que `<` e `<=`/`==` divergem.
        assert_eq!(achar(b"abc", 5, b"a"), None);
        assert_eq!(achar(b"abc", 0, b""), None);
        assert_eq!(achar(b"abc", 0, b"abc"), Some(0));
        assert_eq!(achar(b"abc", 1, b"bc"), Some(1));
        assert_eq!(achar(b"abc", 0, b"abcd"), None);
        assert_eq!(achar(b"abc", 3, b"a"), None);
    }

    #[test]
    fn mapa_obter_busca_por_chave_exata() {
        // A função inteira passava sem unitário (só a integração a via).
        let mapa = vec![
            ("title".to_string(), "Olá".to_string()),
            ("theme".to_string(), "zine".to_string()),
        ];
        assert_eq!(mapa_obter(&mapa, "title"), Some("Olá"));
        assert_eq!(mapa_obter(&mapa, "theme"), Some("zine"));
        assert_eq!(mapa_obter(&mapa, "ausente"), None);
        assert_eq!(mapa_obter(&[], "title"), None);
    }

    #[test]
    fn mapa_acentos_tabela() {
        assert_eq!(mapa_acentos('á'), Some('a'));
        assert_eq!(mapa_acentos('Ä'), Some('a'));
        assert_eq!(mapa_acentos('é'), Some('e'));
        assert_eq!(mapa_acentos('í'), Some('i'));
        assert_eq!(mapa_acentos('õ'), Some('o'));
        assert_eq!(mapa_acentos('ü'), Some('u'));
        assert_eq!(mapa_acentos('ç'), Some('c'));
        assert_eq!(mapa_acentos('Ç'), Some('c'));
        assert_eq!(mapa_acentos('ñ'), Some('n'));
        assert_eq!(mapa_acentos('Ñ'), Some('n'));
        assert_eq!(mapa_acentos('z'), None);
    }

    #[test]
    fn passo_codigo_crases_vazias() {
        // Crases vazias (fim == i + 1) NÃO protegem: só 1+ caracteres.
        let mut g = Vec::new();
        assert_eq!(passo_codigo("``", &mut g), "``");
        assert!(g.is_empty());
        let mut g2 = Vec::new();
        assert_eq!(passo_codigo("`x`", &mut g2), "\u{1b}CODE0X\u{1b}");
        assert_eq!(g2.len(), 1);
        assert_eq!(g2[0].1, "<code>x</code>");
    }

    #[test]
    fn passo_math_bateria() {
        // Abertura no meio do texto, precedida de caractere comum.
        let mut g = Vec::new();
        assert_eq!(passo_math("a $x$ b", &mut g), "a \u{1b}MATH0X\u{1b} b");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].1, "$x$");
        // `\$` não abre.
        let mut g2 = Vec::new();
        assert_eq!(passo_math("\\$x$", &mut g2), "\\$x$");
        assert!(g2.is_empty());
        // `$$` não abre (o segundo lookahead barra).
        let mut g3 = Vec::new();
        assert_eq!(passo_math("$$", &mut g3), "$$");
        assert!(g3.is_empty());
        // O fechamento é o primeiro `$` NÃO escapado: `\$` interno não fecha.
        let mut g4 = Vec::new();
        assert_eq!(passo_math("$x\\$y$", &mut g4), "\u{1b}MATH0X\u{1b}");
        assert_eq!(g4.len(), 1);
        assert_eq!(g4[0].1, "$x\\$y$");
        // `$` solto no fim fica literal.
        let mut g5 = Vec::new();
        assert_eq!(passo_math("a $", &mut g5), "a $");
        assert!(g5.is_empty());
    }

    #[test]
    fn achar_rotulo_destino_rotulo_com_parentese() {
        // Um `)` dentro do rótulo não pode fechar o destino: a busca do
        // `)` de fechamento começa em k + 2, depois do `](`.
        assert_eq!(achar_rotulo_destino("a)b](x)", 0), Some((7, "a)b", "x")));
        assert_eq!(
            achar_rotulo_destino("rotulo](dest)", 0),
            Some((13, "rotulo", "dest"))
        );
        assert_eq!(achar_rotulo_destino("sem destino", 0), None);
    }

    #[test]
    fn passo_wikilink_meio_do_texto() {
        // O conteúdo começa em i + 2 (depois do `[[`), mesmo com texto antes.
        assert_eq!(
            passo_wikilink("ver [[pagina|rótulo]] fim"),
            "ver <a href=\"pagina\">rótulo</a> fim"
        );
        assert_eq!(
            passo_wikilink("[[pagina]]"),
            "<a href=\"pagina\">pagina</a>"
        );
    }

    #[test]
    fn passo_nota_ref_bateria() {
        // Id vazio não substitui.
        assert_eq!(passo_nota_ref("[^]"), "[^]");
        assert_eq!(passo_nota_ref("ab [^]"), "ab [^]");
        // Um `]` antes da referência não pode ser o fechamento dela.
        assert_eq!(
            passo_nota_ref("ver ] [^nota] fim"),
            "ver ] <sup class=\"footnote-ref\"><a href=\"#fn-nota\" id=\"fnref-nota\">[nota]</a></sup> fim"
        );
    }

    #[test]
    fn passo_proteger_html_bateria() {
        // Tag vazia `<>` não protege (a guarda exige fim > i + 1).
        let mut g = Vec::new();
        assert_eq!(passo_proteger_html("<>", &mut g), "<>");
        assert!(g.is_empty());
        // Tag de verdade protege e guarda o trecho cru.
        let mut g2 = Vec::new();
        assert_eq!(
            passo_proteger_html("a <b> c", &mut g2),
            "a \u{1b}HTML0X\u{1b} c"
        );
        assert_eq!(g2.len(), 1);
        assert_eq!(g2[0].1, "<b>");
    }

    #[test]
    fn passo_italico_bateria() {
        // Delimitador no fim do texto: nada abre (e nada indexa além).
        assert_eq!(passo_italico("a *", b'*'), "a *");
        assert_eq!(passo_italico("a _", b'_'), "a _");
        // Fecha no delimitador certo mesmo com pontuação no conteúdo.
        assert_eq!(passo_italico("*(a)*", b'*'), "<em>(a)</em>");
        // O caso comum.
        assert_eq!(passo_italico("*a*", b'*'), "<em>a</em>");
        assert_eq!(passo_italico("x *a* y", b'*'), "x <em>a</em> y");
    }

    #[test]
    fn analisar_yaml_comentario_com_dois_pontos() {
        // Linha de comentário é pulada MESMO contendo ':'.
        assert_eq!(
            analisar_yaml_simples("# titulo: x\ntitle: Real"),
            vec![("title".to_string(), "Real".to_string())]
        );
        assert_eq!(
            analisar_yaml_simples("\n# solto\nchave: valor"),
            vec![("chave".to_string(), "valor".to_string())]
        );
    }

    #[test]
    fn motor_diagrama_tabela_completa() {
        // A tabela $diagramEngines inteira, que nenhum unitário tocava.
        assert_eq!(
            motor_diagrama("pedtools"),
            Some(("pedtools", "HEREDOGRAMA (PEDTOOLS)"))
        );
        assert_eq!(
            motor_diagrama("kinship2"),
            Some(("kinship2", "HEREDOGRAMA (KINSHIP2)"))
        );
        assert_eq!(
            motor_diagrama("openchemlib"),
            Some(("openchemlib", "QUÍMICA (OPENCHEMLIB)"))
        );
        assert_eq!(
            motor_diagrama("openbabel"),
            Some(("openbabel", "QUÍMICA (OPENBABEL)"))
        );
        assert_eq!(motor_diagrama("table"), Some(("table", "TABELA ACADÊMICA")));
        assert_eq!(motor_diagrama("d2"), Some(("d2", "DIAGRAMA D2")));
        assert_eq!(motor_diagrama("plantuml"), Some(("plantuml", "PLANTUML")));
        assert_eq!(motor_diagrama("graphviz"), Some(("graphviz", "GRAPHVIZ")));
        assert_eq!(motor_diagrama("mermaid"), Some(("mermaid", "MERMAID")));
        assert_eq!(motor_diagrama("desconhecida"), None);
        assert_eq!(motor_diagrama(""), None);
    }

    #[test]
    fn cabecalho_callout_bateria() {
        let tupla = |t: &str, s: &str, r: &str| Some((t.to_string(), s.to_string(), r.to_string()));
        assert_eq!(cabecalho_callout("> [!note]"), tupla("note", "", ""));
        assert_eq!(
            cabecalho_callout("> [!NOTE]+ Título"),
            tupla("note", "+", "Título")
        );
        assert_eq!(cabecalho_callout("> [!note]-"), tupla("note", "-", ""));
        assert_eq!(cabecalho_callout(">[!note]"), tupla("note", "", ""));
        assert_eq!(cabecalho_callout(">  [!note]"), tupla("note", "", ""));
        // A varredura final tira espaços E tabs antes do resto.
        assert_eq!(
            cabecalho_callout("> [!note]   Título"),
            tupla("note", "", "Título")
        );
        assert_eq!(
            cabecalho_callout("> [!note]\t Título"),
            tupla("note", "", "Título")
        );
        // Bordas que não são callout.
        assert_eq!(cabecalho_callout("> "), None);
        assert_eq!(cabecalho_callout("> [!ab"), None);
        assert_eq!(cabecalho_callout("x [!note]"), None);
        assert_eq!(cabecalho_callout("> [note]"), None);
        assert_eq!(cabecalho_callout("> [!]"), None);
        assert_eq!(cabecalho_callout("> [!note"), None);
        assert_eq!(cabecalho_callout(""), None);
    }

    #[test]
    fn dividir_por_delimitador_bateria() {
        // Delimitador no fim (resto vazio): None.
        assert_eq!(dividir_por_delimitador("abc|", '|'), None);
        // O `\s+` guloso devolve UM espaço pro corpo.
        assert_eq!(
            dividir_por_delimitador("a|  ", '|'),
            Some(("a|".to_string(), " ".to_string()))
        );
        assert_eq!(
            dividir_por_delimitador("a| b", '|'),
            Some(("a|".to_string(), "b".to_string()))
        );
        // Delimitador sem espaço depois não divide.
        assert_eq!(dividir_por_delimitador("a|b", '|'), None);
    }

    #[test]
    fn dividir_por_negrito_bateria() {
        // Texto terminando em espaço: a varredura para em j == len.
        assert_eq!(dividir_por_negrito("titulo "), None);
        assert_eq!(
            dividir_por_negrito("titulo **x**"),
            Some(("titulo".to_string(), "**x**".to_string()))
        );
    }

    #[test]
    fn dividir_por_palavra_chave_bateria() {
        // Título terminando em espaço após prefixo válido.
        assert_eq!(dividir_por_palavra_chave("Artigos "), None);
        // Palavra-chave no fim exato do texto: falta o espaço depois.
        assert_eq!(dividir_por_palavra_chave("Artigos Em"), None);
        // O caso positivo.
        assert_eq!(
            dividir_por_palavra_chave("Resumo do artigo Em algum lugar"),
            Some(("Resumo do artigo".to_string(), "Em algum lugar".to_string()))
        );
    }

    #[test]
    fn titulo_de_secao_bateria() {
        // Nem nível 0 (sem '#') nem nível 7 passam.
        assert_eq!(titulo_de_secao(" abc"), None);
        assert_eq!(titulo_de_secao("####### x"), None);
        // Só '#' e espaços: título vazio, nível válido.
        assert_eq!(titulo_de_secao("## "), Some((2, String::new())));
        // O \f é espaço pro PCRE (\s) mas NÃO pro trim do PHP: quem
        // tira ele do título é a varredura de espaços, não o aparar.
        assert_eq!(titulo_de_secao("#\u{c}x"), Some((1, "x".to_string())));
        assert_eq!(titulo_de_secao("# Título"), Some((1, "Título".to_string())));
        assert_eq!(titulo_de_secao("#Sem"), None);
    }

    #[test]
    fn item_de_lista_bateria() {
        // Marcador sozinho no fim da linha.
        assert_eq!(item_de_lista("-"), None);
        assert_eq!(item_de_lista("- "), Some((false, String::new())));
        // '.' inicial não é item numerado.
        assert_eq!(item_de_lista(". abc"), None);
        // Só dígitos, sem '.'.
        assert_eq!(item_de_lista("123"), None);
        // Dígitos e '.' no fim, sem o espaço exigido.
        assert_eq!(item_de_lista("1."), None);
        assert_eq!(item_de_lista("1.x"), None);
        // Numerada com o espaço e nada depois.
        assert_eq!(item_de_lista("1. "), Some((true, String::new())));
        // Os casos comuns.
        assert_eq!(item_de_lista("- item"), Some((false, "item".to_string())));
        assert_eq!(item_de_lista("2. item"), Some((true, "item".to_string())));
        assert_eq!(
            item_de_lista("  - recuado"),
            Some((false, "recuado".to_string()))
        );
    }

    #[test]
    fn item_de_tarefa_bateria() {
        // Caixa incompleta ou com caractere fora de {' ', 'x', 'X'}.
        assert_eq!(item_de_tarefa("[x"), None);
        assert_eq!(item_de_tarefa("[a] texto"), None);
        // Caixa fechada sem o espaço e o texto depois.
        assert_eq!(item_de_tarefa("[x]"), None);
        // Caixa com espaço final e texto vazio.
        assert_eq!(item_de_tarefa("[ ] "), Some((false, String::new())));
        assert_eq!(
            item_de_tarefa("[x] feito"),
            Some((true, "feito".to_string()))
        );
        assert_eq!(
            item_de_tarefa("[ ] por fazer"),
            Some((false, "por fazer".to_string()))
        );
        assert_eq!(
            item_de_tarefa("[X] feito"),
            Some((true, "feito".to_string()))
        );
    }

    #[test]
    fn parece_diagrama_bateria() {
        // Cada marca isolada basta (a cadeia é um OU de contains).
        for marca in ["-->", "->", "--", "\\", "/", "|"] {
            assert!(parece_diagrama(marca), "marca: {marca}");
            assert!(parece_diagrama_ascii(marca), "marca ascii: {marca}");
        }
        assert!(!parece_diagrama("texto comum"));
        assert!(!parece_diagrama_ascii("texto comum"));
        // Colchetes: '[' com ']' depois.
        assert!(parece_diagrama("[a]"));
        assert!(!parece_diagrama("[a"));
        // Um ']' sem '[' antes não é diagrama.
        assert!(!parece_diagrama("a]b"));
    }

    #[test]
    fn prefixo_de_bloco_bateria() {
        // Só '#'s: a varredura de cercas chega em len sem espaço depois.
        assert!(!prefixo_de_bloco("###", false));
        assert!(prefixo_de_bloco("> ", false));
        assert!(prefixo_de_bloco("- ", false));
        // Só dígitos: a varredura chega em len.
        assert!(!prefixo_de_bloco("123", false));
        // Numerada de verdade.
        assert!(prefixo_de_bloco("1. ", false));
        // '.' inicial não é prefixo numerado.
        assert!(!prefixo_de_bloco(". ", false));
        // '.' no fim exato: falta o espaço depois.
        assert!(!prefixo_de_bloco("1.", false));
        // Os demais ramos.
        assert!(prefixo_de_bloco("# ", false));
        assert!(prefixo_de_bloco("```", false));
        assert!(prefixo_de_bloco("---", false));
        assert!(prefixo_de_bloco("|", false));
        assert!(prefixo_de_bloco("$$", false));
        assert!(prefixo_de_bloco("[^", false));
        assert!(!prefixo_de_bloco("texto", false));
        // Indentado só conta na versão do parágrafo.
        assert!(prefixo_de_bloco("    ", true));
        assert!(!prefixo_de_bloco("    ", false));
    }

    #[test]
    fn definicao_footnote_bateria() {
        // Chave vazia ou sem ':' depois do ']' não definem.
        assert_eq!(definicao_footnote("[^]: corpo"), None);
        assert_eq!(definicao_footnote("[^a] x"), None);
        // ':' e espaços até o fim: corpo vazio.
        assert_eq!(
            definicao_footnote("[^a]: "),
            Some(("a".to_string(), String::new()))
        );
        assert_eq!(
            definicao_footnote("[^a]: corpo"),
            Some(("a".to_string(), "corpo".to_string()))
        );
    }

    #[test]
    fn tirar_tags_bateria() {
        // Comentário HTML some inteiro, o texto em volta fica.
        assert_eq!(tirar_tags("a <!-- comentario --> b"), "a  b");
        // Bloco `<? ?>` idem.
        assert_eq!(tirar_tags("a <?php echo 1; ?> b"), "a  b");
        // O `<?` fora do índice 2: a busca do `?>` parte de i + 2 (com
        // i * 2 a base muda e o pouso cai um byte antes, no '>').
        assert_eq!(tirar_tags("ab <?php x ?> y"), "ab  y");
        // `>` dentro de aspas não fecha a tag.
        assert_eq!(tirar_tags("<a href=\"x>y\">z"), "z");
        assert_eq!(tirar_tags("<a href='x>y'>z"), "z");
        // Tag comum some, o texto fica.
        assert_eq!(tirar_tags("<b>x"), "x");
        assert_eq!(tirar_tags("<p>Olá <b>mundo</b></p>"), "Olá mundo");
        // Sem fechamento, a tag engole o resto.
        assert_eq!(tirar_tags("a <abc"), "a ");
        assert_eq!(tirar_tags("a <!-- sem fim"), "a ");
        assert_eq!(tirar_tags("a <? sem fim"), "a ");
        assert_eq!(tirar_tags("sem tags"), "sem tags");
    }

    #[test]
    fn icone_callout_bateria() {
        // Cada braço tem ícone próprio (diferente do fallback "note");
        // os aliases de um braço devolvem o mesmo ícone.
        let nota = icone_callout("note");
        for tipo in [
            "todo", "success", "question", "failure", "bug", "example", "quote",
        ] {
            assert_ne!(icone_callout(tipo), nota, "tipo: {tipo}");
        }
        assert_eq!(icone_callout("check"), icone_callout("success"));
        assert_eq!(icone_callout("done"), icone_callout("success"));
        assert_eq!(icone_callout("help"), icone_callout("question"));
        assert_eq!(icone_callout("faq"), icone_callout("question"));
        assert_eq!(icone_callout("fail"), icone_callout("failure"));
        assert_eq!(icone_callout("missing"), icone_callout("failure"));
        assert_eq!(icone_callout("cite"), icone_callout("quote"));
        // Desconhecido cai no "note".
        assert_eq!(icone_callout("inexistente"), nota);
    }

    #[test]
    fn remover_declaracao_bateria() {
        // O primeiro '>' sem '?' antes não fecha o prólogo: nada sai.
        assert_eq!(
            remover_declaracao("ab<?xml>zz?>w", "<?xml", true),
            "ab<?xml>zz?>w"
        );
        // O caso normal: prólogo bem formado some.
        assert_eq!(
            remover_declaracao("<?xml version=\"1.0\"?>texto", "<?xml", true),
            "texto"
        );
        // Sem exigir '?', o primeiro '>' fecha.
        assert_eq!(
            remover_declaracao("<!DOCTYPE svg>texto", "<!doctype", false),
            "texto"
        );
        assert_eq!(
            remover_declaracao("texto puro", "<?xml", true),
            "texto puro"
        );
    }

    #[test]
    fn formatar_data_fronteiras() {
        // Valores conferidos no PHP 8.5 real (date('Y-m-d H:i:s', $e)).
        // As três primeiras são as bordas que distinguem os termos de
        // correção de Hinnant (doe/36_524 e doe/146_096).
        assert_eq!(formatar_data(-59_006_361_600), "0100-03-01 00:00:00");
        assert_eq!(formatar_data(-62_035_891_200), "0004-02-29 00:00:00");
        assert_eq!(formatar_data(-62_162_035_200), "0000-03-01 00:00:00");
        assert_eq!(formatar_data(-62_167_219_200), "0000-01-01 00:00:00");
        assert_eq!(formatar_data(-62_161_948_800), "0000-03-02 00:00:00");
        assert_eq!(formatar_data(-2_208_988_800), "1900-01-01 00:00:00");
        assert_eq!(formatar_data(4_102_444_800), "2100-01-01 00:00:00");
        assert_eq!(formatar_data(13_574_563_200), "2400-02-29 00:00:00");
        assert_eq!(formatar_data(1_893_456_000), "2030-01-01 00:00:00");
        assert_eq!(formatar_data(253_402_300_799), "9999-12-31 23:59:59");
    }

    #[test]
    fn agora_epoch_perto_de_agora() {
        let antes = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let valor = agora_epoch();
        let depois = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        assert!(antes <= valor && valor <= depois);
    }

    #[test]
    fn renderizar_pagina_tema_e_conteudo() {
        // A página inteira (molde + corpo + tema), que nenhum unitário
        // chamava: os temas acad e zine saem no data-theme do molde.
        let base = OpcoesMarkdown {
            criado_em: Some(1_735_689_600),
            slug: Some("doc".to_string()),
            ..Default::default()
        };
        let acad = renderizar_pagina(
            "# Título\n\nTexto.",
            &OpcoesMarkdown {
                tema_padrao: Some("acad".to_string()),
                ..base.clone()
            },
        );
        // A asserção é na tag <html> inteira: o CSS do molde cita os
        // dois temas em seletores, então um contains solto de
        // data-theme="acad" passaria até com o tema trocado.
        assert!(
            acad.contains("<html lang=\"pt-BR\" data-theme=\"acad\">"),
            "tema acad: {acad:.80}"
        );
        assert!(acad.contains("<h1 id=\"titulo\">Título</h1>"));
        let zine = renderizar_pagina("# Título\n\nTexto.", &base);
        assert!(
            zine.contains("<html lang=\"pt-BR\" data-theme=\"zine\">"),
            "tema zine: {zine:.80}"
        );
        assert!(zine.contains("2025-01-01 00:00:00"));
    }

    #[test]
    fn json_espacos_entre_tokens() {
        // O pular_espaco roda antes de cada token, não só no começo.
        assert_eq!(
            analisar_json(" { \"a\" : [ 1 , 2 ] } "),
            Some(JsonValor::Objeto(vec![(
                "a".to_string(),
                JsonValor::Lista(vec![JsonValor::Numero(1.0), JsonValor::Numero(2.0)]),
            )]))
        );
        assert_eq!(
            analisar_json("[ true , false ]"),
            Some(JsonValor::Lista(vec![
                JsonValor::Logico(true),
                JsonValor::Logico(false),
            ]))
        );
    }

    #[test]
    fn json_literais_e_colecoes_vazias() {
        // Os três literais pelos caminhos 't', 'f' e 'n' do despachante.
        let valor =
            analisar_json("{\"ok\":true,\"x\":false,\"n\":null}").expect("objeto com literais");
        assert_eq!(valor.obter("ok"), Some(&JsonValor::Logico(true)));
        assert_eq!(valor.obter("x"), Some(&JsonValor::Logico(false)));
        assert_eq!(valor.obter("n"), Some(&JsonValor::Nulo));
        assert_eq!(valor.obter("ausente"), None);
        // Objeto e lista vazios (o laço sai sem consumir item).
        assert_eq!(analisar_json("{}"), Some(JsonValor::Objeto(vec![])));
        assert_eq!(analisar_json("[]"), Some(JsonValor::Lista(vec![])));
        assert_eq!(
            analisar_json("{\"a\":{}}"),
            Some(JsonValor::Objeto(vec![(
                "a".to_string(),
                JsonValor::Objeto(vec![]),
            )]))
        );
        // Literal truncado não parseia.
        assert_eq!(analisar_json("tru"), None);
        assert_eq!(analisar_json("nul"), None);
    }

    #[test]
    fn json_numeros_sinal_e_fracao() {
        // O sinal '-' faz parte do número (e o salto dele não pode
        // engolir dígitos).
        let valor = analisar_json("{\"n\":-5}").expect("objeto com negativo");
        assert_eq!(valor.obter("n"), Some(&JsonValor::Numero(-5.0)));
        assert_eq!(analisar_json("-12.5"), Some(JsonValor::Numero(-12.5)));
        assert_eq!(analisar_json("42"), Some(JsonValor::Numero(42.0)));
        assert_eq!(analisar_json("1e3"), Some(JsonValor::Numero(1000.0)));
    }

    #[test]
    fn json_escapes_simples_decodificados() {
        // Cada braço simples da tabela de escapes do valor_texto.
        let valor = analisar_json(r#"{"s":"a\"b\\c\/d\be\ff\ng\rh\ti"}"#).expect("escapes");
        assert_eq!(
            valor.obter("s"),
            Some(&JsonValor::Texto(
                "a\"b\\c/d\u{8}e\u{c}f\ng\rh\ti".to_string()
            ))
        );
    }

    #[test]
    fn json_texto_utf8_cru_e_nao_terminado() {
        // Bytes UTF-8 crus passam pela varredura de continuação.
        let valor = analisar_json("{\"s\":\"açúcar 😀\"}").expect("utf8 cru");
        assert_eq!(
            valor.obter("s"),
            Some(&JsonValor::Texto("açúcar 😀".to_string()))
        );
        // String multibyte sem fechamento: a varredura chega no fim.
        assert_eq!(analisar_json("\"a\u{1f600}"), None);
        assert_eq!(analisar_json("\"sem fim"), None);
    }

    #[test]
    fn json_escape_unicode_hex4() {
        // \uXXXX decodifica pelo hex4; truncado, falha.
        assert_eq!(
            analisar_json("\"\\u0041\""),
            Some(JsonValor::Texto("A".to_string()))
        );
        assert_eq!(
            analisar_json("\"\\u00e7\""),
            Some(JsonValor::Texto("ç".to_string()))
        );
        assert_eq!(analisar_json("\"\\u00"), None);
        assert_eq!(analisar_json("\"\\uzzzz\""), None);
    }

    // Dublê HTTP local pro renderJoajuDiagram: um TcpListener em
    // 127.0.0.1 com respostas enlatadas consumidas na ordem das
    // conexões (status, corpo, atraso em ms). Serializa os testes que
    // mexem no ambiente (URL do Joaju e FUXICO_DISABLE_DIAGRAMS).
    static TRAVA_JOAJU: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct DubleJoaju {
        url: String,
    }

    impl DubleJoaju {
        fn novo(respostas: Vec<(u16, String, u64)>) -> DubleJoaju {
            use std::io::{Read, Write};
            let ouvinte = std::net::TcpListener::bind("127.0.0.1:0").expect("bind do dublê");
            let porta = ouvinte.local_addr().expect("porta do dublê").port();
            let fila = std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::VecDeque::from(respostas),
            ));
            std::thread::spawn(move || {
                for conexao in ouvinte.incoming() {
                    let Ok(mut fluxo) = conexao else { continue };
                    let Some((status, corpo, atraso)) =
                        fila.lock().expect("fila do dublê").pop_front()
                    else {
                        continue;
                    };
                    let fila2 = fila.clone();
                    let _ = fila2;
                    std::thread::spawn(move || {
                        // Lê o pedido inteiro (cabeçalho + corpo) antes
                        // de responder, pro cliente não tomar reset.
                        let mut cabecalho = Vec::new();
                        let mut byte = [0u8; 1];
                        while !cabecalho.ends_with(b"\r\n\r\n") {
                            match fluxo.read(&mut byte) {
                                Ok(0) | Err(_) => return,
                                Ok(_) => cabecalho.push(byte[0]),
                            }
                        }
                        let texto = String::from_utf8_lossy(&cabecalho).into_owned();
                        let tamanho: usize = texto
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse().ok())
                            })
                            .unwrap_or(0);
                        let mut corpo_req = vec![0u8; tamanho];
                        let _ = fluxo.read_exact(&mut corpo_req);
                        if atraso > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(atraso));
                        }
                        let resposta = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{corpo}",
                            corpo.len()
                        );
                        let _ = fluxo.write_all(resposta.as_bytes());
                    });
                }
            });
            DubleJoaju {
                url: format!("http://127.0.0.1:{porta}/render"),
            }
        }
    }

    fn opcoes_joaju(url: &str) -> OpcoesMarkdown {
        OpcoesMarkdown {
            url_joaju: Some(url.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn joaju_fluxo_com_duble_local() {
        let _trava = TRAVA_JOAJU.lock().expect("trava do joaju");
        // Garante ambiente limpo no começo (outros testes não leem a
        // variável, mas o processo é compartilhado).
        std::env::remove_var("FUXICO_DISABLE_DIAGRAMS");

        // 200 com html → o html volta.
        let duble = DubleJoaju::novo(vec![(200, "{\"html\":\"<svg>ok</svg>\"}".to_string(), 0)]);
        let opcoes = opcoes_joaju(&duble.url);
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            Some("<svg>ok</svg>".to_string())
        );

        // html "0" (falsy no PHP) cai pro svg; svg vazio → None.
        let duble = DubleJoaju::novo(vec![
            (
                200,
                "{\"html\":\"0\",\"svg\":\"<svg>s</svg>\"}".to_string(),
                0,
            ),
            (200, "{\"html\":\"\",\"svg\":\"\"}".to_string(), 0),
            (200, "{\"svg\":\"0\"}".to_string(), 0),
        ]);
        let opcoes = opcoes_joaju(&duble.url);
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            Some("<svg>s</svg>".to_string())
        );
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );

        // HTTP 500 → None.
        let duble = DubleJoaju::novo(vec![(500, "erro".to_string(), 0)]);
        let opcoes = opcoes_joaju(&duble.url);
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );

        // timeout_joaju = 0 significa SEM timeout: o dublê rápido responde.
        let duble = DubleJoaju::novo(vec![(
            200,
            "{\"html\":\"<svg>rapido</svg>\"}".to_string(),
            0,
        )]);
        let mut opcoes = opcoes_joaju(&duble.url);
        opcoes.timeout_joaju = Some(0);
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            Some("<svg>rapido</svg>".to_string())
        );

        // timeout de 1s contra um dublê que dorme 2s → None.
        let duble = DubleJoaju::novo(vec![(
            200,
            "{\"html\":\"<svg>lento</svg>\"}".to_string(),
            2000,
        )]);
        let mut opcoes = opcoes_joaju(&duble.url);
        opcoes.timeout_joaju = Some(1);
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );

        // desabilitar_diagramas = true nem chama o serviço.
        let mut opcoes = opcoes_joaju("http://127.0.0.1:1/render");
        opcoes.desabilitar_diagramas = true;
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );

        // A variável de ambiente: "1" desabilita; "0" NÃO desabilita.
        let duble = DubleJoaju::novo(vec![(200, "{\"html\":\"<svg>env</svg>\"}".to_string(), 0)]);
        let opcoes = opcoes_joaju(&duble.url);
        std::env::set_var("FUXICO_DISABLE_DIAGRAMS", "1");
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            None
        );
        std::env::set_var("FUXICO_DISABLE_DIAGRAMS", "0");
        assert_eq!(
            renderizar_diagrama_joaju("graphviz", "digraph{}", &opcoes),
            Some("<svg>env</svg>".to_string())
        );
        std::env::remove_var("FUXICO_DISABLE_DIAGRAMS");
    }

    /// Bateria exaustiva da `transliteracao` (fuxico#79, ph7): a
    /// tabela inteira, entrada a entrada, tal como sondada do
    /// iconv do PHP. Apagar qualquer braço do `match` (o mutante
    /// de cada entrada) faz o caractere cair no `None` do
    /// curinga — esta bateria distingue os 694 braços um a um.
    #[test]
    fn transliteracao_tabela_inteira() {
        const TABELA: &[(char, &str)] = &[
            ('\u{00a0}', " "),
            ('\u{00a1}', "!"),
            ('\u{00a2}', "c"),
            ('\u{00a3}', "lb"),
            ('\u{00a5}', "yen"),
            ('\u{00a6}', "|"),
            ('\u{00a7}', "SS"),
            ('\u{00a8}', "\""),
            ('\u{00a9}', "(c)"),
            ('\u{00aa}', "a"),
            ('\u{00ab}', "<<"),
            ('\u{00ac}', "not"),
            ('\u{00ad}', "-"),
            ('\u{00ae}', "(R)"),
            ('\u{00b0}', "^0"),
            ('\u{00b1}', "+/-"),
            ('\u{00b2}', "^2"),
            ('\u{00b3}', "^3"),
            ('\u{00b4}', "'"),
            ('\u{00b5}', "u"),
            ('\u{00b6}', "P"),
            ('\u{00b7}', "."),
            ('\u{00b8}', ","),
            ('\u{00b9}', "^1"),
            ('\u{00ba}', "o"),
            ('\u{00bb}', ">>"),
            ('\u{00bc}', " 1/4 "),
            ('\u{00bd}', " 1/2 "),
            ('\u{00be}', " 3/4 "),
            ('\u{00bf}', "?"),
            ('\u{00c0}', "`A"),
            ('\u{00c1}', "'A"),
            ('\u{00c2}', "^A"),
            ('\u{00c3}', "~A"),
            ('\u{00c4}', "\"A"),
            ('\u{00c5}', "A"),
            ('\u{00c6}', "AE"),
            ('\u{00c7}', "C"),
            ('\u{00c8}', "`E"),
            ('\u{00c9}', "'E"),
            ('\u{00ca}', "^E"),
            ('\u{00cb}', "\"E"),
            ('\u{00cc}', "`I"),
            ('\u{00cd}', "'I"),
            ('\u{00ce}', "^I"),
            ('\u{00cf}', "\"I"),
            ('\u{00d0}', "D"),
            ('\u{00d1}', "~N"),
            ('\u{00d2}', "`O"),
            ('\u{00d3}', "'O"),
            ('\u{00d4}', "^O"),
            ('\u{00d5}', "~O"),
            ('\u{00d6}', "\"O"),
            ('\u{00d7}', "x"),
            ('\u{00d8}', "O"),
            ('\u{00d9}', "`U"),
            ('\u{00da}', "'U"),
            ('\u{00db}', "^U"),
            ('\u{00dc}', "\"U"),
            ('\u{00dd}', "'Y"),
            ('\u{00de}', "Th"),
            ('\u{00df}', "ss"),
            ('\u{00e0}', "`a"),
            ('\u{00e1}', "'a"),
            ('\u{00e2}', "^a"),
            ('\u{00e3}', "~a"),
            ('\u{00e4}', "\"a"),
            ('\u{00e5}', "a"),
            ('\u{00e6}', "ae"),
            ('\u{00e7}', "c"),
            ('\u{00e8}', "`e"),
            ('\u{00e9}', "'e"),
            ('\u{00ea}', "^e"),
            ('\u{00eb}', "\"e"),
            ('\u{00ec}', "`i"),
            ('\u{00ed}', "'i"),
            ('\u{00ee}', "^i"),
            ('\u{00ef}', "\"i"),
            ('\u{00f0}', "d"),
            ('\u{00f1}', "~n"),
            ('\u{00f2}', "`o"),
            ('\u{00f3}', "'o"),
            ('\u{00f4}', "^o"),
            ('\u{00f5}', "~o"),
            ('\u{00f6}', "\"o"),
            ('\u{00f7}', ":"),
            ('\u{00f8}', "o"),
            ('\u{00f9}', "`u"),
            ('\u{00fa}', "'u"),
            ('\u{00fb}', "^u"),
            ('\u{00fc}', "\"u"),
            ('\u{00fd}', "'y"),
            ('\u{00fe}', "th"),
            ('\u{00ff}', "\"y"),
            ('\u{0100}', "A"),
            ('\u{0101}', "a"),
            ('\u{0102}', "A"),
            ('\u{0103}', "a"),
            ('\u{0104}', "A"),
            ('\u{0105}', "a"),
            ('\u{0106}', "'C"),
            ('\u{0107}', "'c"),
            ('\u{0108}', "^C"),
            ('\u{0109}', "^c"),
            ('\u{010a}', "C"),
            ('\u{010b}', "c"),
            ('\u{010c}', "C"),
            ('\u{010d}', "c"),
            ('\u{010e}', "D"),
            ('\u{010f}', "d"),
            ('\u{0110}', "D"),
            ('\u{0111}', "d"),
            ('\u{0112}', "E"),
            ('\u{0113}', "e"),
            ('\u{0114}', "E"),
            ('\u{0115}', "e"),
            ('\u{0116}', "E"),
            ('\u{0117}', "e"),
            ('\u{0118}', "E"),
            ('\u{0119}', "e"),
            ('\u{011a}', "E"),
            ('\u{011b}', "e"),
            ('\u{011c}', "^G"),
            ('\u{011d}', "^g"),
            ('\u{011e}', "G"),
            ('\u{011f}', "g"),
            ('\u{0120}', "G"),
            ('\u{0121}', "g"),
            ('\u{0122}', "G"),
            ('\u{0123}', "g"),
            ('\u{0124}', "^H"),
            ('\u{0125}', "^h"),
            ('\u{0126}', "H"),
            ('\u{0127}', "h"),
            ('\u{0128}', "~I"),
            ('\u{0129}', "~i"),
            ('\u{012a}', "I"),
            ('\u{012b}', "i"),
            ('\u{012c}', "I"),
            ('\u{012d}', "i"),
            ('\u{012e}', "I"),
            ('\u{012f}', "i"),
            ('\u{0130}', "I"),
            ('\u{0131}', "i"),
            ('\u{0132}', "IJ"),
            ('\u{0133}', "ij"),
            ('\u{0134}', "^J"),
            ('\u{0135}', "^j"),
            ('\u{0136}', "K"),
            ('\u{0137}', "k"),
            ('\u{0139}', "L"),
            ('\u{013a}', "l"),
            ('\u{013b}', "L"),
            ('\u{013c}', "l"),
            ('\u{013d}', "L"),
            ('\u{013e}', "l"),
            ('\u{013f}', "L"),
            ('\u{0140}', "l"),
            ('\u{0141}', "L"),
            ('\u{0142}', "l"),
            ('\u{0143}', "'N"),
            ('\u{0144}', "'n"),
            ('\u{0145}', "N"),
            ('\u{0146}', "n"),
            ('\u{0147}', "N"),
            ('\u{0148}', "n"),
            ('\u{0149}', "'n"),
            ('\u{014c}', "O"),
            ('\u{014d}', "o"),
            ('\u{014e}', "O"),
            ('\u{014f}', "o"),
            ('\u{0150}', "\"O"),
            ('\u{0151}', "\"o"),
            ('\u{0152}', "OE"),
            ('\u{0153}', "oe"),
            ('\u{0154}', "'R"),
            ('\u{0155}', "'r"),
            ('\u{0156}', "R"),
            ('\u{0157}', "r"),
            ('\u{0158}', "R"),
            ('\u{0159}', "r"),
            ('\u{015a}', "'S"),
            ('\u{015b}', "'s"),
            ('\u{015c}', "^S"),
            ('\u{015d}', "^s"),
            ('\u{015e}', "S"),
            ('\u{015f}', "s"),
            ('\u{0160}', "S"),
            ('\u{0161}', "s"),
            ('\u{0162}', "T"),
            ('\u{0163}', "t"),
            ('\u{0164}', "T"),
            ('\u{0165}', "t"),
            ('\u{0166}', "T"),
            ('\u{0167}', "t"),
            ('\u{0168}', "~U"),
            ('\u{0169}', "~u"),
            ('\u{016a}', "U"),
            ('\u{016b}', "u"),
            ('\u{016c}', "U"),
            ('\u{016d}', "u"),
            ('\u{016e}', "U"),
            ('\u{016f}', "u"),
            ('\u{0170}', "\"U"),
            ('\u{0171}', "\"u"),
            ('\u{0172}', "U"),
            ('\u{0173}', "u"),
            ('\u{0174}', "^W"),
            ('\u{0175}', "^w"),
            ('\u{0176}', "^Y"),
            ('\u{0177}', "^y"),
            ('\u{0178}', "\"Y"),
            ('\u{0179}', "'Z"),
            ('\u{017a}', "'z"),
            ('\u{017b}', "Z"),
            ('\u{017c}', "z"),
            ('\u{017d}', "Z"),
            ('\u{017e}', "z"),
            ('\u{017f}', "s"),
            ('\u{0192}', "f"),
            ('\u{01c4}', "DZ"),
            ('\u{01c5}', "Dz"),
            ('\u{01c6}', "dz"),
            ('\u{01c7}', "LJ"),
            ('\u{01c8}', "Lj"),
            ('\u{01c9}', "lj"),
            ('\u{01ca}', "NJ"),
            ('\u{01cb}', "Nj"),
            ('\u{01cc}', "nj"),
            ('\u{01f1}', "DZ"),
            ('\u{01f2}', "Dz"),
            ('\u{01f3}', "dz"),
            ('\u{0218}', "S"),
            ('\u{0219}', "s"),
            ('\u{021a}', "T"),
            ('\u{021b}', "t"),
            ('\u{1e02}', "B"),
            ('\u{1e03}', "b"),
            ('\u{1e0a}', "D"),
            ('\u{1e0b}', "d"),
            ('\u{1e1e}', "F"),
            ('\u{1e1f}', "f"),
            ('\u{1e40}', "M"),
            ('\u{1e41}', "m"),
            ('\u{1e56}', "P"),
            ('\u{1e57}', "p"),
            ('\u{1e60}', "S"),
            ('\u{1e61}', "s"),
            ('\u{1e6a}', "T"),
            ('\u{1e6b}', "t"),
            ('\u{1e80}', "`W"),
            ('\u{1e81}', "`w"),
            ('\u{1e82}', "'W"),
            ('\u{1e83}', "'w"),
            ('\u{1e84}', "\"W"),
            ('\u{1e85}', "\"w"),
            ('\u{2002}', " "),
            ('\u{2003}', " "),
            ('\u{2004}', " "),
            ('\u{2005}', " "),
            ('\u{2006}', " "),
            ('\u{2008}', " "),
            ('\u{2009}', " "),
            ('\u{200a}', " "),
            ('\u{2010}', "-"),
            ('\u{2011}', "-"),
            ('\u{2012}', "-"),
            ('\u{2013}', "-"),
            ('\u{2014}', "-"),
            ('\u{2015}', "-"),
            ('\u{2018}', "'"),
            ('\u{2019}', "'"),
            ('\u{201a}', "'"),
            ('\u{201b}', "'"),
            ('\u{201c}', "\""),
            ('\u{201d}', "\""),
            ('\u{201e}', "\""),
            ('\u{201f}', "\""),
            ('\u{2020}', "+"),
            ('\u{2022}', "o"),
            ('\u{2024}', "."),
            ('\u{2025}', ".."),
            ('\u{2026}', "..."),
            ('\u{2030}', "o/oo"),
            ('\u{2032}', "'"),
            ('\u{2033}', "''"),
            ('\u{2034}', "'''"),
            ('\u{2039}', "<"),
            ('\u{203a}', ">"),
            ('\u{203c}', "!!"),
            ('\u{2044}', "/"),
            ('\u{2047}', "??"),
            ('\u{2048}', "?!"),
            ('\u{2049}', "!?"),
            ('\u{2057}', "''''"),
            ('\u{20a8}', "Rs"),
            ('\u{20ac}', "EUR"),
            ('\u{2100}', "a/c"),
            ('\u{2101}', "a/s"),
            ('\u{2102}', "C"),
            ('\u{2103}', "^0C"),
            ('\u{2105}', "c/o"),
            ('\u{2106}', "c/u"),
            ('\u{2109}', "^0F"),
            ('\u{210a}', "g"),
            ('\u{210b}', "H"),
            ('\u{210c}', "H"),
            ('\u{210d}', "H"),
            ('\u{210e}', "h"),
            ('\u{210f}', "h"),
            ('\u{2110}', "I"),
            ('\u{2111}', "I"),
            ('\u{2112}', "L"),
            ('\u{2113}', "l"),
            ('\u{2115}', "N"),
            ('\u{2116}', "No"),
            ('\u{2119}', "P"),
            ('\u{211a}', "Q"),
            ('\u{211b}', "R"),
            ('\u{211c}', "R"),
            ('\u{211d}', "R"),
            ('\u{2121}', "TEL"),
            ('\u{2122}', "TM"),
            ('\u{2124}', "Z"),
            ('\u{2126}', "Ohm"),
            ('\u{2128}', "Z"),
            ('\u{212c}', "B"),
            ('\u{212d}', "C"),
            ('\u{212e}', "e"),
            ('\u{212f}', "e"),
            ('\u{2130}', "E"),
            ('\u{2131}', "F"),
            ('\u{2133}', "M"),
            ('\u{2134}', "o"),
            ('\u{2139}', "i"),
            ('\u{213b}', "FAX"),
            ('\u{2145}', "D"),
            ('\u{2146}', "d"),
            ('\u{2147}', "e"),
            ('\u{2148}', "i"),
            ('\u{2149}', "j"),
            ('\u{2153}', " 1/3 "),
            ('\u{2154}', " 2/3 "),
            ('\u{2155}', " 1/5 "),
            ('\u{2156}', " 2/5 "),
            ('\u{2157}', " 3/5 "),
            ('\u{2158}', " 4/5 "),
            ('\u{2159}', " 1/6 "),
            ('\u{215a}', " 5/6 "),
            ('\u{215b}', " 1/8 "),
            ('\u{215c}', " 3/8 "),
            ('\u{215d}', " 5/8 "),
            ('\u{215e}', " 7/8 "),
            ('\u{215f}', " 1/"),
            ('\u{2160}', "I"),
            ('\u{2161}', "II"),
            ('\u{2162}', "III"),
            ('\u{2163}', "IV"),
            ('\u{2164}', "V"),
            ('\u{2165}', "VI"),
            ('\u{2166}', "VII"),
            ('\u{2167}', "VIII"),
            ('\u{2168}', "IX"),
            ('\u{2169}', "X"),
            ('\u{216a}', "XI"),
            ('\u{216b}', "XII"),
            ('\u{216c}', "L"),
            ('\u{216d}', "C"),
            ('\u{216e}', "D"),
            ('\u{216f}', "M"),
            ('\u{2170}', "i"),
            ('\u{2171}', "ii"),
            ('\u{2172}', "iii"),
            ('\u{2173}', "iv"),
            ('\u{2174}', "v"),
            ('\u{2175}', "vi"),
            ('\u{2176}', "vii"),
            ('\u{2177}', "viii"),
            ('\u{2178}', "ix"),
            ('\u{2179}', "x"),
            ('\u{217a}', "xi"),
            ('\u{217b}', "xii"),
            ('\u{217c}', "l"),
            ('\u{217d}', "c"),
            ('\u{217e}', "d"),
            ('\u{217f}', "m"),
            ('\u{2190}', "<-"),
            ('\u{2191}', "^"),
            ('\u{2192}', "->"),
            ('\u{2193}', "V"),
            ('\u{2194}', "<->"),
            ('\u{21d0}', "<="),
            ('\u{21d2}', "=>"),
            ('\u{21d4}', "<=>"),
            ('\u{2460}', "(1)"),
            ('\u{2461}', "(2)"),
            ('\u{2462}', "(3)"),
            ('\u{2463}', "(4)"),
            ('\u{2464}', "(5)"),
            ('\u{2465}', "(6)"),
            ('\u{2466}', "(7)"),
            ('\u{2467}', "(8)"),
            ('\u{2468}', "(9)"),
            ('\u{2469}', "(10)"),
            ('\u{246a}', "(11)"),
            ('\u{246b}', "(12)"),
            ('\u{246c}', "(13)"),
            ('\u{246d}', "(14)"),
            ('\u{246e}', "(15)"),
            ('\u{246f}', "(16)"),
            ('\u{2470}', "(17)"),
            ('\u{2471}', "(18)"),
            ('\u{2472}', "(19)"),
            ('\u{2473}', "(20)"),
            ('\u{2474}', "(1)"),
            ('\u{2475}', "(2)"),
            ('\u{2476}', "(3)"),
            ('\u{2477}', "(4)"),
            ('\u{2478}', "(5)"),
            ('\u{2479}', "(6)"),
            ('\u{247a}', "(7)"),
            ('\u{247b}', "(8)"),
            ('\u{247c}', "(9)"),
            ('\u{247d}', "(10)"),
            ('\u{247e}', "(11)"),
            ('\u{247f}', "(12)"),
            ('\u{2480}', "(13)"),
            ('\u{2481}', "(14)"),
            ('\u{2482}', "(15)"),
            ('\u{2483}', "(16)"),
            ('\u{2484}', "(17)"),
            ('\u{2485}', "(18)"),
            ('\u{2486}', "(19)"),
            ('\u{2487}', "(20)"),
            ('\u{2488}', "1."),
            ('\u{2489}', "2."),
            ('\u{248a}', "3."),
            ('\u{248b}', "4."),
            ('\u{248c}', "5."),
            ('\u{248d}', "6."),
            ('\u{248e}', "7."),
            ('\u{248f}', "8."),
            ('\u{2490}', "9."),
            ('\u{2491}', "10."),
            ('\u{2492}', "11."),
            ('\u{2493}', "12."),
            ('\u{2494}', "13."),
            ('\u{2495}', "14."),
            ('\u{2496}', "15."),
            ('\u{2497}', "16."),
            ('\u{2498}', "17."),
            ('\u{2499}', "18."),
            ('\u{249a}', "19."),
            ('\u{249b}', "20."),
            ('\u{249c}', "(a)"),
            ('\u{249d}', "(b)"),
            ('\u{249e}', "(c)"),
            ('\u{249f}', "(d)"),
            ('\u{24a0}', "(e)"),
            ('\u{24a1}', "(f)"),
            ('\u{24a2}', "(g)"),
            ('\u{24a3}', "(h)"),
            ('\u{24a4}', "(i)"),
            ('\u{24a5}', "(j)"),
            ('\u{24a6}', "(k)"),
            ('\u{24a7}', "(l)"),
            ('\u{24a8}', "(m)"),
            ('\u{24a9}', "(n)"),
            ('\u{24aa}', "(o)"),
            ('\u{24ab}', "(p)"),
            ('\u{24ac}', "(q)"),
            ('\u{24ad}', "(r)"),
            ('\u{24ae}', "(s)"),
            ('\u{24af}', "(t)"),
            ('\u{24b0}', "(u)"),
            ('\u{24b1}', "(v)"),
            ('\u{24b2}', "(w)"),
            ('\u{24b3}', "(x)"),
            ('\u{24b4}', "(y)"),
            ('\u{24b5}', "(z)"),
            ('\u{24b6}', "(A)"),
            ('\u{24b7}', "(B)"),
            ('\u{24b8}', "(C)"),
            ('\u{24b9}', "(D)"),
            ('\u{24ba}', "(E)"),
            ('\u{24bb}', "(F)"),
            ('\u{24bc}', "(G)"),
            ('\u{24bd}', "(H)"),
            ('\u{24be}', "(I)"),
            ('\u{24bf}', "(J)"),
            ('\u{24c0}', "(K)"),
            ('\u{24c1}', "(L)"),
            ('\u{24c2}', "(M)"),
            ('\u{24c3}', "(N)"),
            ('\u{24c4}', "(O)"),
            ('\u{24c5}', "(P)"),
            ('\u{24c6}', "(Q)"),
            ('\u{24c7}', "(R)"),
            ('\u{24c8}', "(S)"),
            ('\u{24c9}', "(T)"),
            ('\u{24ca}', "(U)"),
            ('\u{24cb}', "(V)"),
            ('\u{24cc}', "(W)"),
            ('\u{24cd}', "(X)"),
            ('\u{24ce}', "(Y)"),
            ('\u{24cf}', "(Z)"),
            ('\u{24d0}', "(a)"),
            ('\u{24d1}', "(b)"),
            ('\u{24d2}', "(c)"),
            ('\u{24d3}', "(d)"),
            ('\u{24d4}', "(e)"),
            ('\u{24d5}', "(f)"),
            ('\u{24d6}', "(g)"),
            ('\u{24d7}', "(h)"),
            ('\u{24d8}', "(i)"),
            ('\u{24d9}', "(j)"),
            ('\u{24da}', "(k)"),
            ('\u{24db}', "(l)"),
            ('\u{24dc}', "(m)"),
            ('\u{24dd}', "(n)"),
            ('\u{24de}', "(o)"),
            ('\u{24df}', "(p)"),
            ('\u{24e0}', "(q)"),
            ('\u{24e1}', "(r)"),
            ('\u{24e2}', "(s)"),
            ('\u{24e3}', "(t)"),
            ('\u{24e4}', "(u)"),
            ('\u{24e5}', "(v)"),
            ('\u{24e6}', "(w)"),
            ('\u{24e7}', "(x)"),
            ('\u{24e8}', "(y)"),
            ('\u{24e9}', "(z)"),
            ('\u{24ea}', "(0)"),
            ('\u{2661}', "/<3"),
            ('\u{2665}', "/<3"),
            ('\u{2764}', "/<3"),
            ('\u{ff01}', "!"),
            ('\u{ff02}', "\""),
            ('\u{ff03}', "#"),
            ('\u{ff04}', "$"),
            ('\u{ff05}', "%"),
            ('\u{ff06}', "&"),
            ('\u{ff07}', "'"),
            ('\u{ff08}', "("),
            ('\u{ff09}', ")"),
            ('\u{ff0a}', "*"),
            ('\u{ff0b}', "+"),
            ('\u{ff0c}', ","),
            ('\u{ff0d}', "-"),
            ('\u{ff0e}', "."),
            ('\u{ff0f}', "/"),
            ('\u{ff10}', "0"),
            ('\u{ff11}', "1"),
            ('\u{ff12}', "2"),
            ('\u{ff13}', "3"),
            ('\u{ff14}', "4"),
            ('\u{ff15}', "5"),
            ('\u{ff16}', "6"),
            ('\u{ff17}', "7"),
            ('\u{ff18}', "8"),
            ('\u{ff19}', "9"),
            ('\u{ff1a}', ":"),
            ('\u{ff1b}', ";"),
            ('\u{ff1c}', "<"),
            ('\u{ff1d}', "="),
            ('\u{ff1e}', ">"),
            ('\u{ff1f}', "?"),
            ('\u{ff20}', "@"),
            ('\u{ff21}', "A"),
            ('\u{ff22}', "B"),
            ('\u{ff23}', "C"),
            ('\u{ff24}', "D"),
            ('\u{ff25}', "E"),
            ('\u{ff26}', "F"),
            ('\u{ff27}', "G"),
            ('\u{ff28}', "H"),
            ('\u{ff29}', "I"),
            ('\u{ff2a}', "J"),
            ('\u{ff2b}', "K"),
            ('\u{ff2c}', "L"),
            ('\u{ff2d}', "M"),
            ('\u{ff2e}', "N"),
            ('\u{ff2f}', "O"),
            ('\u{ff30}', "P"),
            ('\u{ff31}', "Q"),
            ('\u{ff32}', "R"),
            ('\u{ff33}', "S"),
            ('\u{ff34}', "T"),
            ('\u{ff35}', "U"),
            ('\u{ff36}', "V"),
            ('\u{ff37}', "W"),
            ('\u{ff38}', "X"),
            ('\u{ff39}', "Y"),
            ('\u{ff3a}', "Z"),
            ('\u{ff3b}', "["),
            ('\u{ff3c}', "\\"),
            ('\u{ff3d}', "]"),
            ('\u{ff3e}', "^"),
            ('\u{ff3f}', "_"),
            ('\u{ff40}', "`"),
            ('\u{ff41}', "a"),
            ('\u{ff42}', "b"),
            ('\u{ff43}', "c"),
            ('\u{ff44}', "d"),
            ('\u{ff45}', "e"),
            ('\u{ff46}', "f"),
            ('\u{ff47}', "g"),
            ('\u{ff48}', "h"),
            ('\u{ff49}', "i"),
            ('\u{ff4a}', "j"),
            ('\u{ff4b}', "k"),
            ('\u{ff4c}', "l"),
            ('\u{ff4d}', "m"),
            ('\u{ff4e}', "n"),
            ('\u{ff4f}', "o"),
            ('\u{ff50}', "p"),
            ('\u{ff51}', "q"),
            ('\u{ff52}', "r"),
            ('\u{ff53}', "s"),
            ('\u{ff54}', "t"),
            ('\u{ff55}', "u"),
            ('\u{ff56}', "v"),
            ('\u{ff57}', "w"),
            ('\u{ff58}', "x"),
            ('\u{ff59}', "y"),
            ('\u{ff5a}', "z"),
            ('\u{ff5b}', "{"),
            ('\u{ff5c}', "|"),
            ('\u{ff5d}', "}"),
            ('\u{ff5e}', "~"),
            ('\u{1f493}', "/<3"),
            ('\u{1f494}', "/<//3"),
            ('\u{1f496}', "/<3"),
            ('\u{1f497}', "/<3"),
            ('\u{1f499}', "/<3"),
            ('\u{1f49a}', "/<3"),
            ('\u{1f49b}', "/<3"),
            ('\u{1f49c}', "/<3"),
            ('\u{1f5a4}', "/<3"),
            ('\u{1f600}', ":-D"),
            ('\u{1f601}', ":-D"),
            ('\u{1f602}', ":'D"),
            ('\u{1f603}', ":-D"),
            ('\u{1f604}', ":-D"),
            ('\u{1f605}', ":-D"),
            ('\u{1f606}', ":-D"),
            ('\u{1f607}', "O:-)"),
            ('\u{1f608}', "/>:)"),
            ('\u{1f609}', ";-)"),
            ('\u{1f60a}', ":-)"),
            ('\u{1f60b}', ":-P"),
            ('\u{1f60c}', ":-)"),
            ('\u{1f60d}', ":-*"),
            ('\u{1f60e}', "B-)"),
            ('\u{1f60f}', ";-)"),
            ('\u{1f610}', ":-|"),
            ('\u{1f611}', ":-|"),
            ('\u{1f612}', ":-|"),
            ('\u{1f613}', ":'-|"),
            ('\u{1f614}', ":-|"),
            ('\u{1f615}', ":-//"),
            ('\u{1f616}', ":-S"),
            ('\u{1f617}', ":-*"),
            ('\u{1f618}', ":-*"),
            ('\u{1f619}', ":-*"),
            ('\u{1f61a}', ":-*"),
            ('\u{1f61b}', ":-P"),
            ('\u{1f61c}', ";-P"),
            ('\u{1f61d}', "X-P"),
            ('\u{1f61e}', ":-("),
            ('\u{1f61f}', ":-("),
            ('\u{1f620}', "/>:-("),
            ('\u{1f621}', ":-("),
            ('\u{1f622}', ":'-("),
            ('\u{1f623}', "X-("),
            ('\u{1f626}', ":-O"),
            ('\u{1f627}', ":-O"),
            ('\u{1f628}', ":-O"),
            ('\u{1f629}', ":-O"),
            ('\u{1f62d}', ":\"-("),
            ('\u{1f62e}', ":-O"),
            ('\u{1f62f}', ":-O"),
            ('\u{1f630}', ":'-O"),
            ('\u{1f631}', ":-O"),
            ('\u{1f632}', ":-O"),
            ('\u{1f638}', ":-3"),
            ('\u{1f639}', ":'-3"),
            ('\u{1f63a}', ":-3"),
            ('\u{1f63b}', ":-3"),
            ('\u{1f63c}', ";-3"),
            ('\u{1f63d}', ":-3"),
            ('\u{1f641}', ":-("),
            ('\u{1f642}', ":-)"),
            ('\u{1f643}', "(-:"),
        ];
        assert_eq!(TABELA.len(), 694);
        for (c, esperado) in TABELA {
            assert_eq!(
                transliteracao(*c),
                Some(*esperado),
                "transliteracao de U+{:04X}",
                *c as u32
            );
        }
    }

    #[test]
    fn transliteracao_descarta_o_que_o_iconv_descarta() {
        // O `//IGNORE` sondado: grego, cirílico, CJK e os buracos
        // dentro dos blocos sondados não estão na tabela e somem.
        let descartados: &[char] = &[
            '\u{00a4}', '\u{00af}', '\u{0138}', '\u{014a}', '\u{014b}', '\u{0393}', '\u{03a9}',
            '\u{03b1}', '\u{0414}', '\u{042f}', '\u{0436}', '\u{05d0}', '\u{0627}', '\u{0644}',
            '\u{0928}', '\u{0e01}', '\u{3042}', '\u{30a2}', '\u{6f22}', '\u{ac00}',
        ];
        for c in descartados {
            assert_eq!(
                transliteracao(*c),
                None,
                "U+{:04X} devia ser descartado",
                *c as u32
            );
        }
    }
}
