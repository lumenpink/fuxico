//! Testes de paridade da fatia 2 (#77): uploads e downloads do server-rs
//! byte a byte contra o PHP real (`server-php/`), **com o mesmo banco
//! SQLite e a mesma pasta de arquivos** (`FUXICO_DATA_DIR` partilhado).
//!
//! Sobe os dois servidores em portas efêmeras e cruza as operações: o que
//! um cria, o outro lê, baixa (com Range), gere e apaga. Sem `php` no
//! PATH, o teste se ignora sozinho (mesmo espírito da fatia 1).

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

#[test]
fn paridade_uploads_e_downloads_com_o_php_real() {
    if Command::new("php")
        .arg("-v")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| !s.success())
        .unwrap_or(true)
    {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }

    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados = std::env::temp_dir().join(format!("fuxico-rs-paridade77-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();
    let dados_str = dados.to_str().unwrap().to_string();

    let porta_php = porta_livre();
    let _php = Guarda(
        Command::new("php")
            .args([
                "-S",
                &format!("127.0.0.1:{porta_php}"),
                "-t",
                server_php.to_str().unwrap(),
                server_php.join("index.php").to_str().unwrap(),
            ])
            .env("FUXICO_DATA_DIR", &dados_str)
            .env("FUXICO_AUTH_TOKENS", FICHA)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o PHP"),
    );
    espera_pronto(porta_php, "PHP");

    let porta_rs = porta_livre();
    let _rs = Guarda(
        Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"))
            .env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta_rs}"))
            .env("FUXICO_DATA_DIR", &dados_str)
            .env("FUXICO_AUTH_TOKENS", FICHA)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o server-rs"),
    );
    espera_pronto(porta_rs, "server-rs");

    // 1. Upload sem ficha: o 401 exato do PHP nos dois.
    let sem_ficha_php = {
        let (ct, corpo) = multipart(&[], Some(("file", "hello.txt", b"Hello 0x0 protocol")));
        pedido(
            porta_php,
            "POST",
            "/",
            &[("Content-Type", ct.as_str())],
            &corpo,
        )
    };
    let sem_ficha_rs = {
        let (ct, corpo) = multipart(&[], Some(("file", "hello.txt", b"Hello 0x0 protocol")));
        pedido(
            porta_rs,
            "POST",
            "/",
            &[("Content-Type", ct.as_str())],
            &corpo,
        )
    };
    assert_eq!(sem_ficha_php.status, 401);
    assert_eq!(
        sem_ficha_rs.status, sem_ficha_php.status,
        "401 sem ficha: status"
    );
    assert_eq!(
        sem_ficha_rs.body, sem_ficha_php.body,
        "401 sem ficha: corpo"
    );

    // 2. Upload pelo PHP com slug customizado; o RS baixa o mesmo item.
    let up_php = sobe_upload(
        porta_php,
        &[("customName", "phup.txt")],
        Some(("file", "hello.txt", b"Hello 0x0 protocol")),
        &[],
    );
    assert_eq!(up_php.status, 200, "upload PHP: {}", up_php.texto());
    assert_eq!(up_php.texto(), "http://paridade.local/phup.txt\n");
    let xtoken_php = up_php.header("x-token");
    assert_eq!(
        xtoken_php.len(),
        32,
        "x-token do PHP tem 32 hex: {xtoken_php}"
    );

    // 3. Upload pelo RS com slug customizado; o PHP baixa o mesmo item.
    let up_rs = sobe_upload(
        porta_rs,
        &[("customName", "rsup.txt")],
        Some(("file", "hello.txt", b"Hello 0x0 protocol")),
        &[],
    );
    assert_eq!(up_rs.status, 200, "upload RS: {}", up_rs.texto());
    assert_eq!(up_rs.texto(), "http://paridade.local/rsup.txt\n");
    let xtoken_rs = up_rs.header("x-token");
    assert_eq!(xtoken_rs.len(), 32, "x-token do RS tem 32 hex: {xtoken_rs}");

    // 4. Download cruzado simples (curl): corpo e cabeçalhos conferem.
    for (porta, caminho) in [(porta_rs, "/phup.txt"), (porta_php, "/rsup.txt")] {
        let r = pedido(porta, "GET", caminho, &[CURL], b"");
        assert_eq!(r.status, 200, "download {caminho}");
        assert_eq!(r.body, b"Hello 0x0 protocol");
        assert!(
            r.header("content-type").starts_with("text/plain"),
            "ct: {}",
            r.header("content-type")
        );
        assert_eq!(
            r.header("content-disposition"),
            "inline; filename=\"hello.txt\""
        );
        assert_eq!(r.header("accept-ranges"), "bytes");
        assert_eq!(r.header("content-length"), "18");
    }

    // 5. Range: os dois respondem igual para o mesmo item (criado pelo PHP).
    for range in [
        "bytes=0-4",
        "bytes=4-",
        "bytes=-4",
        "bytes=0-17",
        "bytes=banana",
    ] {
        let a = pedido(
            porta_php,
            "GET",
            "/phup.txt",
            &[CURL, ("Range", range)],
            b"",
        );
        let b = pedido(porta_rs, "GET", "/phup.txt", &[CURL, ("Range", range)], b"");
        assert_eq!(
            a.status, b.status,
            "range {range}: status PHP {} x RS {}",
            a.status, b.status
        );
        assert_eq!(a.body, b.body, "range {range}: corpo");
        assert_eq!(
            a.header("content-range"),
            b.header("content-range"),
            "range {range}: content-range"
        );
        assert_eq!(
            a.header("content-length"),
            b.header("content-length"),
            "range {range}: content-length"
        );
    }
    let r206 = pedido(
        porta_rs,
        "GET",
        "/phup.txt",
        &[CURL, ("Range", "bytes=0-4")],
        b"",
    );
    assert_eq!(r206.status, 206);
    assert_eq!(r206.body, b"Hello");
    assert_eq!(r206.header("content-range"), "bytes 0-4/18");
    for range in ["bytes=0-18", "bytes=18-20", "bytes=9-4"] {
        let b = pedido(porta_rs, "GET", "/phup.txt", &[CURL, ("Range", range)], b"");
        assert_eq!(b.status, 416, "range {range} devia ser 416");
        assert_eq!(b.header("content-range"), "bytes */18");
    }

    // 6. Sub-rota raw com nome amigável: disposition usa o nome do fim.
    let raw_rs = pedido(porta_rs, "GET", "/phup/raw/amigavel.txt", &[CURL], b"");
    let raw_php = pedido(porta_php, "GET", "/phup/raw/amigavel.txt", &[CURL], b"");
    assert_eq!(raw_rs.status, 200);
    assert_eq!(raw_rs.body, raw_php.body);
    assert_eq!(
        raw_rs.header("content-disposition"),
        raw_php.header("content-disposition")
    );

    // 7. Pré-download de navegador: página byte a byte (txt e png).
    let pre_rs = pedido(
        porta_rs,
        "GET",
        "/phup.txt",
        &[("Accept", "text/html"), ("User-Agent", "Mozilla/5.0")],
        b"",
    );
    let pre_php = pedido(
        porta_php,
        "GET",
        "/phup.txt",
        &[("Accept", "text/html"), ("User-Agent", "Mozilla/5.0")],
        b"",
    );
    assert_eq!(pre_rs.status, 200);
    assert_eq!(pre_rs.body, pre_php.body, "pré-download txt difere");
    let png: [u8; 24] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    ];
    let up_png = sobe_upload(
        porta_rs,
        &[("customName", "foto.png")],
        Some(("file", "foto.png", &png)),
        &[],
    );
    assert_eq!(up_png.status, 200, "upload png RS: {}", up_png.texto());
    let pre_png_rs = pedido(
        porta_rs,
        "GET",
        "/foto.png",
        &[("Accept", "text/html"), ("User-Agent", "Mozilla/5.0")],
        b"",
    );
    let pre_png_php = pedido(
        porta_php,
        "GET",
        "/foto.png",
        &[("Accept", "text/html"), ("User-Agent", "Mozilla/5.0")],
        b"",
    );
    assert_eq!(pre_png_rs.body, pre_png_php.body, "pré-download png difere");

    // 8. Oneshot: sobe no RS, queima na primeira leitura (no PHP), some nos dois.
    let up_one = sobe_upload(
        porta_rs,
        &[("customName", "queima.txt"), ("oneshot", "true")],
        Some(("file", "queima.txt", b"segredo")),
        &[],
    );
    assert_eq!(up_one.status, 200, "oneshot RS: {}", up_one.texto());
    let primeira = pedido(porta_php, "GET", "/queima.txt", &[CURL], b"");
    assert_eq!(primeira.status, 200);
    assert_eq!(primeira.body, b"segredo");
    let segunda_rs = pedido(porta_rs, "GET", "/queima.txt", &[CURL], b"");
    let segunda_php = pedido(porta_php, "GET", "/queima.txt", &[CURL], b"");
    assert_eq!(segunda_rs.status, 404);
    assert_eq!(segunda_rs.body, segunda_php.body, "404 pós-queima difere");

    // 9. Gestão 0x0: token errado, pedido vazio, expires e delete — cruzado.
    let gestao = |porta: u16, campos: &[(&str, &str)]| {
        let (ct, corpo) = multipart(campos, None);
        pedido(
            porta,
            "POST",
            "/rsup.txt",
            &[("Content-Type", ct.as_str())],
            &corpo,
        )
    };
    let errado = gestao(porta_rs, &[("token", "token-errado"), ("delete", "")]);
    assert_eq!(errado.status, 401);
    assert_eq!(errado.texto(), "Invalid management token.\n");
    let vazio = gestao(porta_php, &[("token", xtoken_rs.as_str()), ("outro", "1")]);
    assert_eq!(vazio.status, 400);
    assert_eq!(
        vazio.texto(),
        "Bad Request: specify 'delete' or 'expires'.\n"
    );
    let vazio_rs = gestao(porta_rs, &[("token", xtoken_rs.as_str()), ("outro", "1")]);
    assert_eq!(vazio_rs.status, vazio.status);
    assert_eq!(vazio_rs.body, vazio.body);
    let exp = gestao(
        porta_rs,
        &[("token", xtoken_rs.as_str()), ("expires", "48")],
    );
    assert_eq!(exp.status, 200);
    assert_eq!(exp.texto(), "Expiration updated.\n");
    // Expira no passado pelo PHP: a purga do pedido seguinte some com ele nos dois.
    // 1000000001 > 1e9: o PHP lê como época em segundos (2001, passado).
    // (1000000000 exato cairia no ramo de horas — quirk do parseExpiration.)
    let exp_passado = gestao(
        porta_php,
        &[("token", xtoken_rs.as_str()), ("expires", "1000000001")],
    );
    assert_eq!(exp_passado.status, 200);
    let sumiu = pedido(porta_rs, "GET", "/rsup.txt", &[CURL], b"");
    assert_eq!(sumiu.status, 404, "item expirado some na purga");

    // 10. DELETE rustypaste: X-Token do item, ficha mestre e token errado.
    let del_errado = pedido(
        porta_rs,
        "DELETE",
        "/phup.txt",
        &[("Authorization", "Bearer nao-e-o-token")],
        b"",
    );
    assert_eq!(del_errado.status, 401);
    assert_eq!(del_errado.texto(), "Unauthorized\n");
    let del_rs = pedido(
        porta_rs,
        "DELETE",
        "/phup.txt",
        &[("Authorization", &format!("Bearer {xtoken_php}"))],
        b"",
    );
    assert_eq!(del_rs.status, 200);
    assert_eq!(del_rs.texto(), "File deleted.\n");
    assert_eq!(
        pedido(porta_php, "GET", "/phup.txt", &[CURL], b"").status,
        404
    );

    // 11. Shorten nativo: cria no RS, redireciona nos dois.
    let short = sobe_upload(
        porta_rs,
        &[("shorten", "https://example.com/"), ("customName", "link1")],
        None,
        &[],
    );
    assert_eq!(short.status, 200, "shorten RS: {}", short.texto());
    assert_eq!(short.texto(), "http://paridade.local/link1\n");
    for porta in [porta_rs, porta_php] {
        let red = pedido(porta, "GET", "/link1", &[CURL], b"");
        assert_eq!(red.status, 302);
        assert_eq!(red.header("location"), "https://example.com/");
    }

    // 12. Erros de validação de upload: iguais nos dois.
    for (nome, campos, arquivo, esperado) in [
        (
            "exe",
            vec![],
            Some(("file", "mal.exe", &b"MZ"[..])),
            "Error: Disallowed file extension: .exe\n",
        ),
        (
            "vazio",
            vec![],
            Some(("file", "vazio.txt", &b""[..])),
            "Error: File is empty\n",
        ),
        (
            "sem arquivo",
            vec![],
            None,
            "Bad Request: No file or URL provided.\n",
        ),
        (
            "nome reservado",
            vec![("customName", "list")],
            Some(("file", "hello.txt", &b"oi"[..])),
            "Error: Name 'list' is already taken or invalid.\n",
        ),
    ] {
        let a = sobe_upload(
            porta_php,
            &campos.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>(),
            arquivo,
            &[],
        );
        let b = sobe_upload(
            porta_rs,
            &campos.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>(),
            arquivo,
            &[],
        );
        assert_eq!(a.status, b.status, "erro {nome}: status");
        assert_eq!(b.texto(), esperado, "erro {nome}: corpo RS");
        assert_eq!(a.body, b.body, "erro {nome}: corpo difere");
    }

    // 13. /list autenticada com itens: o JSON é o mesmo nos dois.
    let up_list = sobe_upload(
        porta_rs,
        &[("customName", "listado.txt")],
        Some(("file", "listado.txt", b"na lista")),
        &[],
    );
    assert_eq!(up_list.status, 200);
    let _ = sobe_upload(
        porta_php,
        &[("customName", "fora.txt"), ("oneshot", "true")],
        Some(("file", "fora.txt", b"oneshot fora")),
        &[],
    );
    let lista_php = pedido(porta_php, "GET", "/list", &[AUTH], b"");
    let lista_rs = pedido(porta_rs, "GET", "/list", &[AUTH], b"");
    assert_eq!(lista_php.status, 200);
    assert_eq!(
        lista_rs.body,
        lista_php.body,
        "/list difere:\nPHP {}\nRS {}",
        lista_php.texto(),
        lista_rs.texto()
    );
    assert!(
        lista_rs.texto().contains("\"file_name\": \"listado.txt\""),
        "/list contém o item"
    );
    assert!(
        !lista_rs.texto().contains("fora.txt"),
        "/list não contém oneshot"
    );

    // 14. DELETE com a ficha mestre sobre item do RS, conferido no PHP.
    let del_mestre = pedido(porta_php, "DELETE", "/listado.txt", &[AUTH], b"");
    assert_eq!(del_mestre.status, 200);
    let lista_final = pedido(porta_rs, "GET", "/list", &[AUTH], b"");
    let lista_final_php = pedido(porta_php, "GET", "/list", &[AUTH], b"");
    assert_eq!(lista_final.body, lista_final_php.body);

    let _ = std::fs::remove_dir_all(&dados);
}
