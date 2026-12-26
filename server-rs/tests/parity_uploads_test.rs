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

/// Sobe o par PHP+RS com pasta própria (matriz da rodada 4).
fn sobe_par_matriz(rotulo: &str) -> (u16, u16, Guarda, Guarda, PathBuf) {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade77{rotulo}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dados);
    std::fs::create_dir_all(&dados).unwrap();
    let dados_str = dados.to_str().unwrap().to_string();
    let porta_php = porta_livre();
    let g1 = Guarda(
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
    let g2 = Guarda(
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
    (porta_php, porta_rs, g1, g2, dados)
}

fn iguais_up(php: &Resp, rs: &Resp, rotulo: &str) {
    assert_eq!(rs.status, php.status, "{rotulo}: status");
    assert_eq!(
        rs.body,
        php.body,
        "{rotulo}: corpo\nphp: {}\nrs:  {}",
        php.texto(),
        rs.texto()
    );
}

/// Matriz de uploads e do fallback (rodada 4 da ph7 do #79):
/// troca pela dona, marcas de oneshot e de doc, assets, encurtar,
/// DELETE/gestão rustypaste, queima de links e de arquivos,
/// /list e pré-downloads de áudio/vídeo.
#[test]
fn paridade_uploads_e_fallback_matriz() {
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
    let (php, rs, _g1, _g2, _dados) = sobe_par_matriz("b");
    let mestre: &[(&str, &str)] = &[AUTH];
    let json_ct: (&str, &str) = ("Content-Type", "application/json");

    // Usuárias maria e outra, criadas pela API.
    for (nome, ficha) in [("maria", "ficha-da-maria"), ("outra", "ficha-da-outra")] {
        let corpo = format!("{{\"username\":\"{nome}\",\"token\":\"{ficha}\"}}");
        let r = pedido(
            php,
            "POST",
            "/api/users",
            &[AUTH, json_ct],
            corpo.as_bytes(),
        );
        assert_eq!(r.status, 201, "cria {nome}: {}", r.texto());
    }
    let maria: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-maria")];
    let outra: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-outra")];
    let sobe_com_extra = |porta: u16,
                          auth: &[(&str, &str)],
                          campos: &[(&str, &str)],
                          arquivo: Option<(&str, &str, &[u8])>,
                          extra: &[(&str, &str)]| {
        let (ct, corpo) = multipart(campos, arquivo);
        let mut hs: Vec<(&str, &str)> = auth.to_vec();
        hs.push(("Content-Type", ct.as_str()));
        hs.extend_from_slice(extra);
        pedido(porta, "POST", "/", &hs, &corpo)
    };
    let sobe_com = |porta: u16,
                    auth: &[(&str, &str)],
                    campos: &[(&str, &str)],
                    arquivo: Option<(&str, &str, &[u8])>| {
        sobe_com_extra(porta, auth, campos, arquivo, &[])
    };

    // ---------- troca de arquivo pela dona ----------
    let up = sobe_com(
        php,
        maria,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"versao um\n")),
    );
    assert_eq!(up.status, 200, "upload maria: {}", up.texto());
    let up = sobe_com(
        rs,
        maria,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"versao dois\n")),
    );
    assert_eq!(up.status, 200, "re-upload da dona: {}", up.texto());
    let dl = pedido(rs, "GET", "/dono.txt", &[CURL], b"");
    assert_eq!(dl.body, b"versao dois\n", "conteúdo trocado");
    let p = sobe_com(
        php,
        outra,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"invasao\n")),
    );
    let r = sobe_com(
        rs,
        outra,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"invasao\n")),
    );
    iguais_up(&p, &r, "re-upload de estranha 409");
    assert_eq!(p.status, 409);
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"versao mestre\n")),
    );
    assert_eq!(
        up.status,
        200,
        "mestre troca de qualquer uma: {}",
        up.texto()
    );
    let p = sobe_com(
        php,
        maria,
        &[("customName", "dono.txt")],
        Some(("file", "dono.txt", b"de novo\n")),
    );
    assert_eq!(p.status, 409, "ex-dona não troca mais: {}", p.texto());

    // ---------- marcas de oneshot ----------
    for (rotulo, campos, arquivo, extra) in [
        (
            "oneshot_url",
            vec![("customName", "q1.txt"), ("oneshot_url", "1")],
            Some(("file", "q1.txt", b"q1".as_slice())),
            vec![],
        ),
        (
            "campo oneshot",
            vec![("customName", "q2.txt")],
            Some(("oneshot", "q2.txt", b"q2".as_slice())),
            vec![],
        ),
        (
            "header oneshot",
            vec![("customName", "q3.txt")],
            Some(("file", "q3.txt", b"q3".as_slice())),
            vec![("oneshot", "true")],
        ),
    ] {
        let slug = rotulo.split(' ').next_back().unwrap_or("");
        let _ = slug;
        let nome = campos[0].1;
        let up = sobe_com_extra(rs, mestre, &campos, arquivo, &extra);
        assert_eq!(up.status, 200, "{rotulo}: {}", up.texto());
        let base = nome.trim_end_matches(".txt");
        let d1 = pedido(rs, "GET", &format!("/{base}.txt"), &[CURL], b"");
        assert_eq!(d1.status, 200, "{rotulo} primeira");
        let d2 = pedido(php, "GET", &format!("/{base}.txt"), &[CURL], b"");
        assert_eq!(d2.status, 404, "{rotulo} queimou");
    }

    // ---------- marcas de doc ----------
    for (rotulo, caminho, campos, extra) in [
        (
            "doc query",
            "/?doc=1",
            vec![("customName", "dq.md")],
            vec![],
        ),
        (
            "doc render",
            "/",
            vec![("customName", "dr.md"), ("render", "md")],
            vec![],
        ),
        (
            "doc header",
            "/",
            vec![("customName", "dh.md")],
            vec![("Fuxico-Doc", "true")],
        ),
        (
            "doc type",
            "/",
            vec![("customName", "dt.md"), ("type", "doc")],
            vec![],
        ),
    ] {
        let (ct, corpo) = multipart(&campos, Some(("file", "fonte.md", b"# T\n\ncorpo\n")));
        let mut hs: Vec<(&str, &str)> = vec![AUTH, ("Content-Type", ct.as_str())];
        hs.extend_from_slice(&extra);
        let up = pedido(rs, "POST", caminho, &hs, &corpo);
        assert_eq!(up.status, 200, "{rotulo}: {}", up.texto());
        let nome = campos[0].1.trim_end_matches(".md");
        let leitura = pedido(
            php,
            "PATCH",
            &format!("/api/items/{nome}"),
            &[AUTH, json_ct],
            b"{}",
        );
        assert!(
            leitura.texto().contains("\"type\":\"doc\""),
            "{rotulo}: tipo doc: {}",
            leitura.texto()
        );
        assert!(
            leitura
                .texto()
                .contains("\"mime_type\":\"text\\/markdown\""),
            "{rotulo}: mime"
        );
    }
    // Tema acad já no upload.
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "ta.md"), ("doc", "1"), ("theme", "acad")],
        Some(("file", "ta.md", b"# T\n")),
    );
    assert_eq!(up.status, 200, "tema upload: {}", up.texto());
    let leitura = pedido(php, "PATCH", "/api/items/ta", &[AUTH, json_ct], b"{}");
    assert!(
        leitura.texto().contains("acad"),
        "tema acad gravado: {}",
        leitura.texto()
    );

    // ---------- assets de doc ----------
    {
        let b = "----fuxicoparidade77b";
        let mut corpo = Vec::new();
        corpo.extend_from_slice(format!("--{b}\r\nContent-Disposition: form-data; name=\"customName\"\r\n\r\ncomasset.md\r\n").as_bytes());
        corpo.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"doc\"\r\n\r\n1\r\n")
                .as_bytes(),
        );
        corpo.extend_from_slice(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"comasset.md\"\r\nContent-Type: application/octet-stream\r\n\r\n# Com asset\n").as_bytes());
        corpo.extend_from_slice(format!("\r\n--{b}\r\nContent-Disposition: form-data; name=\"assets[]\"; filename=\"img.png\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        corpo.extend_from_slice(b"\x89PNG\r\n\x1a\nfake");
        corpo.extend_from_slice(format!("\r\n--{b}\r\nContent-Disposition: form-data; name=\"assets[]\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\nvazio").as_bytes());
        corpo.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
        let up = pedido(
            rs,
            "POST",
            "/",
            &[
                AUTH,
                (
                    "Content-Type",
                    &format!("multipart/form-data; boundary={b}"),
                ),
            ],
            &corpo,
        );
        assert_eq!(up.status, 200, "upload com asset: {}", up.texto());
        let p = pedido(php, "GET", "/comasset/x/img.png", &[CURL], b"");
        let r = pedido(rs, "GET", "/comasset/x/img.png", &[CURL], b"");
        iguais_up(&p, &r, "asset servido");
        assert_eq!(p.status, 200);
        assert_eq!(p.header("cache-control"), "public, max-age=86400");
    }

    // ---------- encurtar: inválidos e não portados ----------
    let form: &[(&str, &str)] = &[AUTH, ("Content-Type", "application/x-www-form-urlencoded")];
    for (corpo, rotulo) in [
        ("shorten=semesquema.com", "url sem esquema"),
        ("shorten=http://", "url sem host"),
        ("shorten=ftp://ho st/x", "url com espaço"),
    ] {
        let p = pedido(php, "POST", "/", form, corpo.as_bytes());
        let r = pedido(rs, "POST", "/", form, corpo.as_bytes());
        iguais_up(&p, &r, rotulo);
        assert_eq!(p.status, 400, "{rotulo}");
    }
    let r = pedido(rs, "POST", "/", form, b"url=https://exemplo.com&remote=1");
    assert_eq!(r.status, 501, "remoto rs: {}", r.texto());
    let r = pedido(
        rs,
        "POST",
        "/",
        form,
        b"shorten=https://exemplo.com&resenha=1",
    );
    assert_eq!(r.status, 501, "resenha rs: {}", r.texto());

    // ---------- nome customizado ----------
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "COM ESPACO.md"), ("doc", "1")],
        Some(("file", "x.md", b"# X\n")),
    );
    assert_eq!(up.status, 200, "nome com espaço: {}", up.texto());
    assert!(
        up.texto().contains("/com-espaco"),
        "slug limpo: {}",
        up.texto()
    );
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "semext")],
        Some(("file", "arquivo.txt", b"sem ext\n")),
    );
    assert_eq!(up.status, 200, "sem extensão: {}", up.texto());
    assert!(
        up.texto().trim_end().ends_with("/semext.txt"),
        "ext vem do arquivo: {}",
        up.texto()
    );
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "escolhido.md")],
        Some(("file", "arquivo.txt", b"com ext\n")),
    );
    assert_eq!(up.status, 200, "ext do nome: {}", up.texto());
    assert!(
        up.texto().trim_end().ends_with("/escolhido.md"),
        "ext do customName: {}",
        up.texto()
    );

    // ---------- raiz com métodos estranhos ----------
    let p = pedido(php, "DELETE", "/", &[], b"");
    let r = pedido(rs, "DELETE", "/", &[], b"");
    iguais_up(&p, &r, "DELETE na raiz");
    let p = pedido(php, "PUT", "/", &[], b"");
    let r = pedido(rs, "PUT", "/", &[], b"");
    iguais_up(&p, &r, "PUT na raiz");
    let p = pedido(php, "HEAD", "/", &[CURL], b"");
    let r = pedido(rs, "HEAD", "/", &[CURL], b"");
    assert_eq!(r.status, p.status, "HEAD na raiz");

    // ---------- git: info/refs de repo ausente (#81) ----------
    let p = pedido(
        php,
        "GET",
        "/algum/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/algum/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    iguais_up(&p, &r, "info/refs de repo ausente");
    assert_eq!(r.status, 404, "info/refs rs: {}", r.texto());

    // ---------- DELETE e gestão rustypaste ----------
    let up = sobe_com(
        rs,
        mestre,
        &[("customName", "gerido.txt")],
        Some(("file", "gerido.txt", b"gerido\n")),
    );
    assert_eq!(up.status, 200);
    let xt = up.header("x-token");
    assert!(!xt.is_empty(), "x-token do upload");
    let p = pedido(
        php,
        "DELETE",
        "/gerido",
        &[("Authorization", "token-errado")],
        b"",
    );
    let r = pedido(
        rs,
        "DELETE",
        "/gerido",
        &[("Authorization", "token-errado")],
        b"",
    );
    iguais_up(&p, &r, "DELETE token errado 401");
    let p = pedido(php, "DELETE", "/gerido", maria, b"");
    let r = pedido(rs, "DELETE", "/gerido", maria, b"");
    iguais_up(&p, &r, "DELETE por usuária estranha 401");
    let r = pedido(
        rs,
        "DELETE",
        "/gerido",
        &[("Authorization", xt.as_str())],
        b"",
    );
    assert_eq!(r.status, 200, "DELETE pelo x-token: {}", r.texto());
    assert_eq!(r.texto(), "File deleted.\n");
    // Gestão POST /<slug> com o token do item.
    let up = sobe_com(
        php,
        mestre,
        &[("customName", "gerido2.txt")],
        Some(("file", "gerido2.txt", b"g2\n")),
    );
    assert_eq!(up.status, 200);
    let xt2 = up.header("x-token");
    let form2 =
        |token: &str, extra: &str| -> Vec<u8> { format!("token={token}{extra}").into_bytes() };
    let p = pedido(php, "POST", "/gerido2", form, &form2("errado", "&delete=1"));
    let r = pedido(rs, "POST", "/gerido2", form, &form2("errado", "&delete=1"));
    iguais_up(&p, &r, "gestão token errado");
    let r = pedido(rs, "POST", "/gerido2", form, &form2(&xt2, ""));
    assert_eq!(r.status, 400, "gestão sem ação: {}", r.texto());
    let r = pedido(
        rs,
        "POST",
        "/gerido2",
        form,
        &form2(&xt2, "&expires=1893456000"),
    );
    assert_eq!(r.status, 200, "gestão expires: {}", r.texto());
    assert_eq!(r.texto(), "Expiration updated.\n");
    let leitura = pedido(php, "PATCH", "/api/items/gerido2", &[AUTH, json_ct], b"{}");
    assert!(
        leitura.texto().contains("\"expires_at\":1893456000"),
        "expires gravado: {}",
        leitura.texto()
    );
    let r = pedido(rs, "POST", "/gerido2", form, &form2(&xt2, "&delete=1"));
    assert_eq!(r.status, 200, "gestão delete: {}", r.texto());
    let d = pedido(php, "GET", "/gerido2.txt", &[CURL], b"");
    assert_eq!(d.status, 404, "gestão apagou");

    // ---------- queima de link ----------
    for (porta, rotulo) in [(php, "link php"), (rs, "link rs")] {
        let enc = pedido(
            porta,
            "POST",
            "/",
            form,
            b"shorten=https://exemplo.com/alvo&oneshot=1",
        );
        assert_eq!(enc.status, 200, "{rotulo} encurta: {}", enc.texto());
        let slug = enc
            .texto()
            .trim()
            .rsplit('/')
            .next()
            .expect("slug")
            .to_string();
        let d1 = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d1.status, 302, "{rotulo} redireciona");
        assert_eq!(d1.header("location"), "https://exemplo.com/alvo");
        let d2 = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d2.status, 404, "{rotulo} link queimou");
    }
    // Link com max_downloads=2 via PATCH: duas visitas, na terceira some.
    for (porta, rotulo) in [(php, "link2 php"), (rs, "link2 rs")] {
        let enc = pedido(
            porta,
            "POST",
            "/",
            form,
            b"shorten=https://exemplo.com/outro",
        );
        assert_eq!(enc.status, 200, "{rotulo}: {}", enc.texto());
        let slug = enc
            .texto()
            .trim()
            .rsplit('/')
            .next()
            .expect("slug")
            .to_string();
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[AUTH, json_ct],
            br#"{"max_downloads":2}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch");
        for i in 1..=2 {
            let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
            assert_eq!(d.status, 302, "{rotulo} visita {i}");
        }
        let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d.status, 404, "{rotulo} queimou na terceira");
    }

    // ---------- queima de arquivo nativo por max_downloads ----------
    for (porta, rotulo) in [(php, "arq php"), (rs, "arq rs")] {
        let nome = if porta == php {
            "queima-php.txt"
        } else {
            "queima-rs.txt"
        };
        let up = sobe_com(
            porta,
            mestre,
            &[("customName", nome)],
            Some(("file", nome, b"queima\n")),
        );
        assert_eq!(up.status, 200, "{rotulo} upload");
        let base = nome.trim_end_matches(".txt");
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{base}"),
            &[AUTH, json_ct],
            br#"{"max_downloads":2}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch");
        for i in 1..=2 {
            let d = pedido(porta, "GET", &format!("/{nome}"), &[CURL], b"");
            assert_eq!(d.status, 200, "{rotulo} download {i}");
        }
        let d = pedido(porta, "GET", &format!("/{nome}"), &[CURL], b"");
        assert_eq!(d.status, 404, "{rotulo} queimou");
    }

    // ---------- /list ----------
    let p = pedido(php, "GET", "/list", mestre, b"");
    let r = pedido(rs, "GET", "/list", mestre, b"");
    iguais_up(&p, &r, "list mestre");
    let p = pedido(php, "GET", "/list", maria, b"");
    let r = pedido(rs, "GET", "/list", maria, b"");
    iguais_up(&p, &r, "list maria");
    assert!(
        !p.texto().contains("dono.txt"),
        "list da maria sem itens do mestre"
    );
    let p = pedido(php, "POST", "/list", mestre, b"");
    let r = pedido(rs, "POST", "/list", mestre, b"");
    iguais_up(&p, &r, "POST /list cai no 404 de item");

    // ---------- pré-download de áudio e vídeo ----------
    for (nome, bytes) in [
        (
            "som.wav",
            b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00".as_slice(),
        ),
        (
            "filme.webm",
            b"\x1a\x45\xdf\xa3\x93\x42\x82\x88webm".as_slice(),
        ),
    ] {
        let up = sobe_com(
            php,
            mestre,
            &[("customName", nome)],
            Some(("file", nome, bytes)),
        );
        assert_eq!(up.status, 200, "upload {nome}: {}", up.texto());
        let nav: &[(&str, &str)] = &[("User-Agent", "Mozilla/5.0"), ("Accept", "text/html")];
        let p = pedido(php, "GET", &format!("/{nome}"), nav, b"");
        let r = pedido(rs, "GET", &format!("/{nome}"), nav, b"");
        iguais_up(&p, &r, "pré-download mídia");
        assert_eq!(p.status, 200);
    }

    // ---------- disposição do stream nativo ----------
    let up = sobe_com(
        php,
        mestre,
        &[("customName", "disp.txt")],
        Some(("file", "disp.txt", b"disp\n")),
    );
    assert_eq!(up.status, 200);
    let p = pedido(php, "GET", "/disp/r", &[CURL], b"");
    let r = pedido(rs, "GET", "/disp/r", &[CURL], b"");
    iguais_up(&p, &r, "stream /r");
    assert_eq!(
        p.header("content-disposition"),
        r.header("content-disposition"),
        "disposição /r"
    );
    let p = pedido(php, "GET", "/disp/pasta/nome.bin", &[CURL], b"");
    let r = pedido(rs, "GET", "/disp/pasta/nome.bin", &[CURL], b"");
    iguais_up(&p, &r, "stream 3 segmentos");
    assert!(
        p.header("content-disposition").contains("nome.bin"),
        "nome pela URL: {}",
        p.header("content-disposition")
    );
}

