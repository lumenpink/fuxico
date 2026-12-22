//! Testes de paridade da fatia 3 (#78): painel e APIs do dashboard do
//! server-rs byte a byte contra o PHP real (`server-php/`), **com o
//! mesmo banco SQLite e a mesma pasta de arquivos**
//! (`FUXICO_DATA_DIR` partilhado).
//!
//! Cobre `GET /painel`, `/api/me`, `/api/users`, `/api/stats`,
//! `/api/items` (GET/DELETE/PATCH/bulk-delete), `/api/mocambo/share`
//! (POST/DELETE) e o stream reverso dos itens de origem Mocambo, com
//! um stub HTTP do Mocambo controlado pelo teste. Sem `php` no PATH,
//! os testes se ignoram sozinhos (mesmo espírito das fatias 1 e 2).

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
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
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

const FICHA: &str = "ficha-paridade78";
const SEGREDO_MOCAMBO: &str = "segredo-paridade78";
const TOK_BOM: &str = "moca_tok_bom123";
const TOK_FAIXA: &str = "moca_tok_faixa1";
const TOK_SOME: &str = "moca_tok_some404";
const TOK_REDIR: &str = "moca_tok_redir1";

fn auth_mestre() -> (String, String) {
    ("Authorization".to_string(), format!("Bearer {FICHA}"))
}

/// Extrai um campo string simples de um JSON raso (`"campo":"valor"`).
fn campo_str(json: &str, campo: &str) -> String {
    let chave = format!("\"{campo}\":\"");
    let ini = json
        .find(&chave)
        .unwrap_or_else(|| panic!("campo {campo} em {json}"))
        + chave.len();
    let resto = &json[ini..];
    let fim = resto.find('"').expect("fim do valor");
    resto[..fim].to_string()
}

/// Sobe o par PHP + server-rs partilhando a mesma pasta de dados.
struct Par {
    php: u16,
    rs: u16,
    _g1: Guarda,
    _g2: Guarda,
}

fn sobe_par(rotulo: &str, extras: &[(&str, &str)]) -> Par {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade78-{rotulo}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dados);
    std::fs::create_dir_all(&dados).unwrap();
    let dados_str = dados.to_str().unwrap().to_string();

    let porta_php = porta_livre();
    let mut cmd_php = Command::new("php");
    cmd_php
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
        .stderr(Stdio::null());
    for (k, v) in extras {
        cmd_php.env(k, v);
    }
    let g1 = Guarda(cmd_php.spawn().expect("sobe o PHP"));
    espera_pronto(porta_php, "PHP");

    let porta_rs = porta_livre();
    let mut cmd_rs = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd_rs
        .env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta_rs}"))
        .env("FUXICO_DATA_DIR", &dados_str)
        .env("FUXICO_AUTH_TOKENS", FICHA)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extras {
        cmd_rs.env(k, v);
    }
    let g2 = Guarda(cmd_rs.spawn().expect("sobe o server-rs"));
    espera_pronto(porta_rs, "server-rs");

    Par {
        php: porta_php,
        rs: porta_rs,
        _g1: g1,
        _g2: g2,
    }
}

fn php_disponivel() -> bool {
    Command::new("php")
        .arg("-v")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Compara status e corpo da mesma chamada nos dois servidores.
fn iguais(php: &Resp, rs: &Resp, rotulo: &str) {
    assert_eq!(
        rs.status, php.status,
        "{rotulo}: status (php {} x rs {})",
        php.status, rs.status
    );
    assert_eq!(
        rs.body,
        php.body,
        "{rotulo}: corpo\nphp: {}\nrs:  {}",
        php.texto(),
        rs.texto()
    );
}

const JSON_CT: (&str, &str) = ("Content-Type", "application/json");
const CURL: (&str, &str) = ("User-Agent", "curl/8.5.0");

fn sobe_upload(porta: u16, token: &str, campos: &[(&str, &str)], arquivo: (&str, &[u8])) -> Resp {
    let b = "----fuxicoparidade78";
    let mut out = Vec::new();
    for (nome, valor) in campos {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"\r\n\r\n{valor}\r\n")
                .as_bytes(),
        );
    }
    out.extend_from_slice(
        format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n", arquivo.0).as_bytes(),
    );
    out.extend_from_slice(arquivo.1);
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    let auth = format!("Bearer {token}");
    pedido(
        porta,
        "POST",
        "/",
        &[
            ("Authorization", auth.as_str()),
            (
                "Content-Type",
                &format!("multipart/form-data; boundary={b}"),
            ),
        ],
        &out,
    )
}

