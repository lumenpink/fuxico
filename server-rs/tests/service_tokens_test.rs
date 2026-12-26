//! Testes da adoção Cara-Crachá (#91): tokens de serviço do
//! server-rs pela crate `cara-cracha` — rotas do contrato, página
//! `/tokens`, validação local com escopos e a CLI de emergência.
//!
//! Não é paridade com o PHP (o PHP não implementa a Forma Tulipa de
//! Autenticar): sobe só o server-rs real, com a sessão da Authelia
//! simulada pelos cabeçalhos `Remote-User`/`Remote-Groups` que ela
//! injeta atrás do proxy, e faz o ciclo do aceite do ticket:
//! criar → usar → revogar → 401.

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
    let mut req = format!("{metodo} {caminho} HTTP/1.1\r\nHost: tokens.local\r\n");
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

const FICHA: &str = "ficha-mestra-91";
const SESSAO: (&str, &str) = ("Remote-User", "lumen");
const JSON_CT: (&str, &str) = ("Content-Type", "application/json");

struct Servidor {
    porta: u16,
    _dados: PathBuf,
    _g: Guarda,
}

fn sobe_rs(rotulo: &str, extras: &[(&str, &str)]) -> Servidor {
    let dados = std::env::temp_dir().join(format!(
        "fuxico-rs-tokens91-{rotulo}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dados);
    std::fs::create_dir_all(&dados).unwrap();
    let porta = porta_livre();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd.env("FUXICO_RS_ADDR", format!("127.0.0.1:{porta}"))
        .env("FUXICO_DATA_DIR", &dados)
        .env("FUXICO_AUTH_TOKENS", FICHA)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extras {
        cmd.env(k, v);
    }
    let g = Guarda(cmd.spawn().expect("sobe o server-rs"));
    espera_pronto(porta, "server-rs");
    Servidor {
        porta,
        _dados: dados,
        _g: g,
    }
}

/// Extrai o valor string de um campo de um JSON raso, com ou sem
/// espaço depois dos dois-pontos.
fn campo_str(json: &str, campo: &str) -> String {
    let chave = format!("\"{campo}\"");
    let ini = json
        .find(&chave)
        .unwrap_or_else(|| panic!("campo {campo} em {json}"));
    let resto = &json[ini + chave.len()..];
    let ini = resto
        .find('"')
        .unwrap_or_else(|| panic!("valor de {campo} em {json}"))
        + 1;
    let resto = &resto[ini..];
    let fim = resto.find('"').expect("fim do valor");
    resto[..fim].to_string()
}

fn cria_token(porta: u16, nome: &str, escopos: &[&str]) -> (String, String) {
    let escopos_json = escopos
        .iter()
        .map(|e| format!("\"{e}\""))
        .collect::<Vec<_>>()
        .join(",");
    let corpo =
        format!("{{\"nome\":\"{nome}\",\"escopos\":[{escopos_json}],\"validade_dias\":30}}");
    let r = pedido(
        porta,
        "POST",
        "/api/service-tokens",
        &[SESSAO, JSON_CT],
        corpo.as_bytes(),
    );
    assert_eq!(r.status, 201, "criar token {nome}: {}", r.texto());
    let id = campo_str(&r.texto(), "id");
    let token = campo_str(&r.texto(), "token");
    (id, token)
}

fn multipart(campos: &[(&str, &str)], arquivo: Option<(&str, &str, &[u8])>) -> (String, Vec<u8>) {
    let b = "----fuxicotokens91";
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

#[test]
fn catalogo_e_pagina_da_crate() {
    let srv = sobe_rs("catalogo", &[]);

    // Sem sessão da Authelia, o catálogo recusa: 401.
    let sem = pedido(srv.porta, "GET", "/api/service-tokens/catalog", &[], b"");
    assert_eq!(sem.status, 401, "catálogo sem sessão: {}", sem.texto());

    // Com sessão, o catálogo é o do Fuxico, no formato do contrato.
    let cat = pedido(
        srv.porta,
        "GET",
        "/api/service-tokens/catalog",
        &[SESSAO],
        b"",
    );
    assert_eq!(cat.status, 200, "catálogo: {}", cat.texto());
    let corpo = cat.texto();
    assert!(corpo.contains("\"service\":\"fuxico\""), "service: {corpo}");
    for (id, risco) in [
        ("files.read", "leitura"),
        ("files.write", "escrita"),
        ("admin", "admin"),
    ] {
        assert!(corpo.contains(&format!("\"id\":\"{id}\"")), "escopo {id}");
        assert!(
            corpo.contains(&format!("\"risco\":\"{risco}\"")),
            "risco {risco}"
        );
    }
    assert!(
        corpo.contains("Ler e listar arquivos"),
        "rótulo de leitura: {corpo}"
    );

    // A página /tokens é a da crate, alimentada pelo catálogo.
    let pagina = pedido(srv.porta, "GET", "/tokens", &[], b"");
    assert_eq!(pagina.status, 200, "página /tokens");
    let html = pagina.texto();
    assert!(html.contains("Tokens de serviço"), "título da página");
    assert!(html.contains("fuxi_svc_"), "prefixo na página");
    assert!(
        html.contains("Enviar e publicar arquivos"),
        "rótulo de escrita na página"
    );
    assert!(
        html.contains("/api/service-tokens"),
        "página fala com a API do contrato"
    );
}

#[test]
fn ciclo_criar_usar_revogar_401() {
    let srv = sobe_rs("ciclo", &[]);

    // Token com o prefixo do Fuxico que não existe: 401, e nem a
    // ficha mestra pela query salva — prefixo é audiência, sem
    // fallback.
    let falso = format!("fuxi_svc_{}", "0".repeat(64));
    let r = pedido(
        srv.porta,
        "GET",
        &format!("/list?token={FICHA}"),
        &[("Authorization", &format!("Bearer {falso}"))],
        b"",
    );
    assert_eq!(r.status, 401, "token falso com fallback: {}", r.texto());

    // Criar (gestão com sessão): 201, token com o prefixo, uma vez.
    let (id, token) = cria_token(srv.porta, "cli-da-casa", &["files.read"]);
    assert!(token.starts_with("fuxi_svc_"), "prefixo do token: {token}");
    assert_eq!(token.len(), "fuxi_svc_".len() + 64, "32 bytes em hex");

    // Listar pela gestão: metadados, sem o token em claro.
    let lista = pedido(srv.porta, "GET", "/api/service-tokens", &[SESSAO], b"");
    assert_eq!(lista.status, 200);
    assert!(lista.texto().contains(&id), "lista tem o id");
    assert!(
        !lista.texto().contains(&token),
        "lista não pode exibir o token"
    );

    // Usar: o token de leitura autentica em GET /list.
    let uso = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {token}"))],
        b"",
    );
    assert_eq!(uso.status, 200, "uso em /list: {}", uso.texto());

    // Fora de escopo: o mesmo token tentando enviar é 403.
    let (ct, corpo) = multipart(&[], Some(("file", "x.txt", b"oi")));
    let fora = pedido(
        srv.porta,
        "POST",
        "/",
        &[
            ("Authorization", &format!("Bearer {token}")),
            ("Content-Type", &ct),
        ],
        &corpo,
    );
    assert_eq!(fora.status, 403, "leitura enviando: {}", fora.texto());

    // Token de serviço não gerencia token: 403 na gestão.
    let gestao = pedido(
        srv.porta,
        "GET",
        "/api/service-tokens",
        &[("Authorization", &format!("Bearer {token}"))],
        b"",
    );
    assert_eq!(gestao.status, 403, "token gerenciando: {}", gestao.texto());

    // Revogar pela gestão: 200; revogar de novo também (idempotente).
    let rev = pedido(
        srv.porta,
        "DELETE",
        &format!("/api/service-tokens/{id}"),
        &[SESSAO],
        b"",
    );
    assert_eq!(rev.status, 200, "revogar: {}", rev.texto());
    let rev2 = pedido(
        srv.porta,
        "DELETE",
        &format!("/api/service-tokens/{id}"),
        &[SESSAO],
        b"",
    );
    assert_eq!(rev2.status, 200, "revogar de novo: {}", rev2.texto());

    // Uso seguinte: 401, sem fallback.
    let depois = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {token}"))],
        b"",
    );
    assert_eq!(depois.status, 401, "uso após revogar: {}", depois.texto());
}

#[test]
fn escrita_sobe_arquivo_e_admin_alcanca_o_painel() {
    let srv = sobe_rs("escopos", &[]);

    // files.write envia um arquivo de verdade pelo POST /.
    let (_, tok_escrita) = cria_token(srv.porta, "publicador", &["files.write"]);
    let (ct, corpo) = multipart(
        &[("customName", "svc91.txt")],
        Some(("file", "svc.txt", b"conteudo do token de servico")),
    );
    let up = pedido(
        srv.porta,
        "POST",
        "/",
        &[
            ("Authorization", &format!("Bearer {tok_escrita}")),
            ("Content-Type", &ct),
        ],
        &corpo,
    );
    assert_eq!(up.status, 200, "upload com files.write: {}", up.texto());
    assert!(
        up.texto().contains("/svc91.txt"),
        "url do upload: {}",
        up.texto()
    );
    assert!(!up.header("x-token").is_empty(), "x-token do item");

    // files.write não lê a lista: 403.
    let lista = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {tok_escrita}"))],
        b"",
    );
    assert_eq!(lista.status, 403, "escrita lendo /list: {}", lista.texto());

    // files.write não alcança as estatísticas do painel: 403.
    let stats = pedido(
        srv.porta,
        "GET",
        "/api/stats",
        &[("Authorization", &format!("Bearer {tok_escrita}"))],
        b"",
    );
    assert_eq!(
        stats.status,
        403,
        "escrita em /api/stats: {}",
        stats.texto()
    );

    // admin alcança o painel: /api/me como administradora e stats.
    let (_, tok_admin) = cria_token(srv.porta, "automacao-admin", &["admin"]);
    let me = pedido(
        srv.porta,
        "GET",
        "/api/me",
        &[("Authorization", &format!("Bearer {tok_admin}"))],
        b"",
    );
    assert_eq!(me.status, 200, "/api/me admin: {}", me.texto());
    assert!(
        me.texto().contains("\"role\":\"admin\""),
        "role do admin: {}",
        me.texto()
    );
    let stats = pedido(
        srv.porta,
        "GET",
        "/api/stats",
        &[("Authorization", &format!("Bearer {tok_admin}"))],
        b"",
    );
    assert_eq!(stats.status, 200, "/api/stats admin: {}", stats.texto());

    // A ficha mestra legada segue valendo (nada quebrou).
    let legado = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {FICHA}"))],
        b"",
    );
    assert_eq!(legado.status, 200, "ficha mestra em /list");
}

