//! Testes do #107: a opção de montar a página principal em
//! `/fux` e servir um HTML estático na raiz (`FUXICO_SITE_HTML`),
//! com o conteúdo do site sob `/page` (`FUXICO_PAGE_DIR`) e os
//! nomes reservados fixos (`fux`, `painel`, `page`, `list`,
//! `api`) fora do espaço de ids de arquivo.
//!
//! Não é paridade com o PHP (a feature é só do server-rs): sobe
//! só o server-rs real, com o modo ligado e desligado, e prova o
//! aceite do ticket — raiz com o HTML configurado, `/fux` com a
//! interface byte a byte igual à raiz de hoje, `/page` servindo
//! a pasta do site, API e links de arquivo intactos, e nenhum
//! caminho de criação ocupando nome reservado.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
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
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut req = format!("{metodo} {caminho} HTTP/1.1\r\nHost: site.local\r\n");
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

const FICHA: &str = "ficha-mestra-107";
static AUTH_VAL: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("Bearer {FICHA}"));
fn auth() -> (&'static str, &'static str) {
    ("Authorization", &AUTH_VAL)
}
const HTML: (&str, &str) = ("Accept", "text/html");
const CURL: (&str, &str) = ("User-Agent", "curl/8.5.0");
const BASE: &str = "https://exemplo.test";

const HTML_RAIZ: &[u8] = b"<!doctype html>\n<html><head><title>Fabrica</title></head><body>RAIZ-DA-OPERADORA-107</body></html>\n";
const PAGE_INDEX: &[u8] = b"<html><body>PAGE-INDEX-107</body></html>\n";
const PAGE_CSS: &[u8] = b"body{color:#107}\n";
const PAGE_JS: &[u8] = b"console.log(107)\n";
const PAGE_JSON: &[u8] = b"{\"n\":107}\n";
const PAGE_SUB_INDEX: &[u8] = b"<html><body>SUB-INDEX-107</body></html>\n";
const PAGE_NOTA: &[u8] = b"nota-107\n";

static CONTADOR: AtomicUsize = AtomicUsize::new(0);

struct Servidor {
    porta: u16,
    dados: PathBuf,
    _g: Guarda,
}

/// Sobe o server-rs com a base pinada (`FUXICO_BASE_URL`) pra os
/// corpos serem comparáveis entre instâncias, e devolve também
/// a pasta de dados (pra plantar a pasta do site padrão).
fn sobe_rs(rotulo: &str, extras: &[(&str, String)]) -> Servidor {
    let n = CONTADOR.fetch_add(1, Ordering::SeqCst);
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-site107-{rotulo}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dados);
    std::fs::create_dir_all(&dados).unwrap();
    let porta = porta_livre();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd.env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta}"))
        .env("FUXICO_DATA_DIR", &dados)
        .env("FUXICO_AUTH_TOKENS", FICHA)
        .env("FUXICO_BASE_URL", BASE)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extras {
        cmd.env(k, v);
    }
    let g = Guarda(cmd.spawn().expect("sobe o server-rs"));
    espera_pronto(porta, "server-rs");
    Servidor {
        porta,
        dados,
        _g: g,
    }
}