/// Stub do Mocambo: serve o stream interno conforme o token do caminho.
/// - `moca_tok_bom123`: 200 com o corpo inteiro, ignorando Range (como o
///   Mocambo atual faz — quem fatia é a borda).
/// - `moca_tok_faixa1`: honra Range com 206 fatiado.
/// - `moca_tok_some404`: 404 (share revogado/expirado na origem).
/// - `moca_tok_redir1`: 302 para o token bom (a borda não pode seguir).
fn sobe_stub_mocambo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let porta = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            let mut bruto = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        bruto.extend_from_slice(&buf[..n]);
                        if bruto.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let req = String::from_utf8_lossy(&bruto).into_owned();
            let caminho = req.split_whitespace().nth(1).unwrap_or("").to_string();
            let range = req
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("range") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            let (status, extra, corpo): (u16, Vec<String>, Vec<u8>) = if caminho.contains(TOK_BOM) {
                (200, vec![], b"conteudo-do-mocambo".to_vec())
            } else if caminho.contains(TOK_FAIXA) {
                let total = b"0123456789".to_vec();
                if let Some(spec) = range.strip_prefix("bytes=") {
                    let (a, b) = spec.split_once('-').unwrap_or(("", ""));
                    let ini: usize = a.parse().unwrap_or(0);
                    let fim: usize = if b.is_empty() {
                        total.len() - 1
                    } else {
                        b.parse().unwrap_or(total.len() - 1)
                    };
                    (
                        206,
                        vec![format!("Content-Range: bytes {ini}-{fim}/{}", total.len())],
                        total[ini..=fim].to_vec(),
                    )
                } else {
                    (200, vec![], total)
                }
            } else if caminho.contains(TOK_REDIR) {
                (
                    302,
                    vec![format!(
                        "Location: http://127.0.0.1:{porta}/api/internal/stream/{TOK_BOM}"
                    )],
                    Vec::new(),
                )
            } else {
                (404, vec![], b"sumiu".to_vec())
            };
            let mut resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n",
                corpo.len()
            );
            for h in &extra {
                resp.push_str(&format!("{h}\r\n"));
            }
            resp.push_str("Connection: close\r\n\r\n");
            let _ = s.write_all(resp.as_bytes());
            let _ = s.write_all(&corpo);
        }
    });
    porta
}

fn share_body(token: &str, base: &str, slug: &str) -> String {
    format!(
        "{{\"mocambo_token\":\"{token}\",\"mocambo_stream_url\":\"{base}/api/internal/stream/{token}\",\"file_name\":\"doc.txt\",\"file_size\":19,\"slug\":\"{slug}\"}}"
    )
}

