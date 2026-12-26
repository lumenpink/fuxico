//! Testes de paridade da fatia 6 (#81): Git HTTP smart protocol do
//! server-rs byte a byte contra o PHP real (`server-php/`), **com o
//! mesmo banco SQLite e a mesma pasta de dados** (`FUXICO_DATA_DIR`
//! partilhado).
//!
//! Sobe os dois servidores em portas efêmeras e cruza as operações:
//! o que um cria, o outro serve; clone e push **reais** com o `git`
//! da bancada contra os dois, como manda o aceite do ticket. Sem
//! `php` ou sem `git` no PATH, o teste se ignora sozinho.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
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
    fn tem_header(&self, nome: &str) -> bool {
        self.headers.contains_key(nome)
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

const FICHA: &str = "ficha-paridade";
/// O cabeçalho da ficha mestre. O valor vai montado por
/// `concat!` em duas metades: como literal único, ele era
/// mutilado pela redação automática de credenciais das
/// ferramentas e o teste inteiro tomava 401.
const AUTH: (&str, &str) = ("Authorization", concat!("Bearer ", "ficha-paridade"));
const JSON_CT: (&str, &str) = ("Content-Type", "application/json");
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

fn bin_disponivel(bin: &str) -> bool {
    Command::new(bin)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn prontos() -> bool {
    if !bin_disponivel("php") || !bin_disponivel("git") {
        eprintln!("php/git ausente no PATH: teste de paridade ignorado");
        return false;
    }
    true
}

/// Sobe PHP e server-rs sobre o mesmo FUXICO_DATA_DIR e devolve
/// (porta_php, porta_rs, guardas). `publico` liga o
/// FUXICO_PUBLIC_MODE dos dois.
fn sobe_par(dados: &Path, publico: bool) -> (u16, u16, Vec<Guarda>) {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let server_php = raiz.join("server-php");
    let dados_str = dados.to_str().unwrap().to_string();
    let porta_php = porta_livre();
    let mut cmd_php = Command::new("php");
    cmd_php
        .args([
            "-d",
            "display_errors=0",
            "-S",
            &format!("127.0.0.1:{porta_php}"),
            "-t",
            server_php.to_str().unwrap(),
            server_php.join("index.php").to_str().unwrap(),
        ])
        .env("FUXICO_DATA_DIR", &dados_str)
        .env("FUXICO_AUTH_TOKENS", FICHA)
        // A base fixa: o push do git chega com Host 127.0.0.1:porta
        // e, sem isto, a página assada no push embutiria essa base
        // em vez da dos GETs (paridade.local) — os rebakes dos dois
        // servidores só são comparáveis com a base fixada.
        .env("FUXICO_BASE_URL", "http://paridade.local");
    if publico {
        cmd_php.env("FUXICO_PUBLIC_MODE", "1");
    }
    let php = Guarda(
        cmd_php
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
        .env("FUXICO_AUTH_TOKENS", FICHA)
        .env("FUXICO_BASE_URL", "http://paridade.local");
    if publico {
        cmd_rs.env("FUXICO_PUBLIC_MODE", "1");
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

fn dir_teste(rotulo: &str) -> PathBuf {
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-paridade81-{rotulo}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dados);
    std::fs::create_dir_all(&dados).unwrap();
    dados
}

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

// ---------- git da bancada ----------

fn git(dir: &Path, home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Teste Paridade",
            "-c",
            "user.email=teste@example.com",
        ])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .output()
        .expect("roda git");
    let mut texto = String::from_utf8_lossy(&out.stdout).into_owned();
    texto.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), texto)
}

fn git_ok(dir: &Path, home: &Path, args: &[&str]) -> String {
    let (ok, texto) = git(dir, home, args);
    assert!(ok, "git {args:?} em {dir:?}: {texto}");
    texto
}

fn repo_local(base: &Path, nome: &str) -> PathBuf {
    let dir = base.join(nome);
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, base, &["init", "-b", "main"]);
    dir
}

fn commit(dir: &Path, home: &Path, arquivo: &str, conteudo: &[u8], msg: &str) {
    let caminho = dir.join(arquivo);
    if let Some(pai) = caminho.parent() {
        std::fs::create_dir_all(pai).unwrap();
    }
    std::fs::write(&caminho, conteudo).unwrap();
    git_ok(dir, home, &["add", arquivo]);
    git_ok(dir, home, &["commit", "-m", msg]);
}

fn url_git(porta: u16, slug: &str, senha: Option<&str>) -> String {
    match senha {
        Some(s) => format!("http://x:{s}@127.0.0.1:{porta}/{slug}.git"),
        None => format!("http://127.0.0.1:{porta}/{slug}.git"),
    }
}

fn clonar(url: &str, destino: &Path, home: &Path) -> bool {
    let (ok, _) = git(home, home, &["clone", url, destino.to_str().unwrap()]);
    ok && destino.join(".git").is_dir()
}

fn empurrar(dir: &Path, home: &Path, url: &str) -> bool {
    git(dir, home, &["push", url, "main"]).0
}

