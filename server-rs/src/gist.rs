//! Porto do `GistRenderer` do PHP (`server-php/src/GistRenderer.php`,
//! #79): a página do gist com abas/panes por arquivo e o
//! `renderEmbedJs` do widget, byte a byte.
//!
//! Os dois moldes são verbatim da saída do PHP, capturados com
//! valores-sentinela: `assets/pagina_gist.html` (a página, com
//! `FXTITULO9`, `FXTEMA9`, `FXDATA9`, `FXARQS9`, `FXTAM9`,
//! `FXBASE9`/`FXSLUG9`, `FXBASEJS9`/`FXSLUGJS9` e os pontos de
//! injeção `FXABAS9`, `FXPAINES9` e `FXOPCOES9`) e
//! `assets/embed_gist.js` (o widget, com `FXTEMAJS9`, `FXURLJS9`,
//! `FXSLUGJS9` e `FXFILESJS9`). Os fragmentos de aba/pane são os
//! heredocs do PHP transcritos com a indentação observada na saída.
//!
//! Como nos demais pontos do porte, o conteúdo dos arquivos entra
//! como texto com perda quando não é UTF-8 válido (o PHP trabalha
//! com a string crua de bytes; ver `texto_fonte` em `lib.rs`).

use crate::markdown;
use crate::proto;

const PAGINA_GIST: &str = include_str!("../assets/pagina_gist.html");
const EMBED_GIST: &str = include_str!("../assets/embed_gist.js");

/// As opções do `GistRenderer::render` do PHP.
#[derive(Debug, Clone, Default)]
pub struct OpcoesGist {
    pub titulo: Option<String>,
    pub slug: Option<String>,
    /// Só `acad` vira `acad`; qualquer outro valor é `zine`.
    pub tema_padrao: Option<String>,
    pub criado_em: Option<i64>,
    pub base_url: Option<String>,
}

/// `json_encode` com `JSON_UNESCAPED_SLASHES|JSON_UNESCAPED_UNICODE`
/// (o das URLs e do slug nos scripts da página e do embed): escapa
/// só aspas, barra invertida e controles; U+2028/U+2029 escapados,
/// como o PHP faz mesmo sem a flag de unicode.
fn json_livre(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `json_encode` com `JSON_HEX_TAG|JSON_HEX_AMP|JSON_HEX_APOS|
/// JSON_HEX_QUOT|JSON_UNESCAPED_UNICODE` (o da lista de arquivos do
/// embed): `<`, `>`, `&`, `'` e `"` viram `\uXXXX`; a barra vira
/// `\/` (sem a flag de barras livres).
fn json_hex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\u0022"),
            '\'' => out.push_str("\\u0027"),
            '&' => out.push_str("\\u0026"),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// O `preg_replace('/[^a-zA-Z0-9_\-]+/', '-', $nome)` do id de
/// arquivo: cada sequência de bytes fora da classe vira um `-`.
fn id_arquivo(nome: &str) -> String {
    let mut out = String::new();
    let mut em_ruim = false;
    for c in nome.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
            em_ruim = false;
        } else if !em_ruim {
            out.push('-');
            em_ruim = true;
        }
    }
    out
}

/// `rawurlencode` do PHP (RFC 3986), sobre os bytes do nome.
fn rawurlencode(nome: &str) -> String {
    let mut out = String::new();
    for b in nome.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// O `strcasecmp` do PHP: comparação byte a byte com a caixa ASCII
/// dobrada.
fn strcasecmp(a: &str, b: &str) -> std::cmp::Ordering {
    let dobra = |x: &u8| x.to_ascii_lowercase();
    a.bytes()
        .map(|x| dobra(&x))
        .cmp(b.bytes().map(|x| dobra(&x)))
}

/// A ordenação do `render`: arquivos README primeiro (prefixo
/// `README`, sem caixa), depois `strcasecmp` — `uksort` estável.
fn ordenar(arquivos: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let mut v = arquivos.to_vec();
    v.sort_by(|a, b| {
        let ra = a.0.to_uppercase().starts_with("README");
        let rb = b.0.to_uppercase().starts_with("README");
        match (ra, rb) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => strcasecmp(&a.0, &b.0),
        }
    });
    v
}

/// Contagem de linhas do PHP: `substr_count($c, "\n")` mais um
/// quando o conteúdo não termina em `\n` (e não é vazio).
fn contar_linhas(conteudo: &[u8]) -> usize {
    let quebras = conteudo.iter().filter(|&&b| b == b'\n').count();
    quebras + usize::from(!conteudo.is_empty() && !conteudo.ends_with(b"\n"))
}

