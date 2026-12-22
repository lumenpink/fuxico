//! Testes de paridade da sub-fatia markdown do #79: o módulo
//! `markdown` do server-rs (porte do `MarkdownRenderer` do PHP)
//! **byte a byte** contra o PHP real
//! (`server-php/src/MarkdownRenderer.php`), chamando as duas
//! implementações sobre o mesmo corpus representativo — `parse`,
//! `render` (página inteira) e `renderInline`.
//!
//! Os diagramas Joaju são provados contra um dublê HTTP local que
//! os dois lados chamam (inclusive com o eco do payload, que prova
//! a codificação JSON do PHP). Sem `php` no PATH, a suíte se
//! ignora sozinha (mesmo espírito das fatias anteriores).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use fuxico_server_rs::markdown::{analisar, renderizar_inline, renderizar_pagina, OpcoesMarkdown};

/// Opções do corpus, espelhadas pro JSON do PHP e pro
/// `OpcoesMarkdown` do Rust.
#[derive(Debug, Clone, Default)]
struct Opcoes {
    titulo: Option<String>,
    slug: Option<String>,
    nome_original: Option<String>,
    tema_padrao: Option<String>,
    criado_em: Option<i64>,
    url_joaju: Option<String>,
    timeout_joaju: Option<u64>,
    desabilitar_diagramas: bool,
}

impl Opcoes {
    fn base() -> Self {
        Opcoes {
            criado_em: Some(1_735_689_600),
            ..Default::default()
        }
    }
    fn para_rust(&self) -> OpcoesMarkdown {
        OpcoesMarkdown {
            titulo: self.titulo.clone(),
            slug: self.slug.clone(),
            nome_original: self.nome_original.clone(),
            tema_padrao: self.tema_padrao.clone(),
            criado_em: self.criado_em,
            url_joaju: self.url_joaju.clone(),
            timeout_joaju: self.timeout_joaju,
            desabilitar_diagramas: self.desabilitar_diagramas,
        }
    }
    fn para_json(&self) -> String {
        let mut campos: Vec<String> = Vec::new();
        let textos: [(&str, &Option<String>); 5] = [
            ("title", &self.titulo),
            ("slug", &self.slug),
            ("original_name", &self.nome_original),
            ("default_theme", &self.tema_padrao),
            ("joaju_url", &self.url_joaju),
        ];
        for (k, v) in textos {
            if let Some(v) = v {
                campos.push(format!("\"{k}\":{}", escapar_json(v)));
            }
        }
        if let Some(v) = self.criado_em {
            campos.push(format!("\"created_at\":{v}"));
        }
        if let Some(v) = self.timeout_joaju {
            campos.push(format!("\"joaju_timeout\":{v}"));
        }
        if self.desabilitar_diagramas {
            campos.push("\"disable_diagrams\":true".to_string());
        }
        format!("{{{}}}", campos.join(","))
    }
}

/// Escape JSON simples pros valores controlados do corpus.
fn escapar_json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// O `json_encode` do PHP (UNESCAPED_SLASHES|UNESCAPED_UNICODE)
/// sobre a meta ordenada do Rust, pro confronto com a saída do
/// executor PHP. Meta vazia vira `[]`, como o array vazio do PHP.
fn meta_para_json(meta: &[(String, String)]) -> String {
    if meta.is_empty() {
        return "[]".to_string();
    }
    let partes: Vec<String> = meta
        .iter()
        .map(|(k, v)| format!("{}:{}", escapar_json(k), escapar_json(v)))
        .collect();
    format!("{{{}}}", partes.join(","))
}

