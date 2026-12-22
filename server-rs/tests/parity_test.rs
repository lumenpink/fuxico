//! Testes de paridade da fatia 1 (#76): o server-rs responde às rotas
//! cobertas **byte a byte** como o PHP real (`server-php/`).
//!
//! Sobe os dois servidores em portas efêmeras (PHP com `FUXICO_DATA_DIR`
//! temporário, banco vazio) e compara status e corpo de cada pedido.
//! Content-Type é comparado sem caixa nem espaços: o `php -S` escreve
//! `text/plain;charset=UTF-8` e o Axum `text/plain; charset=UTF-8` para o
//! mesmo tipo. Sem `php` no PATH, o teste se ignora sozinho.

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

struct Resp {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

fn pedido(porta: u16, req: &str) -> Resp {
    let mut s = TcpStream::connect(("127.0.0.1", porta)).expect("conecta");
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let texto = String::from_utf8_lossy(&raw);
    let mut partes = texto.splitn(2, "\r\n\r\n");
    let cab = partes.next().unwrap_or("");
    let corpo_inicio = cab.len() + 4;
    let status: u16 = cab
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let mut ct = String::new();
    for linha in cab.lines() {
        let l = linha.to_lowercase();
        if let Some(v) = l.strip_prefix("content-type:") {
            ct = v.replace(' ', "");
        }
        if let Some(v) = l.strip_prefix("transfer-encoding:") {
            assert!(!v.contains("chunked"), "resposta chunked não tratada: {v}");
        }
    }
    Resp {
        status,
        content_type: ct,
        body: raw[corpo_inicio.min(raw.len())..].to_vec(),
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

#[test]
fn paridade_fatia_1_com_o_php_real() {
    // Sem PHP, ignora (mesmo espírito da rodada real do mocambo#86).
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
    assert!(
        server_php.join("index.php").exists(),
        "server-php/index.php não encontrado"
    );

    let dados = std::env::temp_dir().join(format!("fuxico-rs-paridade-{}", std::process::id()));
    std::fs::create_dir_all(&dados).unwrap();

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
            .env("FUXICO_DATA_DIR", &dados)
            .env("FUXICO_AUTH_TOKENS", "ficha-paridade")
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
            .env("FUXICO_DATA_DIR", &dados)
            .env("FUXICO_AUTH_TOKENS", "ficha-paridade")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sobe o server-rs"),
    );
    espera_pronto(porta_rs, "server-rs");

    // (nome, pedido cru) — o Host é fixo nos dois para a URL base conferir.
    let casos: Vec<(&str, String)> = vec![
        ("raiz texto (en)", "GET / HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/plain\r\nConnection: close\r\n\r\n".into()),
        ("raiz texto (pt)", "GET / HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/plain\r\nAccept-Language: pt-BR\r\nConnection: close\r\n\r\n".into()),
        ("raiz texto (?lang=pt)", "GET /?lang=pt HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/plain\r\nConnection: close\r\n\r\n".into()),
        ("raiz html (en)", "GET / HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/html\r\nConnection: close\r\n\r\n".into()),
        ("raiz html (pt)", "GET / HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/html\r\nAccept-Language: pt-BR,pt;q=0.9\r\nConnection: close\r\n\r\n".into()),
        ("list sem ficha", "GET /list HTTP/1.1\r\nHost: paridade.local\r\nConnection: close\r\n\r\n".into()),
        // #84 (fail-closed): com FUXICO_AUTH_TOKENS configurado nos dois
        // servidores, ficha errada recebe o mesmo 401 do PHP e do RS...
        ("list com ficha errada", "GET /list HTTP/1.1\r\nHost: paridade.local\r\nAuthorization: Bearer qualquer-ficha\r\nConnection: close\r\n\r\n".into()),
        // ...e a ficha configurada e aceita nos dois, com a lista vazia [].
        ("list com ficha configurada", "GET /list HTTP/1.1\r\nHost: paridade.local\r\nAuthorization: Bearer ficha-paridade\r\nConnection: close\r\n\r\n".into()),
        ("item 404 texto", "GET /slug-que-nao-existe HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/plain\r\nConnection: close\r\n\r\n".into()),
        ("item 404 html (en)", "GET /slug-que-nao-existe HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/html\r\nConnection: close\r\n\r\n".into()),
        ("item 404 html (pt)", "GET /slug-que-nao-existe HTTP/1.1\r\nHost: paridade.local\r\nAccept: text/html\r\nAccept-Language: pt-BR\r\nConnection: close\r\n\r\n".into()),
        ("og 404", "GET /og/slug-que-nao-existe HTTP/1.1\r\nHost: paridade.local\r\nConnection: close\r\n\r\n".into()),
        ("raiz PUT 405", "PUT / HTTP/1.1\r\nHost: paridade.local\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()),
    ];

    for (nome, req) in &casos {
        let a = pedido(porta_php, req);
        let b = pedido(porta_rs, req);
        assert_eq!(
            a.status, b.status,
            "{nome}: status difere (PHP {} x RS {})",
            a.status, b.status
        );
        assert_eq!(
            a.content_type, b.content_type,
            "{nome}: content-type difere (PHP {} x RS {})",
            a.content_type, b.content_type
        );
        assert!(
            a.body == b.body,
            "{nome}: corpo difere (PHP {} bytes x RS {} bytes)\nPHP: {}\nRS: {}",
            a.body.len(),
            b.body.len(),
            String::from_utf8_lossy(&a.body[..a.body.len().min(300)]),
            String::from_utf8_lossy(&b.body[..b.body.len().min(300)])
        );
    }

    let _ = std::fs::remove_dir_all(&dados);
}