fn icone(ext: &str) -> &'static str {
    match ext {
        "md" | "markdown" => "📝",
        "py" => "🐍",
        "rs" => "🦀",
        "js" | "ts" | "jsx" | "tsx" | "mjs" => "📜",
        "php" => "🐘",
        "html" | "htm" => "🌐",
        "css" | "scss" | "sass" | "less" => "🎨",
        "json" | "yaml" | "yml" | "toml" | "xml" => "⚙️",
        "sh" | "bash" | "zsh" | "fish" => "💻",
        "go" => "🐹",
        "c" | "cpp" | "cc" | "h" | "hpp" => "⚡",
        "sql" => "🗄️",
        "rb" => "💎",
        "java" | "kt" => "☕",
        "lua" => "🌙",
        _ => "📄",
    }
}

fn agora_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// O `GistRenderer::render` do PHP: a página completa do gist.
/// `arquivos` entra na ordem original (a do upload ou a do
/// iterador); título e totais saem dela, e a ordenação de exibição
/// (README primeiro, `strcasecmp`) é aplicada por cima.
pub fn renderizar_pagina(arquivos: &[(String, Vec<u8>)], opcoes: &OpcoesGist) -> String {
    let slug = proto::htmlspecialchars(opcoes.slug.as_deref().unwrap_or(""));
    let base = opcoes
        .base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    let tema = if opcoes.tema_padrao.as_deref() == Some("acad") {
        "acad"
    } else {
        "zine"
    };
    let data = markdown::formatar_data(opcoes.criado_em.unwrap_or_else(agora_epoch));

    // O título: o do chamador, ou o primeiro arquivo quando o
    // título é vazio ou igual ao slug (o já escapado, como no PHP).
    let primeiro = arquivos.first().map(|(n, _)| n.as_str()).unwrap_or("Gist");
    let titulo_cru = opcoes.titulo.as_deref().unwrap_or("");
    let titulo_cru = if titulo_cru.is_empty() || titulo_cru == slug {
        primeiro
    } else {
        titulo_cru
    };
    let titulo = proto::htmlspecialchars(titulo_cru);

    let total_arquivos = arquivos.len();
    let total_bytes: usize = arquivos.iter().map(|(_, c)| c.len()).sum();
    let total_kb = proto::numero_format_1(total_bytes as f64 / 1024.0);

    let ordenados = ordenar(arquivos);

    let mut opcoes_html = String::new();
    for (nome, _) in &ordenados {
        let seguro = proto::htmlspecialchars(nome);
        opcoes_html.push_str(&format!("<option value=\"{seguro}\">{seguro}</option>"));
    }

    let mut abas = String::new();
    let mut paines = String::new();
    for (indice, (nome, conteudo)) in ordenados.iter().enumerate() {
        let file_id = format!("file-{}-{}", id_arquivo(nome), indice);
        let seguro = proto::htmlspecialchars(nome);
        let ext = crate::mime::extensao(nome);
        let eh_md = ext == "md" || ext == "markdown";
        let icone = icone(&ext);
        let linhas = contar_linhas(conteudo);
        let size_kb = proto::numero_format_1(conteudo.len() as f64 / 1024.0);
        let ativo = if indice == 0 { " active" } else { "" };
        let raw_url = if !base.is_empty() && !slug.is_empty() {
            format!("{base}/{slug}/raw/{}", rawurlencode(nome))
        } else {
            "#".to_string()
        };

        abas.push_str(&format!(
            "            <button class=\"gist-tab{ativo}\" data-target=\"{file_id}\" onclick=\"switchGistTab(this, '{file_id}')\">\n                <span class=\"gist-tab-icon\">{icone}</span>\n                <span class=\"gist-tab-name\">{seguro}</span>\n                <span class=\"gist-tab-lines\">{linhas}L</span>\n            </button>"
        ));

        let texto = texto_fonte(conteudo);
        let numeros = {
            let mut s = String::new();
            let total = conteudo.iter().filter(|&&b| b == b'\n').count() + 1;
            for i in 1..=total {
                s.push_str(&format!("<span>{i}</span>\n"));
            }
            s
        };
        let escapado = proto::htmlspecialchars(&texto);

        let (toggle, preview) = if eh_md {
            let analise = markdown::analisar(&texto, &markdown::OpcoesMarkdown::default());
            (
                format!(
                    "                <div class=\"gist-preview-toggle\">\n                    <button class=\"preview-btn active\" onclick=\"toggleMdView(this, '{file_id}', 'preview')\">Visualização</button>\n                    <button class=\"preview-btn\" onclick=\"toggleMdView(this, '{file_id}', 'source')\">Código</button>\n                </div>"
                ),
                format!(
                    "                <div id=\"{file_id}-preview\" class=\"gist-md-preview\">\n                    {}\n                </div>",
                    analise.html
                ),
            )
        } else {
            (String::new(), String::new())
        };
        let estilo_fonte = if eh_md { "display:none;" } else { "" };

        paines.push_str(&format!(
            "            <article id=\"{file_id}\" class=\"gist-pane{ativo}\" data-file=\"{seguro}\">\n                <div class=\"gist-pane-header\">\n                    <div class=\"gist-pane-title\">\n                        <span class=\"gist-file-icon\">{icone}</span>\n                        <strong>{seguro}</strong>\n                        <span class=\"gist-meta-badge\">{linhas} linhas</span>\n                        <span class=\"gist-meta-badge\">{size_kb} KB</span>\n                    </div>\n                    <div class=\"gist-pane-actions\">\n                        {toggle}\n                        <button class=\"btn-gist-action\" onclick=\"openFileEmbedModal('{seguro}')\">🏷️ Embed</button>\n                        <button class=\"btn-gist-action\" onclick=\"copyFileContent('{file_id}')\">📋 Copiar</button>\n                        <a class=\"btn-gist-action\" href=\"{raw_url}\" target=\"_blank\" rel=\"noopener noreferrer\">📄 Raw</a>\n                    </div>\n                </div>\n                {preview}\n                <div id=\"{file_id}-source\" class=\"gist-code-box\" style=\"{estilo_fonte}\">\n                    <div class=\"gist-line-numbers\" aria-hidden=\"true\">{numeros}</div>\n                    <pre class=\"gist-code-pre\"><code id=\"{file_id}-code\" class=\"language-{ext}\">{escapado}</code></pre>\n                </div>\n            </article>"
        ));
    }

    PAGINA_GIST
        .replace("FXTITULO9", &titulo)
        .replace("FXTEMA9", tema)
        .replace("FXDATA9", &data)
        .replace("FXARQS9", &total_arquivos.to_string())
        .replace("FXTAM9", &total_kb)
        .replace("FXBASEJS9", &json_livre(base))
        .replace("FXSLUGJS9", &json_livre(&slug))
        .replace("FXBASE9", base)
        .replace("FXSLUG9", &slug)
        .replace("FXABAS9", &abas)
        .replace("FXPAINES9", &paines)
        .replace("FXOPCOES9", &opcoes_html)
}