#[test]
fn gist_e_painel_por_token_de_servico_respeitam_escopo() {
    let srv = sobe_rs("gist-escopo", &[]);

    // files.write publica gist pela API; files.read recebe 403.
    let (_, tok_escrita) = cria_token(srv.porta, "gisteiro", &["files.write"]);
    let corpo = br#"{"files":{"nota.txt":"oi do token"}}"#;
    let gist = pedido(
        srv.porta,
        "POST",
        "/api/gist",
        &[("Authorization", &format!("Bearer {tok_escrita}")), JSON_CT],
        corpo,
    );
    assert_eq!(gist.status, 200, "gist com files.write: {}", gist.texto());
    assert!(gist.texto().contains("\"slug\""), "resposta do gist");

    let (_, tok_leitura) = cria_token(srv.porta, "espectador", &["files.read"]);
    let negado = pedido(
        srv.porta,
        "POST",
        "/api/gist",
        &[("Authorization", &format!("Bearer {tok_leitura}")), JSON_CT],
        corpo,
    );
    assert_eq!(
        negado.status,
        403,
        "gist com files.read: {}",
        negado.texto()
    );

    // A exceção do gist é só do POST: GET /api/gist com files.write
    // cai na regra geral do painel (admin) e recebe 403 — não o 404
    // de endpoint inexistente.
    let gist_get = pedido(
        srv.porta,
        "GET",
        "/api/gist",
        &[("Authorization", &format!("Bearer {tok_escrita}"))],
        b"",
    );
    assert_eq!(
        gist_get.status,
        403,
        "GET /api/gist com files.write: {}",
        gist_get.texto()
    );

    // files.write não administra o painel: POST /api/users é 403,
    // não criação de usuária.
    let usuarios = pedido(
        srv.porta,
        "POST",
        "/api/users",
        &[("Authorization", &format!("Bearer {tok_escrita}")), JSON_CT],
        br#"{"username":"intrusa","role":"member"}"#,
    );
    assert_eq!(
        usuarios.status,
        403,
        "files.write em POST /api/users: {}",
        usuarios.texto()
    );
}

