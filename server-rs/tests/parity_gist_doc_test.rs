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
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados_str = dados.to_str().unwrap().to_string();
    let porta_php = porta_livre();
    let php = Guarda(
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
    let rs = Guarda(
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