/// As opções do `GistRenderer::renderEmbedJs` do PHP.
#[derive(Debug, Clone, Default)]
pub struct OpcoesEmbed {
    pub slug: Option<String>,
    pub base_url: Option<String>,
    /// Só `acad` vira `acad`; o resto é `zine`.
    pub tema: Option<String>,
    /// Filtro de arquivo único (só vale se o nome existir).
    pub arquivo: Option<String>,
    pub gist_url: Option<String>,
}

/// O `GistRenderer::renderEmbedJs` do PHP: o JavaScript do widget
/// de embed servido em `/<slug>/embed.js`. A ordem dos arquivos é
/// a que chega (a do iterador, sem ordenação).
pub fn renderizar_embed_js(arquivos: &[(String, Vec<u8>)], opcoes: &OpcoesEmbed) -> String {
    let slug = opcoes.slug.as_deref().unwrap_or("");
    let base = opcoes
        .base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    let tema = if opcoes.tema.as_deref() == Some("acad") {
        "acad"
    } else {
        "zine"
    };
    let gist_url = match &opcoes.gist_url {
        Some(u) => u.clone(),
        None => {
            if !base.is_empty() && !slug.is_empty() {
                format!("{base}/{slug}")
            } else {
                String::new()
            }
        }
    };

    let filtro = opcoes.arquivo.as_deref().unwrap_or("");
    let selecionados: Vec<&(String, Vec<u8>)> =
        if !filtro.is_empty() && arquivos.iter().any(|(n, _)| n == filtro) {
            arquivos.iter().filter(|(n, _)| n == filtro).collect()
        } else {
            arquivos.iter().collect()
        };

    let mut itens = Vec::new();
    for (nome, conteudo) in &selecionados {
        let ext = crate::mime::extensao(nome);
        itens.push(format!(
            "{{\"name\":{},\"content\":{},\"ext\":{},\"lines\":{},\"size\":{}}}",
            json_hex(nome),
            json_hex(&texto_fonte(conteudo)),
            json_hex(&ext),
            contar_linhas(conteudo),
            conteudo.len()
        ));
    }
    let files_json = format!("[{}]", itens.join(","));

    EMBED_GIST
        .replace("FXTEMAJS9", &json_livre(tema))
        .replace("FXURLJS9", &json_livre(&gist_url))
        .replace("FXSLUGJS9", &json_livre(slug))
        .replace("FXFILESJS9", &files_json)
}