#[test]
fn paridade_painel_e_apis_com_o_php_real() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let stub = sobe_stub_mocambo();
    let base_stub = format!("http://127.0.0.1:{stub}");
    let par = sobe_par(
        "a",
        &[
            ("FUXICO_MOCAMBO_SECRET", SEGREDO_MOCAMBO),
            ("FUXICO_MOCAMBO_STREAM_BASE_URL", &base_stub),
        ],
    );
    let (php, rs) = (par.php, par.rs);
    let (ak, av) = auth_mestre();
    let mestre: &[(&str, &str)] = &[(&ak, &av)];
    let val: &[(&str, &str)] = &[("X-Mocambo-Validation-Token", SEGREDO_MOCAMBO), JSON_CT];

    // ---------- /painel ----------
    for (lang, nome) in [("pt-BR", "pt"), ("en", "en")] {
        let h = [("Accept-Language", lang)];
        let p = pedido(php, "GET", "/painel", &h, b"");
        let r = pedido(rs, "GET", "/painel", &h, b"");
        iguais(&p, &r, &format!("painel {nome}"));
        assert_eq!(p.status, 200);
    }
    let p = pedido(php, "POST", "/painel", &[], b"");
    let r = pedido(rs, "POST", "/painel", &[], b"");
    iguais(&p, &r, "painel POST 405");

    // ---------- /api/me ----------
    let p = pedido(php, "GET", "/api/me", &[], b"");
    let r = pedido(rs, "GET", "/api/me", &[], b"");
    iguais(&p, &r, "me sem ficha (privado)");
    assert_eq!(p.status, 401);
    let p = pedido(php, "GET", "/api/me", mestre, b"");
    let r = pedido(rs, "GET", "/api/me", mestre, b"");
    iguais(&p, &r, "me mestre");
    assert_eq!(
        p.texto(),
        "{\"authenticated\":true,\"role\":\"admin\",\"user_id\":null,\"username\":\"mestre\",\"is_master\":true}"
    );
    let errada: &[(&str, &str)] = &[("Authorization", "Bearer ficha-errada")];
    let p = pedido(php, "GET", "/api/me", errada, b"");
    let r = pedido(rs, "GET", "/api/me", errada, b"");
    iguais(&p, &r, "me ficha errada");

    // ---------- /api/users ----------
    // Membro ainda não existe: criar usuária é só da admin.
    let p = pedido(
        php,
        "POST",
        "/api/users",
        &[JSON_CT],
        br#"{"username":"maria"}"#,
    );
    let r = pedido(
        rs,
        "POST",
        "/api/users",
        &[JSON_CT],
        br#"{"username":"maria"}"#,
    );
    iguais(&p, &r, "users POST sem ficha (gate privado)");

    let criada = pedido(
        php,
        "POST",
        "/api/users",
        &[(&ak, &av), JSON_CT],
        br#"{"username":"maria","role":"member"}"#,
    );
    assert_eq!(criada.status, 201, "cria maria: {}", criada.texto());
    let maria_id = campo_str(&criada.texto(), "id");
    let maria_token = campo_str(&criada.texto(), "token");
    assert!(
        maria_token.starts_with("fux_"),
        "token gerado: {maria_token}"
    );
    let maria_auth = format!("Bearer {maria_token}");
    let maria: &[(&str, &str)] = &[("Authorization", &maria_auth)];

    // A mesma maria, lida pelos dois: corpos idênticos.
    let p = pedido(php, "GET", "/api/users", mestre, b"");
    let r = pedido(rs, "GET", "/api/users", mestre, b"");
    iguais(&p, &r, "users GET mestre");
    // Membro não gerencia usuárias.
    let p = pedido(php, "GET", "/api/users", maria, b"");
    let r = pedido(rs, "GET", "/api/users", maria, b"");
    iguais(&p, &r, "users GET membro 403");
    assert_eq!(p.status, 403);
    // Duplicada, inválida, ficha em uso, ficha curta.
    for (corpo, rotulo) in [
        (r#"{"username":"maria"}"#, "users POST duplicada 409"),
        (r#"{"username":"a"}"#, "users POST nome inválido 400"),
        (
            r#"{"username":"outra","token":"abc"}"#,
            "users POST ficha curta 400",
        ),
    ] {
        let h = [(ak.as_str(), av.as_str()), JSON_CT];
        let p = pedido(php, "POST", "/api/users", &h, corpo.as_bytes());
        let r = pedido(rs, "POST", "/api/users", &h, corpo.as_bytes());
        iguais(&p, &r, rotulo);
    }
    let corpo_mestre = format!("{{\"username\":\"outra\",\"token\":\"{FICHA}\"}}");
    let h = [(ak.as_str(), av.as_str()), JSON_CT];
    let p = pedido(php, "POST", "/api/users", &h, corpo_mestre.as_bytes());
    let r = pedido(rs, "POST", "/api/users", &h, corpo_mestre.as_bytes());
    iguais(&p, &r, "users POST ficha mestre em uso 409");

    // /api/me da maria nos dois.
    let p = pedido(php, "GET", "/api/me", maria, b"");
    let r = pedido(rs, "GET", "/api/me", maria, b"");
    iguais(&p, &r, "me maria");

    // Regenerar a ficha da maria pelo RS com valor fixo; vale nos dois.
    let regen = pedido(
        rs,
        "POST",
        &format!("/api/users/{maria_id}/token"),
        &[(&ak, &av), JSON_CT],
        br#"{"token":"ficha-da-maria"}"#,
    );
    assert_eq!(regen.status, 200, "regen: {}", regen.texto());
    assert!(regen.texto().contains("\"token\":\"ficha-da-maria\""));
    let maria: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-maria")];
    let p = pedido(php, "GET", "/api/me", maria, b"");
    assert_eq!(p.status, 200, "maria com ficha nova no PHP");
    // Regen em id desconhecido: 404 igual.
    let p = pedido(
        php,
        "POST",
        "/api/users/zzz/token",
        &[(&ak, &av), JSON_CT],
        b"{}",
    );
    let r = pedido(
        rs,
        "POST",
        "/api/users/zzz/token",
        &[(&ak, &av), JSON_CT],
        b"{}",
    );
    iguais(&p, &r, "users token id desconhecido 404");

    // ---------- uploads para povoar stats/items ----------
    let up1 = sobe_upload(
        php,
        FICHA,
        &[("customName", "ola.txt")],
        ("ola.txt", b"conteudo de teste\n"),
    );
    assert_eq!(up1.status, 200, "upload php: {}", up1.texto());
    let up2 = sobe_upload(
        rs,
        "ficha-da-maria",
        &[("customName", "dela.txt")],
        ("dela.txt", b"arquivo da maria\n"),
    );
    assert_eq!(up2.status, 200, "upload rs da maria: {}", up2.texto());
    let enc = pedido(
        php,
        "POST",
        "/",
        &[
            (&ak, &av),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        b"shorten=https://exemplo.com/pagina",
    );
    assert_eq!(enc.status, 200, "encurta: {}", enc.texto());

    // ---------- /api/stats ----------
    let p = pedido(php, "GET", "/api/stats", mestre, b"");
    let r = pedido(rs, "GET", "/api/stats", mestre, b"");
    iguais(&p, &r, "stats mestre");
    let p = pedido(php, "GET", "/api/stats", maria, b"");
    let r = pedido(rs, "GET", "/api/stats", maria, b"");
    iguais(&p, &r, "stats maria (só dela)");

    // ---------- /api/items ----------
    let p = pedido(php, "GET", "/api/items", mestre, b"");
    let r = pedido(rs, "GET", "/api/items", mestre, b"");
    iguais(&p, &r, "items mestre");
    assert!(p.texto().contains("\"total\":3"), "items: {}", p.texto());
    let p = pedido(php, "GET", "/api/items?search=ola", mestre, b"");
    let r = pedido(rs, "GET", "/api/items?search=ola", mestre, b"");
    iguais(&p, &r, "items busca");
    let p = pedido(php, "GET", "/api/items?limit=1&offset=1", mestre, b"");
    let r = pedido(rs, "GET", "/api/items?limit=1&offset=1", mestre, b"");
    iguais(&p, &r, "items paginação");
    let p = pedido(php, "GET", "/api/items", maria, b"");
    let r = pedido(rs, "GET", "/api/items", maria, b"");
    iguais(&p, &r, "items maria (só dela)");
    assert!(
        p.texto().contains("\"total\":1"),
        "items maria: {}",
        p.texto()
    );

    // PATCH: maria não edita item do mestre (user_id nulo).
    let p = pedido(
        php,
        "PATCH",
        "/api/items/ola",
        &[("Authorization", "Bearer ficha-da-maria"), JSON_CT],
        br#"{"max_downloads":5}"#,
    );
    let r = pedido(
        rs,
        "PATCH",
        "/api/items/ola",
        &[("Authorization", "Bearer ficha-da-maria"), JSON_CT],
        br#"{"max_downloads":5}"#,
    );
    iguais(&p, &r, "PATCH item alheio 403");
    // PATCH pelo mestre no RS; a leitura cruzada (PATCH vazio) confere.
    let patch_rs = pedido(
        rs,
        "PATCH",
        "/api/items/ola",
        &[(&ak, &av), JSON_CT],
        br#"{"max_downloads":5,"is_oneshot":false,"original_name":"novo nome.txt"}"#,
    );
    assert_eq!(patch_rs.status, 200, "PATCH rs: {}", patch_rs.texto());
    let p = pedido(
        php,
        "PATCH",
        "/api/items/ola",
        &[(&ak, &av), JSON_CT],
        b"{}",
    );
    let r = pedido(rs, "PATCH", "/api/items/ola", &[(&ak, &av), JSON_CT], b"{}");
    iguais(&p, &r, "PATCH leitura cruzada");
    assert_eq!(p.texto(), patch_rs.texto(), "PATCH rs x leitura php");
    // Edição de conteúdo pelo PHP; o RS baixa o conteúdo novo.
    let patch_cont = pedido(
        php,
        "PATCH",
        "/api/items/ola",
        &[(&ak, &av), JSON_CT],
        br#"{"content":"conteudo editado"}"#,
    );
    assert_eq!(
        patch_cont.status,
        200,
        "PATCH conteúdo: {}",
        patch_cont.texto()
    );
    let dl = pedido(rs, "GET", "/ola.txt", &[CURL], b"");
    assert_eq!(
        dl.body, b"conteudo editado",
        "conteúdo editado baixado no RS"
    );
    // PATCH em slug desconhecido.
    let p = pedido(
        php,
        "PATCH",
        "/api/items/nada",
        &[(&ak, &av), JSON_CT],
        b"{}",
    );
    let r = pedido(
        rs,
        "PATCH",
        "/api/items/nada",
        &[(&ak, &av), JSON_CT],
        b"{}",
    );
    iguais(&p, &r, "PATCH desconhecido 404");

    // DELETE de item: maria não apaga o dela pelo id errado; apaga o seu.
    let p = pedido(php, "DELETE", "/api/items/ola", maria, b"");
    let r = pedido(rs, "DELETE", "/api/items/ola", maria, b"");
    iguais(&p, &r, "DELETE item alheio 403");
    let del = pedido(rs, "DELETE", "/api/items/dela", maria, b"");
    assert_eq!(del.status, 200, "DELETE o próprio: {}", del.texto());
    assert_eq!(del.texto(), "{\"success\":true}");
    let p = pedido(php, "DELETE", "/api/items/nada", mestre, b"");
    let r = pedido(rs, "DELETE", "/api/items/nada", mestre, b"");
    iguais(&p, &r, "DELETE desconhecido 404");

    // Bulk-delete: membro não pode; mestre apaga por busca.
    sobe_upload(
        php,
        FICHA,
        &[("customName", "apagar1.txt")],
        ("apagar1.txt", b"x\n"),
    );
    sobe_upload(
        rs,
        FICHA,
        &[("customName", "apagar2.txt")],
        ("apagar2.txt", b"y\n"),
    );
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        &[("Authorization", "Bearer ficha-da-maria"), JSON_CT],
        br#"{"search":"apagar"}"#,
    );
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[("Authorization", "Bearer ficha-da-maria"), JSON_CT],
        br#"{"search":"apagar"}"#,
    );
    iguais(&p, &r, "bulk-delete membro 403");
    let bulk = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"search":"apagar"}"#,
    );
    assert_eq!(bulk.status, 200, "bulk: {}", bulk.texto());
    assert_eq!(
        bulk.texto(),
        "{\"success\":true,\"count\":2,\"message\":\"2 fofocas exclu\\u00eddas com sucesso.\"}"
    );
    let p = pedido(php, "GET", "/api/items?search=apagar", mestre, b"");
    assert!(
        p.texto().contains("\"total\":0"),
        "bulk apagou: {}",
        p.texto()
    );

    // DELETE de usuária: membro não pode; mestre remove a joana.
    let joana = pedido(
        php,
        "POST",
        "/api/users",
        &[(&ak, &av), JSON_CT],
        br#"{"username":"joana"}"#,
    );
    let joana_id = campo_str(&joana.texto(), "id");
    let p = pedido(php, "DELETE", &format!("/api/users/{joana_id}"), maria, b"");
    let r = pedido(rs, "DELETE", &format!("/api/users/{joana_id}"), maria, b"");
    iguais(&p, &r, "users DELETE membro 403");
    let p = pedido(php, "DELETE", "/api/users/zzz", mestre, b"");
    let r = pedido(rs, "DELETE", "/api/users/zzz", mestre, b"");
    iguais(&p, &r, "users DELETE desconhecida 404");
    let del_u = pedido(rs, "DELETE", &format!("/api/users/{joana_id}"), mestre, b"");
    assert_eq!(del_u.status, 200, "users DELETE: {}", del_u.texto());
    assert!(
        del_u.texto().contains("removida"),
        "users DELETE: {}",
        del_u.texto()
    );

    // Endpoint desconhecido.
    let p = pedido(php, "GET", "/api/inexistente", mestre, b"");
    let r = pedido(rs, "GET", "/api/inexistente", mestre, b"");
    iguais(&p, &r, "api desconhecida 404");

    // ---------- /api/mocambo/share ----------
    // Sem a ficha de validação: 401 nos dois.
    let corpo = share_body(TOK_BOM, &base_stub, "sharex");
    let p = pedido(
        php,
        "POST",
        "/api/mocambo/share",
        &[JSON_CT],
        corpo.as_bytes(),
    );
    let r = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        &[JSON_CT],
        corpo.as_bytes(),
    );
    iguais(&p, &r, "share sem validação 401");
    assert_eq!(p.status, 401);
    // Ficha de validação errada: 401.
    let err: &[(&str, &str)] = &[("X-Mocambo-Validation-Token", "errado"), JSON_CT];
    let p = pedido(php, "POST", "/api/mocambo/share", err, corpo.as_bytes());
    let r = pedido(rs, "POST", "/api/mocambo/share", err, corpo.as_bytes());
    iguais(&p, &r, "share validação errada 401");
    // Sem stream_url: 422.
    let p = pedido(
        php,
        "POST",
        "/api/mocambo/share",
        val,
        br#"{"mocambo_token":"moca_tok_bom123"}"#,
    );
    let r = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        val,
        br#"{"mocambo_token":"moca_tok_bom123"}"#,
    );
    iguais(&p, &r, "share sem stream 422");
    // stream_url divergente do token: 422.
    let divergente = format!("{{\"mocambo_token\":\"{TOK_BOM}\",\"mocambo_stream_url\":\"{base_stub}/api/internal/stream/{TOK_FAIXA}\"}}");
    let p = pedido(
        php,
        "POST",
        "/api/mocambo/share",
        val,
        divergente.as_bytes(),
    );
    let r = pedido(rs, "POST", "/api/mocambo/share", val, divergente.as_bytes());
    iguais(&p, &r, "share stream divergente 422");
    // expires_at já vencido: 422.
    let vencido = format!("{{\"mocambo_token\":\"{TOK_BOM}\",\"mocambo_stream_url\":\"{base_stub}/api/internal/stream/{TOK_BOM}\",\"expires_at\":1000}}");
    let p = pedido(php, "POST", "/api/mocambo/share", val, vencido.as_bytes());
    let r = pedido(rs, "POST", "/api/mocambo/share", val, vencido.as_bytes());
    iguais(&p, &r, "share vencido 422");

    // Criação pelo PHP e pelo RS (slugs distintos, mesmo contrato).
    let cphp = pedido(
        php,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_BOM, &base_stub, "sharephp").as_bytes(),
    );
    assert_eq!(cphp.status, 201, "share php: {}", cphp.texto());
    let crs = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_BOM, &base_stub, "sharers").as_bytes(),
    );
    assert_eq!(crs.status, 201, "share rs: {}", crs.texto());
    assert!(crs.texto().contains("\"slug\":\"sharers\""));
    // Slug duplicado: 409 nos dois.
    let p = pedido(
        php,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_BOM, &base_stub, "sharephp").as_bytes(),
    );
    let r = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_BOM, &base_stub, "sharephp").as_bytes(),
    );
    iguais(&p, &r, "share duplicado 409");

    // Stream reverso cruzado: o share do PHP baixa pelo RS e vice-versa.
    for (porta, slug, rotulo) in [
        (rs, "sharephp", "stream php->rs"),
        (php, "sharers", "stream rs->php"),
    ] {
        let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d.status, 200, "{rotulo}: {}", d.texto());
        assert_eq!(d.body, b"conteudo-do-mocambo", "{rotulo}: corpo");
        assert_eq!(
            d.header("content-disposition"),
            "attachment; filename=\"doc.txt\"",
            "{rotulo}: disposition"
        );
    }
    // Range sobre upstream que ignora Range: a borda fatia.
    for porta in [php, rs] {
        let d = pedido(
            porta,
            "GET",
            "/sharephp",
            &[CURL, ("Range", "bytes=0-4")],
            b"",
        );
        assert_eq!(d.status, 206, "range borda: {}", d.texto());
        assert_eq!(d.body, b"conte", "range borda: corpo");
        assert_eq!(d.header("content-range"), "bytes 0-4/19");
        let d = pedido(
            porta,
            "GET",
            "/sharephp",
            &[CURL, ("Range", "bytes=banana")],
            b"",
        );
        assert_eq!(d.status, 416, "range inválido: {}", d.texto());
        assert_eq!(d.texto(), "416 Range Not Satisfiable\n");
        let d = pedido(
            porta,
            "GET",
            "/sharephp",
            &[CURL, ("Range", "bytes=99-100")],
            b"",
        );
        assert_eq!(d.status, 416, "range fora: {}", d.texto());
    }
    // Upstream que honra Range: 206 repassado.
    let cf = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_FAIXA, &base_stub, "sharefaixa").as_bytes(),
    );
    assert_eq!(cf.status, 201, "share faixa: {}", cf.texto());
    for porta in [php, rs] {
        let d = pedido(
            porta,
            "GET",
            "/sharefaixa",
            &[CURL, ("Range", "bytes=2-5")],
            b"",
        );
        assert_eq!(d.status, 206, "range upstream: {}", d.texto());
        assert_eq!(d.body, b"2345", "range upstream: corpo");
        assert_eq!(d.header("content-range"), "bytes 2-5/10");
    }
    // Upstream 404: a borda responde 410 e apaga o item. Um share por
    // servidor: o banco é partilhado e o primeiro 410 apaga o item.
    for (porta, slug) in [(php, "sharesomephp"), (rs, "sharesomers")] {
        let cs = pedido(
            porta,
            "POST",
            "/api/mocambo/share",
            val,
            share_body(TOK_SOME, &base_stub, slug).as_bytes(),
        );
        assert_eq!(cs.status, 201, "share some: {}", cs.texto());
        let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d.status, 410, "some no upstream: {}", d.texto());
        assert_eq!(
            d.texto(),
            "410 Gone: compartilhamento revogado ou expirado no Mocambo.\n"
        );
        let d = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(d.status, 404, "item do share revogado foi apagado");
    }
    // Redirect do upstream não é seguido: 502.
    let cr = pedido(
        rs,
        "POST",
        "/api/mocambo/share",
        val,
        share_body(TOK_REDIR, &base_stub, "shareredir").as_bytes(),
    );
    assert_eq!(cr.status, 201);
    for porta in [php, rs] {
        let d = pedido(porta, "GET", "/shareredir", &[CURL], b"");
        assert_eq!(d.status, 502, "redirect: {}", d.texto());
        assert_eq!(d.texto(), "502 Bad Gateway: Mocambo respondeu 302.\n");
    }
    // URL adulterada gravada direto no banco: 410 sem buscar o upstream.
    // (gravada via share com outra base e lida com a base certa trocada —
    // aqui usamos o DELETE/GET do share legítimo para a revogação.)
    let del = pedido(rs, "DELETE", "/api/mocambo/share/sharers", val, b"");
    assert_eq!(del.status, 200, "delete share: {}", del.texto());
    assert_eq!(del.texto(), "{\"success\":true,\"slug\":\"sharers\"}");
    let d = pedido(php, "GET", "/sharers", &[CURL], b"");
    assert_eq!(d.status, 404, "share revogado some da borda");
    let p = pedido(php, "DELETE", "/api/mocambo/share/sharers", val, b"");
    let r = pedido(rs, "DELETE", "/api/mocambo/share/sharers", val, b"");
    iguais(&p, &r, "delete share repetido 404");
    assert_eq!(p.texto(), "{\"success\":false,\"slug\":\"sharers\"}");
    // DELETE de share em item nativo: 404 success false.
    let p = pedido(php, "DELETE", "/api/mocambo/share/ola", val, b"");
    let r = pedido(rs, "DELETE", "/api/mocambo/share/ola", val, b"");
    iguais(&p, &r, "delete share de item nativo 404");

    // ---------- pasta do Mocambo ----------
    let pasta = "{\"type\":\"folder\",\"slug\":\"pastinha\",\"file_name\":\"Minha Pasta\",\"files\":[{\"path\":\"a.txt\",\"size\":3,\"content\":\"abc\"},{\"path\":\"b/c.txt\",\"size\":2,\"content\":\"de\"}]}".to_string();
    let cp = pedido(rs, "POST", "/api/mocambo/share", val, pasta.as_bytes());
    assert_eq!(cp.status, 201, "share pasta: {}", cp.texto());
    let h = [("Accept", "text/html")];
    let p = pedido(php, "GET", "/pastinha", &h, b"");
    let r = pedido(rs, "GET", "/pastinha", &h, b"");
    iguais(&p, &r, "página da pasta");
    assert_eq!(p.status, 200);
    // ZIP da pasta: cabeçalhos iguais; conteúdo das entradas igual.
    let zp = pedido(php, "GET", "/pastinha/zip", &[], b"");
    let zr = pedido(rs, "GET", "/pastinha/zip", &[], b"");
    assert_eq!(zr.status, zp.status, "zip status");
    assert_eq!(
        zr.header("content-type"),
        zp.header("content-type"),
        "zip ct"
    );
    assert_eq!(
        zr.header("content-disposition"),
        zp.header("content-disposition"),
        "zip disposition"
    );
    assert_eq!(
        entradas_zip(&zr.body),
        entradas_zip(&zp.body),
        "zip entradas"
    );
}

