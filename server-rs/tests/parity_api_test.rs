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
        .unwrap_or_else(|| {
            panic!(
                "resposta tem cabeçalhos: {metodo} {caminho} -> {} bytes",
                raw.len()
            )
        });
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
const TOK_416BOM: &str = "moca_tok_416bom";
const TOK_416RUIM: &str = "moca_tok_416ruim";
const TOK_206SEMCL: &str = "moca_tok_206semcl";
const TOK_206CRRUIM: &str = "moca_tok_206crruim";
const TOK_206SEMCR: &str = "moca_tok_206semcr";
const TOK_500: &str = "moca_tok_erro500";
const TOK_XLSX: &str = "moca_tok_xlsxok";
const TOK_XLSX410: &str = "moca_tok_xlsx410";
const TOK_XLSXMAX: &str = "moca_tok_xlsxmax";
const TOK_SEMCL: &str = "moca_tok_semcl1";
const TOK_ZERO: &str = "moca_tok_zero00";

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

/// `iguais` + os cabeçalhos que o stream reverso assina. O
/// Content-Length de enquadramento não entra: o PHP não o envia
/// (delimita pelo fechamento) e o axum o acrescenta sozinho —
/// diferença de transporte fora do contrato das fatias; o
/// Content-Length que a aplicação fixa (200/206 do stream) é
/// conferido por `iguais_hcl`.
fn iguais_h(php: &Resp, rs: &Resp, rotulo: &str) {
    iguais(php, rs, rotulo);
    for h in ["content-range", "content-disposition", "accept-ranges"] {
        assert_eq!(
            rs.header(h),
            php.header(h),
            "{rotulo}: header {h} (php {:?} x rs {:?})",
            php.header(h),
            rs.header(h)
        );
    }
}