/// O conteúdo de um arquivo do gist como texto (ver o comentário
/// do módulo sobre UTF-8 inválido).
fn texto_fonte(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordenacao_readme_primeiro_e_strcasecmp() {
        let arquivos: Vec<(String, Vec<u8>)> = vec![
            ("zeta.py".into(), b"z".to_vec()),
            ("README.md".into(), b"r".to_vec()),
            ("alfa.txt".into(), b"a".to_vec()),
            ("Beta.txt".into(), b"b".to_vec()),
        ];
        let ordenados = ordenar(&arquivos);
        let nomes: Vec<&str> = ordenados.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(nomes, ["README.md", "alfa.txt", "Beta.txt", "zeta.py"]);
    }

    #[test]
    fn linhas_do_php() {
        assert_eq!(contar_linhas(b""), 0);
        assert_eq!(contar_linhas(b"a"), 1);
        assert_eq!(contar_linhas(b"a\n"), 1);
        assert_eq!(contar_linhas(b"a\nb"), 2);
        assert_eq!(contar_linhas(b"a\nb\n"), 2);
    }

    #[test]
    fn id_de_arquivo_colapsa_sequencias() {
        assert_eq!(id_arquivo("README.md"), "README-md");
        assert_eq!(id_arquivo("a b/c.txt"), "a-b-c-txt");
    }

    #[test]
    fn json_hex_escapa_como_o_php() {
        assert_eq!(
            json_hex("<a>&'\"/"),
            "\"\\u003Ca\\u003E\\u0026\\u0027\\u0022\\/\""
        );
        assert_eq!(json_livre("a/b\"c"), "\"a/b\\\"c\"");
    }

    #[test]
    fn json_escapa_controles_abaixo_de_0x20_e_nao_o_espaco() {
        // Reforço da ph7 do #79: a guarda `(c as u32) < 0x20` dos
        // dois encoders — controle sem braço próprio vira `\u00XX`
        // e o espaço (0x20, a fronteira) passa cru.
        assert_eq!(json_livre("a\u{01}b"), "\"a\\u0001b\"");
        assert_eq!(json_livre("a\u{1f}b"), "\"a\\u001fb\"");
        assert_eq!(json_livre("a b"), "\"a b\"");
        assert_eq!(json_hex("a\u{01}b"), "\"a\\u0001b\"");
        assert_eq!(json_hex("a\u{1f}b"), "\"a\\u001fb\"");
        assert_eq!(json_hex("a b"), "\"a b\"");
    }

    #[test]
    fn id_de_arquivo_preserva_underscore_e_hifen() {
        // Reforço da ph7 do #79: `_` e `-` são da classe aceita do
        // `preg_replace` do PHP, não viram separador.
        assert_eq!(id_arquivo("a_b-c d"), "a_b-c-d");
        assert_eq!(id_arquivo("_-x"), "_-x");
    }

    #[test]
    fn icones_por_extensao() {
        // Reforço da ph7 do #79: um assert por braço do `match`
        // de ícones — apagar um braço muda o emoji e cai no 📄.
        assert_eq!(icone("md"), "📝");
        assert_eq!(icone("py"), "🐍");
        assert_eq!(icone("rs"), "🦀");
        assert_eq!(icone("js"), "📜");
        assert_eq!(icone("ts"), "📜");
        assert_eq!(icone("php"), "🐘");
        assert_eq!(icone("html"), "🌐");
        assert_eq!(icone("css"), "🎨");
        assert_eq!(icone("json"), "⚙️");
        assert_eq!(icone("sh"), "💻");
        assert_eq!(icone("go"), "🐹");
        assert_eq!(icone("c"), "⚡");
        assert_eq!(icone("sql"), "🗄️");
        assert_eq!(icone("rb"), "💎");
        assert_eq!(icone("java"), "☕");
        assert_eq!(icone("lua"), "🌙");
        assert_eq!(icone("xyz"), "📄");
    }

    #[test]
    fn agora_epoch_e_o_instante_atual() {
        // Reforço da ph7 do #79: o retorno é o epoch de agora,
        // não uma constante.
        let antes = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let valor = agora_epoch();
        let depois = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(
            antes <= valor && valor <= depois,
            "{valor} fora de [{antes}, {depois}]"
        );
    }

    #[test]
    fn raw_da_pagina_so_com_base_e_slug() {
        // Reforço da ph7 do #79: a URL raw exige base E slug;
        // faltando um dos dois, o href é `#`.
        let arquivos: Vec<(String, Vec<u8>)> = vec![("nota.txt".into(), b"oi".to_vec())];
        let so_slug = OpcoesGist {
            slug: Some("abc".into()),
            criado_em: Some(0),
            ..Default::default()
        };
        let pagina = renderizar_pagina(&arquivos, &so_slug);
        assert!(pagina.contains("href=\"#\""), "sem base, raw devia ser #");
        let so_base = OpcoesGist {
            base_url: Some("https://exemplo".into()),
            criado_em: Some(0),
            ..Default::default()
        };
        let pagina = renderizar_pagina(&arquivos, &so_base);
        assert!(pagina.contains("href=\"#\""), "sem slug, raw devia ser #");
        let completa = OpcoesGist {
            slug: Some("abc".into()),
            base_url: Some("https://exemplo".into()),
            criado_em: Some(0),
            ..Default::default()
        };
        let pagina = renderizar_pagina(&arquivos, &completa);
        assert!(pagina.contains("href=\"https://exemplo/abc/raw/nota.txt\""));
    }

    #[test]
    fn url_do_embed_so_com_base_e_slug() {
        // Reforço da ph7 do #79: a URL do gist no embed exige
        // base E slug; faltando um dos dois, sai vazia.
        let arquivos: Vec<(String, Vec<u8>)> = vec![("nota.txt".into(), b"oi".to_vec())];
        let so_base = OpcoesEmbed {
            base_url: Some("https://exemplo".into()),
            ..Default::default()
        };
        let js = renderizar_embed_js(&arquivos, &so_base);
        assert!(
            !js.contains("https://exemplo"),
            "sem slug, URL devia ser vazia: {js}"
        );
        let so_slug = OpcoesEmbed {
            slug: Some("abc".into()),
            ..Default::default()
        };
        let js = renderizar_embed_js(&arquivos, &so_slug);
        assert!(
            !js.contains("\"/abc\""),
            "sem base, URL devia ser vazia: {js}"
        );
        let completa = OpcoesEmbed {
            slug: Some("abc".into()),
            base_url: Some("https://exemplo".into()),
            ..Default::default()
        };
        let js = renderizar_embed_js(&arquivos, &completa);
        assert!(js.contains("\"https://exemplo/abc\""));
    }

    #[test]
    fn ordenar_readme_primeiro_mesmo_quando_strcasecmp_discorda() {
        // Reforço da ph7 do #79: sem o braço `(true, false)` do
        // comparador, o par mínimo [alfa, README] sai com o alfa
        // primeiro — a suíte antiga, com 4 arquivos, não pegava
        // porque o caminho do sort não exercia esse par assim.
        let pares: Vec<Vec<&str>> = vec![
            vec!["alfa.txt", "README.md"],
            vec!["README.md", "alfa.txt"],
            vec!["alfa.txt", "beta.txt", "README.md", "zeta.txt"],
            vec!["zeta.txt", "beta.txt", "alfa.txt", "README.md"],
            vec![
                "a1.txt",
                "a2.txt",
                "a3.txt",
                "a4.txt",
                "a5.txt",
                "README.md",
                "a6.txt",
                "a7.txt",
            ],
        ];
        for nomes in pares {
            let arquivos: Vec<(String, Vec<u8>)> = nomes
                .iter()
                .map(|n| (n.to_string(), b"x".to_vec()))
                .collect();
            let ordenados = ordenar(&arquivos);
            assert_eq!(ordenados[0].0, "README.md", "entrada {nomes:?}");
        }
    }
}