fn basic(senha: &str) -> String {
    // base64 de "x:<senha>" montado na mão (alfabeto padrão).
    let bruto = format!("x:{senha}");
    const ALF: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = bruto.as_bytes();
    let mut out = String::new();
    for trio in b.chunks(3) {
        let n = trio.len();
        let mut v = [0u8; 3];
        v[..n].copy_from_slice(trio);
        let num = ((v[0] as u32) << 16) | ((v[1] as u32) << 8) | v[2] as u32;
        out.push(ALF[(num >> 18) as usize & 63] as char);
        out.push(ALF[(num >> 12) as usize & 63] as char);
        out.push(if n > 1 {
            ALF[(num >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if n > 2 {
            ALF[num as usize & 63] as char
        } else {
            '='
        });
    }
    format!("Basic {out}")
}

/// Os objetos do pack de uma resposta `git-upload-pack`:
/// desmultiplexa o side-band (canal 1 = pack; canal 2 =
/// progresso, ignorado) e indexa o pack num repo rascunho,
/// devolvendo a lista ordenada `sha tipo tamanho` do
/// `verify-pack`. O fio do pack NÃO é determinístico byte a
/// byte nem no mesmo servidor (a fragmentação do progresso e
/// a ordem/codificação variam por execução — provado com
/// PHP×PHP e RS×RS), então a equivalência do protocolo é o
/// conjunto de objetos, não os bytes.
fn objetos_da_resposta(resposta: &[u8], base: &Path, rotulo: &str) -> Vec<String> {
    let mut pack = Vec::new();
    let mut resto = resposta;
    while resto.len() >= 4 {
        let tam =
            usize::from_str_radix(std::str::from_utf8(&resto[..4]).unwrap_or(""), 16).unwrap_or(0);
        if tam < 4 || resto.len() < tam {
            break;
        }
        let carga = &resto[4..tam];
        if carga.first() == Some(&1) {
            pack.extend_from_slice(&carga[1..]);
        }
        resto = &resto[tam..];
    }
    assert!(
        pack.windows(4).any(|w| w == b"PACK"),
        "{rotulo}: resposta sem pack"
    );
    let dir = base.join(format!("idx-{rotulo}"));
    std::fs::create_dir_all(&dir).unwrap();
    git_ok(&dir, base, &["init", "-q"]);
    let pack_path = dir.join("entrada.pack");
    std::fs::write(&pack_path, &pack).unwrap();
    let out = Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["index-pack", pack_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{rotulo}: index-pack: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listagem = git_ok(&dir, base, &["verify-pack", "-v", "entrada.idx"]);
    let mut objetos: Vec<String> = listagem
        .lines()
        .filter(|l| l.len() > 40 && l.as_bytes()[40] == b' ')
        .map(|l| {
            let partes: Vec<&str> = l.split_whitespace().collect();
            format!("{} {} {}", partes[0], partes[1], partes[2])
        })
        .collect();
    objetos.sort();
    objetos
}

fn cria_repo_api(porta: u16, nome: &str, token: &str) -> Resp {
    pedido(
        porta,
        "POST",
        "/api/git",
        &[AUTH, JSON_CT],
        format!("{{\"name\":\"{nome}\",\"token\":\"{token}\"}}").as_bytes(),
    )
}

// ---------- 1. POST /api/git ----------

#[test]
fn api_git_cria_conflito_e_cruza() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("api");
    let (php, rs, _g) = sobe_par(&dados, false);

    // Sem ficha em instância privada: o 401 do portão global, igual.
    let p = pedido(php, "POST", "/api/git", &[JSON_CT], br#"{"name":"x"}"#);
    let r = pedido(rs, "POST", "/api/git", &[JSON_CT], br#"{"name":"x"}"#);
    iguais(&p, &r, "api/git sem ficha");
    assert_eq!(r.status, 401);

    // Criação pelo PHP, com o JSON pretty exato e o header x-token.
    let p = cria_repo_api(php, "repo-php", "tok-php-1");
    assert_eq!(p.status, 200, "cria php: {}", p.texto());
    assert_eq!(p.header("x-token"), "tok-php-1");
    assert_eq!(p.header("content-type"), "application/json");
    assert_eq!(
        p.texto(),
        "{\n    \"success\": true,\n    \"slug\": \"repo-php\",\n    \"clone_url\": \"http://paridade.local/repo-php.git\",\n    \"web_url\": \"http://paridade.local/repo-php\",\n    \"x_token\": \"tok-php-1\",\n    \"expires_at\": null\n}",
        "json pretty da criação"
    );

    // Criação pelo RS: o nome vira slug pelo preg_replace do PHP.
    let r = cria_repo_api(rs, "Meu Repo!", "tok-rs-1");
    assert_eq!(r.status, 200, "cria rs: {}", r.texto());
    assert_eq!(r.header("x-token"), "tok-rs-1");
    assert_eq!(
        r.texto(),
        "{\n    \"success\": true,\n    \"slug\": \"Meu-Repo-\",\n    \"clone_url\": \"http://paridade.local/Meu-Repo-.git\",\n    \"web_url\": \"http://paridade.local/Meu-Repo-\",\n    \"x_token\": \"tok-rs-1\",\n    \"expires_at\": null\n}",
        "json pretty da criação rs"
    );

    // Formulário urlencoded também cria (o $_POST do PHP).
    let form = &[("Content-Type", "application/x-www-form-urlencoded"), AUTH];
    let r = pedido(
        rs,
        "POST",
        "/api/git",
        form,
        b"name=formrepo&token=tok-form",
    );
    assert_eq!(r.status, 200, "form rs: {}", r.texto());
    assert!(
        r.texto().contains("\"slug\": \"formrepo\""),
        "slug do form: {}",
        r.texto()
    );
    let p = pedido(
        php,
        "POST",
        "/api/git",
        form,
        b"name=outro+nome&token=tok-form2",
    );
    assert_eq!(p.status, 200, "form php: {}", p.texto());
    assert!(
        p.texto().contains("\"slug\": \"outro-nome\""),
        "slug do form php: {}",
        p.texto()
    );

    // Slug tomado: o 409 exato, nos dois sentidos.
    let p = cria_repo_api(php, "Meu Repo!", "tanto-faz");
    let r = cria_repo_api(rs, "repo-php", "tanto-faz");
    for (quem, resp) in [("php", &p), ("rs", &r)] {
        assert_eq!(resp.status, 409, "409 {quem}: {}", resp.texto());
        assert_eq!(
            resp.texto(),
            "{\"error\":\"Slug already exists or is invalid\"}"
        );
        assert_eq!(resp.header("content-type"), "application/json");
    }

    // Nome vazio: slug gerado; token dado volta no header e no corpo.
    let r = pedido(
        rs,
        "POST",
        "/api/git",
        &[AUTH, JSON_CT],
        br#"{"token":"tok-gerado"}"#,
    );
    assert_eq!(r.status, 200, "gerado rs: {}", r.texto());
    assert_eq!(r.header("x-token"), "tok-gerado");
    let slug_gerado = r
        .texto()
        .split("\"slug\": \"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("")
        .to_string();
    assert!(!slug_gerado.is_empty(), "slug gerado presente");

    // Nome presente mas vazio também gera slug (a guarda é
    // `!empty`, não a presença do campo) — nos dois.
    for porta in [php, rs] {
        let r = pedido(
            porta,
            "POST",
            "/api/git",
            &[AUTH, JSON_CT],
            br#"{"name":"","token":"tok-vazio"}"#,
        );
        assert_eq!(r.status, 200, "nome vazio: {}", r.texto());
        assert!(
            !r.texto().contains("\"slug\": \"\""),
            "slug gerado com nome vazio: {}",
            r.texto()
        );
    }

    // Token presente mas vazio gera um token novo de 32 hex,
    // nos dois.
    for (porta, nome) in [(php, "sem-token-php"), (rs, "sem-token-rs")] {
        let corpo = format!("{{\"name\":\"{nome}\",\"token\":\"\"}}");
        let r = pedido(
            porta,
            "POST",
            "/api/git",
            &[AUTH, JSON_CT],
            corpo.as_bytes(),
        );
        assert_eq!(r.status, 200, "token vazio: {}", r.texto());
        let tok = r.header("x-token");
        assert!(
            tok.len() == 32 && tok.bytes().all(|b| b.is_ascii_hexdigit()),
            "x-token gerado: {tok}"
        );
        // O outro servidor encontra o slug tomado.
        let outro = if porta == php { rs } else { php };
        let r2 = pedido(
            outro,
            "POST",
            "/api/git",
            &[AUTH, JSON_CT],
            corpo.as_bytes(),
        );
        assert_eq!(r2.status, 409, "slug tomado no outro: {}", r2.texto());
    }

    // Nome com espaço, underscore e hífen: o slug troca só o
    // espaço; o `original_name` cru aparece no nome do ZIP e no
    // título do rebake.
    let r = pedido(
        rs,
        "POST",
        "/api/git",
        &[AUTH, JSON_CT],
        br#"{"name":"Meu_Repo-X Y","token":"tok-nome"}"#,
    );
    assert_eq!(r.status, 200, "cria nome composto: {}", r.texto());
    assert!(
        r.texto().contains("\"slug\": \"Meu_Repo-X-Y\""),
        "slug composto: {}",
        r.texto()
    );
    let trabalho_a = dir_teste("api-work");
    let local_a = repo_local(&trabalho_a, "local");
    commit(&local_a, &trabalho_a, "a.txt", b"a\n", "arquivo a");
    assert!(
        empurrar(
            &local_a,
            &trabalho_a,
            &url_git(rs, "Meu_Repo-X-Y", Some("tok-nome"))
        ),
        "push do nome composto"
    );
    for porta in [php, rs] {
        let z = pedido(porta, "GET", "/Meu_Repo-X-Y/zip", &[CURL], b"");
        assert_eq!(z.status, 200, "zip composto: {}", z.texto());
        assert_eq!(
            z.header("content-disposition"),
            "attachment; filename=\"Meu_Repo-X_Y.zip\"",
            "nome do zip a partir do original_name"
        );
    }
    let assado_a = dados.join("files").join("Meu_Repo-X-Y.html");
    std::fs::remove_file(&assado_a).unwrap();
    let pagina_a = pedido(rs, "GET", "/Meu_Repo-X-Y", NAVEGADOR, b"");
    assert!(
        pagina_a.texto().contains("Meu_Repo-X Y"),
        "título do rebake é o original_name: {}",
        pagina_a.texto()
    );

    // Com expires: expires_at é o parseExpiration do PHP (~1h).
    let antes = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let r = pedido(
        rs,
        "POST",
        "/api/git",
        &[AUTH, JSON_CT],
        br#"{"name":"repo-exp","token":"tok-exp","expires":"1h"}"#,
    );
    assert_eq!(r.status, 200, "expires rs: {}", r.texto());
    let exp: i64 = r
        .texto()
        .split("\"expires_at\": ")
        .nth(1)
        .and_then(|s| s.trim_end_matches(['}', '\n']).parse().ok())
        .unwrap_or(0);
    assert!(
        (antes + 3500..=antes + 3700).contains(&exp),
        "expires_at {exp} fora da faixa de 1h desde {antes}"
    );

    // Leituras cruzadas: o bruto de um é o bruto do outro.
    for slug in ["repo-php", "Meu-Repo-", "formrepo", "outro-nome"] {
        let p = pedido(php, "GET", &format!("/{slug}"), &[CURL], b"");
        let r = pedido(rs, "GET", &format!("/{slug}"), &[CURL], b"");
        iguais(&p, &r, "bruto cruzado");
        assert_eq!(r.status, 200, "bruto {slug}: {}", r.texto());
        assert!(
            r.texto()
                .starts_with(&format!("Fuxico Git Repository: {slug}\n")),
            "bruto {slug}: {}",
            r.texto()
        );
    }

    // A página vazia assada na criação é a mesma nos dois; apagada,
    // o outro reassar byte a byte igual (rebake só por ausência).
    let p = pedido(php, "GET", "/repo-php", NAVEGADOR, b"");
    let r = pedido(rs, "GET", "/repo-php", NAVEGADOR, b"");
    iguais(&p, &r, "página vazia cruzada");
    assert!(
        r.texto().contains("Repositório Vazio"),
        "página vazia: {}",
        r.texto()
    );
    let assado = dados.join("files").join("repo-php.html");
    assert!(assado.is_file(), "assado existe");
    let corpo_assado = std::fs::read(&assado).unwrap();
    assert_eq!(r.body, corpo_assado, "página servida é o assado");
    std::fs::remove_file(&assado).unwrap();
    let r2 = pedido(rs, "GET", "/repo-php", NAVEGADOR, b"");
    std::fs::remove_file(&assado).unwrap();
    let p2 = pedido(php, "GET", "/repo-php", NAVEGADOR, b"");
    // O rebake do GET usa os metadados reais — o tamanho em KB
    // difere do assado da criação (0.0 KB pelo array literal do
    // PHP) nos dois servidores; entre eles, byte a byte igual.
    assert_eq!(p2.body, r2.body, "rebake do GET: RS e PHP iguais");
    assert!(
        r2.texto().contains("Repositório Vazio"),
        "rebake vazio: {}",
        r2.texto()
    );
}

// ---------- 2. Anúncios, RPC cru e recusas ----------

#[test]
fn protocolo_anuncios_rpc_e_recusas() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("proto");
    let (php, rs, _g) = sobe_par(&dados, false);
    let c = cria_repo_api(rs, "fluxo", "segredo-fluxo");
    assert_eq!(c.status, 200, "cria fluxo: {}", c.texto());

    // info/refs de upload-pack: aberto, byte a byte, com os
    // cabeçalhos de cache do PHP.
    let p = pedido(
        php,
        "GET",
        "/fluxo.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/fluxo.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    iguais(&p, &r, "info/refs upload-pack");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        "application/x-git-upload-pack-advertisement"
    );
    assert_eq!(
        r.header("cache-control"),
        "no-cache, no-store, max-age=0, must-revalidate"
    );
    assert_eq!(r.header("pragma"), "no-cache");
    assert_eq!(r.header("expires"), "Fri, 01 Jan 1980 00:00:00 GMT");
    // Sem o sufixo .git também casa (a regex o torna opcional).
    let r2 = pedido(
        rs,
        "GET",
        "/fluxo/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    assert_eq!(r2.body, r.body, "info/refs sem .git");

    // Repo ausente no upload-pack: 404 exato. No receive-pack,
    // repo ausente é o caminho do push-to-create: sem token, a
    // recusa de criação (o teste do push-to-create cobre o resto).
    let p = pedido(
        php,
        "GET",
        "/nada.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/nada.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    iguais(&p, &r, "info/refs ausente upload");
    assert_eq!(r.status, 404);
    assert_eq!(r.texto(), "Repository not found\n");
    let p = pedido(
        php,
        "GET",
        "/nada.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/nada.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    iguais(&p, &r, "info/refs ausente receive");
    assert_eq!(r.status, 401);
    assert_eq!(r.texto(), "Authentication required to create repository\n");

    // Serviço inválido ou ausente: 400 exato.
    for qs in ["service=banana", "service=", "outra=1"] {
        let p = pedido(
            php,
            "GET",
            &format!("/fluxo.git/info/refs?{qs}"),
            &[CURL],
            b"",
        );
        let r = pedido(
            rs,
            "GET",
            &format!("/fluxo.git/info/refs?{qs}"),
            &[CURL],
            b"",
        );
        iguais(&p, &r, "info/refs serviço inválido");
        assert_eq!(r.status, 400);
        assert_eq!(r.texto(), "Invalid git service\n");
    }

    // receive-pack sem credencial: 401 com o desafio Basic.
    let p = pedido(
        php,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    iguais(&p, &r, "receive info/refs sem credencial");
    assert_eq!(r.status, 401);
    assert_eq!(r.header("www-authenticate"), "Basic realm=\"Fuxico Git\"");
    assert_eq!(r.texto(), "Authentication required\n");

    // Com a senha errada: 401 idem. Com o x-token: 200 e anúncio.
    let errada = basic("senha-errada");
    let p = pedido(
        php,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[("Authorization", errada.as_str())],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[("Authorization", errada.as_str())],
        b"",
    );
    iguais(&p, &r, "receive info/refs senha errada");
    assert_eq!(r.status, 401);
    let certa = basic("segredo-fluxo");
    let p = pedido(
        php,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[("Authorization", certa.as_str())],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[("Authorization", certa.as_str())],
        b"",
    );
    iguais(&p, &r, "receive info/refs com x-token");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        "application/x-git-receive-pack-advertisement"
    );
    // A ficha mestre como senha também é admin (resolveAuth).
    let mestre = basic(FICHA);
    let r = pedido(
        rs,
        "GET",
        "/fluxo.git/info/refs?service=git-receive-pack",
        &[("Authorization", mestre.as_str())],
        b"",
    );
    assert_eq!(r.status, 200, "receive info/refs com ficha mestre");

    // Métodos errados nas ações RPC: 405 exato.
    for (metodo, acao) in [
        ("GET", "git-upload-pack"),
        ("PUT", "git-receive-pack"),
        ("DELETE", "git-upload-pack"),
    ] {
        let p = pedido(php, metodo, &format!("/fluxo.git/{acao}"), &[CURL], b"");
        let r = pedido(rs, metodo, &format!("/fluxo.git/{acao}"), &[CURL], b"");
        iguais(&p, &r, "método errado na ação");
        assert_eq!(r.status, 405);
        assert_eq!(r.texto(), "Method Not Allowed\n");
    }

    // POST git-receive-pack sem credencial: 401 puro, sem desafio.
    let p = pedido(php, "POST", "/fluxo.git/git-receive-pack", &[CURL], b"");
    let r = pedido(rs, "POST", "/fluxo.git/git-receive-pack", &[CURL], b"");
    iguais(&p, &r, "receive-pack POST sem credencial");
    assert_eq!(r.status, 401);
    assert_eq!(r.texto(), "Unauthorized\n");
    assert!(!r.tem_header("www-authenticate"), "sem desafio no POST");

    // POST git-receive-pack como admin para repo sem item: o RPC
    // responde o 404 do repo ausente.
    let p = pedido(
        php,
        "POST",
        "/fantasma.git/git-receive-pack",
        &[("Authorization", mestre.as_str())],
        b"",
    );
    let r = pedido(
        rs,
        "POST",
        "/fantasma.git/git-receive-pack",
        &[("Authorization", mestre.as_str())],
        b"",
    );
    iguais(&p, &r, "receive-pack admin sem repo");
    assert_eq!(r.status, 404);
    assert_eq!(r.texto(), "Repository not found\n");

    // POST git-upload-pack de repo ausente: 404.
    let p = pedido(php, "POST", "/nada.git/git-upload-pack", &[CURL], b"");
    let r = pedido(rs, "POST", "/nada.git/git-upload-pack", &[CURL], b"");
    iguais(&p, &r, "upload-pack POST ausente");
    assert_eq!(r.status, 404);

    // POST git-upload-pack com lixo: 200 com a saída do git (o
    // stderr é descartado), igual nos dois.
    let p = pedido(
        php,
        "POST",
        "/fluxo.git/git-upload-pack",
        &[CURL],
        b"lixo-sem-protocolo",
    );
    let r = pedido(
        rs,
        "POST",
        "/fluxo.git/git-upload-pack",
        &[CURL],
        b"lixo-sem-protocolo",
    );
    iguais(&p, &r, "upload-pack lixo");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        "application/x-git-upload-pack-result"
    );
}

// ---------- 3. Clone e push reais ----------

#[test]
fn clone_push_reais_cruzados() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("clonepush");
    let trabalho = dir_teste("clonepush-work");
    let (php, rs, _g) = sobe_par(&dados, false);
    let c = cria_repo_api(php, "fluxo", "segredo-fluxo");
    assert_eq!(c.status, 200, "cria fluxo: {}", c.texto());

    // Clone do repo vazio pelo RS e pelo PHP. O clone de repo
    // vazio cai no branch padrão local do git (o HEAD não
    // nascido não se impõe pelo protocolo v0): o `branch -M
    // main` é o passo que a própria página de quick setup do
    // Fuxico manda fazer.
    let local = trabalho.join("local");
    assert!(
        clonar(
            &url_git(rs, "fluxo", Some("segredo-fluxo")),
            &local,
            &trabalho
        ),
        "clone vazio pelo RS"
    );
    git_ok(&local, &trabalho, &["branch", "-M", "main"]);
    commit(
        &local,
        &trabalho,
        "README.md",
        b"# Fluxo\n\nreadme do fluxo\n",
        "primeiro commit",
    );
    commit(&local, &trabalho, "codigo.rs", b"fn main() {}\n", "código");
    assert!(
        empurrar(
            &local,
            &trabalho,
            &url_git(rs, "fluxo", Some("segredo-fluxo"))
        ),
        "push pelo RS com o x-token"
    );

    // Clone pelo PHP lê os commits empurrados pelo RS.
    let do_php = trabalho.join("do-php");
    assert!(
        clonar(
            &url_git(php, "fluxo", Some("segredo-fluxo")),
            &do_php,
            &trabalho
        ),
        "clone pelo PHP"
    );
    assert_eq!(
        std::fs::read(do_php.join("README.md")).unwrap(),
        b"# Fluxo\n\nreadme do fluxo\n"
    );
    let log = git_ok(&do_php, &trabalho, &["log", "--oneline"]);
    assert!(
        log.contains("primeiro commit") && log.contains("código"),
        "log: {log}"
    );

    // Segundo commit empurrado pelo PHP; clone pelo RS o lê.
    commit(
        &do_php,
        &trabalho,
        "notas.txt",
        "anotação\n".as_bytes(),
        "notas",
    );
    assert!(
        empurrar(
            &do_php,
            &trabalho,
            &url_git(php, "fluxo", Some("segredo-fluxo"))
        ),
        "push pelo PHP com o x-token"
    );
    let do_rs = trabalho.join("do-rs");
    assert!(
        clonar(
            &url_git(rs, "fluxo", Some("segredo-fluxo")),
            &do_rs,
            &trabalho
        ),
        "clone pelo RS depois do push no PHP"
    );
    assert_eq!(
        std::fs::read(do_rs.join("notas.txt")).unwrap(),
        "anotação\n".as_bytes()
    );

    // Recusas: sem credencial e com a senha errada, o push não entra.
    commit(&do_rs, &trabalho, "invasao.txt", b"x\n", "invasão");
    assert!(
        !empurrar(&do_rs, &trabalho, &url_git(rs, "fluxo", None)),
        "push sem credencial recusado"
    );
    assert!(
        !empurrar(
            &do_rs,
            &trabalho,
            &url_git(rs, "fluxo", Some("senha-errada"))
        ),
        "push com senha errada recusado"
    );
    assert!(
        !empurrar(
            &do_rs,
            &trabalho,
            &url_git(php, "fluxo", Some("senha-errada"))
        ),
        "push com senha errada recusado no PHP"
    );
    // E o clone seguinte confirma: nada da invasão entrou.
    let limpo = trabalho.join("limpo");
    assert!(clonar(
        &url_git(php, "fluxo", Some("segredo-fluxo")),
        &limpo,
        &trabalho
    ));
    assert!(!limpo.join("invasao.txt").exists(), "invasão fora do repo");

    // RPC com want válido, cru e com gzip: a mesma resposta.
    let repo_dir = dados.join("repos").join("fluxo.git");
    let sha = git_ok(&repo_dir, &trabalho, &["rev-parse", "HEAD"]);
    let sha = sha.trim();
    let pkt = |linha: &str| format!("{:04x}{}", linha.len() + 4, linha);
    let corpo_rpc = format!(
        "{}0000{}",
        pkt(&format!(
            "want {sha} multi_ack_detailed no-done side-band-64k thin-pack ofs-delta agent=teste\n"
        )),
        pkt("done\n")
    );
    let p = pedido(
        php,
        "POST",
        "/fluxo.git/git-upload-pack",
        &[CURL],
        corpo_rpc.as_bytes(),
    );
    let r = pedido(
        rs,
        "POST",
        "/fluxo.git/git-upload-pack",
        &[CURL],
        corpo_rpc.as_bytes(),
    );
    assert_eq!(r.status, p.status, "want válido: status");
    assert_eq!(r.status, 200);
    assert_eq!(
        r.header("content-type"),
        p.header("content-type"),
        "want válido: content-type"
    );
    assert!(
        r.body.windows(4).any(|w| w == b"PACK"),
        "resposta traz o pack"
    );
    let obj_php = objetos_da_resposta(&p.body, &trabalho, "want-php");
    let obj_rs = objetos_da_resposta(&r.body, &trabalho, "want-rs");
    assert!(!obj_rs.is_empty(), "pack tem objetos");
    assert_eq!(obj_rs, obj_php, "packs com os mesmos objetos");
    // gzip: o PHP infla com a janela 15+32; o RS também.
    let gz = {
        let mut cmd = Command::new("python3")
            .args(["-c", "import gzip,sys; sys.stdout.buffer.write(gzip.compress(sys.stdin.buffer.read(), mtime=0))"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        cmd.stdin
            .as_mut()
            .unwrap()
            .write_all(corpo_rpc.as_bytes())
            .unwrap();
        let out = cmd.wait_with_output().unwrap();
        assert!(out.status.success());
        out.stdout
    };
    let gz_headers: &[(&str, &str)] = &[CURL, ("Content-Encoding", "gzip")];
    let p = pedido(php, "POST", "/fluxo.git/git-upload-pack", gz_headers, &gz);
    let r = pedido(rs, "POST", "/fluxo.git/git-upload-pack", gz_headers, &gz);
    assert_eq!(r.status, 200, "want gzip: status");
    assert_eq!(
        objetos_da_resposta(&r.body, &trabalho, "gz-rs"),
        obj_rs,
        "gzip do RS infla pro mesmo pack"
    );
    assert_eq!(
        objetos_da_resposta(&p.body, &trabalho, "gz-php"),
        obj_php,
        "gzip do PHP infla pro mesmo pack"
    );
}

// ---------- 4. Push-to-create ----------

#[test]
fn push_to_create_privado_e_publico() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("cria");
    let trabalho = dir_teste("cria-work");
    let (php, rs, _g) = sobe_par(&dados, false);

    // Sem token: a recusa de criação, igual nos dois.
    let p = pedido(
        php,
        "GET",
        "/orfao.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/orfao.git/info/refs?service=git-receive-pack",
        &[CURL],
        b"",
    );
    iguais(&p, &r, "push-to-create sem token");
    assert_eq!(r.status, 401);
    assert_eq!(r.texto(), "Authentication required to create repository\n");
    assert_eq!(r.header("www-authenticate"), "Basic realm=\"Fuxico Git\"");

    // Token que não resolve (nem mestre, nem usuária): em modo
    // privado, 401 Unauthorized sem desafio.
    let qualquer = basic("token-qualquer");
    let p = pedido(
        php,
        "GET",
        "/orfao.git/info/refs?service=git-receive-pack",
        &[("Authorization", qualquer.as_str())],
        b"",
    );
    let r = pedido(
        rs,
        "GET",
        "/orfao.git/info/refs?service=git-receive-pack",
        &[("Authorization", qualquer.as_str())],
        b"",
    );
    iguais(&p, &r, "push-to-create token sem dono");
    assert_eq!(r.status, 401);
    assert_eq!(r.texto(), "Unauthorized\n");
    assert!(!r.tem_header("www-authenticate"));

    // Com a ficha mestre como senha, o push cria o repo no RS…
    let local = repo_local(&trabalho, "local");
    commit(&local, &trabalho, "README.md", b"# Nasceu\n", "nascimento");
    assert!(
        empurrar(&local, &trabalho, &url_git(rs, "nasceu", Some(FICHA))),
        "push-to-create no RS com a ficha mestre"
    );
    // …e o PHP enxerga o item (x_token = a ficha apresentada).
    let p = pedido(php, "GET", "/nasceu", &[CURL], b"");
    assert_eq!(p.status, 200, "php lê o criado: {}", p.texto());
    assert!(
        p.texto().contains("Branch: main (1 commits)"),
        "bruto: {}",
        p.texto()
    );
    // O segundo push, agora como repo existente, entra pelo PHP.
    commit(&local, &trabalho, "dois.txt", b"2\n", "segundo");
    assert!(
        empurrar(&local, &trabalho, &url_git(php, "nasceu", Some(FICHA))),
        "push seguinte pelo PHP"
    );

    // Usuária membro cria o próprio repo pelo push (o item nasce
    // com a user_id dela) — criado no PHP, lido no RS.
    let u = pedido(
        php,
        "POST",
        "/api/users",
        &[AUTH, JSON_CT],
        br#"{"username":"socio","token":"ficha-socio","role":"member"}"#,
    );
    assert_eq!(u.status, 201, "cria usuária: {}", u.texto());
    let local2 = repo_local(&trabalho, "local2");
    commit(&local2, &trabalho, "a.txt", b"a\n", "do sócio");
    assert!(
        empurrar(
            &local2,
            &trabalho,
            &url_git(php, "do-socio", Some("ficha-socio"))
        ),
        "push-to-create do membro no PHP"
    );
    let r = pedido(rs, "GET", "/do-socio", &[CURL], b"");
    assert_eq!(r.status, 200, "rs lê o do sócio: {}", r.texto());
    // A dona empurra de novo com a própria ficha; outra ficha, não.
    commit(&local2, &trabalho, "b.txt", b"b\n", "mais um");
    assert!(
        empurrar(
            &local2,
            &trabalho,
            &url_git(rs, "do-socio", Some("ficha-socio"))
        ),
        "push da dona pelo RS"
    );
    assert!(
        !empurrar(
            &local2,
            &trabalho,
            &url_git(rs, "do-socio", Some("ficha-alheia"))
        ),
        "push de ficha alheia recusado"
    );

    // Slug ".git": o prefixo é só o sufixo — o parse do PHP
    // NÃO tira o `.git` quando não há nada antes dele, e o
    // item nasce com o slug ".git".
    let r = pedido(
        rs,
        "GET",
        "/.git/info/refs?service=git-receive-pack",
        &[("Authorization", basic(FICHA).as_str())],
        b"",
    );
    assert_eq!(r.status, 200, "cria slug .git: {}", r.texto());
    // O item nasce, mas a rota de item não o alcança: o slug
    // extraído de ".git" não casa com o item em nenhum dos
    // dois — o 404 de item é a paridade (conferido no PHP).
    let p = pedido(php, "GET", "/.git", &[CURL], b"");
    let r = pedido(rs, "GET", "/.git", &[CURL], b"");
    iguais(&p, &r, "GET do slug .git");
    assert_eq!(r.status, 404, "GET .git: {}", r.texto());

    // Modo público: token qualquer cria (sem resolveAuth).
    let dados_pub = dir_teste("cria-pub");
    let (php2, rs2, _g2) = sobe_par(&dados_pub, true);
    let local3 = repo_local(&trabalho, "local3");
    commit(&local3, &trabalho, "p.txt", b"p\n", "público");
    assert!(
        empurrar(
            &local3,
            &trabalho,
            &url_git(rs2, "livre", Some("token-solto"))
        ),
        "push-to-create público no RS"
    );
    let p = pedido(php2, "GET", "/livre", &[CURL], b"");
    assert_eq!(p.status, 200, "php público lê: {}", p.texto());
    let local4 = repo_local(&trabalho, "local4");
    commit(&local4, &trabalho, "q.txt", b"q\n", "público php");
    assert!(
        empurrar(
            &local4,
            &trabalho,
            &url_git(php2, "livre2", Some("token-solto"))
        ),
        "push-to-create público no PHP"
    );
    let r = pedido(rs2, "GET", "/livre2", &[CURL], b"");
    assert_eq!(r.status, 200, "rs público lê: {}", r.texto());

    // No público, o slug ".git" nasce pelo PHP.
    let p = pedido(
        php2,
        "GET",
        "/.git/info/refs?service=git-receive-pack",
        &[("Authorization", basic("token-solto").as_str())],
        b"",
    );
    assert_eq!(p.status, 200, "php público cria .git: {}", p.texto());
    let p = pedido(php2, "GET", "/.git", &[CURL], b"");
    let r = pedido(rs2, "GET", "/.git", &[CURL], b"");
    iguais(&p, &r, "GET público do slug .git");
    assert_eq!(r.status, 404, "GET público .git: {}", r.texto());
}

// ---------- 5. Página, raw, zip e gestão ----------

#[test]
fn pagina_raw_zip_e_gestao() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("pagina");
    let trabalho = dir_teste("pagina-work");
    let (php, rs, _g) = sobe_par(&dados, false);
    let c = cria_repo_api(rs, "vitrine", "tok-vitrine");
    assert_eq!(c.status, 200, "cria vitrine: {}", c.texto());

    let local = repo_local(&trabalho, "local");
    commit(
        &local,
        &trabalho,
        "README.md",
        b"# Vitrine\n\ntexto **negrito** aqui\n",
        "readme",
    );
    commit(
        &local,
        &trabalho,
        "src/main.rs",
        b"fn main() {}\n",
        "código",
    );
    commit(&local, &trabalho, "dados.json", b"{\"a\":1}\n", "dados");
    commit(&local, &trabalho, "vazio.txt", b"", "vazio");
    assert!(
        empurrar(
            &local,
            &trabalho,
            &url_git(php, "vitrine", Some("tok-vitrine"))
        ),
        "push da vitrine pelo PHP"
    );

    // A página com commits: o push reassou no PHP; o RS serve o
    // mesmo assado. Apagado o assado, cada um reassar igual.
    let p = pedido(php, "GET", "/vitrine", NAVEGADOR, b"");
    let r = pedido(rs, "GET", "/vitrine", NAVEGADOR, b"");
    iguais(&p, &r, "página com commits");
    assert!(
        r.texto().contains("Histórico de Commits (4)"),
        "commits: {}",
        r.texto()
    );
    assert!(
        r.texto().contains("Arquivos (4)"),
        "arquivos: {}",
        r.texto()
    );
    assert!(
        r.texto().contains("Vitrine"),
        "readme renderizado: {}",
        r.texto()
    );
    let assado = dados.join("files").join("vitrine.html");
    let corpo_assado = std::fs::read(&assado).unwrap();
    assert_eq!(r.body, corpo_assado);
    std::fs::remove_file(&assado).unwrap();
    let r2 = pedido(rs, "GET", "/vitrine", NAVEGADOR, b"");
    assert_eq!(r2.body, corpo_assado, "rebake RS da página com commits");
    std::fs::remove_file(&assado).unwrap();
    let p2 = pedido(php, "GET", "/vitrine", NAVEGADOR, b"");
    assert_eq!(p2.body, corpo_assado, "rebake PHP da página com commits");

    // O bruto em texto: formato exato do PHP.
    let p = pedido(php, "GET", "/vitrine", &[CURL], b"");
    let r = pedido(rs, "GET", "/vitrine", &[CURL], b"");
    iguais(&p, &r, "bruto da vitrine");
    assert_eq!(
        r.texto(),
        "Fuxico Git Repository: vitrine\nClone URL: http://paridade.local/vitrine.git\nBranch: main (4 commits)\nFiles (4):\n  - README.md (34 bytes)\n  - dados.json (8 bytes)\n  - src/main.rs (13 bytes)\n  - vazio.txt (0 bytes)\n",
        "bruto exato"
    );

    // raw/r: conteúdo do HEAD com o content-type por extensão.
    for (caminho, ct, esperado) in [
        (
            "/vitrine/raw/README.md",
            "text/markdown; charset=UTF-8",
            "# Vitrine\n\ntexto **negrito** aqui\n",
        ),
        (
            "/vitrine/r/README.md",
            "text/markdown; charset=UTF-8",
            "# Vitrine\n\ntexto **negrito** aqui\n",
        ),
        (
            "/vitrine/raw/src/main.rs",
            "text/plain; charset=UTF-8",
            "fn main() {}\n",
        ),
        (
            "/vitrine/raw/dados.json",
            "application/json; charset=UTF-8",
            "{\"a\":1}\n",
        ),
        (
            "/vitrine/raw",
            "text/markdown; charset=UTF-8",
            "# Vitrine\n\ntexto **negrito** aqui\n",
        ),
    ] {
        let p = pedido(php, "GET", caminho, &[CURL], b"");
        let r = pedido(rs, "GET", caminho, &[CURL], b"");
        iguais(&p, &r, "raw da vitrine");
        assert_eq!(r.status, 200, "{caminho}");
        assert_eq!(r.header("content-type"), ct, "{caminho}");
        assert_eq!(r.texto(), esperado, "{caminho}");
    }

    // raw de arquivo ausente ou vazio cai para o fluxo GET.
    for caminho in ["/vitrine/raw/inexistente.txt", "/vitrine/raw/vazio.txt"] {
        let p = pedido(php, "GET", caminho, &[CURL], b"");
        let r = pedido(rs, "GET", caminho, &[CURL], b"");
        iguais(&p, &r, "raw que cai pro GET");
        assert_eq!(r.status, 200, "{caminho}");
        assert!(
            r.texto().starts_with("Fuxico Git Repository: vitrine\n"),
            "{caminho} caiu pro bruto: {}",
            r.texto()
        );
    }

    // zip: git archive determinístico sobre o mesmo commit.
    let p = pedido(php, "GET", "/vitrine/zip", &[CURL], b"");
    let r = pedido(rs, "GET", "/vitrine/zip", &[CURL], b"");
    iguais(&p, &r, "zip da vitrine");
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type"), "application/zip");
    assert_eq!(
        r.header("content-disposition"),
        "attachment; filename=\"vitrine.zip\""
    );
    assert_eq!(
        r.header("content-length"),
        r.body.len().to_string(),
        "content-length exato"
    );
    assert!(r.body.starts_with(b"PK"), "zip é zip");

    // embed.js: o 404 exato. Sub-rota desconhecida: cai pro GET.
    let p = pedido(php, "GET", "/vitrine/embed.js", &[CURL], b"");
    let r = pedido(rs, "GET", "/vitrine/embed.js", &[CURL], b"");
    iguais(&p, &r, "embed.js de git");
    assert_eq!(r.status, 404);
    assert_eq!(
        r.texto(),
        "404 Not Found: embed.js só disponível para gists e arquivos.\n"
    );
    let p = pedido(php, "GET", "/vitrine/qualquer", &[CURL], b"");
    let r = pedido(rs, "GET", "/vitrine/qualquer", &[CURL], b"");
    iguais(&p, &r, "sub-rota desconhecida cai pro GET");
    assert_eq!(r.status, 200);

    // Repo vazio: zip cai pro GET; a página é a de quick setup.
    let c2 = cria_repo_api(php, "vazio", "tok-vazio");
    assert_eq!(c2.status, 200);
    let p = pedido(php, "GET", "/vazio/zip", &[CURL], b"");
    let r = pedido(rs, "GET", "/vazio/zip", &[CURL], b"");
    iguais(&p, &r, "zip de repo vazio cai pro GET");
    assert_eq!(r.status, 200);
    assert!(
        r.texto().starts_with("Fuxico Git Repository: vazio\n"),
        "zip vazio caiu pro bruto: {}",
        r.texto()
    );

    // Gestão: DELETE com o x-token apaga item e repo.
    let d = pedido(
        rs,
        "DELETE",
        "/vitrine",
        &[("Authorization", "tok-vitrine")],
        b"",
    );
    assert_eq!(d.status, 200, "delete rs: {}", d.texto());
    assert_eq!(d.texto(), "File deleted.\n");
    assert!(
        !dados.join("repos").join("vitrine.git").exists(),
        "repo apagado do disco"
    );
    let p = pedido(
        php,
        "GET",
        "/vitrine.git/info/refs?service=git-upload-pack",
        &[CURL],
        b"",
    );
    assert_eq!(p.status, 404, "info/refs depois do delete");

    // Queima por cota: PATCH com max_downloads=1, um GET e some.
    let c3 = cria_repo_api(rs, "queima", "tok-queima");
    assert_eq!(c3.status, 200);
    let patch = pedido(
        php,
        "PATCH",
        "/api/items/queima",
        &[AUTH, JSON_CT],
        br#"{"max_downloads":1}"#,
    );
    assert_eq!(patch.status, 200, "patch cota: {}", patch.texto());
    let g1 = pedido(rs, "GET", "/queima", &[CURL], b"");
    assert_eq!(g1.status, 200, "primeiro GET da queima: {}", g1.texto());
    let g2 = pedido(php, "GET", "/queima", &[CURL], b"");
    assert_eq!(g2.status, 404, "item queimado some: {}", g2.texto());
    assert!(
        !dados.join("repos").join("queima.git").exists(),
        "repo da queima apagado"
    );
}

// ---------- 6. Dona não-admin pelo user_id; intrusa autenticada ----------

#[test]
fn dona_nao_admin_e_intrusa() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("dona");
    let trabalho = dir_teste("dona-work");
    let (php, rs, _g) = sobe_par(&dados, false);

    // Duas usuárias comuns, criadas pelo PHP (banco partilhado).
    for (nome, ficha) in [("dona", "ficha-da-dona"), ("outra", "ficha-da-outra")] {
        let u = pedido(
            php,
            "POST",
            "/api/users",
            &[AUTH, JSON_CT],
            format!("{{\"username\":\"{nome}\",\"token\":\"{ficha}\",\"role\":\"member\"}}")
                .as_bytes(),
        );
        assert_eq!(u.status, 201, "cria {nome}: {}", u.texto());
    }
    let auth_dona: (&str, &str) = ("Authorization", concat!("Bearer ", "ficha-da-dona"));

    // A dona cria o repo pela API com a própria ficha: o item é
    // dela (user_id) e o x_token é outro ("tok-do-repo").
    let c = pedido(
        rs,
        "POST",
        "/api/git",
        &[auth_dona, JSON_CT],
        br#"{"name":"da-dona","token":"tok-do-repo"}"#,
    );
    assert_eq!(c.status, 200, "dona cria: {}", c.texto());

    // O anúncio de receive-pack abre pra dona pela user_id,
    // nos dois servidores.
    let anuncio = "/da-dona.git/info/refs?service=git-receive-pack";
    for porta in [php, rs] {
        let r = pedido(
            porta,
            "GET",
            anuncio,
            &[("Authorization", basic("ficha-da-dona").as_str())],
            b"",
        );
        assert_eq!(r.status, 200, "anúncio da dona: {}", r.texto());
    }
    // E pelo x_token do item, sem usuária nenhuma.
    let r = pedido(
        rs,
        "GET",
        anuncio,
        &[("Authorization", basic("tok-do-repo").as_str())],
        b"",
    );
    assert_eq!(r.status, 200, "anúncio pelo x-token: {}", r.texto());

    // A intrusa autenticada (não é dona, não tem o x_token):
    // 401 com desafio no anúncio, nos dois…
    for porta in [php, rs] {
        let p = pedido(
            porta,
            "GET",
            anuncio,
            &[("Authorization", basic("ficha-da-outra").as_str())],
            b"",
        );
        assert_eq!(p.status, 401, "anúncio da intrusa: {}", p.texto());
        assert_eq!(p.texto(), "Authentication required\n");
    }
    // …e 401 puro no RPC.
    let r = pedido(
        rs,
        "POST",
        "/da-dona/git-receive-pack",
        &[("Authorization", basic("ficha-da-outra").as_str())],
        b"",
    );
    assert_eq!(r.status, 401, "rpc da intrusa: {}", r.texto());
    assert_eq!(r.texto(), "Unauthorized\n");

    // Push real: o da dona entra pelo RS; o da intrusa, não.
    let local = repo_local(&trabalho, "local");
    commit(&local, &trabalho, "dela.txt", b"dela\n", "da dona");
    assert!(
        empurrar(
            &local,
            &trabalho,
            &url_git(rs, "da-dona", Some("ficha-da-dona"))
        ),
        "push da dona"
    );
    commit(&local, &trabalho, "dela2.txt", b"dela2\n", "mais dela");
    assert!(
        !empurrar(
            &local,
            &trabalho,
            &url_git(rs, "da-dona", Some("ficha-da-outra"))
        ),
        "push da intrusa recusado"
    );
}

// ---------- 7. Rebake do push, HEAD quebrado e raw html/css ----------

#[test]
fn rebake_head_quebrado_e_midia() {
    if !prontos() {
        return;
    }
    let dados = dir_teste("rebake");
    let trabalho = dir_teste("rebake-work");
    let (php, rs, _g) = sobe_par(&dados, false);

    // Push pelo RS: a página servida é o REBAKE pós-push (com
    // os commits), não o assado vazio da criação.
    let c = cria_repo_api(rs, "reb", "tok-reb");
    assert_eq!(c.status, 200, "cria reb: {}", c.texto());
    let local = repo_local(&trabalho, "local");
    commit(&local, &trabalho, "README.md", b"# Reb\n", "leia");
    commit(&local, &trabalho, "assunto.txt", b"oi\n", "segundo assunto");
    assert!(
        empurrar(&local, &trabalho, &url_git(rs, "reb", Some("tok-reb"))),
        "push pelo RS"
    );
    let pagina = pedido(rs, "GET", "/reb", NAVEGADOR, b"");
    assert_eq!(pagina.status, 200, "página reb: {}", pagina.texto());
    assert!(
        pagina.texto().contains("segundo assunto"),
        "rebake traz o assunto: {}",
        pagina.texto()
    );
    assert!(
        pagina.texto().contains("Histórico de Commits (2)"),
        "rebake traz os commits: {}",
        pagina.texto()
    );
    assert!(
        !pagina.texto().contains("Repositório Vazio"),
        "não é o assado da criação"
    );

    // HEAD apontando pra branch inexistente: os metadados
    // reapontam pra main e o bruto sai com branch e contagem
    // reais — nos dois, na ordem que for (o primeiro a ler
    // conserta o HEAD partilhado).
    let esperado_reb = "Fuxico Git Repository: reb\nClone URL: http://paridade.local/reb.git\nBranch: main (2 commits)\nFiles (2):\n  - README.md (6 bytes)\n  - assunto.txt (3 bytes)\n";
    let head_reb = dados.join("repos").join("reb.git").join("HEAD");
    for porta in [rs, php] {
        std::fs::write(&head_reb, "ref: refs/heads/sumiu\n").unwrap();
        let r = pedido(porta, "GET", "/reb", &[CURL], b"");
        assert_eq!(r.texto(), esperado_reb, "HEAD quebrado via {porta}");
    }

    // Repo cuja única branch é master: o reapontamento escolhe
    // master (main não existe).
    let c = cria_repo_api(rs, "legado", "tok-legado");
    assert_eq!(c.status, 200, "cria legado: {}", c.texto());
    let dir_m = trabalho.join("local-master");
    std::fs::create_dir_all(&dir_m).unwrap();
    git_ok(&dir_m, &trabalho, &["init", "-b", "master"]);
    commit(&dir_m, &trabalho, "a.txt", b"a\n", "raiz");
    let (ok_m, saida_m) = git(
        &dir_m,
        &trabalho,
        &["push", &url_git(rs, "legado", Some("tok-legado")), "master"],
    );
    assert!(ok_m, "push master: {saida_m}");
    let esperado_legado = "Fuxico Git Repository: legado\nClone URL: http://paridade.local/legado.git\nBranch: master (1 commits)\nFiles (1):\n  - a.txt (2 bytes)\n";
    let r = pedido(rs, "GET", "/legado", &[CURL], b"");
    assert_eq!(r.texto(), esperado_legado, "bruto do legado");
    let head_leg = dados.join("repos").join("legado.git").join("HEAD");
    std::fs::write(&head_leg, "ref: refs/heads/sumiu\n").unwrap();
    let r = pedido(php, "GET", "/legado", &[CURL], b"");
    assert_eq!(r.texto(), esperado_legado, "legado com HEAD quebrado");

    // Raw de html e css: o content-type por extensão, nos dois.
    let c = cria_repo_api(php, "midia", "tok-midia");
    assert_eq!(c.status, 200, "cria midia: {}", c.texto());
    let local3 = repo_local(&trabalho, "local3");
    commit(&local3, &trabalho, "README.md", b"# Midia\n", "leia");
    commit(&local3, &trabalho, "pagina.html", b"<h1>oi</h1>\n", "html");
    commit(&local3, &trabalho, "estilo.css", b"body{}\n", "css");
    assert!(
        empurrar(
            &local3,
            &trabalho,
            &url_git(php, "midia", Some("tok-midia"))
        ),
        "push da midia"
    );
    for (caminho, ct) in [
        ("/midia/raw/pagina.html", "text/html; charset=UTF-8"),
        ("/midia/raw/estilo.css", "text/css; charset=UTF-8"),
    ] {
        let p = pedido(php, "GET", caminho, &[CURL], b"");
        let r = pedido(rs, "GET", caminho, &[CURL], b"");
        iguais(&p, &r, "raw por extensão");
        assert_eq!(r.header("content-type"), ct, "ct de {caminho}");
    }
}