/// Planta o site da operadora numa pasta temporária própria e
/// devolve (pasta, extras de ambiente do modo ligado).
fn planta_site(rotulo: &str) -> (PathBuf, Vec<(String, String)>) {
    let n = CONTADOR.fetch_add(1, Ordering::SeqCst);
    let site = std::env::temp_dir().join(format!(
        "fuxico-site107-{rotulo}-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&site);
    let pagina = site.join("pagina");
    std::fs::create_dir_all(pagina.join("sub")).unwrap();
    let raiz_html = site.join("raiz.html");
    std::fs::write(&raiz_html, HTML_RAIZ).unwrap();
    std::fs::write(pagina.join("index.html"), PAGE_INDEX).unwrap();
    std::fs::write(pagina.join("estilo.css"), PAGE_CSS).unwrap();
    std::fs::write(pagina.join("app.js"), PAGE_JS).unwrap();
    std::fs::write(pagina.join("dados.json"), PAGE_JSON).unwrap();
    std::fs::write(pagina.join("sub").join("index.html"), PAGE_SUB_INDEX).unwrap();
    std::fs::write(pagina.join("sub").join("nota.txt"), PAGE_NOTA).unwrap();
    let extras = vec![
        (
            "FUXICO_SITE_HTML".to_string(),
            raiz_html.to_str().unwrap().to_string(),
        ),
        (
            "FUXICO_PAGE_DIR".to_string(),
            pagina.to_str().unwrap().to_string(),
        ),
    ];
    (site, extras)
}

fn pares(extras: &[(String, String)]) -> Vec<(&str, String)> {
    extras
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect()
}

/// Monta um corpo multipart/form-data com campos de texto e um
/// arquivo, no molde da suíte de uploads.
fn multipart(campos: &[(&str, &str)], arquivo: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let b = "----fuxicosite107";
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

fn sobe_upload(porta: u16, campos: &[(&str, &str)], arquivo: Option<(&str, &str, &[u8])>) -> Resp {
    let (ct, corpo) = multipart(campos, arquivo);
    pedido(
        porta,
        "POST",
        "/",
        &[auth(), ("Content-Type", ct.as_str())],
        &corpo,
    )
}

/// O slug devolvido na URL de um upload com extensão `.txt`.
fn slug_da_url(resp: &Resp) -> String {
    let url = resp.texto().trim().to_string();
    let sem_base = url
        .strip_prefix(&format!("{BASE}/"))
        .unwrap_or_else(|| panic!("URL do upload fora da base: {url}"));
    sem_base
        .strip_suffix(".txt")
        .unwrap_or(sem_base)
        .to_string()
}

fn base64(dados: &[u8]) -> String {
    const TAB: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for trio in dados.chunks(3) {
        let b = [
            trio[0] as u32,
            *trio.get(1).unwrap_or(&0) as u32,
            *trio.get(2).unwrap_or(&0) as u32,
        ];
        let n = (b[0] << 16) | (b[1] << 8) | b[2];
        out.push(TAB[(n >> 18) as usize & 63] as char);
        out.push(TAB[(n >> 12) as usize & 63] as char);
        out.push(if trio.len() > 1 {
            TAB[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if trio.len() > 2 {
            TAB[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn basic(ficha: &str) -> String {
    format!("Basic {}", base64(format!("qualquer:{ficha}").as_bytes()))
}

#[test]
fn raiz_ligada_serve_o_html_configurado() {
    let (_site, extras) = planta_site("raiz");
    let ligado = sobe_rs("raiz-on", &pares(&extras));
    let desligado = sobe_rs("raiz-off", &[]);

    // Cliente HTML: os bytes exatos do arquivo configurado.
    let r = pedido(ligado.porta, "GET", "/", &[HTML], b"");
    assert_eq!(r.status, 200, "GET / ligado: {}", r.texto());
    assert_eq!(
        r.body, HTML_RAIZ,
        "a raiz é o HTML configurado, byte a byte"
    );
    assert!(
        r.header("content-type").starts_with("text/html"),
        "content-type da raiz: {}",
        r.header("content-type")
    );

    // Cliente de terminal: a raiz NÃO é mais o banner — é o
    // mesmo HTML, pra qualquer Accept ("nada mais na raiz").
    let r = pedido(ligado.porta, "GET", "/", &[CURL], b"");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, HTML_RAIZ);

    // HEAD acompanha o GET.
    let r = pedido(ligado.porta, "HEAD", "/", &[HTML], b"");
    assert_eq!(r.status, 200);

    // Desligado, a raiz segue a Web UI de sempre — nunca o HTML
    // da operadora (que nem está configurado aqui).
    let r = pedido(desligado.porta, "GET", "/", &[HTML], b"");
    assert_eq!(r.status, 200);
    assert_ne!(r.body, HTML_RAIZ);
}

#[test]
fn fux_ligado_mostra_a_interface_como_a_raiz_desligada() {
    let (_site, extras) = planta_site("fux");
    let ligado = sobe_rs("fux-on", &pares(&extras));
    let desligado = sobe_rs("fux-off", &[]);

    // A interface em /fux é byte a byte a raiz de hoje: Web UI
    // pra cliente HTML…
    let ui_off = pedido(desligado.porta, "GET", "/", &[HTML], b"");
    let ui_fux = pedido(ligado.porta, "GET", "/fux", &[HTML], b"");
    assert_eq!(ui_off.status, 200);
    assert_eq!(ui_fux.status, 200, "GET /fux: {}", ui_fux.texto());
    assert_eq!(ui_fux.body, ui_off.body, "Web UI de /fux == Web UI da raiz");

    // …e o banner de texto pros demais.
    let banner_off = pedido(desligado.porta, "GET", "/", &[CURL], b"");
    let banner_fux = pedido(ligado.porta, "GET", "/fux", &[CURL], b"");
    assert_eq!(banner_fux.status, 200);
    assert_eq!(banner_fux.body, banner_off.body);

    // HEAD em /fux acompanha o GET, como na raiz.
    let r = pedido(ligado.porta, "HEAD", "/fux", &[HTML], b"");
    assert_eq!(r.status, 200);

    // Método fora de GET/HEAD em /fux: o 405 da casa — o upload
    // continua sendo em POST /, não em /fux.
    for metodo in ["POST", "PUT", "DELETE"] {
        let r = pedido(ligado.porta, metodo, "/fux", &[auth()], b"");
        assert_eq!(r.status, 405, "{metodo} /fux: {}", r.texto());
        assert_eq!(r.texto(), "Method Not Allowed\n");
    }

    // Desligado, /fux e /page são slugs comuns: 404, porque
    // nenhum item pode nascer com esses nomes.
    for caminho in ["/fux", "/page", "/page/estilo.css"] {
        let r = pedido(desligado.porta, "GET", caminho, &[HTML], b"");
        assert_eq!(r.status, 404, "desligado GET {caminho}: {}", r.texto());
    }
}

#[test]
fn page_serve_o_conteudo_do_site() {
    let (_site, extras) = planta_site("page");
    let ligado = sobe_rs("page-on", &pares(&extras));

    // /page sozinho (com ou sem barra) é o index.html da pasta.
    for caminho in ["/page", "/page/"] {
        let r = pedido(ligado.porta, "GET", caminho, &[HTML], b"");
        assert_eq!(r.status, 200, "GET {caminho}: {}", r.texto());
        assert_eq!(r.body, PAGE_INDEX);
        assert!(r.header("content-type").starts_with("text/html"));
    }

    // Assets com o content-type da extensão.
    let casos: &[(&str, &[u8], &str)] = &[
        ("/page/estilo.css", PAGE_CSS, "text/css"),
        ("/page/app.js", PAGE_JS, "javascript"),
        ("/page/dados.json", PAGE_JSON, "application/json"),
        ("/page/sub/nota.txt", PAGE_NOTA, "text/plain"),
    ];
    for (caminho, esperado, tipo) in casos {
        let r = pedido(ligado.porta, "GET", caminho, &[CURL], b"");
        assert_eq!(r.status, 200, "GET {caminho}: {}", r.texto());
        assert_eq!(&r.body, esperado, "bytes de {caminho}");
        assert!(
            r.header("content-type").contains(tipo),
            "content-type de {caminho}: {}",
            r.header("content-type")
        );
    }

    // Diretório é o index.html dele, com ou sem barra.
    for caminho in ["/page/sub", "/page/sub/"] {
        let r = pedido(ligado.porta, "GET", caminho, &[HTML], b"");
        assert_eq!(r.status, 200, "GET {caminho}: {}", r.texto());
        assert_eq!(r.body, PAGE_SUB_INDEX);
    }

    // Ausente e travessia: o 404 da casa, sem vazar a pasta.
    for caminho in [
        "/page/inexistente.txt",
        "/page/../raiz.html",
        "/page/sub/../../raiz.html",
    ] {
        let r = pedido(ligado.porta, "GET", caminho, &[HTML], b"");
        assert_eq!(r.status, 404, "GET {caminho}: {}", r.texto());
        assert_ne!(r.body, HTML_RAIZ);
    }

    // Escrita sob /page não existe: 405.
    for metodo in ["POST", "PUT", "DELETE"] {
        let r = pedido(ligado.porta, metodo, "/page/estilo.css", &[auth()], b"");
        assert_eq!(r.status, 405, "{metodo} /page/estilo.css");
    }
}

#[test]
fn page_sem_diretorio_configurado_usa_a_convencao() {
    // Sem FUXICO_PAGE_DIR, a pasta do site é <dados>/page.
    let n = CONTADOR.fetch_add(1, Ordering::SeqCst);
    let site = std::env::temp_dir().join(format!("fuxico-site107-conv-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&site);
    std::fs::create_dir_all(&site).unwrap();
    let raiz_html = site.join("raiz.html");
    std::fs::write(&raiz_html, HTML_RAIZ).unwrap();

    let srv = sobe_rs(
        "conv",
        &[("FUXICO_SITE_HTML", raiz_html.to_str().unwrap().to_string())],
    );
    // A convenção mora DENTRO da pasta de dados da instância.
    let pagina = srv.dados.join("page");
    std::fs::create_dir_all(&pagina).unwrap();
    std::fs::write(pagina.join("index.html"), PAGE_INDEX).unwrap();

    let r = pedido(srv.porta, "GET", "/page", &[HTML], b"");
    assert_eq!(r.status, 200, "GET /page pela convenção: {}", r.texto());
    assert_eq!(r.body, PAGE_INDEX);
}

#[test]
fn api_e_links_seguem_iguais_com_o_modo_ligado() {
    let (_site, extras) = planta_site("api");
    let ligado = sobe_rs("api-on", &pares(&extras));

    // Upload em POST / como sempre; o link resolve byte a byte.
    let conteudo = b"conteudo do arquivo 107\n";
    let r = sobe_upload(ligado.porta, &[], Some(("file", "nota.txt", conteudo)));
    assert_eq!(r.status, 200, "upload: {}", r.texto());
    let slug = slug_da_url(&r);
    let r = pedido(ligado.porta, "GET", &format!("/{slug}.txt"), &[CURL], b"");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, conteudo, "download byte a byte com o modo ligado");

    // /list e /painel intactos.
    let r = pedido(ligado.porta, "GET", "/list", &[auth()], b"");
    assert_eq!(r.status, 200);
    assert!(
        r.texto().contains(&slug),
        "/list traz o item: {}",
        r.texto()
    );
    let r = pedido(ligado.porta, "GET", "/painel", &[HTML], b"");
    assert_eq!(r.status, 200, "GET /painel");
    assert!(r.body.len() > 1000);

    // POST /api/git intacto, e o repo responde no protocolo.
    let r = pedido(
        ligado.porta,
        "POST",
        "/api/git",
        &[auth(), ("Content-Type", "application/json")],
        br#"{"name":"repo107"}"#,
    );
    assert_eq!(r.status, 200, "POST /api/git: {}", r.texto());
    assert!(r.texto().contains("\"slug\": \"repo107\""));
    let r = pedido(
        ligado.porta,
        "GET",
        "/repo107.git/info/refs?service=git-upload-pack",
        &[],
        b"",
    );
    assert_eq!(r.status, 200, "info/refs do repo criado");

    // Gestão do item (DELETE com a ficha mestre) intacta.
    let r = pedido(ligado.porta, "DELETE", &format!("/{slug}"), &[auth()], b"");
    assert_eq!(r.status, 200, "DELETE do item: {}", r.texto());
    let r = pedido(ligado.porta, "GET", &format!("/{slug}.txt"), &[CURL], b"");
    assert_eq!(r.status, 404);

    // E a raiz continua sendo o HTML da operadora depois de tudo.
    let r = pedido(ligado.porta, "GET", "/", &[HTML], b"");
    assert_eq!(r.body, HTML_RAIZ);
}

#[test]
fn nomes_reservados_nunca_viram_id() {
    // A garantia é estrutural: vale com o modo DESLIGADO.
    let desligado = sobe_rs("res-off", &[]);

    // 1. Upload com nome customizado: todos os reservados caem
    // no 409 de nome tomado/inválido, inclusive com extensão e
    // em outra caixa. `painel` já era reservado no PHP (guarda
    // de regressão); `fux` e `page` são os novos.
    for nome in [
        "fux", "page", "api", "list", "painel", "FUX", "Page.txt", "LIST",
    ] {
        let r = sobe_upload(
            desligado.porta,
            &[("customName", nome)],
            Some(("file", "x.txt", b"x")),
        );
        assert_eq!(r.status, 409, "customName={nome}: {}", r.texto());
        assert!(
            r.texto().contains("already taken or invalid"),
            "customName={nome}: {}",
            r.texto()
        );
    }

    // Gist com nome customizado reservado: o mesmo 409 (a
    // checagem do slug vem antes do roteamento de gist).
    let r = sobe_upload(
        desligado.porta,
        &[("customName", "fux"), ("type", "gist")],
        Some(("files[]", "a.txt", b"a")),
    );
    assert_eq!(r.status, 409, "gist customName=fux: {}", r.texto());

    // 2. POST /api/git com nome que higieniza pra reservado.
    for nome in ["fux", "page", "api", "Painel", "PAGE"] {
        let corpo = format!("{{\"name\":\"{nome}\"}}");
        let r = pedido(
            desligado.porta,
            "POST",
            "/api/git",
            &[auth(), ("Content-Type", "application/json")],
            corpo.as_bytes(),
        );
        assert_eq!(r.status, 409, "api/git name={nome:?}: {}", r.texto());
        assert!(r.texto().contains("Slug already exists or is invalid"));
    }

    // 3. Push-to-create em slug reservado: 404 de repo
    // inexistente e NADA é criado — nem com a ficha mestre.
    for slug in ["fux", "page"] {
        let r = pedido(
            desligado.porta,
            "GET",
            &format!("/{slug}.git/info/refs?service=git-receive-pack"),
            &[("Authorization", basic(FICHA).as_str())],
            b"",
        );
        assert_eq!(r.status, 404, "push-to-create {slug}: {}", r.texto());
        assert_eq!(r.texto(), "Repository not found\n");
        // Nem o repo nem o item nasceram:
        let r = pedido(
            desligado.porta,
            "GET",
            &format!("/{slug}.git/info/refs?service=git-upload-pack"),
            &[],
            b"",
        );
        assert_eq!(r.status, 404, "upload-pack {slug} segue 404");
        let r = pedido(desligado.porta, "GET", &format!("/{slug}"), &[HTML], b"");
        assert_eq!(r.status, 404, "item {slug} não existe");
    }
}

#[test]
fn share_do_cafofo_recusa_slug_reservado() {
    let segredo = "segredo-mocambo-107";
    let srv = sobe_rs(
        "res-mocambo",
        &[
            ("FUXICO_MOCAMBO_SECRET", segredo.to_string()),
            (
                "FUXICO_MOCAMBO_STREAM_BASE_URL",
                "http://mocambo.interno".to_string(),
            ),
        ],
    );
    let validacao = ("X-Mocambo-Validation-Token", segredo);

    // Pasta dispensa token/stream: o slug reservado cai no 409
    // de slug ocupado.
    for slug in ["fux", "page", "api"] {
        let corpo = format!("{{\"type\":\"folder\",\"slug\":\"{slug}\"}}");
        let r = pedido(
            srv.porta,
            "POST",
            "/api/mocambo/share",
            &[validacao, ("Content-Type", "application/json")],
            corpo.as_bytes(),
        );
        assert_eq!(r.status, 409, "share slug={slug}: {}", r.texto());
        // O corpo é o JSON do PHP (`json_encode` sem
        // JSON_UNESCAPED_UNICODE): o "á" viaja escapado como
        // á nos bytes — a asserção é sobre a forma do fio.
        assert!(
            r.texto().contains("slug j\\u00e1 ocupado"),
            "share {slug}: {}",
            r.texto()
        );
    }

    // Controle: slug comum passa (201) — a recusa é o nome, não
    // o endpoint.
    let r = pedido(
        srv.porta,
        "POST",
        "/api/mocambo/share",
        &[validacao, ("Content-Type", "application/json")],
        br#"{"type":"folder","slug":"pasta-comum"}"#,
    );
    assert_eq!(r.status, 201, "share comum: {}", r.texto());
}

#[test]
fn nomes_vizinhos_e_fluxos_comuns_nao_quebram() {
    let srv = sobe_rs("vizinhos", &[]);

    // Nome customizado comum e vizinhos dos reservados (prefixo
    // não é o nome): passam.
    for nome in [
        "meu-arquivo",
        "fuxico",
        "page2",
        "listas",
        "painel-de-controle",
    ] {
        let r = sobe_upload(
            srv.porta,
            &[("customName", nome)],
            Some(("file", "x.txt", b"x")),
        );
        assert_eq!(r.status, 200, "customName={nome}: {}", r.texto());
    }

    // Upload sem nome: slug aleatório resolve como sempre.
    let r = sobe_upload(srv.porta, &[], Some(("file", "solto.txt", b"solto")));
    assert_eq!(r.status, 200);
    let slug = slug_da_url(&r);
    assert_eq!(slug.len(), 5, "slug aleatório de 5: {slug}");
    let r = pedido(srv.porta, "GET", &format!("/{slug}.txt"), &[CURL], b"");
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"solto");

    // Repo git de nome comum nasce pelo push-to-create (o
    // controle do 404 dos reservados).
    let r = pedido(
        srv.porta,
        "GET",
        "/repo-comum.git/info/refs?service=git-receive-pack",
        &[("Authorization", basic(FICHA).as_str())],
        b"",
    );
    assert_eq!(r.status, 200, "push-to-create comum: {}", r.texto());
}