fn php_disponivel() -> bool {
    Command::new("php")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn diretorio_temporario(rotulo: &str) -> PathBuf {
    // Um diretório por função de teste: as funções rodam em
    // paralelo no mesmo processo e os arquivos de entrada/saída
    // do executor PHP não podem colidir.
    let dir = std::env::temp_dir().join(format!("fxmd-paridade-{}-{rotulo}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("cria diretório temporário");
    dir
}

const EXECUTOR_PHP: &str = r#"<?php
declare(strict_types=1);
require $argv[1];
use Fuxico\MarkdownRenderer;
$modo = $argv[2];
$opcoes = json_decode((string) file_get_contents($argv[3]), true);
if (!is_array($opcoes)) { $opcoes = []; }
$md = (string) file_get_contents($argv[4]);
$base = $argv[5];
if ($modo === 'parse') {
    $r = MarkdownRenderer::parse($md, $opcoes);
    file_put_contents($base . '.html', $r['html']);
    file_put_contents($base . '.meta', json_encode($r['meta'], JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES));
} elseif ($modo === 'render') {
    file_put_contents($base . '.html', MarkdownRenderer::render($md, $opcoes));
} else {
    file_put_contents($base . '.html', MarkdownRenderer::renderInline($md, $opcoes));
}
"#;

/// Roda o PHP real sobre a entrada e devolve (html, meta_json).
fn rodar_php(dir: &Path, modo: &str, opcoes: &Opcoes, entrada: &str) -> (Vec<u8>, Vec<u8>) {
    rodar_php_com_env(dir, modo, opcoes, entrada, &[])
}

fn rodar_php_com_env(
    dir: &Path,
    modo: &str,
    opcoes: &Opcoes,
    entrada: &str,
    env_extra: &[(&str, &str)],
) -> (Vec<u8>, Vec<u8>) {
    let executor = dir.join("executor.php");
    if !executor.exists() {
        std::fs::write(&executor, EXECUTOR_PHP).expect("escreve executor");
    }
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fonte_php = raiz.join("../server-php/src/MarkdownRenderer.php");
    let arq_opcoes = dir.join("opcoes.json");
    let arq_entrada = dir.join("entrada.md");
    let base_saida = dir.join("saida");
    std::fs::write(&arq_opcoes, opcoes.para_json()).expect("escreve opções");
    std::fs::write(&arq_entrada, entrada).expect("escreve entrada");
    let mut cmd = Command::new("php");
    cmd.arg(&executor)
        .arg(&fonte_php)
        .arg(modo)
        .arg(&arq_opcoes)
        .arg(&arq_entrada)
        .arg(&base_saida)
        .env("TZ", "UTC")
        .env_remove("FUXICO_JOAJU_URL")
        .env_remove("FUXICO_DISABLE_DIAGRAMS");
    for (k, v) in env_extra {
        cmd.env(k, v);
    }
    let status = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()
        .expect("roda o php");
    assert!(status.success(), "executor PHP falhou no modo {modo}");
    let html = std::fs::read(dir.join("saida.html")).expect("lê html do PHP");
    let meta = if modo == "parse" {
        std::fs::read(dir.join("saida.meta")).expect("lê meta do PHP")
    } else {
        Vec::new()
    };
    (html, meta)
}

/// Confronta dois binários e, divergindo, mostra o contexto da
/// primeira diferença.
fn conferir(rotulo: &str, esperado: &[u8], obtido: &[u8]) {
    if esperado == obtido {
        return;
    }
    let comum = esperado
        .iter()
        .zip(obtido.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let janela = |v: &[u8]| {
        let ini = comum.saturating_sub(120);
        let fim = (comum + 200).min(v.len());
        String::from_utf8_lossy(&v[ini..fim]).into_owned()
    };
    panic!(
        "{rotulo}: divergência no byte {comum} (PHP {} bytes × RS {} bytes)\n--- PHP ---\n{}\n--- RS ---\n{}",
        esperado.len(),
        obtido.len(),
        janela(esperado),
        janela(obtido)
    );
}

/// Um caso do corpus: confere `parse` (html + meta) e `render`
/// (página inteira) dos dois lados.
fn caso(dir: &Path, nome: &str, markdown: &str, opcoes: &Opcoes) {
    let (html_php, meta_php) = rodar_php(dir, "parse", opcoes, markdown);
    let analise = analisar(markdown, &opcoes.para_rust());
    conferir(
        &format!("{nome}/parse-html"),
        &html_php,
        analise.html.as_bytes(),
    );
    conferir(
        &format!("{nome}/parse-meta"),
        &meta_php,
        meta_para_json(&analise.meta).as_bytes(),
    );
    let (pagina_php, _) = rodar_php(dir, "render", opcoes, markdown);
    let pagina = renderizar_pagina(markdown, &opcoes.para_rust());
    conferir(&format!("{nome}/render"), &pagina_php, pagina.as_bytes());
}

/// Um caso só de `renderInline`.
fn caso_inline(dir: &Path, nome: &str, texto: &str, opcoes: &Opcoes) {
    let (html_php, _) = rodar_php(dir, "inline", opcoes, texto);
    let obtido = renderizar_inline(texto, &opcoes.para_rust());
    conferir(&format!("{nome}/inline"), &html_php, obtido.as_bytes());
}

#[test]
fn corpus_estrutural_byte_a_byte() {
    if !php_disponivel() {
        eprintln!("php fora do PATH: suíte de paridade markdown ignorada");
        return;
    }
    let dir = diretorio_temporario("estrutural");
    let base = Opcoes::base();

    caso(
        &dir,
        "frontmatter",
        "---\ntitle: Fofoca Acadêmica\ntheme: acad\nauthor: \"Lumen\"\n# comentário ignorado\nchave: valor com: dois pontos\nvazia:\n---\n\n# Título Principal\n\nTexto introdutório com **negrito** e *itálico*.\n\n## Subtítulo do Bafão\n",
        &base,
    );

    caso(
        &dir,
        "titulos",
        "# Um\n## Dois\n### Três\n#### Quatro\n##### Cinco\n###### Seis\n####### Sete não é título\n#SemEspaço também não\n## Título com **negrito** e `código`\n# Acentuação e Símbolos Çãõ\n",
        &base,
    );

    caso(
        &dir,
        "inline-completo",
        "Parágrafo com **negrito forte**, __outro negrito__, *itálico*, _também itálico_, ~~riscado~~, ==marca amarela==, `código *sem* formatação`, $x^2 + y_i$ inline, conta api_v1_path preservada e [um link](https://exemplo.com/rota_a) no fim.\n",
        &base,
    );

    caso(
        &dir,
        "listas",
        "- item um\n- item dois com **negrito**\n* item asterisco\n+ item mais\n\n1. primeiro\n2. segundo\n\n- [ ] tarefa aberta\n- [x] tarefa feita\n- [X] tarefa feita maiúscula\n\nParágrafo depois da lista.\n",
        &base,
    );

    caso(
        &dir,
        "citacao",
        "> Primeira linha da citação\n> segunda linha com *itálico*\n>\n> Outro trecho\n\nFora da citação.\n",
        &base,
    );

    caso(
        &dir,
        "callouts",
        "> [!NOTE] Aviso Importante\n> Essa nota foi compilada com Joaju.\n\n> [!warning]+\n> Callout aberto sem título.\n\n> [!DANGER]- Fechado\n> Corpo do perigo.\n\n> [!TIP]\n> Dica sem título na linha.\n\n> [!desconhecido] Tipo Novo\n> Ícone cai no note.\n",
        &base,
    );

    caso(
        &dir,
        "callout-splits",
        "> [!NOTE] Será que este título longo funciona mesmo? O resto vira corpo do callout aqui\n> Linha seguinte do corpo.\n\n> [!INFO] Um título comprido qualquer: o que vem depois dos dois pontos é corpo\n> Corpo real.\n\n> [!ABSTRACT] Título longo de verdade **parte em negrito** e o restante segue\n> Corpo.\n\n> [!SUMMARY] Resultados preliminares do estudo Em seguida apresentamos os dados coletados\n> Corpo.\n\n> [!NOTE] Um título realmente muito longo que não casa com nenhum padrão de divisão conhecido\n> Corpo.\n",
        &base,
    );

    caso(
        &dir,
        "tabelas",
        "| Nome | Papel | Situação |\n| :--- | :---: | ---: |\n| Brenda | Trava **Hacker** | Ativa |\n| Safira | Produtora | Aquendada |\n\n| Simples | Sem alinhamento |\n| --- | --- |\n| a | b |\n\n| Só cabeçalho |\n\nDepois.\n",
        &base,
    );

    caso(
        &dir,
        "codigo-cercado",
        "Antes.\n\n```python\ndef deboche():\n    return \"babado %% não some\"\n```\n\n```\nsem linguagem %% some? não, é código\n```\n\n    \nDepois.\n",
        &base,
    );

    caso(
        &dir,
        "comentarios-obsidian",
        "Texto antes %% comentário curto %% texto depois.\n\n%%\nBloco de comentário\nmultilinha\n%%\n\nParágrafo final%%%%vazio antes.\n",
        &base,
    );

    caso(
        &dir,
        "math",
        "Veja $$x + y$$ aqui no meio.\n\n$$\n\\frac{a}{b} < c\n$$\n\nInline $e = mc^2$ e escapado \\$não é math\\$ no texto.\n",
        &base,
    );

    caso(
        &dir,
        "codigo-indentado",
        "Texto antes.\n\n    linha de código um\n    segunda linha <b>\n\n    graph TD\n    A --> B\n    B -> C\n\nDepois.\n",
        &base,
    );

    // Footnote com id numérico puro ([^1]) NÃO entra no corpus:
    // no PHP real, a chave "1" vira int no array de footnotes e
    // o htmlspecialchars(int) estoura TypeError sob strict_types
    // — o parse inteiro morre (fatal provado no executor). É um
    // acidente do PHP, não um comportamento renderizável: o
    // porte trata o id como texto e renderiza. Divergência
    // declarada no pouso da sub-fatia.
    caso(
        &dir,
        "footnotes",
        "Texto com nota[^um] e outra[^rotulo].\n\n[^um]: Conteúdo da **primeira** nota.\n[^rotulo]: Nota com rótulo\n    continuação indentada da nota\ncontinuação sem indentação\n\nParágrafo final.\n",
        &base,
    );

    caso(
        &dir,
        "hr-e-paragrafos",
        "Primeira linha\nsegunda linha do mesmo parágrafo\nterceira linha.\n\n---\n\n***\n\n___\n\n--\n\n---x some da saída\n\nÚltimo parágrafo.\n",
        &base,
    );

    caso(&dir, "vazio", "", &base);
    caso(&dir, "so-frontmatter", "---\ntitle: Só Meta\n---\n", &base);
    caso(&dir, "so-quebras", "\n\n\n", &base);

    caso(
        &dir,
        "crlf",
        "linha um\r\n\r\n## Título\r\n\r\nTexto com **negrito**.\r\n",
        &base,
    );

    caso(
        &dir,
        "slugify-pesado",
        "# Straße und Æsop\n# Œuvre Łódź Test\n# © Símbolos & Cia €\n# 日本語のタイトル\n# Emoji 😀 no Título\n# Ünïcödé Ñandú\n# Ŋada Ħal Ŧe ſta ƒino µ\n",
        &base,
    );

    caso(
        &dir,
        "imagens-e-links",
        "![[forest_plot_iniquidades_sc_2024.png]]\n![[grafico_com_multiplos_underscores.png|Legenda do Gráfico]]\n![Imagem Padrão](subpasta/minha_foto_com_underscore.png)\n[meu_link_com_underscore](https://example.com/api_v1_path)\n![Absoluta](https://cdn.exemplo.com/foto.png)\n![Dados](data:image/png;base64,iVBORw0KGgo=)\n![Raiz](/absoluto/caminho.png)\nVeja [[pagina-interna|Rótulo Bonito]] e [[outra-pagina]].\n",
        &base,
    );
}

#[test]
fn corpus_inline_direto() {
    if !php_disponivel() {
        return;
    }
    let dir = diretorio_temporario("inline");
    let base = Opcoes::base();
    let com_slug = Opcoes {
        slug: Some("meudoc".to_string()),
        ..Opcoes::base()
    };

    caso_inline(
        &dir,
        "html-cru",
        "<b>negrito html</b> e **markdown** e <a href=\"x_y\">link</a>",
        &base,
    );
    caso_inline(
        &dir,
        "codigo-e-math",
        "`$nao_eh_math$` e $x+1$ e `$*` fim",
        &base,
    );
    caso_inline(
        &dir,
        "underscores",
        "a_b_c e _itálico_ e *outro* e **forte** __também__ ~~risco~~ ==marca== [^n1]",
        &base,
    );
    caso_inline(
        &dir,
        "sem-fechar",
        "sem fechar **negrito e $quase math",
        &base,
    );
    caso_inline(
        &dir,
        "wiki-e-links",
        "![[img.png]] [[pagina|Rótulo]] [txt](http://x.y/c_d) ![alt](foto.png)",
        &base,
    );
    caso_inline(
        &dir,
        "prefixo-slug",
        "![[img.png]] ![alt](foto.png) [txt](relativo)",
        &com_slug,
    );
    caso_inline(&dir, "math-escapado", "preço \\$5 e $a\\$b$ fim", &base);
    caso_inline(&dir, "vazio", "", &base);
}

#[test]
fn corpus_pagina_variantes() {
    if !php_disponivel() {
        return;
    }
    let dir = diretorio_temporario("pagina");
    let md = "# Manifesto\n\nTexto com [[wiki]] e ![foto](img.png).\n";

    // Sem slug: botão de imprimir, sem base tag.
    caso(&dir, "pagina-sem-slug", md, &Opcoes::base());

    // Com slug, tema acad pela opção.
    caso(
        &dir,
        "pagina-acad-opcao",
        md,
        &Opcoes {
            slug: Some("manifesto".to_string()),
            nome_original: Some("manifesto.md".to_string()),
            tema_padrao: Some("acad".to_string()),
            ..Opcoes::base()
        },
    );

    // Tema acad pelo frontmatter, título do frontmatter.
    caso(
        &dir,
        "pagina-acad-meta",
        "---\ntitle: Do Frontmatter\ntheme: acad\n---\n\n# Corpo\n",
        &Opcoes {
            slug: Some("docmeta".to_string()),
            ..Opcoes::base()
        },
    );

    // Título da opção vence a ausência de frontmatter; nome
    // original cai pro slug.
    caso(
        &dir,
        "pagina-titulo-opcao",
        md,
        &Opcoes {
            titulo: Some("Título & <Opção>".to_string()),
            slug: Some("comtitulo".to_string()),
            ..Opcoes::base()
        },
    );

    // Slug com caractere especial: o PHP escapa o slug, compõe o
    // nome do arquivo com o slug já escapado e escapa de novo.
    caso(
        &dir,
        "pagina-slug-especial",
        md,
        &Opcoes {
            slug: Some("a&b".to_string()),
            ..Opcoes::base()
        },
    );
}

/// Dublê local do Joaju (`POST /render`): responde pelo marcador
/// que o código do diagrama carrega, pra provar os caminhos do
/// `renderJoajuDiagram` dos dois lados com o mesmo serviço.
struct DubleJoaju {
    url: String,
    pedidos: Arc<Mutex<Vec<Vec<u8>>>>,
}

fn escapar_json_duble(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn subir_duble() -> DubleJoaju {
    let listener = TcpListener::bind("127.0.0.1:0").expect("dublê sobe");
    let porta = listener.local_addr().unwrap().port();
    let pedidos: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let copia = pedidos.clone();
    std::thread::spawn(move || {
        for fluxo in listener.incoming() {
            let Ok(mut fluxo) = fluxo else { continue };
            let pedidos = copia.clone();
            std::thread::spawn(move || {
                let mut bruto: Vec<u8> = Vec::new();
                let mut buf = [0u8; 8192];
                let mut corpo: Vec<u8> = Vec::new();
                let mut cabecalho_pronto = false;
                let mut tamanho: usize = 0;
                loop {
                    match fluxo.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            bruto.extend_from_slice(&buf[..n]);
                            if !cabecalho_pronto {
                                if let Some(pos) = bruto.windows(4).position(|w| w == b"\r\n\r\n") {
                                    cabecalho_pronto = true;
                                    let cab = String::from_utf8_lossy(&bruto[..pos]).into_owned();
                                    for linha in cab.lines() {
                                        if let Some((k, v)) = linha.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                tamanho = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                    corpo = bruto[pos + 4..].to_vec();
                                }
                            } else {
                                corpo.extend_from_slice(&buf[..n]);
                            }
                            if cabecalho_pronto && corpo.len() >= tamanho {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                corpo.truncate(tamanho);
                pedidos.lock().unwrap().push(corpo.clone());
                let texto = String::from_utf8_lossy(&corpo).into_owned();
                let (status, resposta) = if texto.contains("FXFALHA") {
                    (500, "{\"erro\":\"falhou\"}".to_string())
                } else if texto.contains("FXECO") {
                    (200, format!("{{\"html\":{}}}", escapar_json_duble(&texto)))
                } else if texto.contains("FXHTML") {
                    (
                        200,
                        "{\"html\":\"<div class=\\\"joaju-html\\\">conteúdo direto</div>\"}"
                            .to_string(),
                    )
                } else if texto.contains("FXVAZIO") {
                    (200, "{\"svg\":\"\"}".to_string())
                } else if texto.contains("FXZERO") {
                    (
                        200,
                        "{\"html\":\"0\",\"svg\":\"<svg><rect width=\\\"9\\\"/></svg>\"}"
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        "{\"svg\":\"<?xml version=\\\"1.0\\\" encoding=\\\"UTF-8\\\"?>\\n<!DOCTYPE svg PUBLIC \\\"-//W3C//DTD SVG 1.1//EN\\\" \\\"http://x/y.dtd\\\">\\n<svg xmlns=\\\"http://www.w3.org/2000/svg\\\"><text>diagrama</text></svg>\\n\"}"
                            .to_string(),
                    )
                };
                let cab = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resposta.len()
                );
                let _ = fluxo.write_all(cab.as_bytes());
                let _ = fluxo.write_all(resposta.as_bytes());
            });
        }
    });
    DubleJoaju {
        url: format!("http://127.0.0.1:{porta}"),
        pedidos,
    }
}

#[test]
fn diagramas_joaju_com_duble() {
    if !php_disponivel() {
        return;
    }
    let dir = diretorio_temporario("diagramas");
    let duble = subir_duble();
    let com_joaju = |url: String| Opcoes {
        url_joaju: Some(url),
        ..Opcoes::base()
    };

    // SVG padrão: prologo XML e DOCTYPE removidos, trim aplicado.
    caso(
        &dir,
        "diagrama-svg",
        "Antes.\n\n```mermaid\ngraph TD\n  A-->B\n```\n\nDepois.\n",
        &com_joaju(duble.url.clone()),
    );

    // URL já com /render e com barra final: a normalização é a
    // do buildJoajuRenderUrl.
    caso(
        &dir,
        "diagrama-html-direto",
        "```plantuml\nFXHTML\n@startuml\nA -> B\n@enduml\n```\n",
        &com_joaju(format!("{}/render", duble.url)),
    );
    caso(
        &dir,
        "diagrama-falha-http",
        "```graphviz\nFXFALHA\ndigraph { a -> b }\n```\n",
        &com_joaju(format!("{}/", duble.url)),
    );

    // SVG vazio devolve null: degrada pro bloco de código.
    caso(
        &dir,
        "diagrama-svg-vazio",
        "```d2\nFXVAZIO\nx -> y\n```\n",
        &com_joaju(duble.url.clone()),
    );

    // html "0" é empty() no PHP: cai pro ramo do svg.
    caso(
        &dir,
        "diagrama-html-zero",
        "```mermaid\nFXZERO\nA-->B\n```\n",
        &com_joaju(duble.url.clone()),
    );

    // Eco do payload: o dublê devolve o corpo recebido como
    // html — se a codificação JSON divergir, a página diverge.
    caso(
        &dir,
        "diagrama-eco-payload",
        "```pedtools\nFXECO \"aspas\" e \\ barra / e çãõ fim\n```\n",
        &com_joaju(duble.url.clone()),
    );

    // Engine table com o rótulo acadêmico.
    caso(
        &dir,
        "diagrama-table",
        "```table\n| a | b |\n```\n",
        &com_joaju(duble.url.clone()),
    );

    // Diagramas desligados pela opção: nem chama o serviço.
    let antes = duble.pedidos.lock().unwrap().len();
    caso(
        &dir,
        "diagrama-desligado-opcao",
        "```mermaid\ngraph TD\n  A-->B\n```\n",
        &Opcoes {
            url_joaju: Some(duble.url.clone()),
            desabilitar_diagramas: true,
            ..Opcoes::base()
        },
    );
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        antes,
        "com diagramas desligados o dublê não pode ser chamado"
    );

    // Código vazio: null antes de qualquer HTTP.
    let antes = duble.pedidos.lock().unwrap().len();
    caso(
        &dir,
        "diagrama-codigo-vazio",
        "```mermaid\n\n```\n",
        &com_joaju(duble.url.clone()),
    );
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        antes,
        "código vazio não pode chamar o dublê"
    );

    // Diagramas desligados pela variável de ambiente, nos dois
    // lados (o filho PHP herda o ambiente do processo de teste).
    std::env::set_var("FUXICO_DISABLE_DIAGRAMS", "1");
    let opcoes_env = com_joaju(duble.url.clone());
    let md_env = "```mermaid\ngraph TD\n  A-->B\n```\n";
    let (html_php, meta_php) = rodar_php_com_env(
        &dir,
        "parse",
        &opcoes_env,
        md_env,
        &[("FUXICO_DISABLE_DIAGRAMS", "1")],
    );
    let analise = analisar(md_env, &opcoes_env.para_rust());
    std::env::remove_var("FUXICO_DISABLE_DIAGRAMS");
    conferir(
        "diagrama-env/parse-html",
        &html_php,
        analise.html.as_bytes(),
    );
    conferir(
        "diagrama-env/parse-meta",
        &meta_php,
        meta_para_json(&analise.meta).as_bytes(),
    );
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        antes,
        "com FUXICO_DISABLE_DIAGRAMS o dublê não pode ser chamado"
    );
}