/// Como `roda_cli`, mas devolve o código de saída do processo.
fn roda_cli_codigo(dados: &PathBuf, tokens_db: &PathBuf, args: &[&str]) -> (i32, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd.args(args)
        .env("FUXICO_DATA_DIR", dados)
        .env("FUXICO_TOKENS_DB_PATH", tokens_db)
        .env("FUXICO_RS_ADDR", format!("127.0.0.1:{}", porta_livre()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut filho = cmd.spawn().expect("roda a CLI");
    let limite = Instant::now() + Duration::from_secs(10);
    loop {
        match filho.try_wait().unwrap() {
            Some(status) => {
                let out = filho.wait_with_output().unwrap();
                let mut texto = String::from_utf8_lossy(&out.stdout).into_owned();
                texto.push_str(&String::from_utf8_lossy(&out.stderr));
                return (status.code().unwrap_or(-1), texto);
            }
            None => {
                if Instant::now() > limite {
                    let _ = filho.kill();
                    let _ = filho.wait();
                    return (-1, "CLI não terminou (subiu o servidor?)".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[test]
fn cli_recusa_validade_zero_na_borda() {
    let base = std::env::temp_dir().join(format!("fuxico-rs-tokens91-cli0-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dados = base.join("dados");
    let tokens_db = base.join("tokens.sqlite");

    // Validade 0 é recusa de uso da CLI (código 2), não chega ao
    // núcleo: quem distingue é o filtro da borda do binário.
    let (codigo, saida) = roda_cli_codigo(
        &dados,
        &tokens_db,
        &["tokens", "create", "lumen", "zero", "files.read", "0"],
    );
    assert_eq!(codigo, 2, "validade zero: {saida}");
    assert!(
        saida.contains("validade_dias"),
        "mensagem da recusa: {saida}"
    );

    // E nada foi criado.
    let (ok, saida) = roda_cli(&dados, &tokens_db, &["tokens", "list", "lumen"]);
    assert!(ok, "CLI list: {saida}");
    assert!(!saida.contains("zero"), "nada criado: {saida}");
}

/// Roda a CLI de emergência do binário com um teto de tempo: se o
/// binário subir o servidor em vez de executar o subcomando, o
/// processo é morto e o teste falha.
fn roda_cli(dados: &PathBuf, tokens_db: &PathBuf, args: &[&str]) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuxico-server-rs"));
    cmd.args(args)
        .env("FUXICO_DATA_DIR", dados)
        .env("FUXICO_TOKENS_DB_PATH", tokens_db)
        .env("FUXICO_RS_ADDR", format!("127.0.0.1:{}", porta_livre()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut filho = cmd.spawn().expect("roda a CLI");
    let limite = Instant::now() + Duration::from_secs(10);
    loop {
        match filho.try_wait().unwrap() {
            Some(_) => {
                let out = filho.wait_with_output().unwrap();
                let mut texto = String::from_utf8_lossy(&out.stdout).into_owned();
                texto.push_str(&String::from_utf8_lossy(&out.stderr));
                return (out.status.success(), texto);
            }
            None => {
                if Instant::now() > limite {
                    let _ = filho.kill();
                    let _ = filho.wait();
                    return (false, "CLI não terminou (subiu o servidor?)".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[test]
fn cli_de_emergencia_cria_usa_e_revoga_na_mesma_loja() {
    let base = std::env::temp_dir().join(format!("fuxico-rs-tokens91-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dados = base.join("dados");
    let tokens_db = base.join("tokens.sqlite");

    // Criar pela CLI: o token em claro sai uma vez, nesta saída.
    let (ok, saida) = roda_cli(
        &dados,
        &tokens_db,
        &[
            "tokens",
            "create",
            "lumen",
            "emergencia",
            "files.read",
            "30",
        ],
    );
    assert!(ok, "CLI create: {saida}");
    let token = saida
        .lines()
        .find_map(|l| l.strip_prefix("token: "))
        .unwrap_or_else(|| panic!("CLI create sem token: {saida}"))
        .trim()
        .to_string();
    let id = saida
        .lines()
        .find_map(|l| l.strip_prefix("id: "))
        .unwrap_or_else(|| panic!("CLI create sem id: {saida}"))
        .trim()
        .to_string();
    assert!(token.starts_with("fuxi_svc_"), "token da CLI: {token}");

    // Listar pela CLI: metadados, sem o token.
    let (ok, saida) = roda_cli(&dados, &tokens_db, &["tokens", "list", "lumen"]);
    assert!(ok, "CLI list: {saida}");
    assert!(saida.contains(&id), "CLI list tem o id: {saida}");
    assert!(!saida.contains(&token), "CLI list não exibe o token");

    // O servidor, com a mesma loja configurada, aceita o token.
    // (Rótulo diferente do da base da CLI: `sobe_rs` apaga a pasta
    // de dados do rótulo ao subir, e a base da CLI é vizinha.)
    let srv = sobe_rs(
        "cli-srv",
        &[("FUXICO_TOKENS_DB_PATH", tokens_db.to_str().unwrap())],
    );
    let uso = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {token}"))],
        b"",
    );
    assert_eq!(uso.status, 200, "token da CLI no servidor: {}", uso.texto());

    // Revogar pela CLI mata o uso seguinte no servidor: 401.
    let (ok, saida) = roda_cli(&dados, &tokens_db, &["tokens", "revoke", "lumen", &id]);
    assert!(ok, "CLI revoke: {saida}");
    let depois = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {token}"))],
        b"",
    );
    assert_eq!(
        depois.status,
        401,
        "token revogado pela CLI: {}",
        depois.texto()
    );
}

/// Caso dirigido da ph7 do #79 (lib.rs): a guarda de escopo da
/// listagem (`/list`) — token de serviço COM `files.read` lista
/// (200); sem o escopo, 403. A negação da guarda é o que separa os
/// dois lados.
#[test]
fn lista_com_escopo_de_leitura() {
    let srv = sobe_rs("listagem", &[]);
    let (_id, leitor) = cria_token(srv.porta, "leitor", &["files.read"]);
    let r = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {leitor}"))],
        b"",
    );
    assert_eq!(r.status, 200, "list com files.read: {}", r.texto());

    let (_id2, escritor) = cria_token(srv.porta, "escritor", &["files.write"]);
    let r = pedido(
        srv.porta,
        "GET",
        "/list",
        &[("Authorization", &format!("Bearer {escritor}"))],
        b"",
    );
    assert_eq!(r.status, 403, "list sem files.read: {}", r.texto());
}