/// `iguais_h` + o Content-Length que a aplicação fixa.
fn iguais_hcl(php: &Resp, rs: &Resp, rotulo: &str) {
    iguais_h(php, rs, rotulo);
    assert_eq!(
        rs.header("content-length"),
        php.header("content-length"),
        "{rotulo}: header content-length (php {:?} x rs {:?})",
        php.header("content-length"),
        rs.header("content-length")
    );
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

/// A planilha que o stub serve nos shares de página (#79, ph7):
/// célula-marca reconhecível no fragmento renderizado.
fn xlsx_do_stub() -> Vec<u8> {
    let mut p = joaju_planilhas::Planilha::nova("stub").unwrap();
    p.definir_celula(0, 1, 1, "CELULA-MARCA-STUB").unwrap();
    p.salvar_xlsx_bytes().unwrap()
}

fn crc32_stub(dados: &[u8]) -> u32 {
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

/// A planilha do stub com entrada STORE de zeros até exatamente
/// `alvo` bytes (teto de renderização da página compartilhada).
fn xlsx_stub_no_tamanho(alvo: usize) -> Vec<u8> {
    let base = xlsx_do_stub();
    let eocd = base
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .expect("EOCD");
    let le16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let le32 =
        |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize;
    let total = le16(&base, eocd + 10);
    let cd_ini = le32(&base, eocd + 16);
    let zeros = alvo - base.len() - 98;
    let nome = b"padding.bin";
    let crc = crc32_stub(&vec![0u8; zeros]);
    let mut out = Vec::with_capacity(alvo);
    out.extend_from_slice(&base[..cd_ini]);
    let local_ini = out.len() as u32;
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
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
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(zeros as u32).to_le_bytes());
    out.extend_from_slice(&(nome.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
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
    assert_eq!(out.len(), alvo, "xlsx do stub no tamanho exato");
    out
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
            // O quarto elemento omite o Content-Length da resposta
            // (corpo delimitado pelo fechamento da conexão).
            let (status, extra, corpo, sem_cl): (u16, Vec<String>, Vec<u8>, bool) =
                if caminho.contains(TOK_XLSXMAX) {
                    (200, vec![], xlsx_stub_no_tamanho(25 * 1024 * 1024), false)
                } else if caminho.contains(TOK_XLSX410) {
                    (410, vec![], b"revogado".to_vec(), false)
                } else if caminho.contains(TOK_XLSX) {
                    (200, vec![], xlsx_do_stub(), false)
                } else if caminho.contains(TOK_BOM) {
                    (200, vec![], b"conteudo-do-mocambo".to_vec(), false)
                } else if caminho.contains(TOK_416BOM) {
                    (
                        416,
                        vec!["Content-Range: bytes */999".to_string()],
                        Vec::new(),
                        false,
                    )
                } else if caminho.contains(TOK_416RUIM) {
                    (
                        416,
                        vec!["Content-Range: bananas".to_string()],
                        Vec::new(),
                        false,
                    )
                } else if caminho.contains(TOK_500) {
                    (500, vec![], b"erro".to_vec(), false)
                } else if caminho.contains(TOK_206CRRUIM) {
                    (
                        206,
                        vec!["Content-Range: xyz".to_string()],
                        b"0123".to_vec(),
                        false,
                    )
                } else if caminho.contains(TOK_206SEMCR) {
                    (206, vec![], b"0123".to_vec(), false)
                } else if caminho.contains(TOK_ZERO) {
                    (200, vec![], Vec::new(), false)
                } else if caminho.contains(TOK_SEMCL) {
                    (200, vec![], b"conteudo-do-mocambo".to_vec(), true)
                } else if caminho.contains(TOK_FAIXA) || caminho.contains(TOK_206SEMCL) {
                    let total = b"0123456789".to_vec();
                    let sem_cl = caminho.contains(TOK_206SEMCL);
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
                            sem_cl,
                        )
                    } else {
                        (200, vec![], total, sem_cl)
                    }
                } else if caminho.contains(TOK_REDIR) {
                    (
                        302,
                        vec![format!(
                            "Location: http://127.0.0.1:{porta}/api/internal/stream/{TOK_BOM}"
                        )],
                        Vec::new(),
                        false,
                    )
                } else {
                    (404, vec![], b"sumiu".to_vec(), false)
                };
            let mut resp =
                format!("HTTP/1.1 {status} X\r\nContent-Type: application/octet-stream\r\n");
            if !sem_cl {
                resp.push_str(&format!("Content-Length: {}\r\n", corpo.len()));
            }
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

/// Matriz do stream reverso do Mocambo (rodada 4 da ph7 do #79):
/// ramos que a suíte principal não exercita — 416 do upstream com
/// Content-Range válido/inválido, 206 sem Content-Length ou com
/// Content-Range quebrado, 500, fatias de borda nas fronteiras,
/// queima por views no stream, disposição por mime e pela URL, e
/// upstream sem Content-Length. Tudo conferido contra o PHP real,
/// inclusive os cabeçalhos assinados pela borda.
#[test]
fn paridade_stream_mocambo_matriz() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let stub = sobe_stub_mocambo();
    let base_stub = format!("http://127.0.0.1:{stub}");
    let par = sobe_par(
        "m",
        &[
            ("FUXICO_MOCAMBO_SECRET", SEGREDO_MOCAMBO),
            ("FUXICO_MOCAMBO_STREAM_BASE_URL", &base_stub),
        ],
    );
    let (php, rs) = (par.php, par.rs);
    let (ak, av) = auth_mestre();
    let mestre: &[(&str, &str)] = &[(&ak, &av)];
    let val: &[(&str, &str)] = &[("X-Mocambo-Validation-Token", SEGREDO_MOCAMBO), JSON_CT];

    fn corpo_share(token: &str, base: &str, slug: &str, tamanho: i64, extras: &str) -> String {
        format!(
            "{{\"mocambo_token\":\"{token}\",\"mocambo_stream_url\":\"{base}/api/internal/stream/{token}\",\"file_name\":\"doc.txt\",\"file_size\":{tamanho},\"slug\":\"{slug}\"{extras}}}"
        )
    }
    let cria = |porta: u16, corpo: &str| {
        pedido(porta, "POST", "/api/mocambo/share", val, corpo.as_bytes())
    };
    let baixa = |porta: u16, caminho: &str, range: Option<&str>| {
        let mut hs: Vec<(&str, &str)> = vec![CURL];
        if let Some(r) = range {
            hs.push(("Range", r));
        }
        pedido(porta, "GET", caminho, &hs, b"")
    };

    // ---------- A. 416 do upstream ----------
    for (token, slug, esperado, rotulo) in [
        (
            TOK_416BOM,
            "s416b",
            "bytes */999",
            "416 upstream CR válido ecoa",
        ),
        (
            TOK_416RUIM,
            "s416r",
            "bytes */19",
            "416 upstream CR inválido sintetiza",
        ),
    ] {
        let c = cria(rs, &corpo_share(token, &base_stub, slug, 19, ""));
        assert_eq!(c.status, 201, "{rotulo}: share {}", c.texto());
        let p = baixa(php, &format!("/{slug}"), None);
        let r = baixa(rs, &format!("/{slug}"), None);
        iguais_h(&p, &r, rotulo);
        assert_eq!(p.status, 416, "{rotulo}");
        assert_eq!(p.header("content-range"), esperado, "{rotulo}");
    }
    // Total zero com Range: sem fatia, 200 vazio.
    let c = cria(rs, &corpo_share(TOK_ZERO, &base_stub, "szero", 0, ""));
    assert_eq!(c.status, 201, "zero: {}", c.texto());
    let p = baixa(php, "/szero", Some("bytes=0-0"));
    let r = baixa(rs, "/szero", Some("bytes=0-0"));
    iguais_hcl(&p, &r, "total zero com range");
    assert_eq!(p.status, 200, "total zero");
    // O Content-Length do upstream manda no total, não o file_size.
    let c = cria(rs, &corpo_share(TOK_BOM, &base_stub, "smentira", 999, ""));
    assert_eq!(c.status, 201, "mentira: {}", c.texto());
    let p = baixa(php, "/smentira", Some("bytes=0-4"));
    let r = baixa(rs, "/smentira", Some("bytes=0-4"));
    iguais_hcl(&p, &r, "total pelo CL do upstream");
    assert_eq!(p.header("content-range"), "bytes 0-4/19");
    let c = cria(rs, &corpo_share(TOK_BOM, &base_stub, "smentira5", 5, ""));
    assert_eq!(c.status, 201, "mentira5: {}", c.texto());
    let p = baixa(php, "/smentira5", Some("bytes=10-15"));
    let r = baixa(rs, "/smentira5", Some("bytes=10-15"));
    iguais_hcl(&p, &r, "total pelo CL maior que o file_size");
    assert_eq!(p.status, 206);
    let c = cria(rs, &corpo_share(TOK_416RUIM, &base_stub, "s416z", 0, ""));
    assert_eq!(c.status, 201, "416 sem tamanho: {}", c.texto());
    let p = baixa(php, "/s416z", None);
    let r = baixa(rs, "/s416z", None);
    iguais_h(&p, &r, "416 upstream CR inválido sem tamanho");
    assert_eq!(p.header("content-range"), "bytes */*");

    // ---------- B. 206 do upstream, variantes ----------
    let c = cria(rs, &corpo_share(TOK_206SEMCL, &base_stub, "s206sc", 10, ""));
    assert_eq!(c.status, 201, "206 sem CL: {}", c.texto());
    let p = baixa(php, "/s206sc", Some("bytes=2-5"));
    let r = baixa(rs, "/s206sc", Some("bytes=2-5"));
    iguais_hcl(&p, &r, "206 upstream sem content-length");
    assert_eq!(p.status, 206);
    assert_eq!(p.header("content-length"), "4");
    assert_eq!(p.body, b"2345");
    for (token, slug, rotulo) in [
        (TOK_206CRRUIM, "s206cr", "206 CR quebrado"),
        (TOK_206SEMCR, "s206sr", "206 sem CR"),
    ] {
        let c = cria(rs, &corpo_share(token, &base_stub, slug, 10, ""));
        assert_eq!(c.status, 201, "{rotulo}: {}", c.texto());
        let p = baixa(php, &format!("/{slug}"), Some("bytes=0-3"));
        let r = baixa(rs, &format!("/{slug}"), Some("bytes=0-3"));
        iguais_h(&p, &r, rotulo);
        assert_eq!(p.status, 502, "{rotulo}");
    }

    // ---------- C. 500 do upstream ----------
    let c = cria(rs, &corpo_share(TOK_500, &base_stub, "s500", 19, ""));
    assert_eq!(c.status, 201, "500: {}", c.texto());
    let p = baixa(php, "/s500", None);
    let r = baixa(rs, "/s500", None);
    iguais_h(&p, &r, "500 upstream");
    assert_eq!(p.status, 502);

    // ---------- D. fatias de borda (upstream 200) ----------
    let c = cria(rs, &corpo_share(TOK_BOM, &base_stub, "sfatia", 19, ""));
    assert_eq!(c.status, 201, "fatia: {}", c.texto());
    for (range, rotulo) in [
        ("bytes=-0", "sufixo zero"),
        ("bytes=-99", "sufixo maior que o total"),
        ("bytes=-3", "sufixo três"),
        ("bytes=5-2", "início depois do fim"),
        ("bytes=0-99", "fim além do total"),
        ("bytes=18-18", "último byte"),
        ("bytes=19-19", "início no total"),
        ("bytes=", "spec vazio"),
        ("bytes=5-", "aberto no fim"),
        ("bytes=0-", "aberto do início"),
        ("items=0-4", "unidade estranha"),
    ] {
        let p = baixa(php, "/sfatia", Some(range));
        let r = baixa(rs, "/sfatia", Some(range));
        iguais_h(&p, &r, rotulo);
    }

    for (range, cl, rotulo) in [
        ("bytes=-99", "19", "CL sufixo maior"),
        ("bytes=-3", "3", "CL sufixo três"),
        ("bytes=18-18", "1", "CL último byte"),
        ("bytes=0-99", "19", "CL fim além"),
    ] {
        let p = baixa(php, "/sfatia", Some(range));
        let r = baixa(rs, "/sfatia", Some(range));
        iguais_hcl(&p, &r, rotulo);
        assert_eq!(p.header("content-length"), cl, "{rotulo}");
    }

    // ---------- E. queima por views no stream ----------
    // max_downloads=1 via PATCH: o primeiro stream conta e queima.
    for (porta, slug, rotulo) in [(php, "qmaxphp", "queima php"), (rs, "qmaxrs", "queima rs")] {
        let c = cria(porta, &corpo_share(TOK_BOM, &base_stub, slug, 19, ""));
        assert_eq!(c.status, 201, "{rotulo}: {}", c.texto());
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[(&ak, &av), JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch: {}", patch.texto());
        let d1 = baixa(porta, &format!("/{slug}"), None);
        assert_eq!(d1.status, 200, "{rotulo} primeiro");
        let d2 = baixa(porta, &format!("/{slug}"), None);
        assert_eq!(d2.status, 404, "{rotulo} queimou");
    }
    // 206 com ini=0 conta a view; com ini>0, não.
    for (porta, slug, rotulo) in [
        (php, "q206php", "206 ini0 php"),
        (rs, "q206rs", "206 ini0 rs"),
    ] {
        let c = cria(porta, &corpo_share(TOK_FAIXA, &base_stub, slug, 10, ""));
        assert_eq!(c.status, 201, "{rotulo}: {}", c.texto());
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[(&ak, &av), JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch");
        let d1 = baixa(porta, &format!("/{slug}"), Some("bytes=2-5"));
        assert_eq!(d1.status, 206, "{rotulo} parcial");
        let d2 = baixa(porta, &format!("/{slug}"), None);
        assert_eq!(d2.status, 200, "{rotulo} ini>0 não contou");
        let d3 = baixa(porta, &format!("/{slug}"), None);
        assert_eq!(d3.status, 404, "{rotulo} o 200 contou e queimou");
        // E o ini=0: outro share, mesma regra.
        let slug2 = format!("{slug}z");
        let c = cria(porta, &corpo_share(TOK_FAIXA, &base_stub, &slug2, 10, ""));
        assert_eq!(c.status, 201, "{rotulo} share2");
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug2}"),
            &[(&ak, &av), JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch2");
        let d1 = baixa(porta, &format!("/{slug2}"), Some("bytes=0-3"));
        assert_eq!(d1.status, 206, "{rotulo} ini0 parcial");
        let d2 = baixa(porta, &format!("/{slug2}"), None);
        assert_eq!(d2.status, 404, "{rotulo} ini=0 contou e queimou");
    }

    // Queima na fatia de borda: Range 0-4 sobre upstream 200 conta.
    for (porta, slug, rotulo) in [
        (php, "qfatphp", "fatia queima php"),
        (rs, "qfatrs", "fatia queima rs"),
    ] {
        let c = cria(porta, &corpo_share(TOK_BOM, &base_stub, slug, 19, ""));
        assert_eq!(c.status, 201, "{rotulo}: {}", c.texto());
        let patch = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[(&ak, &av), JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(patch.status, 200, "{rotulo} patch");
        let d1 = baixa(porta, &format!("/{slug}"), Some("bytes=0-4"));
        assert_eq!(d1.status, 206, "{rotulo} fatia");
        let d2 = baixa(porta, &format!("/{slug}"), None);
        assert_eq!(d2.status, 404, "{rotulo} fatia ini=0 contou e queimou");
    }

    // ---------- F. mime e disposição ----------
    for (mime, nome, slug, rotulo) in [
        ("image/png", "foto.png", "sfoto", "png inline"),
        ("application/pdf", "doc.pdf", "spdf", "pdf inline"),
        ("application/zip", "pacote.zip", "szip", "zip anexo"),
        ("text/plain", "nota.txt", "stxt", "texto inline"),
        ("audio/mpeg", "som.mp3", "saudio", "áudio inline"),
    ] {
        let extras = format!(",\"mime_type\":\"{mime}\",\"file_name\":\"{nome}\"");
        let corpo = corpo_share(TOK_BOM, &base_stub, slug, 19, &extras);
        let c = cria(rs, &corpo);
        assert_eq!(c.status, 201, "{rotulo}: {}", c.texto());
        let p = baixa(php, &format!("/{slug}"), None);
        let r = baixa(rs, &format!("/{slug}"), None);
        iguais_hcl(&p, &r, rotulo);
    }
    // O nome da disposição vem da URL com 3+ segmentos
    // (`count($parts) > 2` do PHP); com 2, vale o nome original.
    let p = baixa(php, "/sfatia/outro.bin", None);
    let r = baixa(rs, "/sfatia/outro.bin", None);
    iguais_hcl(&p, &r, "nome com 2 segmentos");
    assert_eq!(
        p.header("content-disposition"),
        "attachment; filename=\"doc.txt\""
    );
    let p = baixa(php, "/sfatia/pasta/outro.bin", None);
    let r = baixa(rs, "/sfatia/pasta/outro.bin", None);
    iguais_hcl(&p, &r, "nome pela URL");
    assert_eq!(
        p.header("content-disposition"),
        "attachment; filename=\"outro.bin\""
    );

    // ---------- G. upstream sem Content-Length ----------
    let c = cria(rs, &corpo_share(TOK_SEMCL, &base_stub, "ssemcl", 0, ""));
    assert_eq!(c.status, 201, "semcl0: {}", c.texto());
    let p = baixa(php, "/ssemcl", None);
    let r = baixa(rs, "/ssemcl", None);
    iguais_h(&p, &r, "sem CL e sem tamanho");
    assert_eq!(p.status, 200);
    let p = baixa(php, "/ssemcl", Some("bytes=0-3"));
    let r = baixa(rs, "/ssemcl", Some("bytes=0-3"));
    iguais_h(&p, &r, "sem total não fatia");
    assert_eq!(p.status, 200);
    let p = baixa(php, "/ssemcl", Some("bytes=banana"));
    let r = baixa(rs, "/ssemcl", Some("bytes=banana"));
    iguais_h(&p, &r, "sem total range inválido");
    assert_eq!(p.header("content-range"), "bytes */*");
    let c = cria(rs, &corpo_share(TOK_SEMCL, &base_stub, "ssemcl19", 19, ""));
    assert_eq!(c.status, 201, "semcl19: {}", c.texto());
    let p = baixa(php, "/ssemcl19", Some("bytes=0-3"));
    let r = baixa(rs, "/ssemcl19", Some("bytes=0-3"));
    iguais_hcl(&p, &r, "sem CL com tamanho fatia");
    assert_eq!(p.status, 206);
    assert_eq!(p.body, b"cont");

    // ---------- H. slug do share ----------
    for (slug, rotulo) in [
        ("com espaco", "slug com espaço"),
        ("a.b", "slug com ponto"),
        ("é", "slug unicode"),
    ] {
        let corpo = corpo_share(TOK_BOM, &base_stub, slug, 19, "");
        let p = cria(php, &corpo);
        let r = cria(rs, &corpo);
        iguais(&p, &r, rotulo);
        assert_eq!(p.status, 422, "{rotulo}");
    }
    // Slug válido: um servidor de cada vez (o banco é partilhado e o
    // segundo criador veria 409).
    let corpo = corpo_share(TOK_BOM, &base_stub, "a_b-c9", 19, "");
    let p = cria(php, &corpo);
    assert_eq!(p.status, 201, "slug válido php: {}", p.texto());
    let d = pedido(php, "DELETE", "/api/mocambo/share/a_b-c9", val, b"");
    assert_eq!(d.status, 200, "limpa slug válido");
    let r = cria(rs, &corpo);
    assert_eq!(r.status, 201, "slug válido rs: {}", r.texto());

    // ---------- I. DELETE com slug estranho ----------
    let p = pedido(php, "DELETE", "/api/mocambo/share/", val, b"");
    let r = pedido(rs, "DELETE", "/api/mocambo/share/", val, b"");
    iguais(&p, &r, "delete share slug vazio");
    let p = pedido(php, "DELETE", "/api/mocambo/share/a/b", val, b"");
    let r = pedido(rs, "DELETE", "/api/mocambo/share/a/b", val, b"");
    iguais(&p, &r, "delete share slug com barra");

    // Stats seguem íntegras depois da matriz.
    let p = pedido(php, "GET", "/api/stats", mestre, b"");
    let r = pedido(rs, "GET", "/api/stats", mestre, b"");
    iguais(&p, &r, "stats depois da matriz");
}

/// Normaliza um corpo de resposta de PATCH de item para comparação
/// entre gêmeos: id, x_token e created_at são sorteados/temporais.
fn normaliza_item(json: &str, tira_exp: bool) -> String {
    let mut s = json.to_string();
    for chave in ["\"id\":\"", "\"x_token\":\""] {
        if let Some(i) = s.find(chave) {
            let ini = i + chave.len();
            if let Some(f) = s[ini..].find('"') {
                s.replace_range(i..ini + f + 1, &format!("{chave}\""));
            }
        }
    }
    for chave in ["\"created_at\":", "\"expires_at\":"] {
        if chave == "\"expires_at\":" && !tira_exp {
            continue;
        }
        if let Some(i) = s.find(chave) {
            let ini = i + chave.len();
            let fim = s[ini..]
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .map(|f| ini + f)
                .unwrap_or(s.len());
            s.replace_range(ini..fim, "0");
        }
    }
    s
}

/// Extrai um campo numérico simples de um JSON raso (`"campo":123`).
fn campo_num(json: &str, campo: &str) -> i64 {
    let chave = format!("\"{campo}\":");
    let ini = json
        .find(&chave)
        .unwrap_or_else(|| panic!("campo {campo} em {json}"))
        + chave.len();
    let resto = &json[ini..];
    let fim = resto
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(resto.len());
    resto[..fim].parse().expect("número do campo")
}

/// Matriz da API (rodada 4 da ph7 do #79): validação de usuárias,
/// PATCH de item gêmeo campo a campo (o estado editado por um
/// servidor é lido pelo outro e comparado ao gêmeo editado pelo
/// outro), filtros de items/stats e exclusão em massa.
#[test]
fn paridade_api_matriz_edicao_e_usuarios() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let par = sobe_par("e", &[]);
    let (php, rs) = (par.php, par.rs);
    let (ak, av) = auth_mestre();
    let mestre: &[(&str, &str)] = &[(&ak, &av)];

    // ---------- criar_usuario: validação ----------
    let cria_user = |porta: u16, corpo: &[u8]| {
        pedido(porta, "POST", "/api/users", &[(&ak, &av), JSON_CT], corpo)
    };
    for (corpo, rotulo) in [
        (br#"{"username":"a"}"#.as_slice(), "username curto"),
        (br#"{"username":"abcdefghijklmnopqrstuvwxyzabcdefg"}"#.as_slice(), "username 33"),
        ("{\"username\":\"com espaço\"}".as_bytes(), "username espaço"),
        (br#"{"username":""}"#.as_slice(), "username vazio"),
        (br#"{}"#.as_slice(), "sem username"),
        (br#"{"username":"boa","token":"abc"}"#.as_slice(), "token curto"),
        (
            br#"{"username":"boa","token":"abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxy"}"#.as_slice(),
            "token 129",
        ),
        (
            br#"{"username":"boa","token":"ficha-paridade78"}"#.as_slice(),
            "token do mestre",
        ),
    ] {
        let p = cria_user(php, corpo);
        let r = cria_user(rs, corpo);
        iguais(&p, &r, rotulo);
    }
    // Sucessos: cria uma vez (o banco é partilhado) e confere os
    // campos estáveis; a lista lida pelo outro servidor prova a
    // gravação, e a repetição dá 409 nos dois.
    for (corpo, username, role, rotulo) in [
        (
            br#"{"username":"maria"}"#.as_slice(),
            "maria",
            "member",
            "cria maria",
        ),
        (
            br#"{"username":"chefa","role":"admin","token":"ficha-da-chefa"}"#.as_slice(),
            "chefa",
            "admin",
            "cria chefa admin",
        ),
        (
            br#"{"username":"a.b_c-d","role":"ADMIN","token":"ficha-do-ponto"}"#.as_slice(),
            "a.b_c-d",
            "member",
            "role maiúsculo vira member",
        ),
        (
            br#"{"username":"outra","role":"outro","token":"ficha-da-outra"}"#.as_slice(),
            "outra",
            "member",
            "role estranho vira member",
        ),
    ] {
        let p = cria_user(php, corpo);
        assert_eq!(p.status, 201, "{rotulo} php: {}", p.texto());
        assert!(
            p.texto().contains(&format!("\"username\":\"{username}\"")),
            "{rotulo}: {}",
            p.texto()
        );
        assert!(
            p.texto().contains(&format!("\"role\":\"{role}\"")),
            "{rotulo}: {}",
            p.texto()
        );
        let lista_rs = pedido(rs, "GET", "/api/users", mestre, b"");
        assert!(
            lista_rs
                .texto()
                .contains(&format!("\"username\":\"{username}\"")),
            "{rotulo} na lista rs"
        );
        // Apaga e recria pelo RS: o papel gravado tem que ser o mesmo.
        let id_tmp = {
            let marca = format!("\"username\":\"{username}\"");
            let pos = lista_rs.texto().find(&marca).expect("id da criada");
            let antes = &lista_rs.texto()[..pos];
            let ini = antes.rfind("\"id\":\"").expect("id") + 6;
            let fim = antes[ini..].find('"').expect("fim id") + ini;
            antes[ini..fim].to_string()
        };
        let del = pedido(rs, "DELETE", &format!("/api/users/{id_tmp}"), mestre, b"");
        assert_eq!(del.status, 200, "{rotulo} delete: {}", del.texto());
        let r = cria_user(rs, corpo);
        assert_eq!(r.status, 201, "{rotulo} rs: {}", r.texto());
        assert!(
            r.texto().contains(&format!("\"role\":\"{role}\"")),
            "{rotulo} papel rs: {}",
            r.texto()
        );
        let p = cria_user(php, corpo);
        let r = cria_user(rs, corpo);
        iguais(&p, &r, "duplicada 409");
        assert_eq!(p.status, 409);
    }
    // Fichas nas fronteiras do comprimento: 4 e 128 valem.
    for (nome, ficha) in [("f4", "abcd"), ("f128", "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwx")] {
        assert_eq!(ficha.len(), 4.max(ficha.len()).min(128), "ficha de fronteira");
        let corpo = format!("{{\"username\":\"{nome}\",\"token\":\"{ficha}\"}}");
        let p = cria_user(php, corpo.as_bytes());
        assert_eq!(p.status, 201, "ficha {nome} php: {}", p.texto());
        let lista = pedido(rs, "GET", "/api/users", mestre, b"");
        let marca = format!("\"username\":\"{nome}\"");
        let pos = lista.texto().find(&marca).expect("id fronteira");
        let antes = &lista.texto()[..pos];
        let ini = antes.rfind("\"id\":\"").expect("id") + 6;
        let fim = antes[ini..].find('"').expect("fim") + ini;
        let id = antes[ini..fim].to_string();
        let del = pedido(rs, "DELETE", &format!("/api/users/{id}"), mestre, b"");
        assert_eq!(del.status, 200, "limpa {nome}");
        let r = cria_user(rs, corpo.as_bytes());
        assert_eq!(r.status, 201, "ficha {nome} rs: {}", r.texto());
        let lista = pedido(php, "GET", "/api/users", mestre, b"");
        let pos = lista.texto().find(&marca).expect("id fronteira 2");
        let antes = &lista.texto()[..pos];
        let ini = antes.rfind("\"id\":\"").expect("id") + 6;
        let fim = antes[ini..].find('"').expect("fim") + ini;
        let id = antes[ini..fim].to_string();
        let del = pedido(php, "DELETE", &format!("/api/users/{id}"), mestre, b"");
        assert_eq!(del.status, 200, "limpa {nome} de novo");
    }
    // Token já usado por outra usuária: 409.
    let p = cria_user(php, br#"{"username":"ladra","token":"ficha-da-chefa"}"#);
    let r = cria_user(rs, br#"{"username":"ladra","token":"ficha-da-chefa"}"#);
    iguais(&p, &r, "token em uso 409");
    assert_eq!(p.status, 409);
    // Token com prefixo Bearer do mestre: em uso (a checagem despoja).
    let p = cria_user(
        php,
        br#"{"username":"ladra2","token":"Bearer ficha-paridade78"}"#,
    );
    let r = cria_user(
        rs,
        br#"{"username":"ladra2","token":"Bearer ficha-paridade78"}"#,
    );
    iguais(&p, &r, "token Bearer do mestre 409");
    // Cadastro por formulário (Campo::Texto).
    let form: &[(&str, &str)] = &[
        (&ak, &av),
        ("Content-Type", "application/x-www-form-urlencoded"),
    ];
    let p = pedido(
        php,
        "POST",
        "/api/users",
        form,
        b"username=formosa&token=ficha-formosa&role=admin",
    );
    assert_eq!(p.status, 201, "form php: {}", p.texto());
    assert!(p.texto().contains("\"role\":\"admin\""));
    let r = pedido(
        rs,
        "POST",
        "/api/users",
        form,
        b"username=formosa&token=ficha-formosa&role=admin",
    );
    assert_eq!(r.status, 409, "form repetida rs: {}", r.texto());

    // Ids das usuárias criadas, para as rotas com {id}.
    let lista = pedido(rs, "GET", "/api/users", mestre, b"");
    let id_de = |nome: &str| -> String {
        let marca = format!("\"username\":\"{nome}\"");
        let pos = lista
            .texto()
            .find(&marca)
            .unwrap_or_else(|| panic!("usuária {nome} na lista"));
        let antes = &lista.texto()[..pos];
        let ini = antes.rfind("\"id\":\"").expect("id antes do nome") + 6;
        let fim = antes[ini..].find('"').expect("fim do id") + ini;
        antes[ini..fim].to_string()
    };
    let id_maria = id_de("maria");
    let id_chefa = id_de("chefa");

    // ---------- regeneração de ficha ----------
    let regen = |porta: u16, id: &str, corpo: &[u8]| {
        pedido(
            porta,
            "POST",
            &format!("/api/users/{id}/token"),
            &[(&ak, &av), JSON_CT],
            corpo,
        )
    };
    let p = regen(php, "inexistente", br#"{"token":"ficha-nova-1"}"#);
    let r = regen(rs, "inexistente", br#"{"token":"ficha-nova-1"}"#);
    iguais(&p, &r, "regen id inexistente 404");
    assert_eq!(p.status, 404);
    let p = regen(php, &id_maria, br#"{"token":"abc"}"#);
    let r = regen(rs, &id_maria, br#"{"token":"abc"}"#);
    iguais(&p, &r, "regen token curto 400");
    let p = regen(php, &id_maria, br#"{"token":"ficha-da-outra"}"#);
    let r = regen(rs, &id_maria, br#"{"token":"ficha-da-outra"}"#);
    iguais(&p, &r, "regen token em uso 409");
    let p = regen(php, &id_maria, br#"{"token":"ficha-nova-da-maria"}"#);
    assert_eq!(p.status, 200, "regen php: {}", p.texto());
    let me = pedido(
        rs,
        "GET",
        "/api/me",
        &[("Authorization", "Bearer ficha-nova-da-maria")],
        b"",
    );
    assert_eq!(me.status, 200, "maria com ficha nova: {}", me.texto());
    assert!(me.texto().contains("\"username\":\"maria\""));
    // Segmentos estranhos nas rotas de usuária.
    for (caminho, rotulo) in [
        ("/api/users/a.b/token", "segmento com ponto"),
        ("/api/users//token", "segmento vazio"),
    ] {
        let p = pedido(
            php,
            "POST",
            caminho,
            &[(&ak, &av), JSON_CT],
            br#"{"token":"ficha-qualquer"}"#,
        );
        let r = pedido(
            rs,
            "POST",
            caminho,
            &[(&ak, &av), JSON_CT],
            br#"{"token":"ficha-qualquer"}"#,
        );
        iguais(&p, &r, rotulo);
    }
    // DELETE de usuária: a maria sai; a chefa (admin de tabela) fica.
    let p = pedido(
        php,
        "DELETE",
        &format!("/api/users/{id_maria}"),
        mestre,
        b"",
    );
    let r = pedido(rs, "DELETE", &format!("/api/users/{id_maria}"), mestre, b"");
    // O banco é partilhado: quem apaga primeiro vence; o outro vê 404.
    assert!(
        p.status == 200 || p.status == 404,
        "delete maria php: {}",
        p.texto()
    );
    assert!(
        r.status == 200 || r.status == 404,
        "delete maria rs: {}",
        r.texto()
    );
    assert!(pedido(rs, "GET", "/api/users", mestre, b"")
        .texto()
        .contains("chefa"));

    // ---------- PATCH gêmeo ----------
    let maria: &[(&str, &str)] = &[("Authorization", "Bearer ficha-nova-da-maria")];
    let _ = maria;
    let sobe = |nome: &str, conteudo: &[u8]| {
        let up = sobe_upload(php, FICHA, &[("customName", nome)], (nome, conteudo));
        assert_eq!(up.status, 200, "upload {nome}: {}", up.texto());
        nome.trim_end_matches(".txt")
            .trim_end_matches(".md")
            .to_string()
    };
    let patch = |porta: u16, slug: &str, ct: (&str, &str), corpo: &[u8]| {
        pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[(&ak, &av), ct],
            corpo,
        )
    };
    let caso_patch =
        |rotulo: &str, nome: &str, conteudo: &[u8], ct: (&str, &str), corpo: &[u8], solto: bool| {
            let slug = sobe(nome, conteudo);
            let r1 = patch(rs, &slug, ct, corpo);
            assert_eq!(r1.status, 200, "{rotulo} patch rs: {}", r1.texto());
            let p1 = patch(php, &slug, JSON_CT, b"{}");
            assert_eq!(
                normaliza_item(&p1.texto(), solto),
                normaliza_item(&r1.texto(), solto),
                "{rotulo}: rs editou, php leu"
            );
            let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
            assert_eq!(del.status, 200, "{rotulo} delete: {}", del.texto());
            let slug = sobe(nome, conteudo);
            let p2 = patch(php, &slug, ct, corpo);
            assert_eq!(p2.status, 200, "{rotulo} patch php: {}", p2.texto());
            let r2 = patch(rs, &slug, JSON_CT, b"{}");
            assert_eq!(
                normaliza_item(&r2.texto(), solto),
                normaliza_item(&p2.texto(), solto),
                "{rotulo}: php editou, rs leu"
            );
            assert_eq!(
                normaliza_item(&p2.texto(), solto),
                normaliza_item(&r1.texto(), solto),
                "{rotulo}: gêmeos iguais"
            );
            let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
            assert_eq!(del.status, 200, "{rotulo} delete final");
        };
    let form_ct: (&str, &str) = ("Content-Type", "application/x-www-form-urlencoded");
    caso_patch(
        "expires null",
        "c01.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":null}"#,
        false,
    );
    caso_patch(
        "expires vazio",
        "c02.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":""}"#,
        false,
    );
    caso_patch(
        "expires never",
        "c03.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":"never"}"#,
        false,
    );
    caso_patch(
        "expires zero str",
        "c04.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":"0"}"#,
        false,
    );
    caso_patch(
        "expires zero num",
        "c05.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":0}"#,
        false,
    );
    caso_patch(
        "expires data",
        "c06.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":"2030-01-01"}"#,
        false,
    );
    caso_patch(
        "expires num absoluto",
        "c41.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":1893456000}"#,
        false,
    );
    // Numérico pequeno é duração em horas (parse_expiration): os
    // gêmeos têm que concordar no valor a menos de segundos.
    {
        let slug = sobe("c42.txt", b"conteudo\n");
        let r1 = patch(rs, &slug, JSON_CT, br#"{"expires_at":5}"#);
        assert_eq!(r1.status, 200, "expires 5 rs: {}", r1.texto());
        let exp_rs = campo_num(&r1.texto(), "expires_at");
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
        assert_eq!(del.status, 200);
        let slug = sobe("c42.txt", b"conteudo\n");
        let p2 = patch(php, &slug, JSON_CT, br#"{"expires_at":5}"#);
        assert_eq!(p2.status, 200, "expires 5 php: {}", p2.texto());
        let exp_php = campo_num(&p2.texto(), "expires_at");
        assert!(
            exp_rs > 0 && (exp_rs - exp_php).abs() <= 15,
            "expires 5: rs {exp_rs} x php {exp_php}"
        );
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
        assert_eq!(del.status, 200);
    }
    caso_patch(
        "expires banana",
        "c07.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":"banana"}"#,
        false,
    );
    // Relativo em string: os gêmeos concordam no expires_at a
    // menos de segundos (como no caso numérico pequeno).
    {
        let slug = sobe("c08.txt", b"conteudo\n");
        let r1 = patch(rs, &slug, JSON_CT, br#"{"expires_at":"2h"}"#);
        assert_eq!(r1.status, 200, "expires 2h rs: {}", r1.texto());
        let exp_rs = campo_num(&r1.texto(), "expires_at");
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
        assert_eq!(del.status, 200);
        let slug = sobe("c08.txt", b"conteudo\n");
        let p2 = patch(php, &slug, JSON_CT, br#"{"expires_at":"2h"}"#);
        assert_eq!(p2.status, 200, "expires 2h php: {}", p2.texto());
        let exp_php = campo_num(&p2.texto(), "expires_at");
        assert!(
            exp_rs > 0 && (exp_rs - exp_php).abs() <= 15,
            "expires 2h: rs {exp_rs} x php {exp_php}"
        );
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
        assert_eq!(del.status, 200);
    }
    caso_patch(
        "expires alias",
        "c09.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires":"never"}"#,
        false,
    );
    caso_patch(
        "expires 2 hours texto",
        "c43.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"expires_at":"2 hours"}"#,
        false,
    );
    caso_patch(
        "expires form",
        "c10.txt",
        b"conteudo\n",
        form_ct,
        b"expires=never",
        false,
    );
    caso_patch(
        "expires form vazio",
        "c11.txt",
        b"conteudo\n",
        form_ct,
        b"expires_at=",
        false,
    );
    caso_patch(
        "max null",
        "c12.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"max_downloads":null}"#,
        false,
    );
    caso_patch(
        "max zero",
        "c13.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"max_downloads":0}"#,
        false,
    );
    caso_patch(
        "max negativo",
        "c14.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"max_downloads":-3}"#,
        false,
    );
    caso_patch(
        "max sete",
        "c15.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"max_downloads":7}"#,
        false,
    );
    caso_patch(
        "max string",
        "c16.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"max_downloads":"9"}"#,
        false,
    );
    caso_patch(
        "max form zero",
        "c17.txt",
        b"conteudo\n",
        form_ct,
        b"max_downloads=0",
        false,
    );
    caso_patch(
        "oneshot true",
        "c18.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"is_oneshot":true}"#,
        false,
    );
    caso_patch(
        "oneshot yes",
        "c19.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"is_oneshot":"yes"}"#,
        false,
    );
    caso_patch(
        "oneshot um",
        "c20.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"is_oneshot":1}"#,
        false,
    );
    caso_patch(
        "oneshot zero",
        "c21.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"is_oneshot":0}"#,
        false,
    );
    caso_patch(
        "oneshot form on",
        "c22.txt",
        b"conteudo\n",
        form_ct,
        b"is_oneshot=on",
        false,
    );
    caso_patch(
        "oneshot form vazio",
        "c23.txt",
        b"conteudo\n",
        form_ct,
        b"is_oneshot=",
        false,
    );
    caso_patch(
        "nome novo",
        "c24.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"original_name":"novo nome.txt"}"#,
        false,
    );
    caso_patch(
        "nome vazio",
        "c25.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"original_name":""}"#,
        false,
    );
    caso_patch(
        "nome espaços",
        "c26.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"original_name":"   "}"#,
        false,
    );
    caso_patch(
        "hash vazio",
        "c27.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"hash":""}"#,
        false,
    );
    caso_patch(
        "hash posto",
        "c28.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"hash":"abc123"}"#,
        false,
    );
    caso_patch(
        "recalcula",
        "c29.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"recalculate_hash":true}"#,
        false,
    );
    caso_patch(
        "recalcula falso com hash",
        "c30.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"recalculate_hash":false,"hash":"def456"}"#,
        false,
    );
    caso_patch(
        "recalcula zero",
        "c31.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"recalculate_hash":"0","hash":"def456"}"#,
        false,
    );
    caso_patch(
        "conteúdo vazio",
        "c32.txt",
        b"conteudo\n",
        JSON_CT,
        br#"{"content":""}"#,
        false,
    );
    caso_patch("combinado", "c33.txt", b"conteudo\n", JSON_CT, br#"{"max_downloads":3,"expires_at":"never","is_oneshot":true,"original_name":"combo.txt"}"#, false);
    // target_url mora no item de link.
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
    let slug_link = enc
        .texto()
        .trim()
        .rsplit('/')
        .next()
        .expect("slug na resposta do encurtar")
        .to_string();
    let r1 = patch(
        rs,
        &slug_link,
        JSON_CT,
        br#"{"target_url":"https://exemplo.com/outra"}"#,
    );
    assert_eq!(r1.status, 200, "target patch rs: {}", r1.texto());
    assert!(
        r1.texto()
            .contains("\"target_url\":\"https:\\/\\/exemplo.com\\/outra\""),
        "target rs: {}",
        r1.texto()
    );
    let p1 = patch(php, &slug_link, JSON_CT, br#"{"target_url":""}"#);
    assert_eq!(p1.status, 200, "target patch php: {}", p1.texto());
    assert!(
        p1.texto().contains("\"target_url\":null"),
        "target php: {}",
        p1.texto()
    );
    // Tema em doc: upload de .md vira doc; o tema entra no `data`.
    caso_patch(
        "tema acad",
        "c34.md",
        b"# Titulo\n\ntexto\n",
        JSON_CT,
        br#"{"theme":"acad"}"#,
        false,
    );
    caso_patch(
        "tema maiúsculo",
        "c35.md",
        b"# Titulo\n\ntexto\n",
        JSON_CT,
        br#"{"theme":"ACAD"}"#,
        false,
    );
    caso_patch(
        "tema estranho",
        "c36.md",
        b"# Titulo\n\ntexto\n",
        JSON_CT,
        br#"{"theme":"outro"}"#,
        false,
    );
    caso_patch(
        "tipo doc",
        "c37.txt",
        b"texto puro\n",
        JSON_CT,
        br#"{"type":"doc"}"#,
        false,
    );
    caso_patch(
        "tipo banana",
        "c38.txt",
        b"texto puro\n",
        JSON_CT,
        br#"{"type":"banana"}"#,
        false,
    );
    caso_patch(
        "rebake doc",
        "c39.md",
        b"# Titulo\n\ntexto\n",
        JSON_CT,
        br#"{"rebake":true}"#,
        false,
    );
    // PUT também edita (mesmo despacho do PHP).
    let slug = sobe("c40.txt", b"conteudo\n");
    let r = pedido(
        rs,
        "PUT",
        &format!("/api/items/{slug}"),
        &[(&ak, &av), JSON_CT],
        br#"{"max_downloads":4}"#,
    );
    let p = pedido(
        php,
        "PUT",
        &format!("/api/items/{slug}"),
        &[(&ak, &av), JSON_CT],
        br#"{"max_downloads":4}"#,
    );
    assert_eq!(
        normaliza_item(&r.texto(), false),
        normaliza_item(&p.texto(), false),
        "PUT gêmeo"
    );
    let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
    assert_eq!(del.status, 200);

    // ---------- assados de doc conferidos no disco ----------
    // O rebake (conteúdo, tema, troca de tipo) se prova no arquivo
    // assado partilhado, não na resposta do PATCH.
    let dados_dir =
        std::env::temp_dir().join(format!("fuxico-rs-paridade78-e-{}", std::process::id()));
    let assado = |slug: &str| -> String {
        std::fs::read_to_string(dados_dir.join("files").join(format!("{slug}.html")))
            .unwrap_or_default()
    };
    for (editor, rotulo) in [(rs, "rs"), (php, "php")] {
        let up = sobe_upload(
            php,
            FICHA,
            &[("customName", "pagina.md"), ("doc", "1")],
            ("pagina.md", b"# Ola\n\nversao um\n"),
        );
        assert_eq!(up.status, 200, "{rotulo} upload doc: {}", up.texto());
        let slug = "pagina".to_string();
        assert!(
            assado(&slug).contains("versao um"),
            "{rotulo}: assado inicial"
        );
        let p1 = patch(
            editor,
            &slug,
            JSON_CT,
            br##"{"content":"# Ola\n\nversao dois"}"##,
        );
        assert_eq!(p1.status, 200, "{rotulo} conteúdo: {}", p1.texto());
        assert!(
            assado(&slug).contains("versao dois"),
            "{rotulo}: rebake por conteúdo"
        );
        let p2 = patch(editor, &slug, JSON_CT, br#"{"theme":"acad"}"#);
        assert_eq!(p2.status, 200, "{rotulo} tema: {}", p2.texto());
        let cabeca = &assado(&slug)[..400.min(assado(&slug).len())];
        assert!(
            cabeca.contains("data-theme=\"acad\""),
            "{rotulo}: rebake por tema: {cabeca}"
        );
        let leitura = patch(editor, &slug, JSON_CT, b"{}");
        assert_eq!(
            leitura.texto().matches("theme").count(),
            1,
            "{rotulo}: data com um tema só: {}",
            leitura.texto()
        );
        assert!(
            leitura.texto().contains("acad"),
            "{rotulo}: tema acad no data"
        );
        let p3 = patch(editor, &slug, JSON_CT, br#"{"theme":"zine"}"#);
        assert_eq!(p3.status, 200, "{rotulo} tema 2: {}", p3.texto());
        let leitura = patch(editor, &slug, JSON_CT, b"{}");
        assert_eq!(
            leitura.texto().matches("theme").count(),
            1,
            "{rotulo}: data trocada sem duplicar: {}",
            leitura.texto()
        );
        assert!(
            leitura.texto().contains("zine"),
            "{rotulo}: tema zine no data"
        );
        assert!(
            !leitura.texto().contains("acad"),
            "{rotulo}: acad saiu do data"
        );
        let p4 = patch(editor, &slug, JSON_CT, br#"{"type":"file"}"#);
        assert_eq!(p4.status, 200, "{rotulo} tipo file: {}", p4.texto());
        assert!(
            !dados_dir
                .join("files")
                .join(format!("{slug}.html"))
                .exists(),
            "{rotulo}: virar file apaga o assado"
        );
        let p5 = patch(editor, &slug, JSON_CT, br#"{"type":"doc"}"#);
        assert_eq!(p5.status, 200, "{rotulo} tipo doc: {}", p5.texto());
        assert!(
            assado(&slug).contains("versao dois"),
            "{rotulo}: virar doc assa de novo"
        );
        // Tipo e conteúdo no mesmo pedido: o assado sai do conteúdo
        // novo, não do arquivo anterior.
        let p6 = patch(
            editor,
            &slug,
            JSON_CT,
            br##"{"type":"file","content":"# Ola\n\nversao tres"}"##,
        );
        assert_eq!(
            p6.status,
            200,
            "{rotulo} tipo file+conteúdo: {}",
            p6.texto()
        );
        assert!(
            assado(&slug).contains("versao tres"),
            "{rotulo}: doc que virou file assa o novo"
        );
        let p7 = patch(
            editor,
            &slug,
            JSON_CT,
            br##"{"type":"doc","content":"# Ola\n\nversao quatro"}"##,
        );
        assert_eq!(p7.status, 200, "{rotulo} tipo doc+conteúdo: {}", p7.texto());
        assert!(
            assado(&slug).contains("versao quatro"),
            "{rotulo}: file que virou doc assa o novo"
        );
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug}"), mestre, b"");
        assert_eq!(del.status, 200, "{rotulo} delete final");
    }

    // ---------- tema em gist preserva o `data` ----------
    // O `data` do gist guarda os arquivos; trocar o tema só pode
    // acrescentar a chave `theme`, nunca zerar o resto.
    for (criador, editor, rotulo) in [(php, rs, "gist tema rs"), (rs, php, "gist tema php")] {
        let g = pedido(
            criador,
            "POST",
            "/api/gist",
            &[(&ak, &av), JSON_CT],
            br#"{"files":{"a.txt":"conteudo do gist"}}"#,
        );
        assert_eq!(g.status, 200, "{rotulo} cria: {}", g.texto());
        let slug_g = {
            // A resposta do gist vem em JSON identado (`"slug": "x"`).
            let t = g.texto();
            let pos = t.find("\"slug\"").expect("slug no gist");
            let resto = &t[pos + 6..];
            let ini = resto.find('"').expect("abre slug") + 1;
            let fim = resto[ini..].find('"').expect("fecha slug") + ini;
            resto[ini..fim].to_string()
        };
        let e = patch(editor, &slug_g, JSON_CT, br#"{"theme":"acad"}"#);
        assert_eq!(e.status, 200, "{rotulo} patch: {}", e.texto());
        let leitura = patch(editor, &slug_g, JSON_CT, b"{}");
        assert!(
            leitura.texto().contains("a.txt"),
            "{rotulo}: files no data: {}",
            leitura.texto()
        );
        assert!(leitura.texto().contains("acad"), "{rotulo}: tema no data");
        let del = pedido(rs, "DELETE", &format!("/api/items/{slug_g}"), mestre, b"");
        assert_eq!(del.status, 200, "{rotulo} delete");
    }

    // ---------- items/stats com filtros ----------
    let up = sobe_upload(
        php,
        "ficha-da-chefa",
        &[("customName", "da-chefa.txt")],
        ("da-chefa.txt", b"da chefa\n"),
    );
    assert_eq!(up.status, 200, "upload chefa: {}", up.texto());
    let up = sobe_upload(
        php,
        FICHA,
        &[("customName", "do-mestre.txt")],
        ("do-mestre.txt", b"do mestre\n"),
    );
    assert_eq!(up.status, 200, "upload mestre: {}", up.texto());
    let chefa: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-chefa")];
    // Stats da chefa (admin na tabela): globais, como os do mestre.
    let p = pedido(php, "GET", "/api/stats", chefa, b"");
    let r = pedido(rs, "GET", "/api/stats", chefa, b"");
    iguais(&p, &r, "stats chefa admin");
    let pm = pedido(php, "GET", "/api/stats", mestre, b"");
    assert_eq!(p.texto(), pm.texto(), "stats chefa == mestre");
    // items como admin com user_id vazio e preenchido.
    let p = pedido(php, "GET", "/api/items?user_id=", mestre, b"");
    let r = pedido(rs, "GET", "/api/items?user_id=", mestre, b"");
    iguais(&p, &r, "items user_id vazio");
    let p = pedido(
        php,
        "GET",
        &format!("/api/items?user_id={id_chefa}"),
        mestre,
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        &format!("/api/items?user_id={id_chefa}"),
        mestre,
        b"",
    );
    iguais(&p, &r, "items user_id chefa");
    assert!(
        p.texto().contains("\"total\":1"),
        "items chefa: {}",
        p.texto()
    );
    // items da chefa: só os dela.
    let p = pedido(php, "GET", "/api/items", chefa, b"");
    let r = pedido(rs, "GET", "/api/items", chefa, b"");
    iguais(&p, &r, "items chefa");
    // Filtros de data e tipo na listagem.
    for qs in [
        "date_from=2020-01-01&date_to=2030-01-01",
        "from=2020-01-01&to=2030-01-01",
        "date_from=banana",
        "type=file",
        "type=doc",
        "limit=0",
        "limit=999",
        "offset=-1",
    ] {
        let p = pedido(php, "GET", &format!("/api/items?{qs}"), mestre, b"");
        let r = pedido(rs, "GET", &format!("/api/items?{qs}"), mestre, b"");
        iguais(&p, &r, "items qs");
    }

    // ---------- git: POST /api/git cria e o outro lê (#81) ----------
    let r = pedido(
        rs,
        "POST",
        "/api/git",
        &[mestre[0], JSON_CT],
        br#"{"name":"repo-api-rs","token":"tok-api-rs"}"#,
    );
    assert_eq!(r.status, 200, "git rs: {}", r.texto());
    assert_eq!(r.header("x-token"), "tok-api-rs");
    let p = pedido(
        php,
        "GET",
        "/repo-api-rs.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    assert_eq!(p.status, 200, "php anuncia o repo do rs: {}", p.texto());
    let p = pedido(
        php,
        "POST",
        "/api/git",
        &[mestre[0], JSON_CT],
        br#"{"name":"repo-api-php","token":"tok-api-php"}"#,
    );
    assert_eq!(p.status, 200, "git php: {}", p.texto());
    let r = pedido(rs, "GET", "/repo-api-php", &[CURL], b"");
    assert_eq!(r.status, 200, "rs lê o repo do php: {}", r.texto());
    assert!(
        r.texto().contains("Fuxico Git Repository: repo-api-php"),
        "bruto do repo do php: {}",
        r.texto()
    );

    // ---------- exclusão em massa ----------
    // search "0" é termo de busca no PHP (só "" não filtra):
    // nenhum item tem "0" no nome, nada é apagado.
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"search":"0"}"#,
    );
    assert_eq!(p.status, 200, "bulk php: {}", p.texto());
    assert!(
        p.texto().contains("\"count\":0"),
        "bulk 0 php: {}",
        p.texto()
    );
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"search":"0"}"#,
    );
    assert_eq!(r.status, 200, "bulk rs: {}", r.texto());
    assert!(
        r.texto().contains("\"count\":0"),
        "bulk 0 rs: {}",
        r.texto()
    );
    let restantes = pedido(rs, "GET", "/api/items", mestre, b"");
    assert!(
        restantes.texto().contains("\"total\":5"),
        "bulk 0 não apaga: {}",
        restantes.texto()
    );
    // O alias de data entra quando o principal vem vazio.
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"date_from":"","from":"2020-01-01","date_to":"","to":"2030-01-01"}"#,
    );
    assert_eq!(p.status, 200, "bulk alias php: {}", p.texto());
    assert!(
        p.texto().contains("\"count\":5"),
        "bulk alias php: {}",
        p.texto()
    );
    let restantes = pedido(rs, "GET", "/api/items", mestre, b"");
    assert!(
        restantes.texto().contains("\"total\":0"),
        "bulk alias apagou: {}",
        restantes.texto()
    );
    // Alias com faixa futura: o filtro vale e nada é apagado.
    let up = sobe_upload(
        php,
        FICHA,
        &[("customName", "fica-zero.txt")],
        ("fica-zero.txt", b"zero\n"),
    );
    assert_eq!(up.status, 200);
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"date_from":"","from":"2031-01-01","date_to":"","to":"2032-01-01"}"#,
    );
    assert_eq!(p.status, 200, "bulk futuro php: {}", p.texto());
    assert!(
        p.texto().contains("\"count\":0"),
        "bulk futuro php: {}",
        p.texto()
    );
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"date_from":"","from":"2031-01-01","date_to":"","to":"2032-01-01"}"#,
    );
    assert_eq!(r.status, 200, "bulk futuro rs: {}", r.texto());
    assert!(
        r.texto().contains("\"count\":0"),
        "bulk futuro rs: {}",
        r.texto()
    );
    let del = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"search":"zero"}"#,
    );
    assert!(
        del.texto().contains("\"count\":1"),
        "limpa o fica-zero: {}",
        del.texto()
    );
    // Recria dois e apaga um subconjunto pelo search.
    let up = sobe_upload(
        php,
        FICHA,
        &[("customName", "fica-um.txt")],
        ("fica-um.txt", b"um\n"),
    );
    assert_eq!(up.status, 200);
    let up = sobe_upload(
        php,
        FICHA,
        &[("customName", "fica-dois.txt")],
        ("fica-dois.txt", b"dois\n"),
    );
    assert_eq!(up.status, 200);
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        &[(&ak, &av), JSON_CT],
        br#"{"search":"dois"}"#,
    );
    assert_eq!(r.status, 200, "bulk rs: {}", r.texto());
    assert!(
        r.texto().contains("\"count\":1"),
        "bulk rs count: {}",
        r.texto()
    );
    let restantes = pedido(php, "GET", "/api/items", mestre, b"");
    assert!(
        restantes.texto().contains("\"total\":1"),
        "bulk seletivo: {}",
        restantes.texto()
    );
    // Membro não apaga em massa.
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        chefa,
        br#"{"search":"um"}"#,
    );
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        chefa,
        br#"{"search":"um"}"#,
    );
    // A chefa é admin: quem não pode é uma member — a outra.
    let _ = (p, r);
    let outra: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-outra")];
    let p = pedido(
        php,
        "POST",
        "/api/items/bulk-delete",
        outra,
        br#"{"search":"um"}"#,
    );
    let r = pedido(
        rs,
        "POST",
        "/api/items/bulk-delete",
        outra,
        br#"{"search":"um"}"#,
    );
    iguais(&p, &r, "bulk member 403");
    assert_eq!(p.status, 403);
}

/// Multipart de um arquivo só, para os casos da ph7.
fn multipart_ph7(campos: &[(&str, &str)], bytes: &[u8]) -> (String, Vec<u8>) {
    let b = "----fuxicoparidadeph7";
    let mut out = Vec::new();
    for (nome, valor) in campos {
        out.extend_from_slice(
            format!("--{b}\r\nContent-Disposition: form-data; name=\"{nome}\"\r\n\r\n{valor}\r\n")
                .as_bytes(),
        );
    }
    out.extend_from_slice(
        format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"arq.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
    );
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={b}"), out)
}

/// Casos dirigidos da rodada final da ph7 do #79 (lib.rs): a página
/// de planilha compartilhada do Mocambo (válida, teto de tamanho,
/// 404/410 da origem), o botão zine de share `.markdown`, a queima
/// de URL e de gist por `max_downloads`, o DELETE com token errado
/// e o gist anônimo em modo público.
#[test]
fn paridade_share_pagina_e_casos_ph7() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let stub = sobe_stub_mocambo();
    let base_stub = format!("http://127.0.0.1:{stub}");
    let planilha_bin = std::env::var("JOAJU_PLANILHAS_BIN").unwrap_or_else(|_| {
        PathBuf::from(std::env::var("HOME").unwrap_or_default())
            .join("workspace/e2e-real-tools/joaju-planilhas")
            .to_str()
            .unwrap()
            .to_string()
    });
    let par = sobe_par(
        "ph7",
        &[
            ("FUXICO_MOCAMBO_SECRET", SEGREDO_MOCAMBO),
            ("FUXICO_MOCAMBO_STREAM_BASE_URL", &base_stub),
            ("FUXICO_PLANILHA_BIN", &planilha_bin),
        ],
    );
    let (php, rs) = (par.php, par.rs);
    let auth = ("Authorization", "Bearer ficha-paridade78");
    let val: &[(&str, &str)] = &[("X-Mocambo-Validation-Token", SEGREDO_MOCAMBO), JSON_CT];
    let nav: &[(&str, &str)] = &[
        ("User-Agent", "Mozilla/5.0 (X11; Linux x86_64)"),
        ("Accept", "text/html,application/xhtml+xml"),
    ];
    let share_xlsx = |porta: u16, token: &str, slug: &str, size: usize| -> Resp {
        let corpo = format!(
            "{{\"mocambo_token\":\"{token}\",\"mocambo_stream_url\":\"{base_stub}/api/internal/stream/{token}\",\"file_name\":\"planilha.xlsx\",\"file_size\":{size},\"slug\":\"{slug}\"}}"
        );
        pedido(porta, "POST", "/api/mocambo/share", val, corpo.as_bytes())
    };

    // Página de planilha válida: o fragmento renderiza nos dois.
    let tam = xlsx_do_stub().len();
    for (cria, ve, slug) in [(php, rs, "pgphp"), (rs, php, "pgrs")] {
        let c = share_xlsx(cria, TOK_XLSX, slug, tam);
        assert_eq!(c.status, 201, "share xlsx {slug}: {}", c.texto());
        for porta in [cria, ve] {
            let pagina = pedido(porta, "GET", &format!("/{slug}"), nav, b"");
            assert_eq!(pagina.status, 200, "página {slug}");
            assert!(
                pagina.texto().contains("CELULA-MARCA-STUB"),
                "página {slug} traz o fragmento: {}",
                pagina.texto()
            );
        }
    }

    // `file_size` declarado exatamente no teto: a página renderiza
    // (a guarda é `>`, não `>=`).
    let c = share_xlsx(rs, TOK_XLSX, "pgteto", 25 * 1024 * 1024);
    assert_eq!(c.status, 201, "share teto: {}", c.texto());
    let pagina = pedido(rs, "GET", "/pgteto", nav, b"");
    assert!(
        pagina.texto().contains("CELULA-MARCA-STUB"),
        "teto exato renderiza"
    );

    // Corpo da origem exatamente no teto: idem.
    let c = share_xlsx(rs, TOK_XLSXMAX, "pgcorpmax", 25 * 1024 * 1024);
    assert_eq!(c.status, 201, "share corpo teto: {}", c.texto());
    let pagina = pedido(rs, "GET", "/pgcorpmax", nav, b"");
    assert!(
        pagina.texto().contains("CELULA-MARCA-STUB"),
        "corpo no teto exato renderiza: status {} corpo {:.200}",
        pagina.status,
        pagina.texto()
    );

    // Origem 404 e origem 410: a página responde 410 e o item some.
    for (token, slug) in [(TOK_XLSX410, "pg410"), ("moca_tok_xlsx404", "pg404")] {
        let c = share_xlsx(rs, token, slug, tam);
        assert_eq!(c.status, 201, "share {slug}: {}", c.texto());
        let pagina = pedido(rs, "GET", &format!("/{slug}"), nav, b"");
        assert_eq!(pagina.status, 410, "página {slug}: {}", pagina.texto());
    }

    // Botão zine de share `.markdown` (extensão manda, mime é texto).
    let corpo = format!(
        "{{\"mocambo_token\":\"{TOK_BOM}\",\"mocambo_stream_url\":\"{base_stub}/api/internal/stream/{TOK_BOM}\",\"file_name\":\"notas.markdown\",\"file_size\":19,\"slug\":\"zinemd\"}}"
    );
    let c = pedido(rs, "POST", "/api/mocambo/share", val, corpo.as_bytes());
    assert_eq!(c.status, 201, "share markdown: {}", c.texto());
    let pagina = pedido(rs, "GET", "/zinemd", nav, b"");
    assert_eq!(pagina.status, 200);
    assert!(
        pagina.texto().contains("Ler como Zine"),
        "botão zine do share markdown: {}",
        pagina.texto()
    );

    // DELETE por outra usuária autenticada: o item tem dona, mas
    // quem pede não é ela — 401 nos dois e o item fica (a guarda de
    // dona compara os DOIS ids, não basta o item ter dona).
    for (nome, ficha) in [("maria7", "ficha-da-maria7"), ("outra7", "ficha-da-outra7")] {
        let corpo = format!("{{\"username\":\"{nome}\",\"token\":\"{ficha}\"}}");
        let r = pedido(
            php,
            "POST",
            "/api/users",
            &[auth, JSON_CT],
            corpo.as_bytes(),
        );
        assert_eq!(r.status, 201, "cria {nome}: {}", r.texto());
    }
    let maria: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-maria7")];
    let outra: &[(&str, &str)] = &[("Authorization", "Bearer ficha-da-outra7")];
    for porta in [php, rs] {
        let (ct, corpo) = multipart_ph7(&[("customName", "da-maria.txt")], b"arquivo da maria");
        let up = pedido(
            porta,
            "POST",
            "/",
            &[maria[0], ("Content-Type", ct.as_str())],
            &corpo,
        );
        assert_eq!(up.status, 200, "upload da maria: {}", up.texto());
        let d = pedido(porta, "DELETE", "/da-maria", outra, b"");
        assert_eq!(d.status, 401, "DELETE por outra: {}", d.texto());
        let g = pedido(porta, "GET", "/da-maria", &[CURL], b"");
        assert_eq!(g.status, 200, "item da maria fica");
        // Limpa para o outro servidor não colidir no slug.
        let d = pedido(porta, "DELETE", "/da-maria", maria, b"");
        assert_eq!(d.status, 200, "dona apaga: {}", d.texto());
    }

    // DELETE com token errado: 401 nos dois e o item fica.
    let form_ct: &[(&str, &str)] = &[
        ("Authorization", "Bearer ficha-paridade78"),
        ("Content-Type", "application/x-www-form-urlencoded"),
    ];
    let encurta = |porta: u16| -> String {
        let r = pedido(
            porta,
            "POST",
            "/",
            form_ct,
            b"shorten=https%3A%2F%2Fexemplo.com%2Fpagina",
        );
        assert_eq!(r.status, 200, "encurta: {}", r.texto());
        let url = r.texto().trim().to_string();
        url.rsplit('/').next().unwrap_or("").to_string()
    };
    for porta in [php, rs] {
        let slug = encurta(porta);
        let d = pedido(
            porta,
            "DELETE",
            &format!("/{slug}"),
            &[("Authorization", "Bearer token-errado")],
            b"",
        );
        assert_eq!(d.status, 401, "DELETE token errado: {}", d.texto());
        let g = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(g.status, 302, "item fica após DELETE errado");
    }

    // Queima de URL com max_downloads=1: o primeiro GET redireciona
    // e queima; o segundo é 404.
    for porta in [php, rs] {
        let slug = encurta(porta);
        let p = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[auth, JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(p.status, 200, "patch url: {}", p.texto());
        let g1 = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(g1.status, 302, "primeiro GET da URL");
        let g2 = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(g2.status, 404, "URL queimada: {}", g2.texto());
    }

    // Queima de doc com max_downloads=1: a queima apaga antes de
    // servir, então o primeiro GET já responde o 404 do stream
    // (quirk do PHP); sem queima, a página serviria 200. Só no RS:
    // o PHP deste par roda sem `display_errors=0` e o warning do
    // arquivo apagado vaza pro corpo — artefato do servidor de
    // desenvolvimento, já provado na suíte do gist/doc.
    {
        let porta = rs;
        let (ct, corpo) = multipart_ph7(
            &[("customName", "queimadoc.md"), ("doc", "1")],
            b"# Doc queima\n\nconteudo",
        );
        let up = pedido(
            porta,
            "POST",
            "/",
            &[auth, ("Content-Type", ct.as_str())],
            &corpo,
        );
        assert_eq!(up.status, 200, "upload doc queima: {}", up.texto());
        let p = pedido(
            porta,
            "PATCH",
            "/api/items/queimadoc",
            &[auth, JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(p.status, 200, "patch doc: {}", p.texto());
        let g1 = pedido(porta, "GET", "/queimadoc", nav, b"");
        assert_eq!(g1.status, 404, "doc queimado no 1o GET: {}", g1.texto());
    }

    // Queima de gist com max_downloads=1: o primeiro bruto já sai
    // vazio (a queima apaga antes de servir) e o item some.
    for porta in [php, rs] {
        let c = pedido(
            porta,
            "POST",
            "/api/gist",
            &[auth, JSON_CT],
            br#"{"files":{"a.txt":"conteudo-gist-queima"}}"#,
        );
        assert_eq!(c.status, 200, "cria gist: {}", c.texto());
        let texto = c.texto();
        let slug = texto
            .split("\"slug\":")
            .nth(1)
            .and_then(|s| s.split('"').nth(1))
            .unwrap_or("")
            .to_string();
        assert!(!slug.is_empty(), "slug do gist: {texto}");
        let p = pedido(
            porta,
            "PATCH",
            &format!("/api/items/{slug}"),
            &[auth, JSON_CT],
            br#"{"max_downloads":1}"#,
        );
        assert_eq!(p.status, 200, "patch gist: {}", p.texto());
        let g1 = pedido(porta, "GET", &format!("/{slug}?raw=1"), &[CURL], b"");
        assert_eq!(g1.status, 200, "bruto do gist");
        assert!(
            !g1.texto().contains("conteudo-gist-queima"),
            "gist queimado serve vazio: {}",
            g1.texto()
        );
        let g2 = pedido(porta, "GET", &format!("/{slug}"), &[CURL], b"");
        assert_eq!(g2.status, 404, "gist queimado some: {}", g2.texto());
    }
}

/// Gist anônimo em modo público: o portão do handler deixa criar
/// sem ficha (o 401 dele é só pro modo privado sem autenticação,
/// que o despacho já barra antes).
#[test]
fn paridade_gist_publico_anonimo_ph7() {
    if !php_disponivel() {
        eprintln!("php ausente no PATH: teste de paridade ignorado");
        return;
    }
    let par = sobe_par("pub7", &[("FUXICO_PUBLIC_MODE", "1")]);
    for porta in [par.php, par.rs] {
        let c = pedido(
            porta,
            "POST",
            "/api/gist",
            &[JSON_CT],
            br#"{"files":{"a.txt":"gist publico"}}"#,
        );
        assert_eq!(c.status, 200, "gist público anônimo: {}", c.texto());
    }
}