/// Lê as entradas (nome → conteúdo) de um ZIP com método STORE.
fn entradas_zip(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 30 <= zip.len() && &zip[i..i + 4] == b"PK\x03\x04" {
        let metodo = u16::from_le_bytes([zip[i + 8], zip[i + 9]]);
        let clen =
            u32::from_le_bytes([zip[i + 18], zip[i + 19], zip[i + 20], zip[i + 21]]) as usize;
        let nlen = u16::from_le_bytes([zip[i + 26], zip[i + 27]]) as usize;
        let nome = String::from_utf8_lossy(&zip[i + 30..i + 30 + nlen]).into_owned();
        let ini = i + 30 + nlen;
        assert_eq!(metodo, 0, "entrada {nome} deveria estar STORE neste teste");
        out.push((nome, zip[ini..ini + clen].to_vec()));
        i = ini + clen;
    }
    out
}

#[test]
fn paridade_mocambo_fail_closed_sem_segredo() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    // Sem FUXICO_MOCAMBO_SECRET: a integração nasce fechada (503) e
    // nada é gravado — nos dois servidores.
    let par = sobe_par("b", &[]);
    let corpo = share_body(TOK_BOM, "http://127.0.0.1:1", "nada");
    let h: &[(&str, &str)] = &[("X-Mocambo-Validation-Token", "qualquer"), JSON_CT];
    let p = pedido(par.php, "POST", "/api/mocambo/share", h, corpo.as_bytes());
    let r = pedido(par.rs, "POST", "/api/mocambo/share", h, corpo.as_bytes());
    iguais(&p, &r, "share sem segredo configurado 503");
    assert_eq!(p.status, 503);
    let (ak, av) = auth_mestre();
    let itens = pedido(par.php, "GET", "/api/items?search=nada", &[(&ak, &av)], b"");
    assert!(
        itens.texto().contains("\"total\":0"),
        "nada gravado: {}",
        itens.texto()
    );
}