/// CRC32 (IEEE) mínimo para montar o ZIP de enchimento dos casos de
/// teto da página de planilha.
fn crc32(dados: &[u8]) -> u32 {
    let mut tabela = [0u32; 256];
    for (i, v) in tabela.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *v = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in dados {
        crc = tabela[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Acrescenta ao ZIP `base` uma entrada STORE `padding.bin` com zeros
/// até o arquivo inteiro ter exatamente `alvo` bytes (o diretório
/// central é reescrito com o deslocamento novo).
fn xlsx_com_padding(base: &[u8], alvo: usize) -> Vec<u8> {
    assert!(base.len() >= 22 && alvo > base.len() + 200, "base/alvo");
    // EOCD: última assinatura PK\x05\x06 (sem comentário nas planilhas
    // da joaju).
    let eocd = base
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("EOCD");
    let le16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let le32 =
        |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize;
    let total = le16(base, eocd + 10);
    let cd_ini = le32(base, eocd + 16);
    let zeros = alvo - base.len() - 98;
    let nome = b"padding.bin";
    let crc = crc32(&vec![0u8; zeros]);
    let mut out = Vec::with_capacity(alvo);
    out.extend_from_slice(&base[..cd_ini]);
    let local_ini = out.len() as u32;
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // STORE
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(nome.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(nome);
    out.extend(std::iter::repeat_n(0u8, zeros));
    let cd_novo = out.len();
    out.extend_from_slice(&base[cd_ini..eocd]);
    out.extend_from_slice(b"PK\x01\x02");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // STORE
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(nome.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra
    out.extend_from_slice(&0u16.to_le_bytes()); // comentário
    out.extend_from_slice(&0u16.to_le_bytes()); // disco
    out.extend_from_slice(&0u16.to_le_bytes()); // attrs internos
    out.extend_from_slice(&0u32.to_le_bytes()); // attrs externos
    out.extend_from_slice(&local_ini.to_le_bytes());
    out.extend_from_slice(nome);
    let cd_fim = out.len();
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&((total + 1) as u16).to_le_bytes());
    out.extend_from_slice(&((total + 1) as u16).to_le_bytes());
    out.extend_from_slice(&((cd_fim - cd_novo) as u32).to_le_bytes());
    out.extend_from_slice(&(cd_novo as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    assert_eq!(out.len(), alvo, "xlsx com padding no tamanho exato");
    out
}

/// Casos dirigidos da rodada final da ph7 do #79 (lib.rs): cada bloco
/// mira um mutante que sobreviveu às matrizes — slug com `_`, secret
/// pela query, doc sobre PNG, ramos do `eh_remoto`, disposição inline
/// de vídeo/áudio, `/raw` por caminho, `?r`, UA de terminal, PUT 405,
/// tetos da página de planilha nativa e guardas do fallback.
#[test]
fn paridade_uploads_casos_ph7_mutacao() {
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
    let (php, rs, _g1, _g2, _dados) = sobe_par_matriz("c");
    let nav: &[(&str, &str)] = &[
        ("User-Agent", "Mozilla/5.0 (X11; Linux x86_64)"),
        ("Accept", "text/html,application/xhtml+xml"),
    ];
    let slug_da_url = |resp: &Resp| -> String {
        let url = resp.texto().trim().to_string();
        let base = url.rsplit('/').next().unwrap_or("").to_string();
        base.split('.').next().unwrap_or("").to_string()
    };

    // Slug customizado com `_`: a limpeza preserva o sublinhado.
    for (porta, nome) in [(php, "meu_arquivo_p"), (rs, "meu_arquivo_r")] {
        let r = sobe_upload(
            porta,
            &[("customName", nome)],
            Some(("file", "x.txt", b"com sublinhado")),
            &[],
        );
        assert_eq!(r.status, 200, "customName {nome}: {}", r.texto());
        assert!(
            r.texto().contains(&format!("/{nome}.")),
            "slug preserva _: {}",
            r.texto()
        );
    }

    // `secret` só pela query: o slug sai no comprimento secreto (16).
    for porta in [php, rs] {
        let (ct, corpo) = multipart(&[], Some(("file", "segredo.txt", b"segredo")));
        let r = pedido(
            porta,
            "POST",
            "/?secret",
            &[AUTH, ("Content-Type", ct.as_str())],
            &corpo,
        );
        assert_eq!(r.status, 200, "secret query: {}", r.texto());
        assert_eq!(
            slug_da_url(&r).len(),
            16,
            "slug secreto tem 16: {}",
            r.texto()
        );
    }

    // Marca de doc sobre PNG: sem markdown, segue arquivo (URL .png).
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";
    for porta in [php, rs] {
        let r = sobe_upload(porta, &[("doc", "1")], Some(("file", "foto.png", png)), &[]);
        assert_eq!(r.status, 200, "png doc: {}", r.texto());
        assert!(
            r.texto().trim().ends_with(".png"),
            "png com doc segue arquivo: {}",
            r.texto()
        );
    }

    // eh_remoto: shorten+fetch (sem url) encurta; url+shorten+fetch
    // também — o ramo remoto pede url SEM shorten.
    for porta in [php, rs] {
        let r = sobe_upload(
            porta,
            &[("shorten", "https://exemplo.com/pagina"), ("fetch", "1")],
            None,
            &[],
        );
        assert_eq!(r.status, 200, "shorten+fetch: {}", r.texto());
        let r = sobe_upload(
            porta,
            &[
                ("url", "https://exemplo.com/pagina"),
                ("shorten", "https://exemplo.com/pagina"),
                ("fetch", "1"),
            ],
            None,
            &[],
        );
        assert_eq!(r.status, 200, "url+shorten+fetch: {}", r.texto());
    }

    // (O botão zine por extensão `.markdown` é caso da API: upload
    // direto rejeita a extensão nos dois lados; o item nasce por
    // share do Mocambo — ver parity_api_test.)

    // Disposição inline de vídeo e de áudio no download.
    let mp4: &[u8] = b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00isomiso2";
    let mp3: &[u8] = b"\xff\xfb\x90\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";
    for (nome, bytes) in [("video.mp4", mp4), ("audio.mp3", mp3)] {
        for porta in [php, rs] {
            let r = sobe_upload(porta, &[], Some(("file", nome, bytes)), &[]);
            assert_eq!(r.status, 200, "upload {nome}: {}", r.texto());
            let slug = slug_da_url(&r);
            let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
            assert_eq!(d.status, 200, "download {nome}");
            assert!(
                d.header("content-disposition").contains("inline"),
                "{nome} é inline: {}",
                d.header("content-disposition")
            );
        }
    }

    // `/raw` e `/r` por caminho, `?r` com Accept de navegador e UA de
    // terminal com Accept HTML: todos servem o conteúdo, sem página.
    let r = sobe_upload(
        rs,
        &[],
        Some(("file", "cru.txt", b"conteudo-cru-4418")),
        &[],
    );
    assert_eq!(r.status, 200);
    let slug = slug_da_url(&r);
    for caminho in [
        format!("/{slug}/raw"),
        format!("/{slug}/r"),
        format!("/{slug}?r"),
    ] {
        let d = pedido(rs, "GET", &caminho, nav, b"");
        assert_eq!(d.status, 200, "{caminho}");
        assert_eq!(d.body, b"conteudo-cru-4418", "{caminho}: corpo cru");
    }
    let d = pedido(
        rs,
        "GET",
        &format!("/{slug}"),
        &[CURL, ("Accept", "text/html")],
        b"",
    );
    assert_eq!(d.body, b"conteudo-cru-4418", "UA terminal serve o arquivo");

    // PUT num item: 405 nos dois.
    for porta in [php, rs] {
        let r = pedido(porta, "PUT", &format!("/{slug}"), &[AUTH], b"");
        assert_eq!(r.status, 405, "PUT 405: {}", r.texto());
    }

    // A rota git casa antes da rota de item: GET em
    // git-receive-pack é o 405 do PHP nos dois (#81). Só no RS:
    // zip de arquivo cai no não-portado; og.png de doc também;
    // zip de doc cai pro GET do doc; POST em caminho de barras
    // repetidas sobe o arquivo pela raiz.
    let g = pedido(
        php,
        "GET",
        &format!("/{slug}/git-receive-pack"),
        &[CURL],
        b"",
    );
    let g_rs = pedido(
        rs,
        "GET",
        &format!("/{slug}/git-receive-pack"),
        &[CURL],
        b"",
    );
    iguais_up(&g, &g_rs, "GET git-receive-pack");
    assert_eq!(g_rs.status, 405, "git-receive-pack: {}", g_rs.texto());
    let z = pedido(rs, "GET", &format!("/{slug}/zip"), &[CURL], b"");
    assert_eq!(z.status, 501, "zip de arquivo: {}", z.texto());
    let rd = sobe_upload(
        rs,
        &[("doc", "1")],
        Some(("file", "doczip.md", b"# Doc\n\nzip de doc")),
        &[],
    );
    assert_eq!(rd.status, 200);
    let doc_slug = slug_da_url(&rd);
    let og = pedido(rs, "GET", &format!("/{doc_slug}/og.png"), nav, b"");
    assert_eq!(og.status, 501, "og.png de doc: {}", og.texto());
    let zd = pedido(rs, "GET", &format!("/{doc_slug}/zip"), nav, b"");
    assert_eq!(zd.status, 200, "zip de doc cai pro GET: {}", zd.texto());
    let (ct, corpo) = multipart(&[], Some(("file", "barras.txt", b"barras")));
    let rb = pedido(
        rs,
        "POST",
        "///",
        &[AUTH, ("Content-Type", ct.as_str())],
        &corpo,
    );
    assert_eq!(rb.status, 200, "POST ///: {}", rb.texto());

    // Tetos da página de planilha nativa (só RS: o PHP do par tem
    // teto de upload próprio menor): exatamente o teto renderiza;
    // teto+1 degrada pro pré-download.
    let mut plan = joaju_planilhas::Planilha::nova("tetos").unwrap();
    plan.definir_celula(0, 1, 1, "CELULA-MARCA-TETO").unwrap();
    let base = plan.salvar_xlsx_bytes().unwrap();
    const TETO: usize = 25 * 1024 * 1024;
    let exata = xlsx_com_padding(&base, TETO);
    let r = sobe_upload(rs, &[], Some(("file", "exata.xlsx", &exata)), &[]);
    assert_eq!(r.status, 200, "upload exata: {}", r.texto());
    let slug_exata = slug_da_url(&r);
    let pagina = pedido(rs, "GET", &format!("/{slug_exata}"), nav, b"");
    assert_eq!(pagina.status, 200);
    assert!(
        pagina.texto().contains("CELULA-MARCA-TETO"),
        "planilha no teto exato renderiza a página"
    );
    let acima = xlsx_com_padding(&base, TETO + 1);
    let r = sobe_upload(rs, &[], Some(("file", "acima.xlsx", &acima)), &[]);
    assert_eq!(r.status, 200, "upload acima: {}", r.texto());
    let slug_acima = slug_da_url(&r);
    let pagina = pedido(rs, "GET", &format!("/{slug_acima}"), nav, b"");
    assert_eq!(pagina.status, 200);
    assert!(
        !pagina.texto().contains("CELULA-MARCA-TETO"),
        "planilha acima do teto degrada pro pré-download"
    );

    let _ = std::fs::remove_dir_all(&_dados);
}
