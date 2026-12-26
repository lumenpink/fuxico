//! Testes de paridade da fatia 5 (#79): gists multifiles, documentos
//! Markdown (zine) e a página de planilha compartilhada do server-rs
//! byte a byte contra o PHP real (`server-php/`), **com o mesmo banco
//! SQLite e a mesma pasta de arquivos** (`FUXICO_DATA_DIR` partilhado).
//!
//! Sobe os dois servidores em portas efêmeras e cruza as operações: o
//! que um cria, o outro lê. Sem `php` no PATH, o teste se ignora
//! sozinho (mesmo espírito das fatias anteriores).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn porta_livre() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[derive(Debug, Clone)]
struct Resp {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Resp {
    fn texto(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    fn header(&self, nome: &str) -> String {
        self.headers.get(nome).cloned().unwrap_or_default()
    }
}

fn pedido(porta: u16, metodo: &str, caminho: &str, headers: &[(&str, &str)], corpo: &[u8]) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", porta)).expect("conecta");
    s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
    let mut req = format!("{metodo} {caminho} HTTP/1.1\r\nHost: paridade.local\r\n");
    let mut tem_len = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-length") {
            tem_len = true;
        }
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !tem_len {
        req.push_str(&format!("Content-Length: {}\r\n", corpo.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(corpo).unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let fim_cab = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("resposta tem cabeçalhos");
    let cab = String::from_utf8_lossy(&raw[..fim_cab]).into_owned();
    let mut status = 0u16;
    let mut map = HashMap::new();
    for (i, linha) in cab.lines().enumerate() {
        if i == 0 {
            status = linha
                .split_whitespace()
                .nth(1)
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
        } else if let Some((k, v)) = linha.split_once(':') {
            map.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let mut corpo_resp = &raw[fim_cab + 4..];
    let decodificado;
    if map
        .get("transfer-encoding")
        .map(|v| v.contains("chunked"))
        .unwrap_or(false)
    {
        let mut out = Vec::new();
        let mut resto = corpo_resp;
        loop {
            let fim = resto
                .windows(2)
                .position(|w| w == b"\r\n")
                .expect("chunk tem fim de linha");
            let tam = usize::from_str_radix(String::from_utf8_lossy(&resto[..fim]).trim(), 16)
                .unwrap_or(0);
            if tam == 0 {
                break;
            }
            out.extend_from_slice(&resto[fim + 2..fim + 2 + tam]);
            resto = &resto[fim + 2 + tam + 2..];
        }
        decodificado = out;
        corpo_resp = &decodificado;
        return Resp {
            status,
            headers: map,
            body: corpo_resp.to_vec(),
        };
    }
    if let Some(len) = map
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        if corpo_resp.len() > len {
            corpo_resp = &corpo_resp[..len];
        }
    }
    Resp {
        status,
        headers: map,
        body: corpo_resp.to_vec(),
    }
}

fn espera_pronto(porta: u16, nome: &str) {
    let limite = Instant::now() + Duration::from_secs(15);
    loop {
        if TcpStream::connect(("127.0.0.1", porta)).is_ok() {
            return;
        }
        assert!(Instant::now() < limite, "{nome} não subiu na porta {porta}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

struct Guarda(Child);
impl Drop for Guarda {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const FICHA: &str = "ficha-paridade";
const AUTH: (&str, &str) = ("Authorization", "Bearer ficha-paridade");
const CURL: (&str, &str) = ("User-Agent", "curl/8.5.0");

const NAVEGADOR: &[(&str, &str)] = &[
    (
        "Accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    ),
    (
        "User-Agent",
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36",
    ),
];

fn php_disponivel() -> bool {
    Command::new("php")
        .arg("-v")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Sobe PHP e server-rs sobre o mesmo FUXICO_DATA_DIR e devolve
/// (porta_php, porta_rs, guardas, dir de dados).
fn sobe_par(dados: &std::path::Path) -> (u16, u16, Vec<Guarda>) {
    sobe_par_joaju(dados, None)
}

/// Como `sobe_par`, mas apontando os dois servidores para o mesmo
/// `FUXICO_JOAJU_URL` (o dublê local do Joaju, para os PDFs).
fn sobe_par_joaju(dados: &std::path::Path, joaju_url: Option<&str>) -> (u16, u16, Vec<Guarda>) {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados_str = dados.to_str().unwrap().to_string();
    let porta_php = porta_livre();
    let mut cmd_php = Command::new("php");
    cmd_php
        .args([
            // display_errors desligado, como em produção: com ele
            // ligado, os warnings do PHP (ex.: o file_get_contents
            // do rebake de um doc queimado) vazam pro corpo e
            // quebram os cabeçalhos — artefato do servidor de
            // desenvolvimento, não contrato da interface.
            "-d",
            "display_errors=0",
            "-S",
            &format!("127.0.0.1:{porta_php}"),
            "-t",
            server_php.to_str().unwrap(),
            server_php.join("index.php").to_str().unwrap(),
        ])
        .env("FUXICO_DATA_DIR", &dados_str)
        .env("FUXICO_AUTH_TOKENS", FICHA);
    if let Some(url) = joaju_url {
        cmd_php.env("FUXICO_JOAJU_URL", url);
    }
    let php = Guarda(
        cmd_php
            // O PHP renderiza a planilha pelo binário externo (#67);
            // o server-rs, pela biblioteca interna (#80). Sem o
            // binário, o PHP degrada e a página não aparece.
            .env(
                "FUXICO_PLANILHA_BIN",
                std::env::var("JOAJU_PLANILHAS_BIN").unwrap_or_else(|_| {
                    PathBuf::from(std::env::var("HOME").unwrap_or_default())
                        .join("workspace/e2e-real-tools/joaju-planilhas")
                        .to_str()
                        .unwrap()
                        .to_string()
                }),
            )
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o PHP"),
    );
    espera_pronto(porta_php, "PHP");
    let porta_rs = porta_livre();
    let mut cmd_rs = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd_rs
        .env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta_rs}"))
        .env("FUXICO_DATA_DIR", &dados_str)
        .env("FUXICO_AUTH_TOKENS", FICHA);
    if let Some(url) = joaju_url {
        cmd_rs.env("FUXICO_JOAJU_URL", url);
    }
    let rs = Guarda(
        cmd_rs
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o server-rs"),
    );
    espera_pronto(porta_rs, "server-rs");
    (porta_php, porta_rs, vec![php, rs])
}

fn xlsx_prova() -> Vec<u8> {
    let mut p = joaju_planilhas::Planilha::nova("dezembro").unwrap();
    p.definir_celula(0, 1, 1, "Item").unwrap();
    p.definir_celula(0, 1, 2, "2.500,00").unwrap();
    p.definir_celula(0, 2, 1, "<b>negrito</b>").unwrap();
    p.salvar_xlsx_bytes().unwrap()
}

#[test]
fn pagina_de_planilha_compartilhada_bate_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados =
        std::env::temp_dir().join(format!("fuxico-rs-paridade79-plan-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let (porta_php, porta_rs, _guardas) = sobe_par(&dados);
    let xlsx = xlsx_prova();

    // Upload pelo PHP (slug planphp) e pelo RS (slug planrs).
    let up_php = sobe_upload(
        porta_php,
        &[("customName", "planphp.xlsx")],
        Some(("file", "contas.xlsx", &xlsx)),
        &[],
    );
    assert_eq!(
        up_php.status,
        200,
        "upload PHP da planilha: {}",
        up_php.texto()
    );
    let up_rs = sobe_upload(
        porta_rs,
        &[("customName", "planrs.xlsx")],
        Some(("file", "contas.xlsx", &xlsx)),
        &[],
    );
    assert_eq!(
        up_rs.status,
        200,
        "upload RS da planilha: {}",
        up_rs.texto()
    );

    // A página servida por cada servidor, do item criado pelo outro,
    // é byte a byte a do PHP.
    for (porta, caminho, quem) in [
        (porta_php, "/planphp", "PHP lê o próprio"),
        (porta_rs, "/planphp", "RS lê o do PHP"),
        (porta_php, "/planrs", "PHP lê o do RS"),
        (porta_rs, "/planrs", "RS lê o próprio"),
    ] {
        let r = pedido(porta, "GET", caminho, NAVEGADOR, b"");
        assert_eq!(r.status, 200, "{quem}: status da página");
        assert!(
            r.texto().contains("planilha-pagina"),
            "{quem}: é a página de planilha, não o pré-download"
        );
        assert!(
            r.texto().contains("planilha-tabela"),
            "{quem}: fragmento da planilha presente"
        );
    }
    let pagina_php = pedido(porta_php, "GET", "/planphp", NAVEGADOR, b"");
    let pagina_rs = pedido(porta_rs, "GET", "/planphp", NAVEGADOR, b"");
    assert_eq!(
        pagina_rs.body, pagina_php.body,
        "página de planilha byte a byte"
    );
    assert_eq!(
        pagina_rs.header("content-type"),
        pagina_php.header("content-type"),
        "página de planilha: content-type"
    );

    // Ver a página não conta view: o download bruto segue íntegro
    // nos dois servidores depois de várias visitas.
    for _ in 0..3 {
        let _ = pedido(porta_rs, "GET", "/planphp", NAVEGADOR, b"");
        let _ = pedido(porta_php, "GET", "/planphp", NAVEGADOR, b"");
    }
    let dl = pedido(porta_rs, "GET", "/planphp", &[CURL], b"");
    assert_eq!(dl.status, 200, "download depois das visitas");
    assert_eq!(dl.body, xlsx, "download devolve o xlsx original");

    // Planilha que vira inválida em disco (o upload de lixo é
    // recusado pelo validador de mime dos dois): degrada para o
    // pré-download nos dois, byte a byte.
    let up_lixo = sobe_upload(
        porta_php,
        &[("customName", "lixo.xlsx")],
        Some(("file", "lixo.xlsx", &xlsx)),
        &[],
    );
    assert_eq!(
        up_lixo.status,
        200,
        "upload da planilha a corromper: {}",
        up_lixo.texto()
    );
    let dir_arquivos = dados.join("files");
    let mut corrompido = false;
    for entrada in std::fs::read_dir(&dir_arquivos).unwrap() {
        let caminho = entrada.unwrap().path();
        if caminho
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("lixo")
        {
            std::fs::write(&caminho, b"isto nao e um xlsx").unwrap();
            corrompido = true;
        }
    }
    assert!(
        corrompido,
        "arquivo da planilha a corromper existe em disco"
    );
    let pre_php = pedido(porta_php, "GET", "/lixo", NAVEGADOR, b"");
    let pre_rs = pedido(porta_rs, "GET", "/lixo", NAVEGADOR, b"");
    assert_eq!(pre_rs.status, pre_php.status, "degradação: status");
    assert_eq!(
        pre_rs.body, pre_php.body,
        "degradação: pré-download byte a byte"
    );
    assert!(
        !pre_rs.texto().contains("planilha-pagina"),
        "degradação não é a página de planilha"
    );
}

/// Monta um corpo multipart/form-data com campos de texto e um arquivo.
fn multipart(campos: &[(&str, &str)], arquivo: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let b = "----fuxicoparidade77";
    let mut out = Vec::new();
    for (nome, valor) in campos {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"\r\n\r\n{valor}\r\n")
                .as_bytes(),
        );
    }
    if let Some((campo, nome_arq, bytes)) = arquivo {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{campo}\"; filename=\"{nome_arq}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={b}"), out)
}

fn sobe_upload(
    porta: u16,
    campos: &[(&str, &str)],
    arquivo: Option<(&str, &str, &[u8])>,
    extra: &[(&str, &str)],
) -> Resp {
    let (ct, corpo) = multipart(campos, arquivo);
    let mut headers = vec![AUTH, ("Content-Type", ct.as_str())];
    headers.extend_from_slice(extra);
    pedido(porta, "POST", "/", &headers, &corpo)
}

/// Multipart com vários arquivos (ex.: o `file` do doc e os
/// `assets[]` dele), cada parte com o seu nome de campo.
fn multipart_multi(campos: &[(&str, &str)], arquivos: &[(&str, &str, &[u8])]) -> (String, Vec<u8>) {
    let b = "----fuxicoparidade79doc";
    let mut out = Vec::new();
    for (nome, valor) in campos {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"\r\n\r\n{valor}\r\n")
                .as_bytes(),
        );
    }
    for (campo, nome_arq, bytes) in arquivos {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{campo}\"; filename=\"{nome_arq}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        out.extend_from_slice(bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={b}"), out)
}

fn sobe_upload_multi(
    porta: u16,
    campos: &[(&str, &str)],
    arquivos: &[(&str, &str, &[u8])],
    extra: &[(&str, &str)],
) -> Resp {
    let (ct, corpo) = multipart_multi(campos, arquivos);
    let mut headers = vec![AUTH, ("Content-Type", ct.as_str())];
    headers.extend_from_slice(extra);
    pedido(porta, "POST", "/", &headers, &corpo)
}

fn le_arquivo(dados: &std::path::Path, nome: &str) -> Vec<u8> {
    std::fs::read(dados.join("files").join(nome)).unwrap_or_else(|e| panic!("lê files/{nome}: {e}"))
}

fn arquivo_existe(dados: &std::path::Path, nome: &str) -> bool {
    dados.join("files").join(nome).exists()
}

/// Troca o slug e o carimbo `AAAA-MM-DD HH:MM:SS` da página assada
/// por marcadores: dois itens criados em segundos vizinhos (um por
/// servidor) assam páginas idênticas fora esses dois pontos.
fn normaliza(b: &[u8], slug: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if i + 19 <= b.len() && eh_carimbo(&b[i..i + 19]) {
            out.extend_from_slice(b"DATA");
            i += 19;
        } else if !slug.is_empty() && b[i..].starts_with(slug.as_bytes()) {
            out.extend_from_slice(b"SLUG");
            i += slug.len();
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn eh_carimbo(b: &[u8]) -> bool {
    b.len() == 19
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':'
        && b[16] == b':'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16) || c.is_ascii_digit())
}

fn patch_json(porta: u16, slug: &str, json: &str) -> Resp {
    pedido(
        porta,
        "PATCH",
        &format!("/api/items/{slug}"),
        &[AUTH, ("Content-Type", "application/json")],
        json.as_bytes(),
    )
}

const MD_PROVA: &[u8] = b"# Titulo da Prova\n\nTexto com **negrito** e um [link](https://example.com).\n\n> [!note] Aviso\n> Corpo do callout da prova.\n\n- um\n- dois\n";

#[test]
fn upload_e_get_de_doc_batem_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados =
        std::env::temp_dir().join(format!("fuxico-rs-paridade79-doc-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par(&dados);

    // Upload com marca doc pelo PHP (slug docphp) e pelo RS (docrs),
    // mesmo nome original e mesmo Markdown.
    let up_php = sobe_upload(
        php,
        &[("customName", "docphp.md"), ("doc", "1")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(up_php.status, 200, "upload PHP de doc: {}", up_php.texto());
    assert_eq!(
        up_php.texto(),
        "http://paridade.local/docphp\n",
        "URL do doc não tem extensão"
    );
    let up_rs = sobe_upload(
        rs,
        &[("customName", "docrs.md"), ("doc", "1")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(up_rs.status, 200, "upload RS de doc: {}", up_rs.texto());
    assert_eq!(
        up_rs.texto(),
        "http://paridade.local/docrs\n",
        "URL do doc não tem extensão"
    );
    assert!(
        !up_rs.header("x-token").is_empty(),
        "upload de doc devolve x-token"
    );

    // O item gravado é o mesmo nos dois leitores: tipo doc, mime
    // text/markdown e data com o tema — a resposta da API sobre o
    // item do outro é byte a byte a do PHP.
    for slug in ["docphp", "docrs"] {
        let via_php = pedido(
            php,
            "GET",
            &format!("/api/items?search={slug}"),
            &[AUTH],
            b"",
        );
        let via_rs = pedido(
            rs,
            "GET",
            &format!("/api/items?search={slug}"),
            &[AUTH],
            b"",
        );
        assert_eq!(via_rs.body, via_php.body, "api/items do {slug} byte a byte");
        let t = via_php.texto();
        assert!(t.contains("\"type\":\"doc\""), "{slug} é doc: {t}");
        assert!(
            t.contains("\"mime_type\":\"text\\/markdown\""),
            "{slug} tem mime de markdown: {t}"
        );
    }

    // O HTML assado no upload: mesmo conteúdo nos dois (fora slug e
    // carimbo), com o callout renderizado.
    let assado_php = le_arquivo(&dados, "docphp.html");
    let assado_rs = le_arquivo(&dados, "docrs.html");
    assert_eq!(
        normaliza(&assado_rs, "docrs"),
        normaliza(&assado_php, "docphp"),
        "HTML assado no upload bate"
    );
    assert!(
        String::from_utf8_lossy(&assado_rs).contains("callout"),
        "o assado tem o callout renderizado"
    );
    assert!(
        String::from_utf8_lossy(&assado_rs).contains("data-theme=\"zine\""),
        "o tema gravado é zine (a API de itens não expõe o `data`; o efeito é a página)"
    );

    // GET com text/html: cada servidor serve o item do outro byte a
    // byte (é o mesmo arquivo assado), com os cabeçalhos do PHP.
    for (porta, slug, quem) in [
        (php, "docphp", "PHP lê o próprio"),
        (rs, "docphp", "RS lê o do PHP"),
        (php, "docrs", "PHP lê o do RS"),
        (rs, "docrs", "RS lê o próprio"),
    ] {
        let r = pedido(porta, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(r.status, 200, "{quem}: status");
        assert_eq!(
            r.header("content-type"),
            "text/html; charset=UTF-8",
            "{quem}: content-type"
        );
        assert_eq!(
            r.header("content-disposition"),
            "inline; filename=\"meu-texto.html\"",
            "{quem}: content-disposition"
        );
    }
    let pagina_php = pedido(php, "GET", "/docphp", NAVEGADOR, b"");
    let pagina_rs = pedido(rs, "GET", "/docphp", NAVEGADOR, b"");
    assert_eq!(pagina_rs.body, pagina_php.body, "página de doc byte a byte");
    assert_eq!(pagina_rs.body, assado_php, "a página é o arquivo assado");

    // GET bruto (curl): o .md puro como text/plain, com o nome
    // original — igual nos dois servidores e nos dois itens.
    for (porta, slug) in [
        (php, "docphp"),
        (rs, "docphp"),
        (php, "docrs"),
        (rs, "docrs"),
    ] {
        let r = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(r.status, 200, "bruto {slug} em {porta}: status");
        assert_eq!(r.body, MD_PROVA, "bruto {slug} em {porta}: corpo é o .md");
        assert_eq!(
            r.header("content-type"),
            "text/plain; charset=UTF-8",
            "bruto: content-type"
        );
        assert_eq!(
            r.header("content-disposition"),
            "inline; filename=\"meu-texto.md\"",
            "bruto: content-disposition"
        );
    }
    // ?raw com navegador também é bruto.
    let bruto_q = pedido(rs, "GET", "/docphp?raw=1", NAVEGADOR, b"");
    assert_eq!(bruto_q.body, MD_PROVA, "?raw devolve o .md");

    // Rebake do GET: sem o .html em disco, quem serve regenera com
    // o created_at gravado — a página do RS é byte a byte a do PHP.
    std::fs::remove_file(dados.join("files/docphp.html")).unwrap();
    let rebake_rs = pedido(rs, "GET", "/docphp", NAVEGADOR, b"");
    assert_eq!(rebake_rs.status, 200, "rebake RS: status");
    assert!(
        arquivo_existe(&dados, "docphp.html"),
        "rebake regravou o html"
    );
    std::fs::remove_file(dados.join("files/docphp.html")).unwrap();
    let rebake_php = pedido(php, "GET", "/docphp", NAVEGADOR, b"");
    assert_eq!(
        rebake_rs.body, rebake_php.body,
        "rebake do GET byte a byte RS x PHP"
    );
    assert_eq!(rebake_rs.body, assado_php, "rebake reproduz o assado");

    // Tema acad no upload: data guarda acad e a página sai acad.
    let up_acad_php = sobe_upload(
        php,
        &[
            ("customName", "acadphp.md"),
            ("doc", "1"),
            ("theme", "acad"),
        ],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_acad_php.status,
        200,
        "upload PHP acad: {}",
        up_acad_php.texto()
    );
    let up_acad_rs = sobe_upload(
        rs,
        &[("customName", "acadrs.md"), ("doc", "1"), ("theme", "acad")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_acad_rs.status,
        200,
        "upload RS acad: {}",
        up_acad_rs.texto()
    );
    let assado_acad_php = le_arquivo(&dados, "acadphp.html");
    let assado_acad_rs = le_arquivo(&dados, "acadrs.html");
    assert_eq!(
        normaliza(&assado_acad_rs, "acadrs"),
        normaliza(&assado_acad_php, "acadphp"),
        "assado acad bate"
    );
    assert!(
        String::from_utf8_lossy(&assado_acad_rs).contains("data-theme=\"acad\""),
        "página acad carrega o tema acad"
    );
    // O tema gravado aparece no rebake do GET: sem o assado em
    // disco, quem serve regenera com o tema do item.
    std::fs::remove_file(dados.join("files/acadrs.html")).unwrap();
    let rebake_acad = pedido(rs, "GET", "/acadrs", NAVEGADOR, b"");
    assert!(
        rebake_acad.texto().contains("data-theme=\"acad\""),
        "rebake do GET usa o tema gravado acad"
    );

    // Outras marcas de doc: render=md (PHP) e o cabeçalho
    // Fuxico-Doc (RS) produzem o mesmo tipo de item.
    let up_render = sobe_upload(
        php,
        &[("customName", "rendphp.md"), ("render", "md")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_render.status,
        200,
        "upload render=md: {}",
        up_render.texto()
    );
    assert_eq!(up_render.texto(), "http://paridade.local/rendphp\n");
    let up_cab = sobe_upload(
        rs,
        &[("customName", "cabrs.md")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[("Fuxico-Doc", "true")],
    );
    assert_eq!(up_cab.status, 200, "upload Fuxico-Doc: {}", up_cab.texto());
    assert_eq!(up_cab.texto(), "http://paridade.local/cabrs\n");
    for slug in ["rendphp", "cabrs"] {
        let item = pedido(
            php,
            "GET",
            &format!("/api/items?search={slug}"),
            &[AUTH],
            b"",
        );
        assert!(
            item.texto().contains("\"type\":\"doc\""),
            "{slug} virou doc: {}",
            item.texto()
        );
    }

    // Arquivo .txt com marca doc: o mime text/plain do validador
    // conta como Markdown pro PHP — vira doc dos dois lados.
    let up_txt_php = sobe_upload(
        php,
        &[("customName", "notaphp.txt"), ("doc", "1")],
        Some(("file", "nota.txt", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_txt_php.status,
        200,
        "upload txt PHP: {}",
        up_txt_php.texto()
    );
    let up_txt_rs = sobe_upload(
        rs,
        &[("customName", "notars.txt"), ("doc", "1")],
        Some(("file", "nota.txt", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_txt_rs.status,
        200,
        "upload txt RS: {}",
        up_txt_rs.texto()
    );
    let item_txt = pedido(rs, "GET", "/api/items?search=notars", &[AUTH], b"");
    assert!(
        item_txt.texto().contains("\"type\":\"doc\""),
        "txt com doc=1 vira doc: {}",
        item_txt.texto()
    );

    // Sem marca, .md segue arquivo comum (regressão da fatia 2):
    // URL com extensão e pré-download no navegador.
    let up_file = sobe_upload(
        rs,
        &[("customName", "solto.md")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(up_file.status, 200, "upload sem marca: {}", up_file.texto());
    assert_eq!(up_file.texto(), "http://paridade.local/solto.md\n");
    let item_file = pedido(php, "GET", "/api/items?search=solto", &[AUTH], b"");
    assert!(
        item_file.texto().contains("\"type\":\"file\""),
        "sem marca é file: {}",
        item_file.texto()
    );

    // Doc oneshot: o PHP apaga arquivos e item ANTES de servir o
    // GET — o stream responde então o 404 File Not Found do
    // Storage::streamFile (com display_errors desligado, como em
    // produção; o 200 poluído de warnings do servidor de
    // desenvolvimento é artefato de ambiente, não contrato).
    let up_once_php = sobe_upload(
        php,
        &[("customName", "oncephp.md"), ("doc", "1"), ("oneshot", "1")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_once_php.status,
        200,
        "upload oneshot PHP: {}",
        up_once_php.texto()
    );
    let up_once_rs = sobe_upload(
        rs,
        &[("customName", "oncers.md"), ("doc", "1"), ("oneshot", "1")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(
        up_once_rs.status,
        200,
        "upload oneshot RS: {}",
        up_once_rs.texto()
    );
    let get_once_php = pedido(php, "GET", "/oncephp", NAVEGADOR, b"");
    let get_once_rs = pedido(rs, "GET", "/oncers", NAVEGADOR, b"");
    assert_eq!(
        get_once_rs.status, get_once_php.status,
        "oneshot: status do GET igual ao do PHP"
    );
    assert_eq!(
        get_once_rs.body, get_once_php.body,
        "oneshot: corpo do GET igual ao do PHP"
    );
    let depois_php = pedido(php, "GET", "/oncephp", NAVEGADOR, b"");
    let depois_rs = pedido(rs, "GET", "/oncers", NAVEGADOR, b"");
    assert_eq!(depois_php.status, 404, "oneshot PHP some depois do GET");
    assert_eq!(depois_rs.status, 404, "oneshot RS some depois do GET");
}

#[test]
fn patch_de_doc_rebake_bate_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados =
        std::env::temp_dir().join(format!("fuxico-rs-paridade79-patch-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par(&dados);

    // Dois arquivos .md comuns, um por servidor.
    let up_php = sobe_upload(
        php,
        &[("customName", "virarphp.md")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(up_php.status, 200, "upload base PHP: {}", up_php.texto());
    let up_rs = sobe_upload(
        rs,
        &[("customName", "virarrs.md")],
        Some(("file", "meu-texto.md", MD_PROVA)),
        &[],
    );
    assert_eq!(up_rs.status, 200, "upload base RS: {}", up_rs.texto());
    assert!(
        !arquivo_existe(&dados, "virarphp.html"),
        "file não tem assado"
    );
    assert!(
        !arquivo_existe(&dados, "virarrs.html"),
        "file não tem assado"
    );

    // Virar doc pelo PATCH: assa o html (e não toca num PDF em
    // cache — o PHP só apaga o PDF no rebake e no content).
    std::fs::write(dados.join("files/virarphp.pdf"), b"%PDF-falso").unwrap();
    std::fs::write(dados.join("files/virarrs.pdf"), b"%PDF-falso").unwrap();
    let p_php = patch_json(php, "virarphp", "{\"type\":\"doc\"}");
    assert_eq!(p_php.status, 200, "PATCH PHP vira doc: {}", p_php.texto());
    assert!(
        p_php.texto().contains("\"type\":\"doc\""),
        "resposta do PATCH traz o doc: {}",
        p_php.texto()
    );
    let p_rs = patch_json(rs, "virarrs", "{\"type\":\"doc\"}");
    assert_eq!(p_rs.status, 200, "PATCH RS vira doc: {}", p_rs.texto());
    assert!(
        p_rs.texto().contains("\"type\":\"doc\""),
        "resposta do PATCH traz o doc: {}",
        p_rs.texto()
    );
    assert!(
        arquivo_existe(&dados, "virarphp.html"),
        "virar doc assou (PHP)"
    );
    assert!(
        arquivo_existe(&dados, "virarrs.html"),
        "virar doc assou (RS)"
    );
    assert!(
        arquivo_existe(&dados, "virarphp.pdf"),
        "virar doc NÃO apaga o PDF em cache (PHP)"
    );
    assert!(
        arquivo_existe(&dados, "virarrs.pdf"),
        "virar doc NÃO apaga o PDF em cache (RS)"
    );
    assert_eq!(
        normaliza(&le_arquivo(&dados, "virarrs.html"), "virarrs"),
        normaliza(&le_arquivo(&dados, "virarphp.html"), "virarphp"),
        "assado do PATCH bate"
    );
    // E o GET passa a servir a página nos dois leitores.
    let g = pedido(rs, "GET", "/virarphp", NAVEGADOR, b"");
    assert_eq!(g.status, 200, "GET do virado: status");
    assert_eq!(
        g.header("content-type"),
        "text/html; charset=UTF-8",
        "GET do virado serve a página"
    );

    // Troca de tema em doc: rebake com o tema novo e PDF apagado.
    let p_tema_php = patch_json(php, "virarphp", "{\"theme\":\"acad\"}");
    assert_eq!(
        p_tema_php.status,
        200,
        "PATCH tema PHP: {}",
        p_tema_php.texto()
    );
    let p_tema_rs = patch_json(rs, "virarrs", "{\"theme\":\"acad\"}");
    assert_eq!(
        p_tema_rs.status,
        200,
        "PATCH tema RS: {}",
        p_tema_rs.texto()
    );
    assert!(
        !arquivo_existe(&dados, "virarphp.pdf"),
        "tema apaga o PDF (PHP)"
    );
    assert!(
        !arquivo_existe(&dados, "virarrs.pdf"),
        "tema apaga o PDF (RS)"
    );
    assert_eq!(
        normaliza(&le_arquivo(&dados, "virarrs.html"), "virarrs"),
        normaliza(&le_arquivo(&dados, "virarphp.html"), "virarphp"),
        "assado com tema novo bate"
    );

    // Rebake explícito depois de trocar a fonte em disco.
    let md_novo: &[u8] = b"# Fonte Trocada\n\nConteudo novo da fonte.\n";
    std::fs::write(dados.join("files/virarphp.md"), md_novo).unwrap();
    std::fs::write(dados.join("files/virarrs.md"), md_novo).unwrap();
    std::fs::write(dados.join("files/virarphp.pdf"), b"%PDF-falso").unwrap();
    std::fs::write(dados.join("files/virarrs.pdf"), b"%PDF-falso").unwrap();
    let p_reb_php = patch_json(php, "virarphp", "{\"rebake\":true}");
    assert_eq!(
        p_reb_php.status,
        200,
        "PATCH rebake PHP: {}",
        p_reb_php.texto()
    );
    let p_reb_rs = patch_json(rs, "virarrs", "{\"rebake\":true}");
    assert_eq!(
        p_reb_rs.status,
        200,
        "PATCH rebake RS: {}",
        p_reb_rs.texto()
    );
    assert!(
        String::from_utf8_lossy(&le_arquivo(&dados, "virarphp.html")).contains("Fonte Trocada"),
        "rebake PHP usa a fonte nova"
    );
    assert!(
        String::from_utf8_lossy(&le_arquivo(&dados, "virarrs.html")).contains("Fonte Trocada"),
        "rebake RS usa a fonte nova"
    );
    assert!(
        !arquivo_existe(&dados, "virarphp.pdf"),
        "rebake apaga o PDF (PHP)"
    );
    assert!(
        !arquivo_existe(&dados, "virarrs.pdf"),
        "rebake apaga o PDF (RS)"
    );

    // Editar content de doc: grava a fonte, rebake dela e apaga o
    // PDF; o bruto passa a devolver o conteúdo novo.
    let md_editado: &[u8] = b"# Editado\n\nTexto editado pela API.\n";
    std::fs::write(dados.join("files/virarphp.pdf"), b"%PDF-falso").unwrap();
    std::fs::write(dados.join("files/virarrs.pdf"), b"%PDF-falso").unwrap();
    let corpo_edit = "{\"content\":\"# Editado\\n\\nTexto editado pela API.\\n\"}";
    let p_edit_php = patch_json(php, "virarphp", corpo_edit);
    assert_eq!(
        p_edit_php.status,
        200,
        "PATCH content PHP: {}",
        p_edit_php.texto()
    );
    let p_edit_rs = patch_json(rs, "virarrs", corpo_edit);
    assert_eq!(
        p_edit_rs.status,
        200,
        "PATCH content RS: {}",
        p_edit_rs.texto()
    );
    assert_eq!(
        le_arquivo(&dados, "virarrs.md"),
        md_editado,
        "content gravou a fonte (RS)"
    );
    assert!(
        String::from_utf8_lossy(&le_arquivo(&dados, "virarrs.html")).contains("Editado"),
        "content rebake no RS"
    );
    assert!(
        String::from_utf8_lossy(&le_arquivo(&dados, "virarphp.html")).contains("Editado"),
        "content rebake no PHP"
    );
    assert!(
        !arquivo_existe(&dados, "virarrs.pdf"),
        "content apaga o PDF (RS)"
    );
    assert!(
        !arquivo_existe(&dados, "virarphp.pdf"),
        "content apaga o PDF (PHP)"
    );
    let bruto = pedido(rs, "GET", "/virarrs", &[CURL], b"");
    assert_eq!(bruto.body, md_editado, "bruto devolve o conteúdo editado");

    // Virar file de volta: o assado some e o GET volta ao
    // pré-download.
    let p_file_php = patch_json(php, "virarphp", "{\"type\":\"file\"}");
    assert_eq!(
        p_file_php.status,
        200,
        "PATCH file PHP: {}",
        p_file_php.texto()
    );
    let p_file_rs = patch_json(rs, "virarrs", "{\"type\":\"file\"}");
    assert_eq!(
        p_file_rs.status,
        200,
        "PATCH file RS: {}",
        p_file_rs.texto()
    );
    assert!(
        !arquivo_existe(&dados, "virarphp.html"),
        "virar file apaga o assado (PHP)"
    );
    assert!(
        !arquivo_existe(&dados, "virarrs.html"),
        "virar file apaga o assado (RS)"
    );
    let g_file = pedido(rs, "GET", "/virarrs", NAVEGADOR, b"");
    assert_eq!(g_file.status, 200, "GET do desvirado: status");
    assert!(
        !g_file.texto().contains("fuxico-article"),
        "GET do desvirado não é a página de doc"
    );
}

// ---------- PDF via Joaju (dublê local chamado pelos dois lados) ----------

#[derive(Clone, Copy, PartialEq)]
enum ModoJoaju {
    Sucesso,
    Falha,
    Lixo,
    /// 200 com exatamente 100 bytes começando com `%PDF-`.
    CurtoPdf,
    /// 200 com 200 bytes sem o prefixo `%PDF-`.
    GrandeLixo,
}

/// Os pedidos gravados pelo dublê: (caminho, content-type, corpo).
type PedidosJoaju = std::sync::Mutex<Vec<(String, String, Vec<u8>)>>;

struct DubleJoaju {
    pedidos: std::sync::Arc<PedidosJoaju>,
    modo: std::sync::Arc<std::sync::Mutex<ModoJoaju>>,
}

const PDF_FALSO: &[u8] = b"%PDF-1.4 dubl\xc3\xaa do Joaju para a paridade do Fuxico: bytes suficientes para passar do corte de cem do compileDocToPdf do PHP, com o prefixo certo e corpo estavel.";

fn sobe_duble() -> (u16, DubleJoaju) {
    let pedidos = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let modo = std::sync::Arc::new(std::sync::Mutex::new(ModoJoaju::Sucesso));
    let duble = DubleJoaju {
        pedidos: pedidos.clone(),
        modo: modo.clone(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let porta = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for fluxo in listener.incoming() {
            let Ok(mut s) = fluxo else { continue };
            s.set_read_timeout(Some(Duration::from_secs(10))).ok();
            let mut bruto = Vec::new();
            let mut buf = [0u8; 8192];
            let mut fim_cab = None;
            let mut resto: Vec<u8> = Vec::new();
            while fim_cab.is_none() {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        bruto.extend_from_slice(&buf[..n]);
                        if let Some(p) = bruto.windows(4).position(|w| w == b"\r\n\r\n") {
                            fim_cab = Some(p);
                            resto = bruto[p + 4..].to_vec();
                        }
                    }
                    Err(_) => break,
                }
            }
            let Some(fim) = fim_cab else { continue };
            let cab = String::from_utf8_lossy(&bruto[..fim]).into_owned();
            let mut caminho = String::new();
            let mut ct = String::new();
            let mut esperado = 0usize;
            let mut espera_continue = false;
            for (i, linha) in cab.lines().enumerate() {
                if i == 0 {
                    caminho = linha.split_whitespace().nth(1).unwrap_or("").to_string();
                } else if let Some((k, v)) = linha.split_once(':') {
                    let k = k.trim().to_lowercase();
                    let v = v.trim().to_string();
                    if k == "content-type" {
                        ct = v;
                    } else if k == "content-length" {
                        esperado = v.parse().unwrap_or(0);
                    } else if k == "expect" && v.contains("100-continue") {
                        espera_continue = true;
                    }
                }
            }
            if espera_continue {
                s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok();
            }
            while resto.len() < esperado {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => resto.extend_from_slice(&buf[..n]),
                    Err(_) => break,
                }
            }
            resto.truncate(esperado);
            pedidos.lock().unwrap().push((caminho, ct, resto));
            let (status, corpo): (&str, Vec<u8>) = match *modo.lock().unwrap() {
                ModoJoaju::Sucesso => ("200 OK", PDF_FALSO.to_vec()),
                ModoJoaju::Falha => ("500 Internal Server Error", b"erro do joaju".to_vec()),
                ModoJoaju::Lixo => ("200 OK", b"isto nao e um pdf".to_vec()),
                ModoJoaju::CurtoPdf => {
                    let mut corpo = b"%PDF-".to_vec();
                    corpo.resize(100, b'x');
                    ("200 OK", corpo)
                }
                ModoJoaju::GrandeLixo => ("200 OK", vec![b'x'; 200]),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/pdf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                corpo.len()
            );
            s.write_all(resp.as_bytes()).ok();
            s.write_all(&corpo).ok();
        }
    });
    (porta, duble)
}

/// Despeja as entradas de um ZIP (nome, tamanho, sha256) via
/// python3, na ordem do diretório central — o payload ZIP do
/// /compile do PHP (DEFLATE) e o do RS (STORE) comparam assim,
/// entrada a entrada, sem depender do método.
fn despeja_zip(dados: &[u8], rotulo: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade79-zip-{rotulo}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let caminho = dir.join("payload.zip");
    std::fs::write(&caminho, dados).unwrap();
    let saida = Command::new("python3")
        .arg("-c")
        .arg(
            "import sys,zipfile,hashlib\nz=zipfile.ZipFile(sys.argv[1])\nfor n in z.namelist():\n d=z.read(n)\n print(n, len(d), hashlib.sha256(d).hexdigest())",
        )
        .arg(&caminho)
        .output()
        .expect("python3 lê o zip");
    assert!(
        saida.status.success(),
        "python3 lê o zip {rotulo}: {}",
        String::from_utf8_lossy(&saida.stderr)
    );
    String::from_utf8_lossy(&saida.stdout).into_owned()
}

fn encurta_mtime(dados: &std::path::Path, nome: &str, epoch: i64) {
    let caminho = dados.join("files").join(nome);
    let saida = Command::new("touch")
        .arg("-d")
        .arg(format!("@{epoch}"))
        .arg(&caminho)
        .output()
        .expect("touch no arquivo");
    assert!(saida.status.success(), "touch {nome} em {epoch}");
}

#[test]
fn pdf_de_doc_via_joaju_bate_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let (porta_duble, duble) = sobe_duble();
    let url_joaju = format!("http://127.0.0.1:{porta_duble}");
    let dados =
        std::env::temp_dir().join(format!("fuxico-rs-paridade79-pdf-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par_joaju(&dados, Some(&url_joaju));

    let md_pdf: &[u8] = "# Título PDF\n\nTexto com \"aspas\" e ação.\n".as_bytes();
    let up_php = sobe_upload(
        php,
        &[("customName", "pdfphp.md"), ("doc", "1")],
        Some(("file", "meu-texto.md", md_pdf)),
        &[],
    );
    assert_eq!(up_php.status, 200, "upload doc PHP: {}", up_php.texto());
    let up_rs = sobe_upload(
        rs,
        &[("customName", "pdfrs.md"), ("doc", "1")],
        Some(("file", "meu-texto.md", md_pdf)),
        &[],
    );
    assert_eq!(up_rs.status, 200, "upload doc RS: {}", up_rs.texto());

    // Primeira compilação pelo PHP: PDF servido com os cabeçalhos
    // exatos, e o dublê recebeu o payload JSON do json_encode.
    let pdf1 = pedido(php, "GET", "/pdfphp/pdf", NAVEGADOR, b"");
    assert_eq!(pdf1.status, 200, "GET /pdf PHP: {}", pdf1.texto());
    assert_eq!(pdf1.body, PDF_FALSO, "corpo é o PDF do dublê");
    assert_eq!(pdf1.header("content-type"), "application/pdf");
    assert_eq!(
        pdf1.header("content-disposition"),
        "inline; filename=\"meu-texto.pdf\""
    );
    assert_eq!(pdf1.header("cache-control"), "public, max-age=86400");
    assert_eq!(pdf1.header("content-length"), PDF_FALSO.len().to_string());
    {
        let pedidos = duble.pedidos.lock().unwrap();
        assert_eq!(pedidos.len(), 1, "uma chamada ao Joaju");
        let (caminho, ct, corpo) = &pedidos[0];
        assert_eq!(caminho, "/compile", "payload vai pro /compile");
        assert_eq!(ct, "application/json", "sem assets é JSON");
        let esperado = "{\"markdown\":\"# T\\u00edtulo PDF\\n\\nTexto com \\\"aspas\\\" e a\\u00e7\\u00e3o.\\n\"}";
        assert_eq!(
            String::from_utf8_lossy(corpo),
            esperado,
            "payload JSON é o json_encode do PHP"
        );
    }
    assert!(arquivo_existe(&dados, "pdfphp.pdf"), "cache do PDF gravado");

    // Cache válido: o RS serve o mesmo PDF sem chamar o Joaju, e a
    // rota .pdf dos dois lados serve o cache.
    let pdf2 = pedido(rs, "GET", "/pdfphp/pdf", NAVEGADOR, b"");
    assert_eq!(pdf2.status, 200, "GET /pdf RS com cache");
    assert_eq!(pdf2.body, PDF_FALSO, "RS serve o cache");
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        1,
        "cache válido não recompila"
    );
    let pdf3 = pedido(rs, "GET", "/pdfphp.pdf", NAVEGADOR, b"");
    assert_eq!(pdf3.status, 200, "GET .pdf RS");
    assert_eq!(pdf3.body, PDF_FALSO, ".pdf serve o cache");
    let pdf4 = pedido(php, "GET", "/pdfphp.pdf", NAVEGADOR, b"");
    assert_eq!(pdf4.body, PDF_FALSO, ".pdf do PHP serve o cache");
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        1,
        ".pdf também usa o cache"
    );

    // Compilação pelo RS (item pdfrs): mesmo PDF, segundo payload
    // idêntico ao do PHP.
    let pdf5 = pedido(rs, "GET", "/pdfrs/pdf", NAVEGADOR, b"");
    assert_eq!(pdf5.status, 200, "GET /pdf do item RS");
    assert_eq!(pdf5.body, PDF_FALSO);
    {
        let pedidos = duble.pedidos.lock().unwrap();
        assert_eq!(pedidos.len(), 2, "RS compilou uma vez");
        assert_eq!(
            pedidos[1].2, pedidos[0].2,
            "payload do RS é byte a byte o do PHP"
        );
        assert_eq!(pedidos[1].1, "application/json");
    }

    // Fonte mais nova que o cache invalida: tocar o .md pro futuro
    // faz os dois lados recompilarem a cada pedido.
    let futuro = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + 3600;
    encurta_mtime(&dados, "pdfphp.md", futuro);
    let pdf6 = pedido(rs, "GET", "/pdfphp/pdf", NAVEGADOR, b"");
    assert_eq!(pdf6.status, 200, "recompila com fonte nova (RS)");
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        3,
        "RS recompilou com a fonte mais nova"
    );
    let pdf7 = pedido(php, "GET", "/pdfphp/pdf", NAVEGADOR, b"");
    assert_eq!(pdf7.status, 200, "recompila com fonte nova (PHP)");
    assert_eq!(
        duble.pedidos.lock().unwrap().len(),
        4,
        "PHP também recompila (o cache segue mais velho que a fonte)"
    );

    // Com assets, o payload é o ZIP: mesmas entradas e conteúdos
    // nos dois lados (o método de compressão pode divergir).
    let png: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-da-prova";
    let up_assets = sobe_upload_multi(
        php,
        &[("customName", "zipdoc.md"), ("doc", "1")],
        &[
            ("file", "meu-texto.md", md_pdf),
            ("assets[]", "foto.png", png),
        ],
        &[],
    );
    assert_eq!(
        up_assets.status,
        200,
        "upload com assets: {}",
        up_assets.texto()
    );
    assert!(
        arquivo_existe(&dados, "zipdoc_assets/foto.png"),
        "asset gravado em <slug>_assets"
    );
    let antes = duble.pedidos.lock().unwrap().len();
    let pdf_zip_php = pedido(php, "GET", "/zipdoc/pdf", NAVEGADOR, b"");
    assert_eq!(pdf_zip_php.status, 200, "GET /pdf com assets (PHP)");
    assert_eq!(pdf_zip_php.body, PDF_FALSO);
    let despejo_php = {
        let pedidos = duble.pedidos.lock().unwrap();
        assert_eq!(pedidos.len(), antes + 1, "PHP compilou o zipdoc");
        let (_, ct, corpo) = &pedidos[antes];
        assert_eq!(ct, "application/zip", "com assets o payload é ZIP");
        despeja_zip(corpo, "php")
    };
    assert!(
        despejo_php.contains("main.md"),
        "zip tem main.md: {despejo_php}"
    );
    assert!(
        despejo_php.contains("attachments/foto.png"),
        "zip tem attachments/foto.png: {despejo_php}"
    );
    assert!(
        despejo_php.contains("\nfoto.png "),
        "zip tem foto.png na raiz: {despejo_php}"
    );
    // Apaga o cache e recompila pelo RS: o ZIP dele tem as mesmas
    // entradas e conteúdos.
    std::fs::remove_file(dados.join("files/zipdoc.pdf")).unwrap();
    let pdf_zip_rs = pedido(rs, "GET", "/zipdoc/pdf", NAVEGADOR, b"");
    assert_eq!(pdf_zip_rs.status, 200, "GET /pdf com assets (RS)");
    assert_eq!(pdf_zip_rs.body, PDF_FALSO);
    let despejo_rs = {
        let pedidos = duble.pedidos.lock().unwrap();
        assert_eq!(pedidos.len(), antes + 2, "RS recompilou o zipdoc");
        let (_, ct, corpo) = &pedidos[antes + 1];
        assert_eq!(ct, "application/zip", "RS também manda ZIP");
        despeja_zip(corpo, "rs")
    };
    assert_eq!(despejo_rs, despejo_php, "entradas e conteúdos do ZIP batem");

    // Falha do Joaju: /<slug>/pdf é o 502 exato dos dois lados;
    // /<slug>.pdf cai pro GET normal do doc (a página assada).
    *duble.modo.lock().unwrap() = ModoJoaju::Falha;
    let up_fail = sobe_upload(
        rs,
        &[("customName", "falhapdf.md"), ("doc", "1")],
        Some(("file", "meu-texto.md", md_pdf)),
        &[],
    );
    assert_eq!(
        up_fail.status,
        200,
        "upload do doc da falha: {}",
        up_fail.texto()
    );
    for (porta, quem) in [(rs, "RS"), (php, "PHP")] {
        let r = pedido(porta, "GET", "/falhapdf/pdf", NAVEGADOR, b"");
        assert_eq!(r.status, 502, "falha no /pdf ({quem})");
        assert_eq!(
            r.texto(),
            "Erro ao compilar PDF via Joaju.\n",
            "corpo do 502 ({quem})"
        );
        assert_eq!(
            r.header("content-type"),
            "text/plain; charset=UTF-8",
            "content-type do 502 ({quem})"
        );
    }
    let cai_rs = pedido(rs, "GET", "/falhapdf.pdf", NAVEGADOR, b"");
    let cai_php = pedido(php, "GET", "/falhapdf.pdf", NAVEGADOR, b"");
    assert_eq!(cai_rs.status, 200, ".pdf com falha cai pro GET (RS)");
    assert_eq!(cai_php.status, 200, ".pdf com falha cai pro GET (PHP)");
    assert_eq!(
        cai_rs.body, cai_php.body,
        ".pdf com falha: a página servida é a mesma"
    );
    assert_eq!(
        cai_rs.header("content-type"),
        "text/html; charset=UTF-8",
        ".pdf com falha serve o HTML assado"
    );

    // Resposta 200 que não é PDF também é falha pros dois lados.
    *duble.modo.lock().unwrap() = ModoJoaju::Lixo;
    let r_lixo_rs = pedido(rs, "GET", "/falhapdf/pdf", NAVEGADOR, b"");
    assert_eq!(r_lixo_rs.status, 502, "lixo do Joaju é 502 no RS");
    let r_lixo_php = pedido(php, "GET", "/falhapdf/pdf", NAVEGADOR, b"");
    assert_eq!(r_lixo_php.status, 502, "lixo do Joaju é 502 no PHP");
}

// ---------- sub-fatia gist do #79 ----------

const GIST_ZETA: &[u8] = b"print('zeta <&>')\nsegunda linha\n";
const GIST_README: &[u8] = b"# Leia-me do gist\n\nTexto com **negrito** e `codigo`.\n";
const GIST_ALFA: &[u8] = b"alfa puro\nsem newline no fim";

/// Sobe um gist por `POST /` (multipart `files[]`) na ordem dada.
fn sobe_gist(porta: u16, campos: &[(&str, &str)], arquivos: &[(&str, &[u8])]) -> Resp {
    let partes: Vec<(&str, &str, &[u8])> = arquivos
        .iter()
        .map(|(nome, bytes)| ("files[]", *nome, *bytes))
        .collect();
    sobe_upload_multi(porta, campos, &partes, &[])
}

fn mascaras_json_api(corpo: &str, slug: &str, token: &str) -> String {
    corpo.replace(slug, "SLUG").replace(token, "TOKEN")
}

fn campo_json(corpo: &str, campo: &str) -> String {
    let marca = format!("\"{campo}\": ");
    let resto = corpo
        .split(&marca)
        .nth(1)
        .unwrap_or_else(|| panic!("campo {campo} no JSON: {corpo}"));
    if let Some(r) = resto.strip_prefix('"') {
        r.split('"').next().unwrap_or("").to_string()
    } else {
        resto
            .split([',', '\n'])
            .next()
            .unwrap_or("")
            .trim()
            .to_string()
    }
}

#[test]
fn fluxos_de_gist_batem_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados =
        std::env::temp_dir().join(format!("fuxico-rs-paridade79-gist-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par(&dados);

    // Upload multipart files[] fora de ordem alfabética (zeta,
    // README, alfa): pelo PHP (slug gistphp) e pelo RS (slug gistrs).
    let arquivos: Vec<(&str, &[u8])> = vec![
        ("zeta.py", GIST_ZETA),
        ("README.md", GIST_README),
        ("alfa.txt", GIST_ALFA),
    ];
    for (porta, slug, quem) in [(php, "gistphp", "PHP"), (rs, "gistrs", "RS")] {
        let up = sobe_gist(porta, &[("customName", slug)], &arquivos);
        assert_eq!(up.status, 200, "upload de gist pelo {quem}: {}", up.texto());
        assert_eq!(
            up.texto(),
            format!("http://paridade.local/{slug}\n"),
            "resposta do upload de gist pelo {quem}"
        );
        assert_eq!(
            up.header("content-type"),
            "text/plain;charset=UTF-8",
            "content-type do upload de gist pelo {quem} (o do PHP observado)"
        );
        assert!(
            !up.header("x-token").is_empty(),
            "x-token presente no upload de gist pelo {quem}"
        );
    }

    // O assado da criação, de cada servidor, confere normalizado
    // (slug e carimbo de data fora).
    let assado_php = le_arquivo(&dados, "gistphp.html");
    let assado_rs = le_arquivo(&dados, "gistrs.html");
    assert_eq!(
        normaliza(&assado_rs, "gistrs"),
        normaliza(&assado_php, "gistphp"),
        "assado da criação do gist byte a byte (normalizado)"
    );
    assert!(
        String::from_utf8_lossy(&assado_php).contains("gist-tab"),
        "página de gist tem abas"
    );

    // A página servida nos 4 cruzamentos é o mesmo assado.
    for (porta, caminho, quem) in [
        (php, "/gistphp", "PHP lê o próprio"),
        (rs, "/gistphp", "RS lê o do PHP"),
        (php, "/gistrs", "PHP lê o do RS"),
        (rs, "/gistrs", "RS lê o próprio"),
    ] {
        let r = pedido(porta, "GET", caminho, NAVEGADOR, b"");
        assert_eq!(r.status, 200, "{quem}: status da página de gist");
        let esperado = if caminho == "/gistphp" {
            &assado_php
        } else {
            &assado_rs
        };
        assert_eq!(&r.body, esperado, "{quem}: página de gist byte a byte");
        assert_eq!(
            r.header("content-type"),
            "text/html; charset=UTF-8",
            "{quem}: content-type da página de gist"
        );
    }

    // Bruto multifiles (curl): blocos === File: na ordem do iterador
    // do PHP (sem ordenação), idênticos nos dois servidores.
    for slug in ["gistphp", "gistrs"] {
        let b_rs = pedido(rs, "GET", &format!("/{slug}"), &[CURL], b"");
        let b_php = pedido(php, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(b_rs.status, 200, "bruto de {slug} no RS");
        assert_eq!(
            b_rs.body, b_php.body,
            "bruto multifiles de {slug} byte a byte"
        );
        assert_eq!(
            b_rs.header("content-type"),
            "text/plain; charset=UTF-8",
            "content-type do bruto de {slug}"
        );
        assert!(
            b_rs.texto().contains("=== File: "),
            "bruto multifiles de {slug} tem blocos"
        );
    }
    // ?raw força o bruto mesmo com Accept de navegador.
    let q_rs = pedido(rs, "GET", "/gistphp?raw", NAVEGADOR, b"");
    let q_php = pedido(php, "GET", "/gistphp?raw", NAVEGADOR, b"");
    assert_eq!(q_rs.body, q_php.body, "?raw de gist byte a byte");

    // Sub-rotas raw: primeiro arquivo (ordem do iterador) e por nome.
    for slug in ["gistphp", "gistrs"] {
        for sub in ["raw", "r"] {
            let a = pedido(rs, "GET", &format!("/{slug}/{sub}"), &[CURL], b"");
            let b = pedido(php, "GET", &format!("/{slug}/{sub}"), &[CURL], b"");
            assert_eq!(a.status, b.status, "/{slug}/{sub}: status");
            assert_eq!(
                a.body, b.body,
                "/{slug}/{sub}: primeiro arquivo byte a byte"
            );
            assert_eq!(
                a.header("content-type"),
                b.header("content-type"),
                "/{slug}/{sub}: content-type"
            );
        }
        for (nome, ct) in [
            ("zeta.py", "text/plain; charset=UTF-8"),
            ("README.md", "text/markdown; charset=UTF-8"),
            ("alfa.txt", "text/plain; charset=UTF-8"),
        ] {
            let a = pedido(rs, "GET", &format!("/{slug}/raw/{nome}"), &[CURL], b"");
            let b = pedido(php, "GET", &format!("/{slug}/raw/{nome}"), &[CURL], b"");
            assert_eq!(a.status, 200, "/{slug}/raw/{nome} no RS");
            assert_eq!(a.body, b.body, "/{slug}/raw/{nome} byte a byte");
            assert_eq!(a.header("content-type"), ct, "/{slug}/raw/{nome}: mime");
        }
    }

    // raw de nome inexistente cai pro fluxo GET normal do gist:
    // com Accept de navegador serve a página; com curl, o bruto.
    let cai_pagina_rs = pedido(rs, "GET", "/gistphp/raw/naoexiste.txt", NAVEGADOR, b"");
    let cai_pagina_php = pedido(php, "GET", "/gistphp/raw/naoexiste.txt", NAVEGADOR, b"");
    assert_eq!(cai_pagina_rs.status, 200, "raw inexistente: página no RS");
    assert_eq!(
        cai_pagina_rs.body, cai_pagina_php.body,
        "raw inexistente: página igual"
    );
    let cai_bruto_rs = pedido(rs, "GET", "/gistphp/raw/naoexiste.txt", &[CURL], b"");
    let cai_bruto_php = pedido(php, "GET", "/gistphp/raw/naoexiste.txt", &[CURL], b"");
    assert_eq!(
        cai_bruto_rs.body, cai_bruto_php.body,
        "raw inexistente: bruto igual"
    );

    // ZIP: entradas e conteúdos via python (leitor estrito), na
    // ordem do iterador; cabeçalhos iguais; segunda vinda usa cache.
    for slug in ["gistphp", "gistrs"] {
        let z_rs = pedido(rs, "GET", &format!("/{slug}/zip"), &[CURL], b"");
        let z_php = pedido(php, "GET", &format!("/{slug}/zip"), &[CURL], b"");
        assert_eq!(z_rs.status, 200, "zip de {slug} no RS");
        assert_eq!(z_php.status, 200, "zip de {slug} no PHP");
        assert_eq!(
            z_rs.header("content-type"),
            "application/zip",
            "zip de {slug}: content-type"
        );
        assert_eq!(
            z_rs.header("content-disposition"),
            z_php.header("content-disposition"),
            "zip de {slug}: nome de download"
        );
        assert_eq!(
            despeja_zip(&z_rs.body, &format!("rs-{slug}")),
            despeja_zip(&z_php.body, &format!("php-{slug}")),
            "zip de {slug}: entradas e conteúdos"
        );
        let z2 = pedido(rs, "GET", &format!("/{slug}/zip"), &[CURL], b"");
        assert_eq!(
            despeja_zip(&z2.body, &format!("rs2-{slug}")),
            despeja_zip(&z_php.body, &format!("php2-{slug}")),
            "zip de {slug} em cache: entradas e conteúdos"
        );
    }

    // embed.js: byte a byte nos cruzamentos, com filtro e tema.
    for slug in ["gistphp", "gistrs"] {
        for consulta in ["", "?file=alfa.txt", "?theme=acad", "?file=inexistente.txt"] {
            let e_rs = pedido(
                rs,
                "GET",
                &format!("/{slug}/embed.js{consulta}"),
                &[CURL],
                b"",
            );
            let e_php = pedido(
                php,
                "GET",
                &format!("/{slug}/embed.js{consulta}"),
                &[CURL],
                b"",
            );
            assert_eq!(e_rs.status, 200, "embed.js de {slug}{consulta} no RS");
            assert_eq!(
                e_rs.body, e_php.body,
                "embed.js de {slug}{consulta} byte a byte"
            );
            assert_eq!(
                e_rs.header("content-type"),
                "application/javascript; charset=UTF-8",
                "embed.js de {slug}: content-type"
            );
            assert_eq!(
                e_rs.header("cache-control"),
                "public, max-age=300",
                "embed.js de {slug}: cache"
            );
        }
    }

    // Rebake só por ausência, sem tema (sempre zine), determinístico
    // pelo created_at gravado: apaga o assado e compara o reassado
    // de cada servidor sobre o item do outro.
    for slug in ["gistphp", "gistrs"] {
        std::fs::remove_file(dados.join("files").join(format!("{slug}.html"))).unwrap();
        let re_php = pedido(php, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(re_php.status, 200, "rebake de {slug} no PHP");
        std::fs::remove_file(dados.join("files").join(format!("{slug}.html"))).unwrap();
        let re_rs = pedido(rs, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(re_rs.status, 200, "rebake de {slug} no RS");
        assert_eq!(re_rs.body, re_php.body, "rebake de {slug} byte a byte");
        assert!(
            re_rs.texto().contains("data-theme=\"zine\""),
            "rebake de {slug} sem tema: zine"
        );
    }

    // Erro de upload: type=gist sem arquivo nenhum.
    for (porta, quem) in [(php, "PHP"), (rs, "RS")] {
        let erro = sobe_upload(porta, &[("type", "gist")], None, &[]);
        assert_eq!(erro.status, 400, "gist sem arquivos no {quem}");
        assert_eq!(
            erro.texto(),
            "Error: No files provided for Gist.\n",
            "erro de gist sem arquivos no {quem}"
        );
    }

    // Gist de arquivo único pelo campo file + type=gist: o bruto
    // sai puro, sem cabeçalho de bloco.
    for (porta, slug, quem) in [(php, "gistunico", "PHP"), (rs, "gistso", "RS")] {
        let up = sobe_upload(
            porta,
            &[("customName", slug), ("type", "gist")],
            Some(("file", "solo.txt", b"conteudo solo\n")),
            &[],
        );
        assert_eq!(
            up.status,
            200,
            "gist de arquivo único pelo {quem}: {}",
            up.texto()
        );
    }
    for slug in ["gistunico", "gistso"] {
        let b_rs = pedido(rs, "GET", &format!("/{slug}"), &[CURL], b"");
        let b_php = pedido(php, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(
            b_rs.body,
            b"conteudo solo\n".as_slice(),
            "bruto de {slug}: conteúdo puro"
        );
        assert_eq!(b_rs.body, b_php.body, "bruto de {slug} byte a byte");
        let r_rs = pedido(rs, "GET", &format!("/{slug}/raw"), &[CURL], b"");
        let r_php = pedido(php, "GET", &format!("/{slug}/raw"), &[CURL], b"");
        assert_eq!(r_rs.body, r_php.body, "raw de {slug} byte a byte");
    }

    // Oneshot: a queima apaga antes de servir — o bruto sai vazio
    // e o item some; noutro item, o HTML sai a página reassada com
    // zero arquivos (quirk do PHP).
    for (porta, slug) in [(php, "gistburn"), (rs, "gistqueima")] {
        let up = sobe_gist(porta, &[("customName", slug), ("oneshot", "1")], &arquivos);
        assert_eq!(up.status, 200, "upload oneshot de {slug}");
    }
    let burn_rs = pedido(rs, "GET", "/gistburn", &[CURL], b"");
    let burn_php = pedido(php, "GET", "/gistqueima", &[CURL], b"");
    assert_eq!(burn_rs.status, 200, "bruto oneshot no RS");
    assert_eq!(
        burn_rs.body, burn_php.body,
        "bruto oneshot: vazio dos dois lados"
    );
    assert!(
        burn_rs.body.is_empty(),
        "bruto oneshot queima antes de servir"
    );
    for (porta, slug) in [(php, "gistburn2"), (rs, "gistqueima2")] {
        let up = sobe_gist(porta, &[("customName", slug), ("oneshot", "1")], &arquivos);
        assert_eq!(up.status, 200, "upload oneshot html de {slug}");
    }
    let h_rs = pedido(rs, "GET", "/gistburn2", NAVEGADOR, b"");
    let h_php = pedido(php, "GET", "/gistqueima2", NAVEGADOR, b"");
    assert_eq!(h_rs.status, 200, "html oneshot no RS");
    assert!(
        h_rs.texto().contains("0 arquivos"),
        "html oneshot: página reassada vazia no RS"
    );
    assert_eq!(
        normaliza(&h_rs.body, "gistburn2"),
        normaliza(&h_php.body, "gistqueima2"),
        "html oneshot: página vazia byte a byte (normalizada)"
    );
    let depois = pedido(rs, "GET", "/gistburn2", NAVEGADOR, b"");
    assert_eq!(depois.status, 404, "item oneshot some depois da queima");
}

#[test]
fn api_de_gist_bate_com_o_php() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade79-gistapi-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par(&dados);

    // Sem ficha em instância privada: o 401 é o do portão da API.
    for (porta, quem) in [(php, "PHP"), (rs, "RS")] {
        let sem = pedido(
            porta,
            "POST",
            "/api/gist",
            &[("Content-Type", "application/json")],
            br#"{"files":{"a.txt":"x"}}"#,
        );
        assert_eq!(sem.status, 401, "api/gist sem ficha no {quem}");
        assert_eq!(
            sem.texto(),
            "{\"error\":\"Unauthorized\",\"message\":\"Ficha ou token de acesso inv\\u00e1lido ou ausente. Esta rota requer autentica\\u00e7\\u00e3o.\"}",
            "401 da api/gist no {quem}"
        );
    }

    // Erros JSON: sem files, files vazio, multipart sem arquivos.
    for (porta, quem) in [(php, "PHP"), (rs, "RS")] {
        for corpo in [r#"{}"#, r#"{"files":{}}"#, r#"{"files":[]}"#] {
            let e = pedido(
                porta,
                "POST",
                "/api/gist",
                &[AUTH, ("Content-Type", "application/json")],
                corpo.as_bytes(),
            );
            assert_eq!(e.status, 400, "api/gist {corpo} no {quem}");
            assert_eq!(
                e.texto(),
                "{\"error\":\"Missing or invalid \\\"files\\\" object.\"}",
                "erro de files no {quem}"
            );
            assert_eq!(
                e.header("content-type"),
                "application/json",
                "erro de files no {quem}: content-type"
            );
        }
        let (ct, corpo) = multipart_multi(&[("title", "vazio")], &[]);
        let e = pedido(
            porta,
            "POST",
            "/api/gist",
            &[AUTH, ("Content-Type", ct.as_str())],
            &corpo,
        );
        assert_eq!(e.status, 400, "api/gist multipart vazio no {quem}");
        assert_eq!(
            e.texto(),
            "{\"error\":\"No files provided for Gist.\"}",
            "erro multipart vazio no {quem}"
        );
    }

    // Criação JSON pelos dois servidores: resposta pretty com slug e
    // token mascarados confere byte a byte; arquivos em subpasta.
    let corpo_json = "{\"title\":\"Gist da API\",\"theme\":\"acad\",\"files\":{\"b.txt\":\"bee\\n\",\"a.md\":\"# A\\n\\ncorpo a\\n\",\"pasta/inner.txt\":\"dentro\\n\"}}";
    let mut slugs = Vec::new();
    for (porta, quem) in [(php, "PHP"), (rs, "RS")] {
        let c = pedido(
            porta,
            "POST",
            "/api/gist",
            &[AUTH, ("Content-Type", "application/json")],
            corpo_json.as_bytes(),
        );
        assert_eq!(c.status, 200, "api/gist JSON no {quem}: {}", c.texto());
        assert_eq!(
            c.header("content-type"),
            "application/json",
            "api/gist JSON no {quem}: content-type"
        );
        assert!(
            !c.header("x-token").is_empty(),
            "api/gist JSON no {quem}: x-token"
        );
        let slug = campo_json(&c.texto(), "slug");
        let token = campo_json(&c.texto(), "x_token");
        slugs.push((slug, c.texto(), token));
    }
    let (slug_php, resp_php, tok_php) = &slugs[0];
    let (slug_rs, resp_rs, tok_rs) = &slugs[1];
    assert_eq!(
        mascaras_json_api(resp_rs, slug_rs, tok_rs),
        mascaras_json_api(resp_php, slug_php, tok_php),
        "resposta JSON da api/gist byte a byte (slug/token mascarados)"
    );

    // Os itens criados pela API leem igual nos dois servidores:
    // página (assado acad da criação), raw em subpasta e zip.
    for slug in [slug_php, slug_rs] {
        let p_rs = pedido(rs, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        let p_php = pedido(php, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(
            p_rs.body, p_php.body,
            "página do gist da API {slug} byte a byte"
        );
        assert!(
            p_rs.texto().contains("data-theme=\"acad\""),
            "gist da API {slug}: tema acad no assado da criação"
        );
        let inner_rs = pedido(
            rs,
            "GET",
            &format!("/{slug}/raw/pasta/inner.txt"),
            &[CURL],
            b"",
        );
        let inner_php = pedido(
            php,
            "GET",
            &format!("/{slug}/raw/pasta/inner.txt"),
            &[CURL],
            b"",
        );
        assert_eq!(
            inner_rs.body,
            b"dentro\n".as_slice(),
            "raw em subpasta de {slug}"
        );
        assert_eq!(
            inner_rs.body, inner_php.body,
            "raw em subpasta de {slug} byte a byte"
        );
        let z_rs = pedido(rs, "GET", &format!("/{slug}/zip"), &[CURL], b"");
        let z_php = pedido(php, "GET", &format!("/{slug}/zip"), &[CURL], b"");
        assert_eq!(
            z_rs.header("content-disposition"),
            "attachment; filename=\"Gist_da_API.zip\"",
            "zip do gist da API {slug}: nome do original_name"
        );
        assert_eq!(
            despeja_zip(&z_rs.body, &format!("apirs-{slug}")),
            despeja_zip(&z_php.body, &format!("apiphp-{slug}")),
            "zip do gist da API {slug}: entradas e conteúdos"
        );
        // Rebake do gist da API: sem tema no GET (zine), byte a byte.
        std::fs::remove_file(dados.join("files").join(format!("{slug}.html"))).unwrap();
        let re_php = pedido(php, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        std::fs::remove_file(dados.join("files").join(format!("{slug}.html"))).unwrap();
        let re_rs = pedido(rs, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(
            re_rs.body, re_php.body,
            "rebake do gist da API {slug} byte a byte"
        );
        assert!(
            re_rs.texto().contains("data-theme=\"zine\""),
            "rebake do gist da API {slug}: zine"
        );
    }

    // Criação multipart pela API (sem Accept JSON): resposta texto
    // com a URL; a página lê igual nos dois servidores.
    let mut slugs_mp = Vec::new();
    for (porta, quem) in [(php, "PHP"), (rs, "RS")] {
        let (ct, corpo) = multipart_multi(
            &[("title", "Gist Multipart")],
            &[
                ("files[]", "um.txt", b"um\n"),
                ("files[]", "dois.txt", b"dois\n"),
            ],
        );
        let c = pedido(
            porta,
            "POST",
            "/api/gist",
            &[AUTH, ("Content-Type", ct.as_str())],
            &corpo,
        );
        assert_eq!(c.status, 200, "api/gist multipart no {quem}: {}", c.texto());
        assert_eq!(
            c.header("content-type"),
            "text/plain;charset=UTF-8",
            "api/gist multipart no {quem}: content-type texto (o do PHP observado)"
        );
        let url = c.texto();
        let slug = url.trim_end().rsplit('/').next().unwrap_or("").to_string();
        assert!(
            !slug.is_empty(),
            "api/gist multipart no {quem}: slug na URL"
        );
        slugs_mp.push(slug);
    }
    for slug in &slugs_mp {
        let p_rs = pedido(rs, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        let p_php = pedido(php, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(
            p_rs.body, p_php.body,
            "página do gist multipart da API byte a byte"
        );
    }

    // Oneshot pela API JSON: o primeiro GET queima (página vazia),
    // o segundo é 404 — cruzando quem cria e quem queima.
    for (cria, queima_porta, quem) in [
        (php, rs, "PHP cria, RS queima"),
        (rs, php, "RS cria, PHP queima"),
    ] {
        let c = pedido(
            cria,
            "POST",
            "/api/gist",
            &[AUTH, ("Content-Type", "application/json")],
            br#"{"oneshot":true,"files":{"x.txt":"x\n"}}"#,
        );
        assert_eq!(c.status, 200, "api/gist oneshot ({quem}): {}", c.texto());
        let slug = campo_json(&c.texto(), "slug");
        let q = pedido(queima_porta, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(q.status, 200, "queima oneshot ({quem})");
        assert!(
            q.texto().contains("0 arquivos"),
            "queima oneshot ({quem}): página vazia"
        );
        let depois = pedido(queima_porta, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(depois.status, 404, "oneshot some ({quem})");
    }

    // embed.js de item file: o PHP chama um método inexistente do
    // Storage (fatal) — o RS responde o mesmo status e corpo,
    // seja ele qual for (divergência do PHP, declarada no README).
    let up = sobe_upload(
        php,
        &[("customName", "arquivoembed.txt")],
        Some(("file", "arquivo.txt", b"conteudo do arquivo\n")),
        &[],
    );
    assert_eq!(
        up.status,
        200,
        "upload do arquivo pro embed: {}",
        up.texto()
    );
    let e_rs = pedido(rs, "GET", "/arquivoembed/embed.js", &[CURL], b"");
    let e_php = pedido(php, "GET", "/arquivoembed/embed.js", &[CURL], b"");
    assert_eq!(
        e_rs.status, e_php.status,
        "embed.js de file: status igual ao do PHP"
    );
    assert_eq!(
        e_rs.body, e_php.body,
        "embed.js de file: corpo igual ao do PHP"
    );
}

/// Cache do PDF (rodada 4 da ph7 do #79): descarte só nos gatilhos
/// de rebake, validade por tamanho e mtimes (fonte e assets), e o
/// corte de aceite da resposta do Joaju (>100 bytes e `%PDF-`).
#[test]
fn pdf_cache_validacao_e_descarte() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let (porta_duble, duble) = sobe_duble();
    let url_joaju = format!("http://127.0.0.1:{porta_duble}");
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade79-pdfcache-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par_joaju(&dados, Some(&url_joaju));
    let conta = || duble.pedidos.lock().unwrap().len();

    let up = sobe_upload(
        rs,
        &[("customName", "cache.md"), ("doc", "1")],
        Some(("file", "cache.md", b"# Cache\n\ncorpo\n")),
        &[],
    );
    assert_eq!(up.status, 200, "upload doc: {}", up.texto());
    let pdf1 = pedido(rs, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf1.status, 200, "pdf inicial: {}", pdf1.texto());
    assert_eq!(conta(), 1, "compilou uma vez");
    assert!(arquivo_existe(&dados, "cache.pdf"), "cache gravado");

    // PATCH sem rebake não descarta o cache.
    let p = patch_json(rs, "cache", "{\"max_downloads\":5}");
    assert_eq!(p.status, 200, "patch comum: {}", p.texto());
    assert!(
        arquivo_existe(&dados, "cache.pdf"),
        "patch comum mantém o cache"
    );
    let p = patch_json(rs, "cache", "{\"rebake\":\"\"}");
    assert_eq!(p.status, 200, "patch rebake vazio: {}", p.texto());
    assert!(
        arquivo_existe(&dados, "cache.pdf"),
        "rebake vazio mantém o cache"
    );
    // Troca de tema é gatilho de rebake: descarta.
    let p = patch_json(rs, "cache", "{\"theme\":\"acad\"}");
    assert_eq!(p.status, 200, "patch tema: {}", p.texto());
    assert!(
        !arquivo_existe(&dados, "cache.pdf"),
        "tema descarta o cache"
    );
    let pdf2 = pedido(rs, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf2.status, 200, "pdf recompilado");
    assert_eq!(conta(), 2, "recompilou após o descarte");

    // Cache de tamanho zero não vale: recompila.
    std::fs::write(dados.join("files").join("cache.pdf"), b"").unwrap();
    let pdf3 = pedido(rs, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf3.status, 200, "pdf após zerar: {}", pdf3.texto());
    assert_eq!(pdf3.body, PDF_FALSO, "corpo recompilado");
    assert_eq!(conta(), 3, "cache zero recompila");

    // Asset mais novo que o PDF invalida; mais velho, não.
    let dir_assets = dados.join("files").join("cache_assets");
    std::fs::create_dir_all(&dir_assets).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    std::fs::write(dir_assets.join("a.txt"), b"asset v1").unwrap();
    let pdf4 = pedido(rs, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf4.status, 200);
    assert_eq!(conta(), 4, "asset novo recompila");
    let pdf5 = pedido(rs, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf5.status, 200);
    assert_eq!(conta(), 4, "asset velho não recompila");
    std::thread::sleep(Duration::from_millis(1200));
    std::fs::write(dir_assets.join("a.txt"), b"asset v2").unwrap();
    let pdf6 = pedido(php, "GET", "/cache/pdf", NAVEGADOR, b"");
    assert_eq!(pdf6.status, 200);
    assert_eq!(conta(), 5, "asset renovado recompila (via PHP)");

    // O corte de aceite do Joaju: 100 bytes exatos ou lixo grande
    // não viram PDF (502 e nenhum cache).
    for (modo, rotulo) in [
        (ModoJoaju::CurtoPdf, "100 bytes com prefixo"),
        (ModoJoaju::GrandeLixo, "200 bytes sem prefixo"),
    ] {
        *duble.modo.lock().unwrap() = modo;
        let slug = format!("corte{}", rotulo.len());
        let up = sobe_upload(
            rs,
            &[("customName", &format!("{slug}.md")), ("doc", "1")],
            Some(("file", "corte.md", b"# Corte\n")),
            &[],
        );
        assert_eq!(up.status, 200, "{rotulo} upload: {}", up.texto());
        let r = pedido(rs, "GET", &format!("/{slug}/pdf"), NAVEGADOR, b"");
        assert_eq!(r.status, 502, "{rotulo} rs: {}", r.texto());
        let p = pedido(php, "GET", &format!("/{slug}/pdf"), NAVEGADOR, b"");
        assert_eq!(p.status, 502, "{rotulo} php: {}", p.texto());
        assert!(
            !arquivo_existe(&dados, &format!("{slug}.pdf")),
            "{rotulo}: nada vira cache"
        );
    }
    *duble.modo.lock().unwrap() = ModoJoaju::Sucesso;
}

/// Variantes da API de gist (rodada 4 da ph7 do #79): files como
/// array (strings e objetos), valores-objeto no mapa, título por
/// description, tema, e o gist multipart com parte `files` (sem
/// colchetes) e com o campo `file` único.
#[test]
fn api_gist_variantes() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade79-gistvar-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dados).unwrap();
    let (php, rs, _guardas) = sobe_par(&dados);
    let json: &[(&str, &str)] = &[AUTH, ("Content-Type", "application/json")];

    // Criação gêmea: um servidor cria, o outro lê a página; depois
    // inverte. Devolve os slugs criados.
    let cria = |porta: u16, corpo: &[u8]| pedido(porta, "POST", "/api/gist", json, corpo);
    let slug_de = |resp: &Resp| -> String {
        let t = resp.texto();
        let pos = t.find("\"slug\"").expect("slug na resposta");
        let resto = &t[pos + 6..];
        let ini = resto.find('"').expect("abre") + 1;
        let fim = resto[ini..].find('"').expect("fecha") + ini;
        resto[ini..fim].to_string()
    };

    // Divergência declarada (família do footnote `[^1]` da rodada
    // 2): com `files` em ARRAY JSON — ou chave numérica no mapa —
    // as chaves viram inteiros no PHP e o `ltrim()` do
    // `storeGistFiles` morre com TypeError sob `strict_types`
    // (500 de corpo vazio, diretório do gist criado, nenhum item).
    // O porte aceita e nomeia "0", "1", ... — conferido só no RS.
    for corpo in [
        br#"{"files":["conteudo um","conteudo dois"]}"#.as_slice(),
        br#"{"files":[{"content":"alfa"},{"content":"beta"}]}"#.as_slice(),
        br#"{"files":{"0":"x"}}"#.as_slice(),
    ] {
        let r = cria(rs, corpo);
        assert_eq!(r.status, 200, "array/numerico rs: {}", r.texto());
        let sr = slug_de(&r);
        let pagina = pedido(rs, "GET", &format!("/{sr}"), NAVEGADOR, b"");
        assert_eq!(pagina.status, 200, "página do gist de array");
        let p = cria(php, corpo);
        assert_eq!(
            p.status,
            500,
            "php morre nas chaves inteiras: {}",
            p.texto()
        );
        assert!(p.body.is_empty(), "500 do php é vazio");
    }

    for (corpo, rotulo) in [
        (
            br#"{"files":{"a.txt":{"content":"aninhado"}}}"#.as_slice(),
            "files mapa de objetos",
        ),
        (
            br#"{"files":{"a.txt":"x"},"description":"Titulo Desc"}"#.as_slice(),
            "título por description",
        ),
        (
            br#"{"files":{"a.txt":"x"},"title":"Titulo Um","description":"Desc Dois"}"#.as_slice(),
            "título vence description",
        ),
        (
            br#"{"files":{"a.txt":"x"},"theme":"acad"}"#.as_slice(),
            "tema acad na api",
        ),
        (
            br#"{"files":{"a.txt":"x"},"expiration":"never"}"#.as_slice(),
            "expiration alias",
        ),
    ] {
        let p = cria(php, corpo);
        let r = cria(rs, corpo);
        assert_eq!(p.status, 200, "{rotulo} php: {}", p.texto());
        assert_eq!(r.status, 200, "{rotulo} rs: {}", r.texto());
        let sp = slug_de(&p);
        let sr = slug_de(&r);
        // As páginas assadas dos gêmeos batem (normalizando o slug).
        let pag_p = pedido(php, "GET", &format!("/{sp}"), NAVEGADOR, b"");
        let pag_r = pedido(rs, "GET", &format!("/{sr}"), NAVEGADOR, b"");
        assert_eq!(pag_p.status, 200, "{rotulo} página php");
        assert_eq!(pag_r.status, 200, "{rotulo} página rs");
        assert_eq!(
            pag_p.texto().replace(&sp, "SLUG"),
            pag_r.texto().replace(&sr, "SLUG"),
            "{rotulo}: páginas dos gêmeos"
        );
        // O bruto também bate.
        let b_p = pedido(php, "GET", &format!("/{sp}?raw=1"), &[CURL], b"");
        let b_r = pedido(rs, "GET", &format!("/{sr}?raw=1"), &[CURL], b"");
        assert_eq!(b_p.body, b_r.body, "{rotulo}: bruto");
    }

    // files inválidos: string solta e número.
    for corpo in [
        br#"{"files":"texto"}"#.as_slice(),
        br#"{"files":42}"#.as_slice(),
        br#"{"files":null}"#.as_slice(),
    ] {
        let p = cria(php, corpo);
        let r = cria(rs, corpo);
        assert_eq!(p.status, r.status, "files inválido: status");
        assert_eq!(p.status, 400, "files inválido: {}", p.texto());
        assert_eq!(p.body, r.body, "files inválido: corpo");
    }

    // Multipart na API: parte `files` (sem colchetes) e `file` único.
    let b = "----fuxicogistvar";
    let monta = |partes: &[(&str, Option<&str>, &[u8])]| -> Vec<u8> {
        let mut out = Vec::new();
        for (nome, arquivo, bytes) in partes {
            match arquivo {
                Some(f) => out.extend_from_slice(
                    format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"; filename=\"{f}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
                ),
                None => out.extend_from_slice(
                    format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"\r\n\r\n").as_bytes(),
                ),
            }
            out.extend_from_slice(bytes);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
        out
    };
    let mp: &[(&str, &str)] = &[
        AUTH,
        (
            "Content-Type",
            "multipart/form-data; boundary=----fuxicogistvar",
        ),
    ];
    // Parte `files` sem colchetes: o PHP não a coleta (o
    // `$_FILES['files']` dela não é array) — 400 nos dois.
    let corpo = monta(&[("files", Some("solo.txt"), b"so um".as_slice())]);
    let p = pedido(php, "POST", "/api/gist", mp, &corpo);
    let r = pedido(rs, "POST", "/api/gist", mp, &corpo);
    assert_eq!(p.status, 400, "files sem colchetes php: {}", p.texto());
    assert_eq!(r.status, 400, "files sem colchetes rs: {}", r.texto());
    assert_eq!(p.texto(), r.texto(), "erro do files sem colchetes");

    for (partes, rotulo) in [
        (
            vec![("file", Some("unico.txt"), b"arquivo unico".as_slice())],
            "campo file único",
        ),
        (
            vec![
                ("files[]", Some("a.txt"), b"primeiro".as_slice()),
                ("files[]", Some("b.txt"), b"segundo".as_slice()),
                ("theme", None, b"acad".as_slice()),
            ],
            "files[] com tema acad",
        ),
    ] {
        let corpo = monta(&partes);
        let p = pedido(php, "POST", "/api/gist", mp, &corpo);
        let r = pedido(rs, "POST", "/api/gist", mp, &corpo);
        assert_eq!(p.status, 200, "{rotulo} php: {}", p.texto());
        assert_eq!(r.status, 200, "{rotulo} rs: {}", r.texto());
    }

    // Raw de gist por extensão: o mime segue o nome do arquivo.
    let g = cria(rs, br##"{"files":{"a.json":"{}","b.html":"<p>x</p>","c.css":"a{}","d.md":"# t","e.txt":"oi"}}"##);
    assert_eq!(g.status, 200, "gist mimes: {}", g.texto());
    let sg = slug_de(&g);
    for (nome, mime) in [
        ("a.json", "application/json; charset=UTF-8"),
        ("b.html", "text/html; charset=UTF-8"),
        ("c.css", "text/css; charset=UTF-8"),
        ("d.md", "text/markdown; charset=UTF-8"),
        ("e.txt", "text/plain; charset=UTF-8"),
    ] {
        let p = pedido(php, "GET", &format!("/{sg}/raw/{nome}"), &[CURL], b"");
        let r = pedido(rs, "GET", &format!("/{sg}/raw/{nome}"), &[CURL], b"");
        assert_eq!(p.status, 200, "raw {nome} php");
        assert_eq!(r.status, 200, "raw {nome} rs");
        assert_eq!(r.header("content-type"), mime, "raw {nome}: mime rs");
        assert_eq!(p.header("content-type"), mime, "raw {nome}: mime php");
        assert_eq!(p.body, r.body, "raw {nome}: corpo");
    }
}

/// O teto de payload do gist (upload e API) com
/// `FUXICO_MAX_UPLOAD_SIZE` pequeno: no teto passa, um byte a mais
/// é 413.
#[test]
fn gist_payload_no_teto() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade79-gistteto-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dados).unwrap();
    // Par com o teto em 10 bytes.
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados_str = dados.to_str().unwrap().to_string();
    let porta_php = porta_livre();
    let _g1 = Guarda(
        Command::new("php")
            .args([
                "-S",
                &format!("127.0.0.1:{porta_php}"),
                "-t",
                server_php.to_str().unwrap(),
                server_php.join("index.php").to_str().unwrap(),
            ])
            .env("FUXICO_DATA_DIR", &dados_str)
            .env("FUXICO_AUTH_TOKENS", "ficha-paridade")
            .env("FUXICO_MAX_UPLOAD_SIZE", "10")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o PHP"),
    );
    espera_pronto(porta_php, "PHP");
    let porta_rs = porta_livre();
    let _g2 = Guarda(
        Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"))
            .env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta_rs}"))
            .env("FUXICO_DATA_DIR", &dados_str)
            .env("FUXICO_AUTH_TOKENS", "ficha-paridade")
            .env("FUXICO_MAX_UPLOAD_SIZE", "10")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o server-rs"),
    );
    espera_pronto(porta_rs, "server-rs");
    let json: &[(&str, &str)] = &[AUTH, ("Content-Type", "application/json")];
    for (corpo, esperado, rotulo) in [
        (
            br#"{"files":{"a":"0123456789"}}"#.as_slice(),
            200,
            "api no teto",
        ),
        (
            br#"{"files":{"a":"01234567890"}}"#.as_slice(),
            413,
            "api um a mais",
        ),
    ] {
        let p = pedido(porta_php, "POST", "/api/gist", json, corpo);
        let r = pedido(porta_rs, "POST", "/api/gist", json, corpo);
        assert_eq!(p.status, esperado, "{rotulo} php: {}", p.texto());
        assert_eq!(r.status, esperado, "{rotulo} rs: {}", r.texto());
    }
    // Upload multipart de gist com 10 e 11 bytes.
    for (bytes, esperado, rotulo) in [
        (b"0123456789".as_slice(), 200, "upload no teto"),
        (b"01234567890".as_slice(), 413, "upload um a mais"),
    ] {
        let up_p = sobe_upload(
            porta_php,
            &[("type", "gist")],
            Some(("files[]", "a.txt", bytes)),
            &[],
        );
        assert_eq!(up_p.status, esperado, "{rotulo} php: {}", up_p.texto());
        let up_r = sobe_upload(
            porta_rs,
            &[("type", "gist")],
            Some(("files[]", "a.txt", bytes)),
            &[],
        );
        assert_eq!(up_r.status, esperado, "{rotulo} rs: {}", up_r.texto());
    }
}

/// Casos dirigidos da rodada final da ph7 do #79 (lib.rs): o tema
/// `acad` do gist multipart, o `content` de valor-objeto na API de
/// gist e o tema gravado no rebake — com a marca precisa do tema,
/// a tag `<html ... data-theme="...">` (a página carrega os dois
/// temas no CSS, então `contains("data-theme=...")` sozinho não
/// distingue nada).
#[test]
fn gist_e_doc_casos_ph7_mutacao() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let dir = std::env::temp_dir().join(format!("fuxico-rs-paridade79-ph7-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (php, rs, _g) = sobe_par(&dir);
    let tema_da_pagina = |texto: &str| -> String {
        let ini = texto.find("<html").expect("tag html");
        let tag = &texto[ini..texto[ini..].find('>').map(|f| ini + f).unwrap_or(ini + 200)];
        if tag.contains("data-theme=\"acad\"") {
            "acad".into()
        } else if tag.contains("data-theme=\"zine\"") {
            "zine".into()
        } else {
            format!("sem tema na tag: {tag}")
        }
    };

    // Gist multipart com theme=acad: a página nasce acad nos dois.
    for (porta, slug) in [(php, "gistacadphp"), (rs, "gistacadrs")] {
        let up = sobe_upload_multi(
            porta,
            &[("customName", slug), ("theme", "acad")],
            &[("files[]", "a.txt", b"conteudo do gist acad")],
            &[],
        );
        assert_eq!(up.status, 200, "gist acad: {}", up.texto());
        let pagina = pedido(porta, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(pagina.status, 200);
        assert_eq!(
            tema_da_pagina(&pagina.texto()),
            "acad",
            "página do gist multipart é acad"
        );
    }

    // API JSON: valor-objeto em `files` entrega o `content` dele.
    for porta in [php, rs] {
        let c = pedido(
            porta,
            "POST",
            "/api/gist",
            &[AUTH, ("Content-Type", "application/json")],
            br#"{"files":{"a.txt":{"content":"alfa-1445"}}}"#,
        );
        assert_eq!(c.status, 200, "gist content: {}", c.texto());
        let texto = c.texto();
        let slug = texto
            .split("\"slug\":")
            .nth(1)
            .and_then(|s| s.split('"').nth(1))
            .unwrap_or("")
            .to_string();
        assert!(!slug.is_empty(), "slug: {texto}");
        let bruto = pedido(porta, "GET", &format!("/{slug}/raw/a.txt"), &[CURL], b"");
        assert_eq!(bruto.status, 200);
        assert_eq!(bruto.body, b"alfa-1445", "raw traz o content do objeto");
    }

    // API JSON com `files` em ARRAY de objetos: no RS o item "0"
    // recebe o `content` do objeto (o outro braço do mesmo match);
    // no PHP é a divergência declarada da família — `files` em
    // array morre com TypeError sob strict_types (500 vazio).
    let c = pedido(
        php,
        "POST",
        "/api/gist",
        &[AUTH, ("Content-Type", "application/json")],
        br#"{"files":[{"content":"alfa-arr"}]}"#,
    );
    assert_eq!(c.status, 500, "php diverge no array: {}", c.texto());
    assert!(c.body.is_empty(), "500 vazio do php");
    let c = pedido(
        rs,
        "POST",
        "/api/gist",
        &[AUTH, ("Content-Type", "application/json")],
        br#"{"files":[{"content":"alfa-arr"}]}"#,
    );
    assert_eq!(c.status, 200, "gist arr content: {}", c.texto());
    let texto = c.texto();
    let slug = texto
        .split("\"slug\":")
        .nth(1)
        .and_then(|s| s.split('"').nth(1))
        .unwrap_or("")
        .to_string();
    assert!(!slug.is_empty(), "slug: {texto}");
    let bruto = pedido(rs, "GET", &format!("/{slug}/raw/0"), &[CURL], b"");
    assert_eq!(bruto.status, 200);
    assert_eq!(bruto.body, b"alfa-arr", "raw do item 0 traz o content");

    // Rebake com created_at no passado (determinístico): grava um
    // doc, volta o relógio do item no banco e apaga o assado — a
    // página regenerada mostra a data ANTIGA, não a de agora.
    let up = sobe_upload(
        rs,
        &[("customName", "docantigo.md"), ("doc", "1")],
        Some(("file", "docantigo.md", b"# Doc antigo\n\nx".as_slice())),
        &[],
    );
    assert_eq!(up.status, 200, "upload doc antigo: {}", up.texto());
    let banco = dir.join("fuxico.sqlite");
    let upd = std::process::Command::new("sqlite3")
        .arg(&banco)
        .arg("UPDATE items SET created_at = 1577934245 WHERE slug = 'docantigo'")
        .output()
        .expect("sqlite3 roda");
    assert!(upd.status.success(), "update created_at");
    std::fs::remove_file(dir.join("files/docantigo.html")).unwrap();
    let pagina = pedido(rs, "GET", "/docantigo", NAVEGADOR, b"");
    assert_eq!(pagina.status, 200);
    assert!(
        pagina.texto().contains("2020-01-02"),
        "rebake usa o created_at gravado: {}",
        &pagina.texto()[..pagina.texto().len().min(300)]
    );

    // Tema gravado no rebake, com a marca precisa: doc acad sem o
    // assado em disco regenera acad nos dois.
    for (porta, slug) in [(php, "rebacadphp"), (rs, "rebacadrs")] {
        let up = sobe_upload(
            porta,
            &[
                ("customName", &format!("{slug}.md")),
                ("doc", "1"),
                ("theme", "acad"),
            ],
            Some(("file", "meu-texto.md", MD_PROVA)),
            &[],
        );
        assert_eq!(up.status, 200, "doc acad: {}", up.texto());
        std::fs::remove_file(dir.join(format!("files/{slug}.html"))).unwrap();
        let pagina = pedido(porta, "GET", &format!("/{slug}"), NAVEGADOR, b"");
        assert_eq!(pagina.status, 200);
        assert_eq!(
            tema_da_pagina(&pagina.texto()),
            "acad",
            "rebake usa o tema gravado acad"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