#[test]
fn paridade_modo_publico_das_apis() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let par = sobe_par("c", &[("FUXICO_PUBLIC_MODE", "true")]);
    let (php, rs) = (par.php, par.rs);
    // /api/me sem ficha no modo público: o 401 próprio do endpoint.
    let p = pedido(php, "GET", "/api/me", &[], b"");
    let r = pedido(rs, "GET", "/api/me", &[], b"");
    iguais(&p, &r, "me público sem ficha");
    assert_eq!(
        p.texto(),
        "{\"authenticated\":false,\"role\":null,\"error\":\"Unauthorized\"}"
    );
    // stats e items são legíveis sem ficha no modo público.
    let p = pedido(php, "GET", "/api/stats", &[], b"");
    let r = pedido(rs, "GET", "/api/stats", &[], b"");
    iguais(&p, &r, "stats público");
    assert_eq!(p.status, 200);
    let p = pedido(php, "GET", "/api/items", &[], b"");
    let r = pedido(rs, "GET", "/api/items", &[], b"");
    iguais(&p, &r, "items público");
    // DELETE de item sem ficha no modo público: o 401 do endpoint.
    let p = pedido(php, "DELETE", "/api/items/qualquer", &[], b"");
    let r = pedido(rs, "DELETE", "/api/items/qualquer", &[], b"");
    iguais(&p, &r, "DELETE item público sem ficha 401");
    assert_eq!(p.status, 401);
    // O painel no modo público injeta IS_PUBLIC_MODE = true.
    let p = pedido(php, "GET", "/painel", &[("Accept-Language", "pt-BR")], b"");
    let r = pedido(rs, "GET", "/painel", &[("Accept-Language", "pt-BR")], b"");
    iguais(&p, &r, "painel público");
    assert!(p.texto().contains("const IS_PUBLIC_MODE = true;"));
}
