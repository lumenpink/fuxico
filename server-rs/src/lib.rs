//! Fuxico em Rust — porto do servidor PHP (`server-php/`).
//!
//! A interface é a do PHP, intacta: mesmas rotas, mesmos corpos, mesmos
//! status. O contrato é o comportamento do PHP, provado pelos testes de
//! paridade em `tests/parity_test.rs` (fatia 1, #76) e
//! `tests/parity_uploads_test.rs` (fatia 2, #77).
//!
//! Fatias cobertas: raiz (banner e Web UI), uploads e downloads com
//! gestão 0x0/rustypaste e `/list` autenticada (#77), painel e APIs do
//! dashboard com a integração Mocambo (#78) e o ponto tipado do render
//! de planilhas sobre a biblioteca joaju-planilhas (#80, em
//! [`render`]). Do #79 pousaram a página de planilha, o renderer
//! Markdown ([`markdown`]), os fluxos de documento/zine e os fluxos
//! de gist ([`gist`]) e o Git HTTP smart protocol com a página do
//! repositório ([`git`], #81).

pub mod db;
pub mod gist;
pub mod git;
pub mod markdown;
pub mod mime;
pub mod proto;
pub mod render;

use axum::{
    body::Bytes,
    extract::{OriginalUri, Query},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use cara_cracha::tokens::{
    axum_adapter::{self, ConfigGestao},
    sqlite::LojaSqlite,
    Catalogo, ConfigServico, CriarToken, EntropiaSO, Escopo, RelogioSistema, Risco, ServicoTokens,
    Verificacao,
};
use db::{Db, FiltroItens, Item, NovoItem, UsuarioCompleto};
use proto::Formulario;
use rand::Rng;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Configuração vinda do ambiente, com os mesmos nomes e padrões do PHP
/// (`server-php/src/Config.php`).
#[derive(Debug, Clone)]
pub struct Config {
    /// `FUXICO_PUBLIC_MODE` — no PHP, `filter_var(..., FILTER_VALIDATE_BOOLEAN)`.
    pub public_mode: bool,
    /// `FUXICO_MAX_UPLOAD_SIZE` — padrão 524288000 (500 MiB), como no PHP.
    pub max_upload_size: i64,
    /// `FUXICO_LANG` — idioma forçado (`pt`/`en`), quando válido.
    pub lang_env: Option<String>,
    /// `FUXICO_AUTH_TOKENS` — fichas mestres separadas por vírgula.
    pub auth_tokens: Vec<String>,
    /// `FUXICO_RS_ADDR` — endereço de escuta (só do server-rs).
    pub addr: String,
    /// `FUXICO_DATA_DIR` — a mesma pasta de dados do PHP.
    pub data_dir: PathBuf,
    /// `data/fuxico.sqlite` dentro da pasta de dados.
    pub db_path: PathBuf,
    /// `FUXICO_TOKENS_DB_PATH` — onde fica a loja de tokens de
    /// serviço da crate cara-cracha (#91); padrão: o mesmo
    /// `fuxico.sqlite` da pasta de dados (tabelas `cara_cracha_*`).
    pub tokens_db_path: PathBuf,
    /// `data/files` dentro da pasta de dados.
    pub files_dir: PathBuf,
    /// `FUXICO_BASE_URL` — base fixa, quando configurada.
    pub base_url: Option<String>,
    /// `FUXICO_SLUG_LENGTH` — padrão 5.
    pub slug_len: usize,
    /// `FUXICO_SECRET_SLUG_LENGTH` — padrão 16.
    pub secret_slug_len: usize,
    /// `FUXICO_MOCAMBO_SECRET` — segredo de validação da integração
    /// Mocambo; vazio = integração fechada (fail-closed, #64).
    pub mocambo_secret: String,
    /// `FUXICO_MOCAMBO_STREAM_BASE_URL` — base esperada do stream
    /// interno do Mocambo, sem barra final.
    pub mocambo_stream_base: String,
    /// `FUXICO_JOAJU_URL` — base do Joaju pro `compileDocToPdf`
    /// (`Config::joajuUrl` + `App::getJoajuUrl` do PHP: padrão
    /// `http://joaju:3000`, sem barra final).
    pub joaju_url: String,
    /// `FUXICO_SITE_HTML` — caminho do HTML único servido na
    /// raiz (#107, feature só do server-rs): configurado (não
    /// vazio), o modo "site na raiz" está ligado — a Web UI
    /// monta em `/fux` e a raiz serve só esse documento.
    pub site_html: Option<PathBuf>,
    /// `FUXICO_PAGE_DIR` — pasta do conteúdo do site servido
    /// sob `/page` no modo do #107; padrão `<data_dir>/page`.
    pub page_dir: PathBuf,
}

impl Config {
    pub fn from_env() -> Self {
        let public_mode = std::env::var("FUXICO_PUBLIC_MODE")
            .map(|v| php_filter_bool(&v))
            .unwrap_or(false);
        let max_upload_size = std::env::var("FUXICO_MAX_UPLOAD_SIZE")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(524_288_000);
        let lang_env = std::env::var("FUXICO_LANG")
            .ok()
            .map(|v| v.to_lowercase())
            .filter(|v| v == "pt" || v == "en");
        let auth_tokens = std::env::var("FUXICO_AUTH_TOKENS")
            .unwrap_or_default()
            .split(',')
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let addr = std::env::var("FUXICO_RS_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
        let data_dir = std::env::var("FUXICO_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("data")))
                    .unwrap_or_else(|| PathBuf::from("data"))
            });
        let db_path = data_dir.join("fuxico.sqlite");
        let tokens_db_path = std::env::var("FUXICO_TOKENS_DB_PATH")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| db_path.clone());
        let files_dir = data_dir.join("files");
        let base_url = std::env::var("FUXICO_BASE_URL")
            .ok()
            .filter(|v| !v.is_empty());
        let slug_len = std::env::var("FUXICO_SLUG_LENGTH")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(5);
        let secret_slug_len = std::env::var("FUXICO_SECRET_SLUG_LENGTH")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(16);
        let mocambo_secret = std::env::var("FUXICO_MOCAMBO_SECRET").unwrap_or_default();
        let mocambo_stream_base = std::env::var("FUXICO_MOCAMBO_STREAM_BASE_URL")
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_string();
        let joaju_url = std::env::var("FUXICO_JOAJU_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "http://joaju:3000".to_string())
            .trim_end_matches('/')
            .to_string();
        let site_html = std::env::var("FUXICO_SITE_HTML")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let page_dir = std::env::var("FUXICO_PAGE_DIR")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("page"));
        Config {
            public_mode,
            max_upload_size,
            lang_env,
            auth_tokens,
            addr,
            data_dir,
            db_path,
            tokens_db_path,
            files_dir,
            base_url,
            slug_len,
            secret_slug_len,
            mocambo_secret,
            mocambo_stream_base,
            joaju_url,
            site_html,
            page_dir,
        }
    }

    pub fn max_size_mb(&self) -> i64 {
        self.max_upload_size / 1_048_576
    }
}

/// Espelha o `filter_var($v, FILTER_VALIDATE_BOOLEAN)` do PHP para os
/// valores que a configuração aceita.
fn php_filter_bool(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "1" | "true" | "on" | "yes"
    )
}

/// Idioma da resposta — mesma ordem de detecção do `I18n::detectLanguage`
/// do PHP: `?lang=`, ambiente, `Accept-Language` (primeiro `pt*` vence),
/// padrão `en`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Pt,
    En,
}

pub fn detect_lang(query: &HashMap<String, String>, headers: &HeaderMap, cfg: &Config) -> Lang {
    if let Some(l) = query.get("lang") {
        match l.to_lowercase().as_str() {
            "pt" => return Lang::Pt,
            "en" => return Lang::En,
            _ => {}
        }
    }
    if let Some(l) = &cfg.lang_env {
        return if l == "pt" { Lang::Pt } else { Lang::En };
    }
    if let Some(h) = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
    {
        for part in h.split(',') {
            let code = part.split(';').next().unwrap_or("").trim().to_lowercase();
            if code.starts_with("pt") {
                return Lang::Pt;
            }
        }
    }
    Lang::En
}

fn tagline(lang: Lang) -> &'static str {
    match lang {
        Lang::Pt => "A malícia popular do boca a boca",
        Lang::En => "Word-of-mouth street mischief",
    }
}

fn public_notice(lang: Lang) -> &'static str {
    match lang {
        Lang::Pt => "Modo público ativo: qualquer um pode fuxicar sem token!",
        Lang::En => "Public mode active: anyone can spill the beans!",
    }
}

/// URL base como o `App::getBaseUrl` do PHP: `FUXICO_BASE_URL` quando
/// configurada; senão esquema do `X-Forwarded-Proto` e `Host` do pedido.
fn base_url(cfg: &Config, headers: &HeaderMap) -> String {
    if let Some(b) = &cfg.base_url {
        return b.trim_end_matches('/').to_string();
    }
    let scheme = match headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
    {
        Some("https") => "https",
        _ => "http",
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    format!("{scheme}://{host}")
}

/// O banner de texto da raiz, byte a byte como o heredoc do
/// `App::handleRootGet` do PHP.
fn banner(lang: Lang, base: &str) -> String {
    let tagline = tagline(lang);
    format!(
        "  ___ _   ___  _____ ___  ___ \n | __| | | \\ \\/ /_ _/ __|/ _ \\\n | _|| |_| |>  < | | (__| (_) |\n |_|  \\___//_/\\_\\___\\___|\\___/ \n {tagline}\n\nUpload a file / Solta o verbo:\n    curl -F 'file=@yourfile.png' {base}/\n\nBurn after reading / Queima de arquivo:\n    curl -F 'file=@yourfile.png' -F 'oneshot=true' {base}/\n\nUpload with expiration (e.g. 2h / 24 hours):\n    curl -F 'file=@yourfile.png' -F 'expires=2h' {base}/\n\nShorten a URL / Encurtar fofoca:\n    curl -F 'shorten=https://example.com' {base}/\n\nDelete file with token / Queimar segredo:\n    curl -F 'token=<X-Token>' -F 'delete=' {base}/<slug>\n\nList files / Listar bafões (rustypaste API):\n    curl -H 'Authorization: <token>' {base}/list\n\nCLI tool available:\n    ./bin/fux <file>\n    cat dump.sql | ./bin/fux -q\n"
    )
}

const WEBUI_PT: &str = include_str!("../assets/webui_pt.html");
const WEBUI_EN: &str = include_str!("../assets/webui_en.html");
const ERROR404_PT: &str = include_str!("../assets/error404_pt.html");
const ERROR404_EN: &str = include_str!("../assets/error404_en.html");
const PREDOWNLOAD: &str = include_str!("../assets/predownload.html");

fn webui(lang: Lang, cfg: &Config) -> String {
    let template = match lang {
        Lang::Pt => WEBUI_PT,
        Lang::En => WEBUI_EN,
    };
    let notice = if cfg.public_mode {
        public_notice(lang)
    } else {
        ""
    };
    template
        .replace("{{PUBLIC_NOTICE}}", notice)
        .replace(
            "{{IS_PUBLIC_MODE}}",
            if cfg.public_mode { "true" } else { "false" },
        )
        .replace("{{MAX_SIZE_MB}}", &cfg.max_size_mb().to_string())
}

// ---------- respostas ----------

struct Resp {
    status: StatusCode,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn nova(status: StatusCode, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Resp {
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body: body.into(),
        }
    }
    fn texto(status: StatusCode, body: &str) -> Self {
        Resp::nova(status, "text/plain", body.as_bytes().to_vec())
    }
    fn texto_charset(status: StatusCode, body: &str) -> Self {
        Resp::nova(
            status,
            "text/plain; charset=UTF-8",
            body.as_bytes().to_vec(),
        )
    }
    fn com_header(mut self, nome: &str, valor: &str) -> Self {
        self.headers.push((nome.into(), valor.into()));
        self
    }
}

impl IntoResponse for Resp {
    fn into_response(self) -> Response {
        let mut hm = HeaderMap::new();
        for (k, v) in &self.headers {
            if let (Ok(nome), Ok(valor)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                hm.append(nome, valor);
            }
        }
        (self.status, hm, Bytes::from(self.body)).into_response()
    }
}

fn plain(status: StatusCode, body: &str) -> Response {
    Resp::texto_charset(status, body).into_response()
}

fn html(status: StatusCode, body: String) -> Response {
    Resp::nova(status, "text/html; charset=UTF-8", body.into_bytes()).into_response()
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|a| a.contains("text/html"))
        .unwrap_or(false)
}

/// Marcador honesto de rota ainda não portada (fatias futuras).
fn nao_portada() -> Response {
    plain(
        StatusCode::NOT_IMPLEMENTED,
        "501 Not Implemented: rota ainda não portada para o server-rs.\n",
    )
}

// ---------- peças comuns ----------

fn agora() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hex_aleatorio(bytes: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..bytes)
        .map(|_| format!("{:02x}", rng.gen::<u8>()))
        .collect()
}

const CHARS_SLUG: &[u8] = b"256789bcdfghjklmnpqrstvwxyz";

fn gerar_slug(db: &Db, secreto: bool, cfg: &Config) -> String {
    let len = if secreto {
        cfg.secret_slug_len
    } else {
        cfg.slug_len
    };
    let mut rng = rand::thread_rng();
    loop {
        let slug: String = (0..len)
            .map(|_| CHARS_SLUG[rng.gen_range(0..CHARS_SLUG.len())] as char)
            .collect();
        if !db.slug_taken(&slug) {
            return slug;
        }
    }
}

/// Aceite de ficha mestre, espelho do `Config::isAuthorized` do PHP.
/// Fail-closed (#84): sem nenhuma ficha configurada, nenhuma ficha
/// autentica; com fichas, só as que conferem. O modo público do PHP
/// (`FUXICO_PUBLIC_MODE`) é outra chave e não passa por aqui.
fn ficha_aceita(fichas: &[String], token: &str) -> bool {
    !token.is_empty() && fichas.iter().any(|t| t == token)
}

/// Quem chamou, no formato do `App::resolveAuth` do PHP — mais a
/// identidade de máquina da Cara-Crachá (#91) quando quem chamou é
/// um token de serviço.
struct Quem {
    role: String,
    user_id: Option<String>,
    username: String,
    is_master: bool,
    /// Token de serviço verificado pela crate; `None` nas fichas
    /// legadas (mestre e usuárias da tabela `users`).
    servico: Option<cara_cracha::tokens::TokenVerificado>,
}

impl Quem {
    /// O chamador é um token de serviço com o escopo dado? O escopo
    /// `admin` implica todos os outros (desenho do #91). Fichas
    /// legadas não têm escopo de serviço: `false` sempre.
    fn tem_escopo(&self, escopo: &str) -> bool {
        match &self.servico {
            Some(v) => v.tem_escopo(escopo) || v.tem_escopo("admin"),
            None => false,
        }
    }
}

// ---------- Cara-Crachá: tokens de serviço (#91) ----------

/// Prefixo dos tokens de serviço do Fuxico: quem apresenta um
/// token com este prefixo está falando com a audiência do Fuxico —
/// válido ou 401, sem fallback para as fichas legadas.
pub const PREFIXO_TOKEN_SERVICO: &str = "fuxi_svc_";

/// O serviço de tokens do Fuxico sobre o adaptador SQLite da crate.
type ServicoFuxico = ServicoTokens<LojaSqlite, EntropiaSO, RelogioSistema>;

/// O catálogo de escopos do Fuxico, declarado no código e publicado
/// em `GET /api/service-tokens/catalog` (desenho do #91 no README).
/// Nenhum escopo aceita restrição: o Fuxico não tem ACL por recurso
/// para credenciais gerais — o capability por item é o X-Token do
/// item, que não é token de serviço.
pub fn catalogo_servico() -> Catalogo {
    Catalogo::novo(
        "fuxico",
        vec![
            Escopo {
                id: "files.read".into(),
                rotulo: "Ler e listar arquivos".into(),
                descricao: "Lê a lista de arquivos do Fuxico (GET /list).".into(),
                risco: Risco::Leitura,
                restricoes: Vec::new(),
            },
            Escopo {
                id: "files.write".into(),
                rotulo: "Enviar e publicar arquivos".into(),
                descricao: "Envia arquivos, documentos e gists e encurta URLs \
                            (POST / e POST /api/gist)."
                    .into(),
                risco: Risco::Escrita,
                restricoes: Vec::new(),
            },
            Escopo {
                id: "admin".into(),
                rotulo: "Administração completa".into(),
                descricao: "Tudo o que os demais escopos permitem, mais as APIs \
                            do painel: usuárias, itens, estatísticas e \
                            GET /api/me como administradora."
                    .into(),
                risco: Risco::Admin,
                restricoes: Vec::new(),
            },
        ],
    )
    .expect("catálogo de escopos do Fuxico é válido")
}

fn config_servico() -> ConfigServico {
    ConfigServico::nova(PREFIXO_TOKEN_SERVICO, catalogo_servico())
        .expect("configuração de serviço do Fuxico é válida")
}

fn novo_servico(loja: LojaSqlite) -> ServicoFuxico {
    ServicoTokens::novo(config_servico(), loja, EntropiaSO, RelogioSistema)
}

/// Identidades de serviço que uma sessão admin pode gerenciar pela
/// API de gestão (regra 9 do contrato: admin gerencia identidades
/// de serviço, nunca tokens de outras humanas).
const IDENTIDADES_SERVICO: [&str; 2] = ["blau", "agy"];

struct Estado {
    cfg: Config,
    db: Db,
    /// Núcleo local da Cara-Crachá sobre a mesma loja da gestão:
    /// valida os tokens de serviço no `resolve_auth` e registra os
    /// usos na auditoria da crate.
    tokens: Mutex<ServicoFuxico>,
}

impl Estado {
    fn caminho_arquivo(&self, nome: &str) -> PathBuf {
        let base = nome.rsplit('/').next().unwrap_or(nome);
        self.cfg.files_dir.join(base)
    }

    /// `Storage::deleteItemFiles` do PHP: arquivo, HTML/PDF assados,
    /// pasta de assets/gist, zip e repo do item.
    fn apagar_arquivos_item(&self, item: &Item) {
        if let Some(fp) = &item.file_path {
            if !fp.is_empty() {
                let _ = std::fs::remove_file(self.caminho_arquivo(fp));
            }
        }
        for extra in [
            format!("{}.html", item.slug),
            format!("{}.pdf", item.slug),
            format!("{}.zip", item.slug),
        ] {
            let _ = std::fs::remove_file(self.caminho_arquivo(&extra));
        }
        for dir in [
            format!("{}_assets", item.slug),
            format!("{}_gist", item.slug),
        ] {
            let _ = std::fs::remove_dir_all(self.cfg.files_dir.join(dir));
        }
        let _ = std::fs::remove_dir_all(
            self.cfg
                .data_dir
                .join("repos")
                .join(format!("{}.git", item.slug)),
        );
    }

    /// Espelho do `resolveAuth` do PHP, com o ramo da Cara-Crachá
    /// (#91) na frente: Authorization, ou `token` do formulário/
    /// query quando o cabeçalho falta ou vem vazio; prefixo
    /// `Bearer ` removido. Token com o prefixo do Fuxico é
    /// audiência nossa e decide aqui — válido vira identidade de
    /// máquina com os escopos do token (e o uso entra na auditoria
    /// da crate, com a rota); inválido, expirado ou revogado é
    /// `None` (401 na borda), **sem** cair para ficha mestre ou
    /// usuária. Sem o prefixo, vale o legado: ficha mestre primeiro,
    /// depois a tabela `users`.
    fn resolve_auth(
        &self,
        headers: &HeaderMap,
        form: &Formulario,
        query: &HashMap<String, String>,
        rota: &str,
    ) -> Option<Quem> {
        let mut token: Option<String> = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        if token
            .as_deref()
            .map(|t| t.trim().is_empty())
            .unwrap_or(true)
        {
            token = form
                .get("token")
                .map(|s| s.to_string())
                .or_else(|| query.get("token").cloned());
        }
        let token = token?;
        self.autenticar_token(&token, rota)
    }

    /// A cadeia de decisão do `resolveAuth` do PHP sobre um token
    /// já extraído: prefixo `Bearer ` removido, vazio não
    /// autentica; token com o prefixo do Fuxico decide na
    /// Cara-Crachá, sem fallback; depois a ficha mestre e a
    /// tabela `users`. As rotas git chamam isto direto com o
    /// token das credenciais Basic/Bearer e com o cabeçalho cru
    /// (o `getGitAuthCredentials` do PHP não consulta formulário
    /// nem query).
    fn autenticar_token(&self, token_bruto: &str, rota: &str) -> Option<Quem> {
        let cfg = &self.cfg;
        let db = &self.db;
        let token = token_bruto.trim();
        let token = token
            .strip_prefix("Bearer ")
            .map(|r| r.trim())
            .unwrap_or(token);
        if token.is_empty() {
            return None;
        }
        if token.starts_with(PREFIXO_TOKEN_SERVICO) {
            let mut servico = self.tokens.lock().ok()?;
            return match servico.verificar(token) {
                Ok(Verificacao::Valido(v)) => {
                    let _ = servico.registrar_acesso(&v, rota, None);
                    let role = if v.tem_escopo("admin") {
                        "admin"
                    } else {
                        "service"
                    };
                    Some(Quem {
                        role: role.into(),
                        user_id: None,
                        username: v.dona.clone(),
                        is_master: false,
                        servico: Some(v),
                    })
                }
                _ => None,
            };
        }
        if ficha_aceita(&cfg.auth_tokens, token) {
            return Some(Quem {
                role: "admin".into(),
                user_id: None,
                username: "mestre".into(),
                is_master: true,
                servico: None,
            });
        }
        db.find_user_by_token(token).map(|u| Quem {
            role: u.role,
            user_id: Some(u.id),
            username: u.username,
            is_master: false,
            servico: None,
        })
    }

    /// `App::purgeExpired` do PHP: roda no começo de todo pedido.
    fn purgar_expirados(&self) {
        for item in self.db.expired_items(agora()) {
            self.apagar_arquivos_item(&item);
            self.db.delete_by_slug(&item.slug);
        }
    }
}

// ---------- Git HTTP (#81) ----------

/// `base64_decode` do PHP sem o modo estrito: caracteres fora do
/// alfabeto são ignorados.
fn decodificar_base64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut nbits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        acc = (acc << 6) | v as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((acc >> nbits) as u8);
        }
    }
    out
}

/// O resto do cabeçalho depois de `<esquema><espaços>`, com o
/// esquema sem distinção de caso — os `#^Basic\s+(.+)$#i` e
/// `#^Bearer\s+(.+)$#i` do `getGitAuthCredentials` do PHP.
fn prefixo_esquema<'a>(header: &'a str, esquema: &str) -> Option<&'a str> {
    let (ini, resto) = header.split_at_checked(esquema.len())?;
    if !ini.eq_ignore_ascii_case(esquema) {
        return None;
    }
    let resto = resto.trim_start_matches([' ', '\t']);
    if resto.is_empty() {
        None
    } else {
        Some(resto)
    }
}

/// `App::getGitAuthCredentials` do PHP: Basic decodifica
/// usuário:senha (o SAPI entrega o mesmo par em
/// `PHP_AUTH_USER`/`PHP_AUTH_PW`), Bearer põe o segredo na
/// senha; o token apresentado é a senha, ou o usuário quando a
/// senha é vazia. A autenticação tenta o token e, em último
/// caso, o cabeçalho cru inteiro. Devolve (token, auth).
fn credenciais_git(st: &Estado, headers: &HeaderMap, rota: &str) -> (String, Option<Quem>) {
    let header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let mut usuario = String::new();
    let mut senha = String::new();
    if let Some(resto) = prefixo_esquema(header, "Basic") {
        let texto = texto_fonte(&decodificar_base64(resto));
        match texto.split_once(':') {
            Some((u, p)) => {
                usuario = u.to_string();
                senha = p.to_string();
            }
            None => usuario = texto,
        }
    } else if let Some(resto) = prefixo_esquema(header, "Bearer") {
        senha = resto.to_string();
    }
    let token = if !senha.is_empty() { senha } else { usuario };
    let auth = st
        .autenticar_token(&token, rota)
        .or_else(|| st.autenticar_token(header, rota));
    (token, auth)
}

/// Admin ou dona do item, nas regras do GitBackend: dona é a
/// usuária do item (o `user_id` igual, inclusive `null` de
/// mestre/serviço contra item sem dona) ou quem apresenta o
/// X-Token do item.
fn git_admin_ou_dona(auth: &Option<Quem>, token: &str, item: &Item) -> bool {
    let eh_admin = auth.as_ref().map(|a| a.role == "admin").unwrap_or(false);
    let eh_dona = auth
        .as_ref()
        .map(|a| a.user_id == item.user_id)
        .unwrap_or(false)
        || (!token.is_empty() && token == item.x_token);
    eh_admin || eh_dona
}

/// Assa a página da criação (e do push-to-create): o PHP chama
/// o render com o array literal `['has_commits' => false]` —
/// sem metadados reais, o tamanho sai 0.0 KB mesmo com o
/// esqueleto do repo em disco (quirk fiel).
fn assar_pagina_repo_vazia(
    st: &Estado,
    slug: &str,
    titulo: &str,
    criado_em: i64,
    headers: &HeaderMap,
) {
    let pagina = git::renderizar_pagina(
        &git::MetadadosRepo::vazio(),
        &git::OpcoesRepo {
            titulo: Some(titulo.to_string()),
            slug: Some(slug.to_string()),
            tema_padrao: None,
            criado_em: Some(criado_em),
            base_url: Some(base_url(&st.cfg, headers)),
        },
    );
    let _ = std::fs::write(st.caminho_arquivo(&format!("{slug}.html")), pagina);
}

/// Assa a página do repositório em `files/<slug>.html`, como os
/// `RepoRenderer::render(...)` + `file_put_contents` do PHP.
fn assar_pagina_repo(st: &Estado, slug: &str, titulo: &str, criado_em: i64, headers: &HeaderMap) {
    let repo = st.cfg.data_dir.join("repos").join(format!("{slug}.git"));
    let meta = git::metadados(&repo);
    let pagina = git::renderizar_pagina(
        &meta,
        &git::OpcoesRepo {
            titulo: Some(titulo.to_string()),
            slug: Some(slug.to_string()),
            tema_padrao: None,
            criado_em: Some(criado_em),
            base_url: Some(base_url(&st.cfg, headers)),
        },
    );
    let _ = std::fs::write(st.caminho_arquivo(&format!("{slug}.html")), pagina);
}

/// A resposta do anúncio `info/refs`: corpo do [`git::anuncio_refs`]
/// com o Content-Type do serviço e o trio de cache do PHP.
fn anuncio_resp(repo: &std::path::Path, servico: &str) -> Response {
    Resp::nova(
        StatusCode::OK,
        &format!("application/x-{servico}-advertisement"),
        git::anuncio_refs(repo, servico),
    )
    .com_header(
        "cache-control",
        "no-cache, no-store, max-age=0, must-revalidate",
    )
    .com_header("pragma", "no-cache")
    .com_header("expires", "Fri, 01 Jan 1980 00:00:00 GMT")
    .into_response()
}

/// O 401 com desafio Basic das rotas git: o PHP só manda o
/// `WWW-Authenticate` e o corpo — o Content-Type é o padrão do
/// SAPI (`text/html; charset=UTF-8`).
fn git_401_desafio(corpo: &str) -> Response {
    Resp::nova(
        StatusCode::UNAUTHORIZED,
        "text/html; charset=UTF-8",
        corpo.as_bytes().to_vec(),
    )
    .com_header("www-authenticate", "Basic realm=\"Fuxico Git\"")
    .into_response()
}

/// `GitBackend::handleInfoRefs` do PHP.
fn git_info_refs(
    st: &Arc<Estado>,
    slug: &str,
    repo: &std::path::Path,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response {
    let servico = query.get("service").map(|s| s.as_str()).unwrap_or("");
    match servico {
        "git-upload-pack" => {
            if !repo.is_dir() {
                return plain(StatusCode::NOT_FOUND, "Repository not found\n");
            }
            anuncio_resp(repo, servico)
        }
        "git-receive-pack" => {
            let item = st.db.find_by_slug(slug);
            // Nomes reservados (#107): o push-to-create era o
            // único caminho de criação que não consultava o
            // `slug_taken` — slug reservado sem item é o 404 de
            // repo inexistente e nada é criado, com qualquer
            // opção ligada ou não.
            if item.is_none() && st.db.slug_taken(slug) {
                return plain(StatusCode::NOT_FOUND, "Repository not found\n");
            }
            let rota = format!("GET /{slug}.git/info/refs");
            let (token, auth) = credenciais_git(st, headers, &rota);
            if let Some(it) = &item {
                if !git_admin_ou_dona(&auth, &token, it) {
                    return git_401_desafio("Authentication required\n");
                }
                return anuncio_resp(repo, servico);
            }
            // Push-to-create: sem item, quem se autentica cria o
            // repo com o X-Token sendo o token apresentado.
            if token.is_empty() {
                return git_401_desafio("Authentication required to create repository\n");
            }
            if !st.cfg.public_mode && auth.is_none() {
                return plain(StatusCode::UNAUTHORIZED, "Unauthorized\n");
            }
            let _ = git::init_bare_repo(repo);
            let agora_i = agora();
            let novo = NovoItem {
                slug: slug.to_string(),
                original_name: Some(format!("{slug}.git")),
                tipo: "git".into(),
                target_url: None,
                file_path: Some(format!("{slug}.git")),
                mime_type: Some("application/x-git".into()),
                size: 0,
                x_token: token.clone(),
                is_oneshot: false,
                expires_at: None,
                user_id: auth.as_ref().and_then(|a| a.user_id.clone()),
                data: None,
            };
            st.db.create_item(&novo, &hex_aleatorio(8), agora_i);
            assar_pagina_repo_vazia(st, slug, &format!("{slug}.git"), agora_i, headers);
            anuncio_resp(repo, servico)
        }
        _ => plain(StatusCode::BAD_REQUEST, "Invalid git service\n"),
    }
}

/// O corpo do RPC, com o inflate do filtro zlib do PHP quando o
/// cliente declara `Content-Encoding: gzip`.
fn corpo_rpc(headers: &HeaderMap, corpo: &[u8]) -> Vec<u8> {
    let gzip = headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().eq_ignore_ascii_case("gzip"))
        .unwrap_or(false);
    if gzip {
        git::inflar(corpo)
    } else {
        corpo.to_vec()
    }
}

/// `GitBackend::handleGitRoute` do PHP: `info/refs` (qualquer
/// método) e os dois RPC (só POST; o despacho já reescreveu
/// HEAD como GET).
fn tratar_git_http(
    st: &Arc<Estado>,
    slug: &str,
    acao: &str,
    method: &Method,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    corpo: &[u8],
) -> Response {
    let repo = st.cfg.data_dir.join("repos").join(format!("{slug}.git"));
    if acao == "info/refs" {
        return git_info_refs(st, slug, &repo, query, headers);
    }
    if *method != Method::POST {
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
    }
    if acao == "git-upload-pack" {
        if !repo.is_dir() {
            return plain(StatusCode::NOT_FOUND, "Repository not found\n");
        }
        let (saida, _) = git::rpc(&repo, "git-upload-pack", &corpo_rpc(headers, corpo));
        return Resp::nova(
            StatusCode::OK,
            "application/x-git-upload-pack-result",
            saida,
        )
        .com_header(
            "cache-control",
            "no-cache, no-store, max-age=0, must-revalidate",
        )
        .com_header("pragma", "no-cache")
        .into_response();
    }
    // git-receive-pack: a autenticação vem antes de qualquer
    // checagem de existência.
    let item = st.db.find_by_slug(slug);
    let rota = format!("POST /{slug}.git/git-receive-pack");
    let (token, auth) = credenciais_git(st, headers, &rota);
    let autorizado = match &item {
        Some(it) => git_admin_ou_dona(&auth, &token, it),
        None => auth.as_ref().map(|a| a.role == "admin").unwrap_or(false),
    };
    if !autorizado {
        return plain(StatusCode::UNAUTHORIZED, "Unauthorized\n");
    }
    if !repo.is_dir() {
        return plain(StatusCode::NOT_FOUND, "Repository not found\n");
    }
    let (saida, codigo) = git::rpc(&repo, "git-receive-pack", &corpo_rpc(headers, corpo));
    if codigo == Some(0) {
        if let Some(it) = &item {
            // O rebake do push usa `original_name ?? "<slug>.git"`
            // (o `??` do PHP: string vazia fica vazia).
            let titulo = it
                .original_name
                .clone()
                .unwrap_or_else(|| format!("{slug}.git"));
            assar_pagina_repo(st, slug, &titulo, it.created_at, headers);
            let meta = git::metadados(&repo);
            st.db.update_content_size(slug, meta.tamanho);
        }
    }
    Resp::nova(
        StatusCode::OK,
        "application/x-git-receive-pack-result",
        saida,
    )
    .com_header(
        "cache-control",
        "no-cache, no-store, max-age=0, must-revalidate",
    )
    .com_header("pragma", "no-cache")
    .into_response()
}

/// O `(string)` do PHP sobre o campo do corpo da API (escalares);
/// ausente ou nulo devolve `None`.
fn valor_texto(campo: &Campo) -> Option<String> {
    match campo {
        Campo::Ausente => None,
        Campo::Json(proto::JsonVal::Null) => None,
        Campo::Json(v) => Some(v.php_string()),
        Campo::Texto(s) => Some(s.clone()),
    }
}

/// O `is_string($data[campo])` do PHP: só texto de verdade —
/// string JSON ou campo de formulário.
fn valor_string(campo: &Campo) -> Option<String> {
    match campo {
        Campo::Json(proto::JsonVal::Str(s)) => Some(s.clone()),
        Campo::Texto(s) => Some(s.clone()),
        _ => None,
    }
}

/// `preg_replace('/[^\w\-]/', '-', $name)` do PHP, byte a byte:
/// `[A-Za-z0-9_-]` fica, todo o resto vira `-`.
fn higienizar_slug_git(nome: &str) -> String {
    nome.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                b as char
            } else {
                '-'
            }
        })
        .collect()
}

/// `App::handleGitApi` do PHP: `POST /api/git` cria o repo bare
/// e o item, assa a página vazia e devolve o JSON pretty com o
/// X-Token também no cabeçalho `x-token`.
fn api_git(st: &Arc<Estado>, auth: &Option<Quem>, headers: &HeaderMap, corpo: &[u8]) -> Response {
    let cfg = &st.cfg;
    let dados = CorpoApi::novo(headers, corpo, RegraCorpo::Padrao);
    let nome = valor_string(&dados.campo("name")).or_else(|| valor_string(&dados.campo("slug")));
    let slug = match nome.as_deref() {
        Some(n) if !n.is_empty() => higienizar_slug_git(n),
        _ => gerar_slug(&st.db, false, cfg),
    };
    if slug.is_empty() || st.db.slug_taken(&slug) {
        return json_resp(
            StatusCode::CONFLICT,
            "{\"error\":\"Slug already exists or is invalid\"}".into(),
            false,
        );
    }
    let token = match valor_string(&dados.campo("token")) {
        Some(t) if !t.is_empty() => t,
        _ => hex_aleatorio(16),
    };
    let expires =
        valor_texto(&dados.campo("expire")).or_else(|| valor_texto(&dados.campo("expires")));
    let expires_at = proto::parse_expiration(expires.as_deref(), agora());
    let repo = cfg.data_dir.join("repos").join(format!("{slug}.git"));
    if !git::init_bare_repo(&repo) {
        return json_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            "{\"error\":\"Failed to initialize git repository\"}".into(),
            false,
        );
    }
    let original = nome
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| slug.clone());
    let agora_i = agora();
    let novo = NovoItem {
        slug: slug.clone(),
        original_name: Some(original.clone()),
        tipo: "git".into(),
        target_url: None,
        file_path: Some(format!("{slug}.git")),
        mime_type: Some("application/x-git".into()),
        size: 0,
        x_token: token.clone(),
        is_oneshot: false,
        expires_at,
        user_id: auth.as_ref().and_then(|a| a.user_id.clone()),
        data: None,
    };
    st.db.create_item(&novo, &hex_aleatorio(8), agora_i);
    // O assado da criação usa o título "{$slug}.git", como no PHP
    // — não o `original_name` (que só aparece nos rebakes).
    assar_pagina_repo_vazia(st, &slug, &format!("{slug}.git"), agora_i, headers);
    let base = base_url(cfg, headers);
    let corpo_json = format!(
        "{{\n    \"success\": true,\n    \"slug\": \"{}\",\n    \"clone_url\": \"{}\",\n    \"web_url\": \"{}\",\n    \"x_token\": \"{}\",\n    \"expires_at\": {}\n}}",
        proto::json_escape_sem_barra(&slug),
        proto::json_escape_sem_barra(&format!("{base}/{slug}.git")),
        proto::json_escape_sem_barra(&format!("{base}/{slug}")),
        proto::json_escape_sem_barra(&token),
        expires_at
            .map(|v| v.to_string())
            .unwrap_or_else(|| "null".into()),
    );
    Resp::nova(StatusCode::OK, "application/json", corpo_json.into_bytes())
        .com_header("x-token", &token)
        .into_response()
}

/// O nome do ZIP de um item git: `original_name` (ou o slug)
/// com `[^\w\-]` virando `_`, byte a byte, mais `.zip`.
fn nome_zip_git(item: &Item) -> String {
    let base = item.original_name.as_deref().unwrap_or(&item.slug);
    let limpo: String = base
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    format!("{limpo}.zip")
}

// ---------- raiz ----------

async fn raiz_any(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    corpo: Bytes,
) -> Response {
    st.purgar_expirados();
    // O PHP trata HEAD como GET no roteador.
    if method == Method::GET || method == Method::HEAD {
        let lang = detect_lang(&q, &headers, &st.cfg);
        // Site na raiz (#107): com `FUXICO_SITE_HTML` configurada,
        // a raiz é só o HTML da operadora, pra qualquer Accept —
        // a Web UI mora em `/fux`. Arquivo ilegível é o 404 da
        // casa (fail-closed: a raiz nunca cai de volta pra Web UI).
        if let Some(caminho_html) = &st.cfg.site_html {
            return match std::fs::read(caminho_html) {
                Ok(bytes) => {
                    Resp::nova(StatusCode::OK, "text/html; charset=UTF-8", bytes).into_response()
                }
                Err(_) => item_404(lang, &headers),
            };
        }
        if wants_html(&headers) {
            return html(StatusCode::OK, webui(lang, &st.cfg));
        }
        return plain(StatusCode::OK, &banner(lang, &base_url(&st.cfg, &headers)));
    }
    if method == Method::POST {
        return upload(&st, &q, &headers, &corpo).await;
    }
    plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n")
}

/// `App::handleUpload` do PHP, fatia #77: arquivo multipart e encurtar.
/// A marca de documento (`doc`) é da fatia #79: assa o HTML na
/// criação e guarda os `assets[]`. Gist (`files[]`/`type=gist`),
/// busca remota e resenha são fatias próprias e respondem 501 aqui.
async fn upload(
    st: &Arc<Estado>,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    corpo: &[u8],
) -> Response {
    let cfg = &st.cfg;
    let form = proto::parse_corpo(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        corpo,
    );
    let auth = st.resolve_auth(headers, &form, query, "POST /");
    if !cfg.public_mode && auth.is_none() {
        return Resp::texto_charset(
            StatusCode::UNAUTHORIZED,
            "401 Unauthorized: Ficha ou token de acesso inválido ou ausente. Esta instância é privada. Envie o token via 'Authorization: Bearer <token>' ou use 'fux -t <ficha>'.\n",
        )
        .into_response();
    }
    // Token de serviço sem o escopo de escrita: 403 (#91).
    if let Some(a) = &auth {
        if a.servico.is_some() && !a.tem_escopo("files.write") {
            return Resp::texto_charset(
                StatusCode::FORBIDDEN,
                "403 Forbidden: token de serviço fora do escopo files.write.\n",
            )
            .into_response();
        }
    }
    let user_id = auth.as_ref().and_then(|a| a.user_id.clone());

    let is_secret = form.tem("secret") || query.contains_key("secret");
    let oneshot = form.tem("oneshot")
        || form.tem("oneshot_url")
        || form.arquivo("oneshot").is_some()
        || headers
            .get("oneshot")
            .and_then(|v| v.to_str().ok())
            .map(php_filter_bool)
            .unwrap_or(false);
    let expire_param = form
        .get("expires")
        .or_else(|| form.get("expire"))
        .map(|s| s.to_string())
        .or_else(|| {
            headers
                .get("expire")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        });
    let expires_at = proto::parse_expiration(expire_param.as_deref(), agora());

    let custom_name = form
        .get("customName")
        .or_else(|| form.get("custom_name"))
        .or_else(|| form.get("name"))
        .map(|s| s.to_string())
        .or_else(|| {
            headers
                .get("filename")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        })
        .unwrap_or_default()
        .trim()
        .to_string();

    // Slug e extensão customizada, como no PHP.
    let mut custom_ext = String::new();
    let slug = if !custom_name.is_empty() {
        let ext = mime::extensao(&custom_name);
        let base = mime::nome_sem_extensao(&custom_name);
        let limpa: String = base
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let limpa = limpa.trim_matches('-').to_string();
        if !ext.is_empty() {
            custom_ext = ext;
        }
        let candidata = if limpa.is_empty() {
            gerar_slug(&st.db, is_secret, cfg)
        } else {
            limpa
        };
        if st.db.slug_taken(&candidata) {
            let existente = st.db.find_by_slug(&candidata);
            let eh_dona = existente
                .as_ref()
                .map(|e| {
                    auth.as_ref()
                        .map(|a| {
                            a.is_master
                                || (e.user_id.is_some()
                                    && a.user_id.is_some()
                                    && e.user_id == a.user_id)
                        })
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            match (existente, eh_dona) {
                (Some(ex), true) => {
                    st.apagar_arquivos_item(&ex);
                    st.db.delete_by_slug(&ex.slug);
                }
                _ => {
                    return Resp::texto(
                        StatusCode::CONFLICT,
                        &format!("Error: Name '{custom_name}' is already taken or invalid.\n"),
                    )
                    .into_response();
                }
            }
        }
        candidata
    } else {
        gerar_slug(&st.db, is_secret, cfg)
    };

    let x_token = hex_aleatorio(16);

    // 0. Gist multi-arquivo (#79): `files[]`/`files` no multipart
    // ou `type=gist`, como o `handleGistUpload` do PHP.
    // O PHP só roteia pra gist com `files` em ARRAY (partes
    // `files[]`) ou `type=gist`: parte `files` sem colchetes cai no
    // fluxo comum (o `$_FILES['files']` dela não é array).
    let eh_gist = form
        .partes
        .iter()
        .any(|p| p.name == "files[]" && p.filename.is_some())
        || form.get("type") == Some("gist");
    if eh_gist {
        return upload_gist(
            st,
            &form,
            &slug,
            &x_token,
            oneshot,
            expires_at,
            &custom_name,
            user_id.as_deref(),
            headers,
        );
    }

    // 1. Arquivo: campo `file` ou o campo `oneshot` do rustypaste.
    let arquivo = form.arquivo("file").or_else(|| form.arquivo("oneshot"));
    if let Some(arq) = arquivo {
        let nome_arq = arq.filename.clone().unwrap_or_default();
        let efetivo = if !custom_ext.is_empty() {
            format!("{slug}.{custom_ext}")
        } else {
            nome_arq.clone()
        };
        let validacao = mime::validar(&arq.data, &efetivo, cfg.max_upload_size);
        if !validacao.valid {
            return Resp::texto(
                StatusCode::BAD_REQUEST,
                &format!("Error: {}\n", validacao.error.unwrap_or_default()),
            )
            .into_response();
        }
        let ext = if !custom_ext.is_empty() {
            custom_ext.clone()
        } else {
            mime::extensao(&nome_arq)
        };
        let alvo = if ext.is_empty() {
            slug.clone()
        } else {
            format!("{slug}.{ext}")
        };
        if std::fs::create_dir_all(&cfg.files_dir).is_err()
            || std::fs::write(st.caminho_arquivo(&alvo), &arq.data).is_err()
        {
            return Resp::texto(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error storing uploaded file.\n",
            )
            .into_response();
        }

        // Marca de documento do PHP: `doc` no POST ou na query,
        // `render` em {true,1,md,markdown,doc}, `type=doc` ou o
        // cabeçalho `Fuxico-Doc` verdadeiro — e a fonte precisa
        // ser Markdown (extensão `md` ou o mime do validador).
        let render_doc = form
            .get("render")
            .map(|r| ["true", "1", "md", "markdown", "doc"].contains(&r.to_lowercase().as_str()))
            .unwrap_or(false);
        let marca_doc = form.tem("doc")
            || query.contains_key("doc")
            || render_doc
            || form.get("type") == Some("doc")
            || headers
                .get("fuxico-doc")
                .and_then(|v| v.to_str().ok())
                .map(php_filter_bool)
                .unwrap_or(false);
        let eh_markdown = ext == "md"
            || ["text/markdown", "text/x-markdown", "text/plain"]
                .contains(&validacao.mime.as_str());
        let eh_doc = marca_doc && eh_markdown;

        let mut dados_item: Option<String> = None;
        if eh_doc {
            let tema = if form
                .get("theme")
                .map(|t| t.to_lowercase() == "acad")
                .unwrap_or(false)
            {
                "acad"
            } else {
                "zine"
            };
            let opcoes = markdown::OpcoesMarkdown {
                titulo: Some(mime::nome_sem_extensao(&nome_arq)),
                slug: Some(slug.clone()),
                nome_original: Some(nome_arq.clone()),
                tema_padrao: Some(tema.to_string()),
                criado_em: Some(agora()),
                ..Default::default()
            };
            let assado = markdown::renderizar_pagina(&texto_fonte(&arq.data), &opcoes);
            let _ = std::fs::write(st.caminho_arquivo(&format!("{slug}.html")), assado);
            let _ = std::fs::remove_file(st.caminho_arquivo(&format!("{slug}.pdf")));
            // Assets anexados (`assets[]`): cada um pelo nome base
            // em `<slug>_assets/`, como o PHP.
            let assets: Vec<&proto::Parte> = form
                .partes
                .iter()
                .filter(|p| {
                    p.name == "assets[]"
                        && p.filename
                            .as_deref()
                            .map(|f| !f.is_empty())
                            .unwrap_or(false)
                })
                .collect();
            if !assets.is_empty() {
                let dir = cfg.files_dir.join(format!("{slug}_assets"));
                let _ = std::fs::create_dir_all(&dir);
                for parte in assets {
                    let nome = parte
                        .filename
                        .as_deref()
                        .unwrap_or("")
                        .rsplit('/')
                        .next()
                        .unwrap_or("");
                    if !nome.is_empty() {
                        let _ = std::fs::write(dir.join(nome), &parte.data);
                    }
                }
            }
            dados_item = Some(format!("{{\"theme\":\"{tema}\"}}"));
        }

        let novo = NovoItem {
            slug: slug.clone(),
            original_name: Some(nome_arq.clone()),
            tipo: if eh_doc { "doc".into() } else { "file".into() },
            target_url: None,
            file_path: Some(alvo),
            mime_type: Some(if eh_doc {
                "text/markdown".into()
            } else {
                validacao.mime.clone()
            }),
            size: arq.data.len() as i64,
            x_token: x_token.clone(),
            is_oneshot: oneshot,
            expires_at,
            user_id,
            data: dados_item,
        };
        st.db.create_item(&novo, &hex_aleatorio(8), agora());
        let url_ext = if eh_doc || ext.is_empty() {
            String::new()
        } else {
            format!(".{ext}")
        };
        return Resp::texto(
            StatusCode::OK,
            &format!("{}/{}{}\n", base_url(cfg, headers), slug, url_ext),
        )
        .com_header("x-token", &x_token)
        .into_response();
    }

    // 2. Encurtar URL (nativo). Busca remota e resenha: fatias próprias.
    let url_candidata = form
        .get("shorten")
        .or_else(|| form.get("url"))
        .map(|s| s.to_string());
    let eh_remoto =
        form.tem("remote") || (form.tem("url") && !form.tem("shorten") && form.tem("fetch"));
    if eh_remoto && url_candidata.is_some() {
        return nao_portada();
    }
    if let Some(url) = url_candidata {
        if !url_valida(&url) {
            return Resp::texto(StatusCode::BAD_REQUEST, "Error: Invalid URL format.\n")
                .into_response();
        }
        if form.tem("resenha") || form.tem("distill") {
            return nao_portada();
        }
        let novo = NovoItem {
            slug: slug.clone(),
            original_name: Some(url.clone()),
            tipo: "url".into(),
            target_url: Some(url.clone()),
            file_path: None,
            mime_type: Some("text/plain".into()),
            size: url.len() as i64,
            x_token: x_token.clone(),
            is_oneshot: oneshot,
            expires_at,
            user_id,
            data: None,
        };
        st.db.create_item(&novo, &hex_aleatorio(8), agora());
        return Resp::texto(
            StatusCode::OK,
            &format!("{}/{}\n", base_url(cfg, headers), slug),
        )
        .com_header("x-token", &x_token)
        .into_response();
    }

    Resp::texto(
        StatusCode::BAD_REQUEST,
        "Bad Request: No file or URL provided.\n",
    )
    .into_response()
}

/// O `basename` do PHP em Linux: sem barras finais, o trecho
/// depois da última `/`.
fn nome_base(caminho: &str) -> &str {
    let sem_barra = caminho.trim_end_matches('/');
    sem_barra.rsplit('/').next().unwrap_or(sem_barra)
}

/// Insere num mapa ordenado com a semântica do array associativo
/// do PHP: chave repetida troca o valor e mantém a posição.
fn mapa_inserir(mapa: &mut Vec<(String, Vec<u8>)>, nome: String, conteudo: Vec<u8>) {
    if let Some(par) = mapa.iter_mut().find(|(n, _)| *n == nome) {
        par.1 = conteudo;
    } else {
        mapa.push((nome, conteudo));
    }
}

/// Os arquivos de um gist a partir do formulário, como o
/// `handleGistUpload`/`handleGistApi` do PHP coletam de
/// `$_FILES`: as partes `files[]`/`files` pelo nome base; sem
/// nenhuma, o campo `file` único pelo nome cru.
fn coletar_arquivos_gist(form: &Formulario) -> Vec<(String, Vec<u8>)> {
    let mut arquivos: Vec<(String, Vec<u8>)> = Vec::new();
    let tem_files = form
        .partes
        .iter()
        .any(|p| p.name == "files[]" && p.filename.is_some());
    if tem_files {
        for parte in &form.partes {
            if parte.name != "files[]" {
                continue;
            }
            let Some(nome) = parte.filename.as_deref() else {
                continue;
            };
            if nome.is_empty() {
                continue;
            }
            mapa_inserir(
                &mut arquivos,
                nome_base(nome).to_string(),
                parte.data.clone(),
            );
        }
    } else if let Some(parte) = form.arquivo("file") {
        let nome = parte.filename.clone().unwrap_or_default();
        mapa_inserir(&mut arquivos, nome, parte.data.clone());
    }
    arquivos
}

/// A limpeza de nome do `Storage::storeGistFiles`: remove `../` e
/// `..\`, apara barras/backslashes à esquerda e troca cada byte
/// fora de `[\w\-.\/]` por `_` (sem `/u`: byte a byte).
fn limpar_nome_gist(nome: &str) -> String {
    let sem_travessia = nome.replace("../", "").replace("..\\", "");
    let aparado = sem_travessia.trim_start_matches(['/', '\\']);
    let limpo: Vec<u8> = aparado
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/') {
                b
            } else {
                b'_'
            }
        })
        .collect();
    let s = String::from_utf8_lossy(&limpo).into_owned();
    if s.is_empty() {
        "file".to_string()
    } else {
        s
    }
}

/// `Storage::storeGistFiles`: grava cada arquivo em
/// `files/<slug>_gist/<nome limpo>`, criando subpastas.
fn gravar_arquivos_gist(st: &Estado, slug: &str, arquivos: &[(String, Vec<u8>)]) {
    let dir = st.cfg.files_dir.join(format!("{slug}_gist"));
    let _ = std::fs::create_dir_all(&dir);
    for (nome, conteudo) in arquivos {
        let limpo = limpar_nome_gist(nome);
        let caminho = dir.join(&limpo);
        if let Some(pai) = caminho.parent() {
            let _ = std::fs::create_dir_all(pai);
        }
        let _ = std::fs::write(&caminho, conteudo);
    }
}

/// `Storage::getGistFiles`: a varredura recursiva do
/// `RecursiveIteratorIterator` **sem ordenação explícita** — a
/// ordem é a da leitura do diretório (folhas na ordem em que
/// aparecem, descendo em subpastas ao encontrá-las), que manda no
/// "primeiro arquivo" do raw, nos blocos do bruto, nas entradas
/// do ZIP e na lista do embed.js.
fn ler_arquivos_gist(st: &Estado, slug: &str) -> Vec<(String, Vec<u8>)> {
    fn varrer(dir: &std::path::Path, prefixo: &str, saida: &mut Vec<(String, Vec<u8>)>) {
        let Ok(leitura) = std::fs::read_dir(dir) else {
            return;
        };
        for entrada in leitura.flatten() {
            let caminho = entrada.path();
            let nome = entrada.file_name().to_string_lossy().into_owned();
            let relativo = if prefixo.is_empty() {
                nome
            } else {
                format!("{prefixo}/{nome}")
            };
            if caminho.is_dir() {
                varrer(&caminho, &relativo, saida);
            } else if caminho.is_file() {
                if let Ok(bytes) = std::fs::read(&caminho) {
                    saida.push((relativo, bytes));
                }
            }
        }
    }
    let mut saida = Vec::new();
    let dir = st.cfg.files_dir.join(format!("{slug}_gist"));
    if dir.is_dir() {
        varrer(&dir, "", &mut saida);
    }
    saida
}

/// `Storage::getGistFile`: um arquivo do gist pelo nome relativo
/// (só a remoção de `../`/`..\` e o aparo à esquerda, sem a troca
/// de caracteres do `storeGistFiles`).
fn ler_arquivo_gist(st: &Estado, slug: &str, nome: &str) -> Option<Vec<u8>> {
    let limpo = nome
        .replace("../", "")
        .replace("..\\", "")
        .trim_start_matches(['/', '\\'])
        .to_string();
    let caminho = st.cfg.files_dir.join(format!("{slug}_gist")).join(limpo);
    if caminho.is_file() {
        std::fs::read(&caminho).ok()
    } else {
        None
    }
}

/// A rota `/<slug>/embed.js` de um gist: o widget do
/// `GistRenderer::renderEmbedJs` sobre os arquivos em disco, com
/// a base do esquema/Host do pedido (o PHP usa `REQUEST_SCHEME` e
/// `HTTP_HOST` crus aqui, não o `getBaseUrl`) e os filtros
/// `?file=`/`?theme=` aparados.
fn embed_gist(
    st: &Estado,
    item: &Item,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response {
    let arquivos = ler_arquivos_gist(st, &item.slug);
    if arquivos.is_empty() {
        return Resp::texto(
            StatusCode::NOT_FOUND,
            "404 Not Found: Nenhum arquivo encontrado.\n",
        )
        .into_response();
    }
    // O PHP lê `$_SERVER['REQUEST_SCHEME'] ?? 'https'`: sem a
    // variável (o caso do `php -S` e de SAPIs que não a preenchem),
    // a base do embed sai `https` — quirk provado na suíte. O
    // `X-Forwarded-Proto` do pedido é o sinal equivalente aqui.
    let esquema = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("https");
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let base = format!("{esquema}://{host}");
    let js = gist::renderizar_embed_js(
        &arquivos,
        &gist::OpcoesEmbed {
            slug: Some(item.slug.clone()),
            base_url: Some(base.clone()),
            tema: query.get("theme").map(|t| t.trim().to_string()),
            arquivo: query.get("file").map(|f| f.trim().to_string()),
            gist_url: Some(format!("{base}/{}", item.slug)),
        },
    );
    Resp::nova(
        StatusCode::OK,
        "application/javascript; charset=UTF-8",
        js.into_bytes(),
    )
    .com_header("cache-control", "public, max-age=300")
    .into_response()
}

/// `Storage::getGistZip`: o `<slug>.zip` em cache quando existe;
/// senão o ZIP (aqui o `montar_zip` em STORE, como no ZIP de
/// pasta) sobre os arquivos na ordem do iterador, gravado em
/// cache. Sem arquivos, `None` — e a rota cai pro GET normal.
fn zip_gist(st: &Estado, slug: &str) -> Option<Vec<u8>> {
    let caminho = st.caminho_arquivo(&format!("{slug}.zip"));
    if caminho.is_file() {
        return std::fs::read(&caminho).ok();
    }
    let arquivos = ler_arquivos_gist(st, slug);
    if arquivos.is_empty() {
        return None;
    }
    let zip = montar_zip(&arquivos, agora());
    let _ = std::fs::write(&caminho, &zip);
    Some(zip)
}

/// Assa o `<slug>.html` de um gist a partir dos arquivos dados
/// (o `GistRenderer::render` + `file_put_contents` do PHP).
#[allow(clippy::too_many_arguments)]
fn assar_gist(
    st: &Estado,
    slug: &str,
    arquivos: &[(String, Vec<u8>)],
    titulo: &str,
    tema: Option<&str>,
    criado_em: i64,
    base: &str,
) {
    let html = gist::renderizar_pagina(
        arquivos,
        &gist::OpcoesGist {
            titulo: Some(titulo.to_string()),
            slug: Some(slug.to_string()),
            tema_padrao: tema.map(|t| t.to_string()),
            criado_em: Some(criado_em),
            base_url: Some(base.to_string()),
        },
    );
    let _ = std::fs::write(st.caminho_arquivo(&format!("{slug}.html")), html);
}

/// O rebake do GET de gist: reassar a partir dos arquivos em
/// disco, com o título `original_name ?: slug`, o `created_at`
/// gravado e **sem** `default_theme` (o reassado sai `zine`).
fn reassar_gist(st: &Estado, item: &Item, headers: &HeaderMap) {
    let arquivos = ler_arquivos_gist(st, &item.slug);
    let titulo = item
        .original_name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| item.slug.clone());
    assar_gist(
        st,
        &item.slug,
        &arquivos,
        &titulo,
        None,
        item.created_at,
        &base_url(&st.cfg, headers),
    );
}

/// Cria o item `type=gist` e assa a página, o trecho comum do
/// `handleGistUpload` e do `handleGistApi` do PHP. Devolve o total
/// de bytes dos arquivos.
#[allow(clippy::too_many_arguments)]
fn criar_gist(
    st: &Estado,
    slug: &str,
    arquivos: &[(String, Vec<u8>)],
    titulo: &str,
    tema: &str,
    x_token: &str,
    oneshot: bool,
    expires_at: Option<i64>,
    user_id: Option<&str>,
    headers: &HeaderMap,
) -> i64 {
    gravar_arquivos_gist(st, slug, arquivos);
    assar_gist(
        st,
        slug,
        arquivos,
        titulo,
        Some(tema),
        agora(),
        &base_url(&st.cfg, headers),
    );
    let total: i64 = arquivos.iter().map(|(_, c)| c.len() as i64).sum();
    let ficha = x_token.to_string();
    let novo = NovoItem {
        slug: slug.to_string(),
        original_name: Some(titulo.to_string()),
        tipo: "gist".into(),
        target_url: None,
        file_path: Some(format!("{slug}.zip")),
        mime_type: Some("application/zip".into()),
        size: total,
        x_token: ficha,
        is_oneshot: oneshot,
        expires_at,
        user_id: user_id.map(|u| u.to_string()),
        data: None,
    };
    st.db.create_item(&novo, &hex_aleatorio(8), agora());
    total
}

/// `App::handleGistUpload` do PHP: o ramo de gist do `POST /`.
#[allow(clippy::too_many_arguments)]
fn upload_gist(
    st: &Arc<Estado>,
    form: &Formulario,
    slug: &str,
    x_token: &str,
    oneshot: bool,
    expires_at: Option<i64>,
    custom_name: &str,
    user_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let arquivos = coletar_arquivos_gist(form);
    if arquivos.is_empty() {
        return Resp::texto(
            StatusCode::BAD_REQUEST,
            "Error: No files provided for Gist.\n",
        )
        .into_response();
    }
    let total: i64 = arquivos.iter().map(|(_, c)| c.len() as i64).sum();
    if total > st.cfg.max_upload_size {
        return Resp::texto(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Error: Gist payload exceeds maximum allowed size.\n",
        )
        .into_response();
    }
    let tema = if form
        .get("theme")
        .map(|t| t.to_lowercase() == "acad")
        .unwrap_or(false)
    {
        "acad"
    } else {
        "zine"
    };
    let titulo = if !custom_name.is_empty() {
        custom_name.to_string()
    } else {
        arquivos
            .first()
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| "Gist".to_string())
    };
    criar_gist(
        st, slug, &arquivos, &titulo, tema, x_token, oneshot, expires_at, user_id, headers,
    );
    // O PHP declara `text/plain` e o SAPI anexa `;charset=UTF-8`
    // sem espaço — o corpo de sucesso do gist sai assim.
    Resp::nova(
        StatusCode::OK,
        "text/plain;charset=UTF-8",
        format!("{}/{}\n", base_url(&st.cfg, headers), slug).into_bytes(),
    )
    .com_header("x-token", x_token)
    .into_response()
}

/// `App::handleGistApi` do PHP: `POST /api/gist` em JSON ou
/// multipart. O portão de autenticação da API já rodou em
/// `tratar_api` (o 401 daqui é o do próprio handler, para o modo
/// público sem ficha — inalcançável no modo privado).
fn api_gist(
    st: &Arc<Estado>,
    auth: &Option<Quem>,
    headers: &HeaderMap,
    corpo: &[u8],
    form: &Formulario,
) -> Response {
    let cfg = &st.cfg;
    if !cfg.public_mode && auth.is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json_erro(
                "Unauthorized",
                "Ficha ou token de acesso inválido ou ausente para publicar gists.",
            ),
            false,
        );
    }
    let user_id = auth.as_ref().and_then(|a| a.user_id.clone());
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let eh_json = content_type.contains("application/json");

    let mut arquivos: Vec<(String, Vec<u8>)> = Vec::new();
    let mut titulo = String::new();
    let mut expires: Option<String> = None;
    let oneshot: bool;
    let secret: bool;
    let mut tema = "zine";

    if eh_json {
        let bruto: &[u8] = if corpo.is_empty() {
            form.get("json").map(|s| s.as_bytes()).unwrap_or(b"")
        } else {
            corpo
        };
        let dados = proto::json_parse(bruto);
        let files = dados.as_ref().and_then(|d| d.get("files")).cloned();
        let files_ok = files.as_ref().map(|f| f.php_nao_vazio()).unwrap_or(false);
        if !files_ok {
            return json_resp(
                StatusCode::BAD_REQUEST,
                "{\"error\":\"Missing or invalid \\\"files\\\" object.\"}".into(),
                false,
            );
        }
        let dados = dados.unwrap();
        if let Some(t) = dados.get("title").or_else(|| dados.get("description")) {
            titulo = t.php_string();
        }
        if let Some(e) = dados.get("expires").or_else(|| dados.get("expiration")) {
            if !matches!(e, proto::JsonVal::Null) {
                expires = Some(e.php_string());
            }
        }
        oneshot = dados
            .get("oneshot")
            .map(|v| v.php_nao_vazio())
            .unwrap_or(false);
        secret = dados
            .get("secret")
            .map(|v| v.php_nao_vazio())
            .unwrap_or(false);
        if let Some(t) = dados.get("theme") {
            if t.php_string().to_lowercase() == "acad" {
                tema = "acad";
            }
        }
        match files.unwrap() {
            proto::JsonVal::Obj(pares) => {
                for (nome, valor) in pares {
                    let conteudo = match valor {
                        proto::JsonVal::Obj(_) | proto::JsonVal::Arr(_) => valor
                            .get("content")
                            .map(|c| c.php_string())
                            .unwrap_or_default(),
                        _ => valor.php_string(),
                    };
                    mapa_inserir(&mut arquivos, nome.clone(), conteudo.into_bytes());
                }
            }
            proto::JsonVal::Arr(itens) => {
                for (i, valor) in itens.iter().enumerate() {
                    let conteudo = match valor {
                        proto::JsonVal::Obj(_) | proto::JsonVal::Arr(_) => valor
                            .get("content")
                            .map(|c| c.php_string())
                            .unwrap_or_default(),
                        _ => valor.php_string(),
                    };
                    mapa_inserir(&mut arquivos, i.to_string(), conteudo.into_bytes());
                }
            }
            _ => {}
        }
    } else {
        arquivos = coletar_arquivos_gist(form);
        titulo = form
            .get("title")
            .or_else(|| form.get("description"))
            .or_else(|| form.get("customName"))
            .unwrap_or("")
            .to_string();
        expires = form.get("expires").map(|s| s.to_string());
        oneshot = form.get("oneshot").map(php_filter_bool).unwrap_or(false);
        secret = form.get("secret").map(php_filter_bool).unwrap_or(false);
        if form
            .get("theme")
            .map(|t| t.to_lowercase() == "acad")
            .unwrap_or(false)
        {
            tema = "acad";
        }
    }

    if arquivos.is_empty() {
        return json_resp(
            StatusCode::BAD_REQUEST,
            "{\"error\":\"No files provided for Gist.\"}".into(),
            false,
        );
    }
    let total: i64 = arquivos.iter().map(|(_, c)| c.len() as i64).sum();
    if total > cfg.max_upload_size {
        return json_resp(
            StatusCode::PAYLOAD_TOO_LARGE,
            "{\"error\":\"Gist payload exceeds maximum allowed size.\"}".into(),
            false,
        );
    }

    let expires_at = proto::parse_expiration(expires.as_deref(), agora());
    let slug = gerar_slug(&st.db, secret, cfg);
    let x_token = hex_aleatorio(16);
    let primeiro = arquivos
        .first()
        .map(|(n, _)| n.clone())
        .unwrap_or_else(|| "Gist".to_string());
    let titulo_final = if titulo.is_empty() {
        primeiro
    } else {
        titulo.clone()
    };
    let total = criar_gist(
        st,
        &slug,
        &arquivos,
        &titulo_final,
        tema,
        &x_token,
        oneshot,
        expires_at,
        user_id.as_deref(),
        headers,
    );

    let base = base_url(cfg, headers);
    let url = format!("{base}/{slug}");
    let aceita = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if eh_json || aceita.contains("application/json") {
        let nomes: Vec<String> = arquivos
            .iter()
            .map(|(n, _)| format!("        \"{}\"", proto::json_escape_sem_barra(n)))
            .collect();
        let corpo_json = format!(
            "{{\n    \"slug\": \"{}\",\n    \"url\": \"{}\",\n    \"raw_url\": \"{}/raw\",\n    \"zip_url\": \"{}/zip\",\n    \"x_token\": \"{}\",\n    \"files\": [\n{}\n    ],\n    \"total_bytes\": {}\n}}",
            proto::json_escape_sem_barra(&slug),
            proto::json_escape_sem_barra(&url),
            proto::json_escape_sem_barra(&url),
            proto::json_escape_sem_barra(&url),
            proto::json_escape_sem_barra(&x_token),
            nomes.join(",\n"),
            total
        );
        return Resp::nova(StatusCode::OK, "application/json", corpo_json.into_bytes())
            .com_header("x-token", &x_token)
            .into_response();
    }
    Resp::nova(
        StatusCode::OK,
        "text/plain;charset=UTF-8",
        format!("{url}\n").into_bytes(),
    )
    .com_header("x-token", &x_token)
    .into_response()
}

/// Aproximação do `filter_var($url, FILTER_VALIDATE_URL)`: esquema,
/// `://` e hospedeiro não vazio, sem espaços.
fn url_valida(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let Some((esquema, resto)) = url.split_once("://") else {
        return false;
    };
    if esquema.is_empty()
        || !esquema
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false)
        || !esquema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    let host = resto.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

// ---------- /list ----------

/// `GET /list` sem ficha válida: o 401 exato do PHP (`App::handleList`),
/// incluindo os escapes `\uXXXX` do `json_encode` padrão.
const LIST_401_BODY: &str = "{\"error\":\"Unauthorized\",\"message\":\"Ficha ou token de acesso inv\\u00e1lido ou ausente. Forne\\u00e7a o token via Authorization: Bearer <token> ou use a flag -t no fux.\"}";

async fn list_any(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    st.purgar_expirados();
    if method != Method::GET && method != Method::HEAD {
        // Como no PHP, /list fora do GET cai na rota de item (slug "list").
        let lang = detect_lang(&q, &headers, &st.cfg);
        return item_404(lang, &headers);
    }
    let form = Formulario::default();
    let auth = st.resolve_auth(&headers, &form, &q, "GET /list");
    let Some(auth) = auth else {
        return Resp::nova(
            StatusCode::UNAUTHORIZED,
            "application/json; charset=UTF-8",
            LIST_401_BODY.as_bytes().to_vec(),
        )
        .into_response();
    };
    // Token de serviço sem o escopo de leitura: 403 (#91).
    if auth.servico.is_some() && !auth.tem_escopo("files.read") {
        return Resp::nova(
            StatusCode::FORBIDDEN,
            "application/json; charset=UTF-8",
            json_erro(
                "Forbidden",
                "403 Proibido: token de serviço fora do escopo files.read.",
            )
            .into_bytes(),
        )
        .into_response();
    }
    let filtro = if auth.role == "member" {
        auth.user_id.as_deref()
    } else {
        None
    };
    let base = base_url(&st.cfg, &headers);
    let mut entradas = Vec::new();
    for item in st.db.list_files(filtro) {
        if item.is_oneshot {
            continue;
        }
        let file_name = item
            .file_path
            .clone()
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| item.slug.clone());
        let url_path = item.file_path.clone().unwrap_or_default();
        let expires = item
            .expires_at
            .map(|e| e.to_string())
            .unwrap_or_else(|| "null".into());
        entradas.push(format!(
            "    {{\n        \"file_name\": \"{}\",\n        \"file_size\": {},\n        \"expires_at\": {},\n        \"url\": \"{}/{}\"\n    }}",
            proto::json_escape_sem_barra(&file_name),
            item.size,
            expires,
            proto::json_escape_sem_barra(&base),
            proto::json_escape_sem_barra(&url_path),
        ));
    }
    let corpo = if entradas.is_empty() {
        "[]".to_string()
    } else {
        format!("[\n{}\n]", entradas.join(",\n"))
    };
    Resp::nova(StatusCode::OK, "application/json", corpo.into_bytes()).into_response()
}

// ---------- download ----------

/// 404 de item inexistente, como o `App::handleItemRoute` do PHP com o
/// banco vazio: texto puro (sempre em pt, como no PHP) ou a página HTML
/// de erro no idioma detectado.
fn item_404(lang: Lang, headers: &HeaderMap) -> Response {
    if wants_html(headers) {
        let body = match lang {
            Lang::Pt => ERROR404_PT,
            Lang::En => ERROR404_EN,
        };
        html(StatusCode::NOT_FOUND, body.to_string())
    } else {
        plain(
            StatusCode::NOT_FOUND,
            "404 Not Found: Essa fofoca já prescreveu (ou você errou o link).\n",
        )
    }
}

/// Página de pré-download do PHP (`Views::renderPreDownload`) a partir
/// do template capturado verbatim, como a Web UI da fatia 1.
fn pagina_pre_download(item: &Item) -> String {
    let filename = item
        .original_name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| item.slug.clone());
    let mime = item
        .mime_type
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());
    let tamanho = proto::formato_tamanho(item.size);
    let badge = if item.source == "mocambo" {
        "<span class=\"badge badge-mocambo\">🏰 Mocambo Storage (Stream Seguro)</span>"
    } else {
        "<span class=\"badge badge-native\">✨ Fuxico Nativo</span>"
    };
    let ext = mime::extensao(&filename);
    let preview = if mime.starts_with("image/") {
        format!(
            "            <div class=\"preview-box\">\n                <img src=\"/{}?raw=1\" alt=\"{}\" class=\"preview-img\">\n            </div>",
            item.slug,
            proto::htmlspecialchars(&filename)
        )
    } else if mime.starts_with("audio/") {
        format!(
            "            <div class=\"preview-box\">\n                <audio controls src=\"/{}?raw=1\" style=\"width: 100%; margin-top: 10px;\"></audio>\n            </div>",
            item.slug
        )
    } else if mime.starts_with("video/") {
        format!(
            "            <div class=\"preview-box\">\n                <video controls src=\"/{}?raw=1\" style=\"max-width: 100%; max-height: 400px; border-radius: 4px;\"></video>\n            </div>",
            item.slug
        )
    } else if mime == "application/pdf" || ext == "pdf" {
        "            <div class=\"preview-box pdf-box\">\n                <div class=\"pdf-icon\">📄</div>\n                <div class=\"pdf-hint\">Documento PDF pronto para download ou visualização direta.</div>\n            </div>".to_string()
    } else {
        String::new()
    };
    let zine = if ext == "md" || ext == "markdown" || mime == "text/markdown" {
        format!(
            "            <a href=\"/{}?raw=1\" class=\"btn btn-zine\">📖 Ler como Zine / Doc</a>",
            item.slug
        )
    } else {
        String::new()
    };
    PREDOWNLOAD
        .replace("{{FILENAME}}", &proto::htmlspecialchars(&filename))
        .replace("{{SIZE}}", &tamanho)
        .replace("{{MIME}}", &proto::htmlspecialchars(&mime))
        .replace("{{SLUG}}", &item.slug)
        .replace("{{BADGE}}", badge)
        .replace("{{PREVIEW}}", &preview)
        .replace("{{ZINE}}", &zine)
}

/// Acha a faixa do cabeçalho Range como a regex do `Storage::streamFile`
/// do PHP: `/bytes=\s*(\d*)-(\d*)/i`, sem âncora — sem casamento, sem
/// faixa (o PHP ignora e serve inteiro). Devolve (início, fim) crus.
fn faixa_range(valor: &str) -> Option<(String, String)> {
    let baixo = valor.to_lowercase();
    let mut busca = 0usize;
    while let Some(pos) = baixo[busca..].find("bytes=") {
        let i = busca + pos + "bytes=".len();
        let resto = &valor[i..];
        let resto = resto.trim_start_matches([' ', '\t']);
        let fim_ini = resto.find(|c: char| !c.is_ascii_digit())?;
        let (ini, resto) = resto.split_at(fim_ini);
        if let Some(resto) = resto.strip_prefix('-') {
            let fim_fim = resto
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(resto.len());
            return Some((ini.to_string(), resto[..fim_fim].to_string()));
        }
        busca = i;
    }
    None
}

/// `Storage::streamFile` + `App::streamRawFileItem` (item nativo) do
/// PHP: conta a view, queima se oneshot/max_downloads, serve com Range.
fn stream_arquivo(st: &Arc<Estado>, item: &Item, partes: &[&str], headers: &HeaderMap) -> Response {
    let mime = item
        .mime_type
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());
    let inline = mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime.starts_with("text/")
        || mime == "application/pdf";
    let display = if partes.len() > 2 {
        partes[partes.len() - 1].to_string()
    } else {
        item.original_name
            .clone()
            .filter(|n| !n.is_empty())
            .or_else(|| item.file_path.clone())
            .unwrap_or_else(|| item.slug.clone())
    };
    let views_depois = item.views + 1;
    let queima = item.is_oneshot
        || item
            .max_downloads
            .map(|max| views_depois >= max)
            .unwrap_or(false);
    st.db.increment_views(&item.slug);
    if queima {
        st.db.delete_by_slug(&item.slug);
    }

    let storage_file = item
        .file_path
        .clone()
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| item.slug.clone());
    let caminho = st.caminho_arquivo(&storage_file);
    if !caminho.exists() {
        return Resp::texto(StatusCode::NOT_FOUND, "File Not Found\n").into_response();
    }
    let bytes = std::fs::read(&caminho).unwrap_or_default();
    if queima {
        let _ = std::fs::remove_file(&caminho);
    }
    servir_stream(bytes, &mime, &display, inline, headers)
}

/// O miolo do `Storage::streamFile` do PHP sobre os bytes já
/// lidos: cabeçalhos de segurança, disposição e o Range com a
/// regex sem âncora (416 quando a faixa não cabe no arquivo).
fn servir_stream(
    bytes: Vec<u8>,
    mime: &str,
    display: &str,
    inline: bool,
    headers: &HeaderMap,
) -> Response {
    let tamanho = bytes.len() as i64;
    let disposicao = format!(
        "{}; filename=\"{}\"",
        if inline { "inline" } else { "attachment" },
        display.replace(['"', '\r', '\n'], "")
    );
    let mut resp = Resp {
        status: StatusCode::OK,
        headers: vec![
            ("x-content-type-options".into(), "nosniff".into()),
            ("accept-ranges".into(), "bytes".into()),
            ("content-type".into(), mime.to_string()),
            ("content-disposition".into(), disposicao),
        ],
        body: Vec::new(),
    };

    if let Some(range) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((ini, fim)) = faixa_range(range) {
            if tamanho == 0 {
                resp.status = StatusCode::RANGE_NOT_SATISFIABLE;
                resp.headers
                    .push(("content-range".into(), "bytes */0".into()));
                return resp.into_response();
            }
            let start: i64 = if ini.is_empty() {
                0
            } else {
                ini.parse().unwrap_or(0)
            };
            let end: i64 = if fim.is_empty() {
                tamanho - 1
            } else {
                fim.parse().unwrap_or(0)
            };
            if start > end || start >= tamanho || end >= tamanho {
                resp.status = StatusCode::RANGE_NOT_SATISFIABLE;
                resp.headers
                    .push(("content-range".into(), format!("bytes */{tamanho}")));
                return resp.into_response();
            }
            resp.status = StatusCode::PARTIAL_CONTENT;
            resp.headers.push((
                "content-range".into(),
                format!("bytes {start}-{end}/{tamanho}"),
            ));
            let fatia = &bytes[start as usize..=(end as usize)];
            resp.headers
                .push(("content-length".into(), fatia.len().to_string()));
            resp.body = fatia.to_vec();
            return resp.into_response();
        }
    }
    resp.headers
        .push(("content-length".into(), tamanho.to_string()));
    resp.body = bytes;
    resp.into_response()
}

/// O `Storage::streamFile` do PHP puro (quem chama conta a view e
/// decide a queima, como o ramo `doc` do `handleItemRoute`):
/// arquivo ausente é o 404 `File Not Found` dele.
fn stream_puro(
    st: &Estado,
    nome: &str,
    mime: &str,
    display: &str,
    inline: bool,
    headers: &HeaderMap,
) -> Response {
    let caminho = st.caminho_arquivo(nome);
    if !caminho.is_file() {
        return Resp::texto(StatusCode::NOT_FOUND, "File Not Found\n").into_response();
    }
    let bytes = std::fs::read(&caminho).unwrap_or_default();
    servir_stream(bytes, mime, display, inline, headers)
}

// ---------- documentos Markdown (tipo doc, #79) ----------

/// O Markdown como texto: o PHP trabalha com a string crua dos
/// bytes; o renderer portado trabalha com `&str` — UTF-8 inválido
/// entra com perda, como nos demais pontos do porte.
fn texto_fonte(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// O tema gravado no `data` do item (`{"theme":...}`), quando há
/// um tema textual lá.
fn tema_gravado(item: &Item) -> Option<String> {
    let dados = item
        .data
        .as_deref()
        .and_then(|d| proto::json_parse(d.as_bytes()))?;
    match dados.get("theme") {
        Some(proto::JsonVal::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

/// As opções do `MarkdownRenderer::render` nos assados a partir de
/// um item gravado (GET e PATCH do PHP): título do nome original
/// sem extensão (ou do slug), `original_name` com o fallback
/// `<slug>.md`, `created_at` do item e o tema dado.
fn opcoes_do_item(item: &Item, tema: &str) -> markdown::OpcoesMarkdown {
    let nome = item.original_name.clone().filter(|n| !n.is_empty());
    markdown::OpcoesMarkdown {
        titulo: Some(mime::nome_sem_extensao(
            nome.as_deref().unwrap_or(&item.slug),
        )),
        slug: Some(item.slug.clone()),
        nome_original: Some(nome.unwrap_or_else(|| format!("{}.md", item.slug))),
        tema_padrao: Some(tema.to_string()),
        criado_em: Some(item.created_at),
        ..Default::default()
    }
}

/// Assa o `<slug>.html` de um item a partir da fonte gravada (o
/// `MarkdownRenderer::render` + `file_put_contents` do PHP);
/// fonte ilegível = sem assado, como o `$rawMd === false` do PHP.
fn assar_doc(st: &Estado, item: &Item, tema: &str) {
    let Some(fp) = item.file_path.as_deref().filter(|f| !f.is_empty()) else {
        return;
    };
    let Ok(bytes) = std::fs::read(st.caminho_arquivo(fp)) else {
        return;
    };
    let html = markdown::renderizar_pagina(&texto_fonte(&bytes), &opcoes_do_item(item, tema));
    let _ = std::fs::write(st.caminho_arquivo(&format!("{}.html", item.slug)), html);
}

/// Assa o `<slug>.html` a partir de um conteúdo dado (o ramo de
/// `content` do PATCH do PHP, que renderiza o corpo novo).
fn assar_doc_conteudo(st: &Estado, item: &Item, tema: &str, conteudo: &str) {
    let html = markdown::renderizar_pagina(conteudo, &opcoes_do_item(item, tema));
    let _ = std::fs::write(st.caminho_arquivo(&format!("{}.html", item.slug)), html);
}

/// `App::compileDocToPdf` do PHP: devolve o caminho do PDF — o
/// cache válido ou o recém-compilado via Joaju; `None` é a falha
/// do PHP (sem cache utilizável e compilação recusada).
fn compilar_doc_pdf(st: &Estado, item: &Item) -> Option<PathBuf> {
    let fp = item.file_path.as_deref().filter(|f| !f.is_empty())?;
    let md_caminho = st.caminho_arquivo(fp);
    let mtime = |p: &std::path::Path| -> Option<i64> {
        std::fs::metadata(p)
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs() as i64)
    };
    let md_mtime = mtime(&md_caminho)?;
    let pdf_caminho = st.caminho_arquivo(&format!("{}.pdf", item.slug));
    let assets_dir = st.cfg.files_dir.join(format!("{}_assets", item.slug));

    // Os assets do doc, em ordem alfabética (a do `glob` do PHP),
    // sem dotfiles (o `*` do glob não os casa) e só arquivos.
    let listar_assets = |dir: &std::path::Path| -> Vec<(String, std::path::PathBuf)> {
        let mut nomes: Vec<(String, std::path::PathBuf)> = Vec::new();
        if let Ok(leitura) = std::fs::read_dir(dir) {
            for entrada in leitura.flatten() {
                let nome = entrada.file_name().to_string_lossy().into_owned();
                if nome.starts_with('.') {
                    continue;
                }
                let p = entrada.path();
                if p.is_file() {
                    nomes.push((nome, p));
                }
            }
        }
        nomes.sort_by(|a, b| a.0.cmp(&b.0));
        nomes
    };

    // 1. O cache vale se o PDF existe, tem tamanho > 0, o mtime
    // dele é >= o da fonte e nenhum asset é mais novo que ele.
    let mut cache_valido = false;
    if let Ok(pdf_meta) = std::fs::metadata(&pdf_caminho) {
        if pdf_meta.len() > 0 {
            if let Some(pdf_mtime) = mtime(&pdf_caminho) {
                cache_valido = pdf_mtime >= md_mtime;
                if cache_valido && assets_dir.is_dir() {
                    for (_, p) in listar_assets(&assets_dir) {
                        if mtime(&p).map(|am| am > pdf_mtime).unwrap_or(false) {
                            cache_valido = false;
                            break;
                        }
                    }
                }
            }
        }
    }
    if cache_valido {
        return Some(pdf_caminho);
    }

    // 2. Compilar via Joaju (`POST <base>/compile`, 60 s, sem
    // seguir redirects — os padrões do curl do PHP).
    let md_bytes = std::fs::read(&md_caminho).ok()?;
    let assets = listar_assets(&assets_dir);
    let (payload, content_type) = if !assets.is_empty() {
        let mut entradas: Vec<(String, Vec<u8>)> = vec![("main.md".into(), md_bytes)];
        for (nome, p) in &assets {
            let bytes = std::fs::read(p).unwrap_or_default();
            entradas.push((format!("attachments/{nome}"), bytes.clone()));
            entradas.push((nome.clone(), bytes));
        }
        (montar_zip(&entradas, agora()), "application/zip")
    } else {
        // O `json_encode` do PHP falha com UTF-8 inválido e o
        // payload sai vazio — espelhado aqui.
        let payload = match String::from_utf8(md_bytes) {
            Ok(md) => format!("{{\"markdown\":\"{}\"}}", proto::json_escape(&md)).into_bytes(),
            Err(_) => Vec::new(),
        };
        (payload, "application/json")
    };
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build();
    let agente = ureq::Agent::new_with_config(config);
    let mut resp = agente
        .post(&format!("{}/compile", st.cfg.joaju_url))
        .header("Content-Type", content_type)
        .header("Accept", "application/pdf")
        .send(payload.as_slice())
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let corpo = resp.body_mut().read_to_vec().ok()?;
    if corpo.len() > 100 && corpo.starts_with(b"%PDF-") {
        std::fs::write(&pdf_caminho, &corpo).ok()?;
        return Some(pdf_caminho);
    }
    None
}

/// Serve o PDF compilado de um item (as rotas `/<slug>/pdf` e
/// `/<slug>.pdf` do PHP): sem contar view, com os cabeçalhos do
/// `readfile` do PHP. `None` = a compilação falhou.
fn servir_pdf(st: &Estado, item: &Item) -> Option<Response> {
    let caminho = compilar_doc_pdf(st, item)?;
    let bytes = std::fs::read(&caminho).ok()?;
    let nome_pdf = match item.original_name.as_deref().filter(|n| !n.is_empty()) {
        Some(n) => format!("{}.pdf", mime::nome_sem_extensao(n)),
        None => format!("{}.pdf", item.slug),
    };
    let mut r = Resp::nova(StatusCode::OK, "application/pdf", bytes);
    r.headers.push((
        "content-disposition".into(),
        format!("inline; filename=\"{nome_pdf}\""),
    ));
    r.headers
        .push(("content-length".into(), r.body.len().to_string()));
    r.headers
        .push(("cache-control".into(), "public, max-age=86400".into()));
    Some(r.into_response())
}

// ---------- painel e APIs do dashboard (#78) ----------

/// O painel administrativo do PHP (`Views::renderDashboardUI`): a
/// página é estática por idioma, à parte o `IS_PUBLIC_MODE` — por isso
/// ela entra capturada verbatim do PHP real, como a Web UI da fatia 1.
const PAINEL_PT: &str = include_str!("../assets/painel_pt.html");
const PAINEL_EN: &str = include_str!("../assets/painel_en.html");

fn painel_html(lang: Lang, cfg: &Config) -> String {
    let molde = match lang {
        Lang::Pt => PAINEL_PT,
        Lang::En => PAINEL_EN,
    };
    molde.replace(
        "{{IS_PUBLIC_MODE}}",
        if cfg.public_mode { "true" } else { "false" },
    )
}

/// Resposta JSON da API: corpo já montado, com ou sem `charset=UTF-8`
/// no Content-Type — o PHP varia por endpoint e a paridade cobra.
fn json_resp(status: StatusCode, corpo: String, com_charset: bool) -> Response {
    let ct = if com_charset {
        "application/json; charset=UTF-8"
    } else {
        "application/json"
    };
    Resp::nova(status, ct, corpo.into_bytes()).into_response()
}

/// `{"error": "...", "message": "..."}` com as aspas do json_encode.
fn json_erro(erro: &str, mensagem: &str) -> String {
    format!(
        "{{\"error\":\"{}\",\"message\":\"{}\"}}",
        proto::json_escape(erro),
        proto::json_escape(mensagem)
    )
}

/// Valor JSON citado (ou `null`), no escape padrão do json_encode.
fn j_valor(v: Option<&str>) -> String {
    match v {
        Some(s) => format!("\"{}\"", proto::json_escape(s)),
        None => "null".into(),
    }
}

/// Um campo do corpo de um endpoint, à maneira do PHP: a fonte é o
/// JSON decodificado ou o formulário (`$_POST`), conforme a regra do
/// endpoint, e o campo distingue ausente de presente-nulo.
enum Campo {
    Ausente,
    Json(proto::JsonVal),
    Texto(String),
}

impl Campo {
    fn existe(&self) -> bool {
        !matches!(self, Campo::Ausente)
    }
    /// `isset($body[campo])`: presente e não nulo.
    fn isset(&self) -> bool {
        match self {
            Campo::Ausente => false,
            Campo::Json(v) => !matches!(v, proto::JsonVal::Null),
            Campo::Texto(_) => true,
        }
    }
    /// `(string)($body[campo] ?? '')`.
    fn texto(&self) -> String {
        match self {
            Campo::Ausente => String::new(),
            Campo::Json(v) => v.php_string(),
            Campo::Texto(s) => s.clone(),
        }
    }
    /// `(int)($body[campo] ?? 0)`.
    fn inteiro(&self) -> i64 {
        match self {
            Campo::Ausente => 0,
            Campo::Json(v) => v.php_int(),
            Campo::Texto(s) => proto::php_int_str(s),
        }
    }
    /// `!empty($body[campo])`.
    fn nao_vazio(&self) -> bool {
        match self {
            Campo::Ausente => false,
            Campo::Json(v) => v.php_nao_vazio(),
            Campo::Texto(s) => !s.is_empty() && s != "0",
        }
    }
    /// O valor JSON cru (para re-encodar, como o `files` do share).
    fn json(&self) -> Option<&proto::JsonVal> {
        match self {
            Campo::Json(v) => Some(v),
            _ => None,
        }
    }
}

/// O corpo de um endpoint da API, com a regra de fonte do PHP:
/// `json_decode(...) ?? $_POST` (padrão), `is_array(json) ? json :
/// $_POST` (PATCH de item) ou só JSON (share do Mocambo, que lê o
/// corpo cru e cai em `[]`).
struct CorpoApi {
    fonte: FonteCorpo,
}

enum FonteCorpo {
    Json(proto::JsonVal),
    Form(Formulario),
}

impl CorpoApi {
    fn novo(headers: &HeaderMap, corpo: &[u8], regra: RegraCorpo) -> CorpoApi {
        let json = proto::json_parse(corpo);
        let usar_json = match (&json, regra) {
            (Some(_), RegraCorpo::Padrao) => true,
            (Some(v), RegraCorpo::Patch) => {
                matches!(v, proto::JsonVal::Obj(_) | proto::JsonVal::Arr(_))
            }
            (Some(_), RegraCorpo::SomenteJson) => true,
            (None, RegraCorpo::SomenteJson) => true,
            (None, _) => false,
        };
        if usar_json {
            CorpoApi {
                fonte: FonteCorpo::Json(json.unwrap_or(proto::JsonVal::Null)),
            }
        } else if matches!(regra, RegraCorpo::Patch) {
            // O PHP do PATCH faz `is_array($json) ? $json : $_POST`,
            // e o `$_POST` de um PATCH/PUT é sempre vazio: sem JSON
            // objeto/array, nenhum campo existe (achado da ph7 do
            // #79: corpo de formulário em PATCH não edita nada).
            CorpoApi {
                fonte: FonteCorpo::Form(proto::parse_corpo(None, b"")),
            }
        } else {
            CorpoApi {
                fonte: FonteCorpo::Form(proto::parse_corpo(
                    headers
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok()),
                    corpo,
                )),
            }
        }
    }

    fn campo(&self, nome: &str) -> Campo {
        match &self.fonte {
            FonteCorpo::Json(v) => match v.get(nome) {
                Some(valor) => Campo::Json(valor.clone()),
                None => Campo::Ausente,
            },
            FonteCorpo::Form(f) => match f.get(nome) {
                Some(s) => Campo::Texto(s.to_string()),
                None => Campo::Ausente,
            },
        }
    }
}

#[derive(Clone, Copy)]
enum RegraCorpo {
    Padrao,
    Patch,
    SomenteJson,
}

/// `filter_var($v, FILTER_VALIDATE_BOOLEAN)` do PHP.
fn filtro_bool(campo: &Campo) -> bool {
    match campo {
        Campo::Json(proto::JsonVal::Bool(b)) => *b,
        Campo::Json(proto::JsonVal::Num(_, n)) => *n == 1.0,
        Campo::Json(proto::JsonVal::Str(s)) | Campo::Texto(s) => {
            matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")
        }
        _ => false,
    }
}

/// O campo é numérico no sentido do `is_numeric` do PHP? Devolve o
/// `(int)` dele.
fn campo_numerico(campo: &Campo) -> Option<i64> {
    match campo {
        Campo::Json(proto::JsonVal::Num(_, n)) => Some(*n as i64),
        Campo::Json(proto::JsonVal::Str(s)) | Campo::Texto(s) => {
            if proto::is_numerico(s) {
                Some(proto::php_int_str(s))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Data de filtro do `listItems`: numérica vira `(int)`; texto vira
/// `strtotime("... 00:00:00")`/`23:59:59` em UTC (o PHP da fábrica roda
/// em UTC). Só o formato `AAAA-MM-DD` é aceito, como nas provas.
fn ts_filtro(valor: &str, fim_do_dia: bool) -> Option<i64> {
    let t = valor.trim();
    if t.is_empty() {
        return None;
    }
    if proto::is_numerico(t) {
        return Some(proto::php_int_str(t));
    }
    let b = t.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let ano: i64 = t.get(0..4)?.parse().ok()?;
    let mes: i64 = t.get(5..7)?.parse().ok()?;
    let dia: i64 = t.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&mes) || !(1..=31).contains(&dia) {
        return None;
    }
    // Dias desde a época (algoritmo civil de Howard Hinnant).
    let y = if mes <= 2 { ano - 1 } else { ano };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (mes + 9) % 12;
    let doy = (153 * mp + 2) / 5 + dia - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let dias = era * 146097 + doe - 719468;
    Some(dias * 86400 + if fim_do_dia { 86399 } else { 0 })
}

/// `App::handleApi` do PHP, na mesma ordem de despacho.
#[allow(clippy::too_many_arguments)]
async fn tratar_api(
    st: &Arc<Estado>,
    endpoint: &str,
    method: &Method,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    corpo: &[u8],
) -> Response {
    let db = &st.db;
    let cfg = &st.cfg;
    let form = proto::parse_corpo(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        corpo,
    );
    let rota_auth = format!("{method} /api/{endpoint}");
    let auth = st.resolve_auth(headers, &form, query, &rota_auth);

    // Integração Mocambo: antes do portão de autenticação comum, com
    // a validação própria (fail-closed) do contrato #64/#65/#67.
    if endpoint.starts_with("mocambo/") {
        return tratar_api_mocambo(st, endpoint, method, headers, corpo);
    }

    if !cfg.public_mode && auth.is_none() {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json_erro(
                "Unauthorized",
                "Ficha ou token de acesso inválido ou ausente. Esta rota requer autenticação.",
            ),
            true,
        );
    }
    let eh_admin = auth.as_ref().map(|a| a.role == "admin").unwrap_or(false);

    // Token de serviço nas APIs do painel (#91): `/api/me` vale
    // para qualquer token válido; `POST /api/gist` pede
    // `files.write`; todo o resto pede `admin`. Fora disso é 403 —
    // as guardas por endpoint abaixo seguem valendo para as fichas
    // legadas, sem mudança de comportamento.
    if let Some(a) = &auth {
        if a.servico.is_some() {
            let permitido = if endpoint == "me" {
                true
            } else if endpoint == "gist" && *method == Method::POST {
                a.tem_escopo("files.write")
            } else {
                a.tem_escopo("admin")
            };
            if !permitido {
                return json_resp(
                    StatusCode::FORBIDDEN,
                    json_erro(
                        "Forbidden",
                        "403 Proibido: token de serviço fora do escopo exigido.",
                    ),
                    true,
                );
            }
        }
    }

    if endpoint == "me" && *method == Method::GET {
        return match &auth {
            Some(a) => json_resp(
                StatusCode::OK,
                format!(
                    "{{\"authenticated\":true,\"role\":\"{}\",\"user_id\":{},\"username\":\"{}\",\"is_master\":{}}}",
                    proto::json_escape(&a.role),
                    j_valor(a.user_id.as_deref()),
                    proto::json_escape(&a.username),
                    a.is_master
                ),
                true,
            ),
            None => json_resp(
                StatusCode::UNAUTHORIZED,
                "{\"authenticated\":false,\"role\":null,\"error\":\"Unauthorized\"}".into(),
                true,
            ),
        };
    }

    if endpoint == "users" && *method == Method::GET {
        if !eh_admin {
            return json_resp(
                StatusCode::FORBIDDEN,
                json_erro(
                    "Forbidden",
                    "403 Proibido: Apenas a fuxiqueira-mor (administradora) pode gerenciar usuárias.",
                ),
                true,
            );
        }
        let usuarios = db.list_users();
        let lista: Vec<String> = usuarios
            .iter()
            .map(|u| {
                format!(
                    "{{\"id\":\"{}\",\"username\":\"{}\",\"token\":\"{}\",\"role\":\"{}\",\"created_at\":{},\"items_count\":{}}}",
                    proto::json_escape(&u.id),
                    proto::json_escape(&u.username),
                    proto::json_escape(&u.token),
                    proto::json_escape(&u.role),
                    u.created_at,
                    u.items_count
                )
            })
            .collect();
        return json_resp(
            StatusCode::OK,
            format!(
                "{{\"users\":[{}],\"total\":{}}}",
                lista.join(","),
                usuarios.len()
            ),
            true,
        );
    }

    if endpoint == "users" && *method == Method::POST {
        if !eh_admin {
            return json_resp(
                StatusCode::FORBIDDEN,
                json_erro(
                    "Forbidden",
                    "403 Proibido: Apenas a fuxiqueira-mor (administradora) pode cadastrar novas fuxiqueiras.",
                ),
                true,
            );
        }
        let corpo_api = CorpoApi::novo(headers, corpo, RegraCorpo::Padrao);
        return criar_usuario(st, &corpo_api, None);
    }

    if let Some(id) = segmento_usuario(endpoint, "token") {
        if *method == Method::POST {
            if !eh_admin {
                return json_resp(
                    StatusCode::FORBIDDEN,
                    json_erro(
                        "Forbidden",
                        "403 Proibido: Apenas a fuxiqueira-mor (administradora) pode regenerar fichas.",
                    ),
                    true,
                );
            }
            let Some(alvo) = db.find_user_by_id(&id) else {
                return json_resp(
                    StatusCode::NOT_FOUND,
                    "{\"error\":\"User not found\"}".into(),
                    true,
                );
            };
            let corpo_api = CorpoApi::novo(headers, corpo, RegraCorpo::Padrao);
            return criar_usuario(st, &corpo_api, Some(&alvo));
        }
    }

    if let Some(id) = segmento_usuario(endpoint, "") {
        if *method == Method::DELETE {
            if !eh_admin {
                return json_resp(
                    StatusCode::FORBIDDEN,
                    json_erro(
                        "Forbidden",
                        "403 Proibido: Apenas a fuxiqueira-mor pode remover usuárias.",
                    ),
                    true,
                );
            }
            let Some(alvo) = db.find_user_by_id(&id) else {
                return json_resp(
                    StatusCode::NOT_FOUND,
                    "{\"error\":\"User not found\"}".into(),
                    true,
                );
            };
            db.delete_user(&id);
            return json_resp(
                StatusCode::OK,
                format!(
                    "{{\"success\":true,\"message\":\"{}\"}}",
                    proto::json_escape(&format!("Fuxiqueira '{}' removida.", alvo.username))
                ),
                true,
            );
        }
    }

    // Gist é a sub-fatia final do #79; Git HTTP é o #81.
    if endpoint == "gist" && *method == Method::POST {
        return api_gist(st, &auth, headers, corpo, &form);
    }
    if endpoint == "git" && *method == Method::POST {
        return api_git(st, &auth, headers, corpo);
    }

    if endpoint == "stats" && *method == Method::GET {
        let filtro_user = match &auth {
            Some(a) if a.role == "member" => a.user_id.as_deref(),
            _ => None,
        };
        let s = db.stats(filtro_user);
        let chaves = [
            "total_items",
            "total_files",
            "total_urls",
            "total_docs",
            "total_gists",
            "total_gits",
            "total_bytes",
            "total_views",
        ];
        let pares: Vec<String> = chaves
            .iter()
            .zip(s.iter())
            .map(|(k, v)| format!("\"{k}\":{v}"))
            .collect();
        return json_resp(StatusCode::OK, format!("{{{}}}", pares.join(",")), false);
    }

    if endpoint == "items" && *method == Method::GET {
        let limite = proto::php_int_str(query.get("limit").map(|s| s.as_str()).unwrap_or("50"))
            .clamp(1, 200);
        let desloc =
            proto::php_int_str(query.get("offset").map(|s| s.as_str()).unwrap_or("0")).max(0);
        let mut user_id: Option<String> = None;
        if let Some(a) = &auth {
            if a.role == "member" {
                user_id = a.user_id.clone();
            } else if a.role == "admin" {
                if let Some(u) = query.get("user_id") {
                    if !u.trim().is_empty() {
                        user_id = Some(u.clone());
                    }
                }
            }
        }
        let filtro = FiltroItens {
            search: query.get("search").cloned(),
            tipo: query.get("type").cloned(),
            user_id,
            date_from: query
                .get("date_from")
                .or_else(|| query.get("from"))
                .and_then(|v| ts_filtro(v, false)),
            date_to: query
                .get("date_to")
                .or_else(|| query.get("to"))
                .and_then(|v| ts_filtro(v, true)),
        };
        let total = db.count_items_filtro(&filtro);
        let linhas = db.list_items_filtro(&filtro, limite, desloc);
        let itens: Vec<String> = linhas
            .iter()
            .map(|(item, autor)| {
                let caminho_url = if item.tipo == "file" {
                    item.file_path
                        .clone()
                        .filter(|f| !f.is_empty())
                        .unwrap_or_else(|| item.slug.clone())
                } else {
                    item.slug.clone()
                };
                format!(
                    "{{\"id\":\"{}\",\"slug\":\"{}\",\"original_name\":{},\"type\":\"{}\",\"target_url\":{},\"file_path\":{},\"mime_type\":{},\"size\":{},\"is_oneshot\":{},\"expires_at\":{},\"created_at\":{},\"views\":{},\"user_id\":{},\"author\":{},\"url\":\"{}\"}}",
                    proto::json_escape(&item.id),
                    proto::json_escape(&item.slug),
                    j_valor(item.original_name.as_deref()),
                    proto::json_escape(&item.tipo),
                    j_valor(item.target_url.as_deref()),
                    j_valor(item.file_path.as_deref()),
                    j_valor(item.mime_type.as_deref()),
                    item.size,
                    if item.is_oneshot { 1 } else { 0 },
                    item.expires_at
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "null".into()),
                    item.created_at,
                    item.views,
                    j_valor(item.user_id.as_deref()),
                    j_valor(autor.as_deref()),
                    proto::json_escape(&format!(
                        "{}/{}",
                        base_url(&st.cfg, headers),
                        caminho_url
                    )),
                )
            })
            .collect();
        return json_resp(
            StatusCode::OK,
            format!(
                "{{\"items\":[{}],\"total\":{},\"limit\":{},\"offset\":{}}}",
                itens.join(","),
                total,
                limite,
                desloc
            ),
            false,
        );
    }

    if endpoint == "items/bulk-delete" && *method == Method::POST {
        if auth.is_none() {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json_erro(
                    "Unauthorized",
                    "Ficha ou token de acesso inválido ou ausente para exclusão.",
                ),
                true,
            );
        }
        if !eh_admin {
            return json_resp(
                StatusCode::FORBIDDEN,
                json_erro(
                    "Forbidden",
                    "403 Proibido: Apenas a fuxiqueira-mor (administradora) pode realizar exclusão em massa.",
                ),
                true,
            );
        }
        let corpo_api = CorpoApi::novo(headers, corpo, RegraCorpo::Padrao);
        let texto_filtro = |nomes: &[&str]| -> Option<String> {
            // O PHP: `isset($body[n]) && trim((string) $body[n]) !== ''
            // ? (string) $body[n] : (isset($body[alias]) ? (string)
            // $body[alias] : null)` — "0" filtra (é termo de busca),
            // o valor volta sem trim, e o alias entra cru quando o
            // principal está vazio (achado da ph7 do #79).
            let principal = corpo_api.campo(nomes[0]);
            if principal.isset() && !principal.texto().trim().is_empty() {
                return Some(principal.texto());
            }
            if nomes.len() > 1 {
                let alias = corpo_api.campo(nomes[1]);
                if alias.isset() {
                    return Some(alias.texto());
                }
            }
            None
        };
        let filtro = FiltroItens {
            search: texto_filtro(&["search"]),
            tipo: texto_filtro(&["type"]),
            user_id: texto_filtro(&["user_id"]),
            date_from: texto_filtro(&["date_from", "from"]).and_then(|v| ts_filtro(&v, false)),
            date_to: texto_filtro(&["date_to", "to"]).and_then(|v| ts_filtro(&v, true)),
        };
        let candidatos = db.bulk_candidatos(&filtro);
        let ids: Vec<String> = candidatos.iter().map(|i| i.id.clone()).collect();
        for item in &candidatos {
            st.apagar_arquivos_item(item);
        }
        let excluidos = db.delete_items_by_ids(&ids);
        return json_resp(
            StatusCode::OK,
            format!(
                "{{\"success\":true,\"count\":{},\"message\":\"{}\"}}",
                excluidos,
                proto::json_escape(&format!("{excluidos} fofocas excluídas com sucesso."))
            ),
            true,
        );
    }

    if let Some(slug) = endpoint.strip_prefix("items/") {
        if *method == Method::DELETE {
            return excluir_item_api(st, auth.as_ref(), slug);
        }
        if *method == Method::PATCH || *method == Method::PUT {
            return editar_item_api(st, auth.as_ref(), slug, headers, corpo);
        }
    }

    json_resp(
        StatusCode::NOT_FOUND,
        "{\"error\":\"Not found\"}".into(),
        false,
    )
}

/// O `{id}` das rotas `users/{id}`/`users/{id}/token` do PHP:
/// `[a-zA-Z0-9_-]+` ancorado. Devolve o id quando o endpoint casa.
fn segmento_usuario(endpoint: &str, sufixo: &str) -> Option<String> {
    let resto = endpoint.strip_prefix("users/")?;
    let id = if sufixo.is_empty() {
        resto
    } else {
        resto.strip_suffix(&format!("/{sufixo}"))?
    };
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(id.to_string())
}

/// Cadastro de usuária (`POST /api/users`) e regeneração de ficha
/// (`POST /api/users/{id}/token`): o PHP usa a mesma validação de
/// ficha nos dois; no cadastro valida também o apelido.
fn criar_usuario(st: &Estado, corpo_api: &CorpoApi, alvo: Option<&UsuarioCompleto>) -> Response {
    let db = &st.db;
    let (username, mensagem_ok) = match alvo {
        None => {
            let username = corpo_api.campo("username").texto().trim().to_string();
            let valido = username.len() >= 2
                && username.len() <= 32
                && username
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
            if username.is_empty() || !valido {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    json_erro(
                        "Bad Request",
                        "Nome de fuxiqueira inválido. Deve ter entre 2 e 32 caracteres (letras, números, hífen, underline ou ponto).",
                    ),
                    true,
                );
            }
            if db.find_user_by_username(&username).is_some() {
                return json_resp(
                    StatusCode::CONFLICT,
                    json_erro(
                        "Conflict",
                        &format!("Já existe uma fuxiqueira cadastrada com o apelido '{username}'."),
                    ),
                    true,
                );
            }
            let msg = format!("Fuxiqueira '{username}' cadastrada com sucesso!");
            (username, msg)
        }
        Some(u) => (
            u.username.clone(),
            format!(
                "Ficha da fuxiqueira '{}' atualizada com sucesso!",
                u.username
            ),
        ),
    };
    let role = match corpo_api.campo("role") {
        Campo::Json(proto::JsonVal::Str(s)) | Campo::Texto(s) if s == "admin" || s == "member" => s,
        _ => "member".to_string(),
    };
    let ficha_bruta = corpo_api.campo("token").texto().trim().to_string();
    let token = if !ficha_bruta.is_empty() {
        if ficha_bruta.len() < 4 || ficha_bruta.len() > 128 {
            return json_resp(
                StatusCode::BAD_REQUEST,
                json_erro(
                    "Bad Request",
                    "Ficha/senha inválida. Deve ter entre 4 e 128 caracteres.",
                ),
                true,
            );
        }
        let despojada = ficha_bruta
            .strip_prefix("Bearer ")
            .unwrap_or(&ficha_bruta)
            .trim();
        let em_uso = ficha_aceita(&st.cfg.auth_tokens, despojada)
            || db
                .find_user_by_token(&ficha_bruta)
                .map(|u| alvo.map(|a| a.id != u.id).unwrap_or(true))
                .unwrap_or(false);
        if em_uso {
            return json_resp(
                StatusCode::CONFLICT,
                json_erro("Conflict", "Esta ficha/senha já está em uso."),
                true,
            );
        }
        ficha_bruta
    } else {
        format!("fux_{}", hex_aleatorio(16))
    };
    match alvo {
        None => {
            let id = hex_aleatorio(8);
            let agora = agora();
            db.create_user(&UsuarioCompleto {
                id: id.clone(),
                username: username.clone(),
                token: token.clone(),
                role: role.clone(),
                created_at: agora,
                items_count: 0,
            });
            json_resp(
                StatusCode::CREATED,
                format!(
                    "{{\"success\":true,\"user\":{{\"id\":\"{}\",\"username\":\"{}\",\"token\":\"{}\",\"role\":\"{}\",\"created_at\":{}}},\"message\":\"{}\"}}",
                    proto::json_escape(&id),
                    proto::json_escape(&username),
                    proto::json_escape(&token),
                    proto::json_escape(&role),
                    agora,
                    proto::json_escape(&mensagem_ok)
                ),
                true,
            )
        }
        Some(u) => {
            db.update_user_token(&u.id, &token);
            json_resp(
                StatusCode::OK,
                format!(
                    "{{\"success\":true,\"id\":\"{}\",\"username\":\"{}\",\"token\":\"{}\",\"message\":\"{}\"}}",
                    proto::json_escape(&u.id),
                    proto::json_escape(&u.username),
                    proto::json_escape(&token),
                    proto::json_escape(&mensagem_ok)
                ),
                true,
            )
        }
    }
}

/// `DELETE /api/items/{slug}`.
fn excluir_item_api(st: &Estado, auth: Option<&Quem>, slug: &str) -> Response {
    let db = &st.db;
    let Some(quem) = auth else {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json_erro(
                "Unauthorized",
                "Ficha ou token de acesso inválido ou ausente para exclusão.",
            ),
            true,
        );
    };
    let Some(item) = db.find_by_slug(slug) else {
        // O PHP não fixa Content-Type neste 404: sai o padrão
        // `text/html; charset=UTF-8` com o corpo JSON.
        return Resp::nova(
            StatusCode::NOT_FOUND,
            "text/html; charset=UTF-8",
            "{\"error\":\"Item not found\"}".as_bytes().to_vec(),
        )
        .into_response();
    };
    if quem.role == "member" && item.user_id != quem.user_id {
        return json_resp(
            StatusCode::FORBIDDEN,
            json_erro(
                "Forbidden",
                "403 Proibido: Você só tem permissão para excluir as suas próprias fofocas.",
            ),
            true,
        );
    }
    st.apagar_arquivos_item(&item);
    db.delete_by_slug(slug);
    json_resp(StatusCode::OK, "{\"success\":true}".into(), false)
}

/// A linha inteira de um item, na ordem das colunas da tabela — o
/// `SELECT *` do `updateItem` do PHP.
fn item_completo_json(item: &Item) -> String {
    let num = |v: Option<i64>| v.map(|n| n.to_string()).unwrap_or_else(|| "null".into());
    format!(
        "{{\"id\":\"{}\",\"slug\":\"{}\",\"original_name\":{},\"type\":\"{}\",\"target_url\":{},\"file_path\":{},\"mime_type\":{},\"size\":{},\"x_token\":\"{}\",\"is_oneshot\":{},\"max_downloads\":{},\"hash\":{},\"expires_at\":{},\"created_at\":{},\"views\":{},\"user_id\":{},\"source\":\"{}\",\"mocambo_meta\":{},\"data\":{}}}",
        proto::json_escape(&item.id),
        proto::json_escape(&item.slug),
        j_valor(item.original_name.as_deref()),
        proto::json_escape(&item.tipo),
        j_valor(item.target_url.as_deref()),
        j_valor(item.file_path.as_deref()),
        j_valor(item.mime_type.as_deref()),
        item.size,
        proto::json_escape(&item.x_token),
        if item.is_oneshot { 1 } else { 0 },
        num(item.max_downloads),
        j_valor(item.hash.as_deref()),
        num(item.expires_at),
        item.created_at,
        item.views,
        j_valor(item.user_id.as_deref()),
        proto::json_escape(&item.source),
        j_valor(item.mocambo_meta.as_deref()),
        j_valor(item.data.as_deref()),
    )
}

/// `PATCH|PUT /api/items/{slug}` — o `updateItem` do PHP.
fn editar_item_api(
    st: &Estado,
    auth: Option<&Quem>,
    slug: &str,
    headers: &HeaderMap,
    corpo: &[u8],
) -> Response {
    use db::ParamVal;
    let db = &st.db;
    let Some(quem) = auth else {
        return json_resp(
            StatusCode::UNAUTHORIZED,
            json_erro(
                "Unauthorized",
                "Ficha ou token de acesso inválido ou ausente para edição.",
            ),
            true,
        );
    };
    let Some(item) = db.find_by_slug(slug) else {
        return json_resp(
            StatusCode::NOT_FOUND,
            "{\"error\":\"Item not found\"}".into(),
            true,
        );
    };
    if quem.role == "member" && item.user_id != quem.user_id {
        return json_resp(
            StatusCode::FORBIDDEN,
            json_erro(
                "Forbidden",
                "403 Proibido: Você só tem permissão para editar as suas próprias fofocas.",
            ),
            true,
        );
    }
    let corpo_api = CorpoApi::novo(headers, corpo, RegraCorpo::Patch);
    let mut params: Vec<(&'static str, ParamVal)> = Vec::new();

    let campo_exp = corpo_api.campo("expires_at");
    let campo_exp = if campo_exp.existe() {
        campo_exp
    } else {
        corpo_api.campo("expires")
    };
    if campo_exp.existe() {
        let nulo = match &campo_exp {
            Campo::Json(proto::JsonVal::Null) => true,
            Campo::Json(proto::JsonVal::Str(s)) | Campo::Texto(s) => {
                s.is_empty() || s == "never" || s == "0"
            }
            Campo::Json(proto::JsonVal::Num(_, n)) => *n == 0.0,
            _ => false,
        };
        if nulo {
            params.push(("expires_at", ParamVal::Nulo));
        } else {
            match proto::parse_expiration(Some(&campo_exp.texto()), agora()) {
                Some(ts) => params.push(("expires_at", ParamVal::Inteiro(ts))),
                None => params.push(("expires_at", ParamVal::Nulo)),
            }
        }
    }

    let campo_md = corpo_api.campo("max_downloads");
    if campo_md.existe() {
        let v = campo_md.inteiro();
        if matches!(campo_md, Campo::Json(proto::JsonVal::Null)) || v <= 0 {
            params.push(("max_downloads", ParamVal::Nulo));
        } else {
            params.push(("max_downloads", ParamVal::Inteiro(v)));
        }
    }

    let campo_os = corpo_api.campo("is_oneshot");
    if campo_os.existe() {
        params.push((
            "is_oneshot",
            ParamVal::Inteiro(if filtro_bool(&campo_os) { 1 } else { 0 }),
        ));
    }

    for (campo_nome, coluna) in [
        ("original_name", "original_name"),
        ("target_url", "target_url"),
    ] {
        let c = corpo_api.campo(campo_nome);
        if c.existe() {
            let t = c.texto().trim().to_string();
            if t.is_empty() {
                params.push((coluna, ParamVal::Nulo));
            } else {
                params.push((coluna, ParamVal::Texto(t)));
            }
        }
    }

    let recalc = corpo_api.campo("recalculate_hash");
    let file_path = item.file_path.clone().filter(|f| !f.is_empty());
    if recalc.nao_vazio() && file_path.is_some() {
        let caminho = st.caminho_arquivo(file_path.as_deref().unwrap());
        if caminho.exists() {
            if let Ok(bytes) = std::fs::read(&caminho) {
                params.push(("hash", ParamVal::Texto(proto::sha256_hex(&bytes))));
            }
        }
    } else if corpo_api.campo("hash").existe() {
        let h = corpo_api.campo("hash").texto().trim().to_string();
        if h.is_empty() {
            params.push(("hash", ParamVal::Nulo));
        } else {
            params.push(("hash", ParamVal::Texto(h)));
        }
    }

    let campo_tema = corpo_api.campo("theme");
    let tema: Option<String> = if campo_tema.isset() {
        let t = campo_tema.texto().to_lowercase();
        if t == "acad" || t == "zine" {
            Some(t)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(tema) = &tema {
        let mut dados = match item
            .data
            .as_deref()
            .and_then(|d| proto::json_parse(d.as_bytes()))
        {
            Some(proto::JsonVal::Obj(pares)) => pares,
            _ => Vec::new(),
        };
        match dados.iter_mut().find(|(k, _)| k == "theme") {
            Some((_, v)) => *v = proto::JsonVal::Str(tema.clone()),
            None => dados.push(("theme".into(), proto::JsonVal::Str(tema.clone()))),
        }
        params.push((
            "data",
            ParamVal::Texto(proto::JsonVal::Obj(dados).php_encode()),
        ));
    }

    if !params.is_empty() {
        db.update_item_params(slug, &params);
    }

    // O tema dos assados deste pedido (os três gatilhos do PHP):
    // o tema do pedido, senão o gravado no item, senão `zine`.
    let tema_assado = tema
        .clone()
        .or_else(|| tema_gravado(&item))
        .unwrap_or_else(|| "zine".to_string());

    let campo_tipo = corpo_api.campo("type");
    let tipo_pedido = if campo_tipo.isset() {
        Some(campo_tipo.texto())
    } else {
        None
    };
    let tipo_valido = matches!(tipo_pedido.as_deref(), Some("file") | Some("doc"));
    if tipo_valido {
        let novo_tipo = tipo_pedido.as_deref().unwrap_or_default();
        db.update_type(slug, novo_tipo);
        if novo_tipo == "doc" {
            // Virar doc assa o HTML — e NÃO toca no PDF em
            // cache (diferença do PHP pros outros gatilhos).
            assar_doc(st, &item, &tema_assado);
        } else {
            let _ = std::fs::remove_file(st.caminho_arquivo(&format!("{slug}.html")));
        }
    } else if (corpo_api.campo("rebake").nao_vazio() || tema.is_some())
        && item.tipo == "doc"
        && file_path.is_some()
    {
        // Rebake pedido (ou troca de tema) em doc: assa de novo e
        // descarta o PDF em cache, como no PHP.
        assar_doc(st, &item, &tema_assado);
        let _ = std::fs::remove_file(st.caminho_arquivo(&format!("{slug}.pdf")));
    }

    let campo_conteudo = corpo_api.campo("content");
    let conteudo: Option<String> = match &campo_conteudo {
        Campo::Json(proto::JsonVal::Str(s)) => Some(s.clone()),
        Campo::Texto(s) => Some(s.clone()),
        _ => None,
    };
    if let (Some(conteudo), Some(fp)) = (conteudo, &file_path) {
        let caminho = st.caminho_arquivo(fp);
        if std::fs::write(&caminho, conteudo.as_bytes()).is_ok() {
            db.update_content_size(slug, conteudo.len() as i64);
            db.update_item_params(
                slug,
                &[(
                    "hash",
                    ParamVal::Texto(proto::sha256_hex(conteudo.as_bytes())),
                )],
            );
        }
        if item.tipo == "doc" || tipo_pedido.as_deref() == Some("doc") {
            // Editar o conteúdo de um doc assa a partir do corpo
            // novo e descarta o PDF em cache. (Vale também no
            // pedido que virou `file` neste mesmo PATCH: o PHP lê
            // o tipo gravado antes da troca — quirk dele.)
            assar_doc_conteudo(st, &item, &tema_assado, &conteudo);
            let _ = std::fs::remove_file(st.caminho_arquivo(&format!("{slug}.pdf")));
        }
    }

    let atualizado = db.find_by_slug(slug).unwrap_or(item);
    json_resp(
        StatusCode::OK,
        format!(
            "{{\"success\":true,\"item\":{},\"message\":\"Fuxico atualizado com sucesso!\"}}",
            item_completo_json(&atualizado)
        ),
        true,
    )
}

// ---------- integração Mocambo (#78; contrato #64/#65/#67) ----------

/// `App::mocamboValidationStatus`: 0 = ok; sem segredo configurado,
/// 503 (fail-closed); ficha ausente ou errada, 401.
fn validacao_mocambo(cfg: &Config, headers: &HeaderMap) -> u16 {
    if cfg.mocambo_secret.is_empty() {
        return 503;
    }
    match headers
        .get("x-mocambo-validation-token")
        .and_then(|v| v.to_str().ok())
    {
        Some(ficha) if !ficha.is_empty() && ficha == cfg.mocambo_secret => 0,
        _ => 401,
    }
}

/// `App::isValidMocamboStreamUrl`: a URL tem que ser exatamente
/// `{base}/api/internal/stream/{token}`, com token no formato
/// `moca_tok_…` e base http(s) com host.
fn url_stream_valida(base: &str, url: Option<&str>, token: Option<&str>) -> bool {
    let (Some(url), Some(token)) = (url, token) else {
        return false;
    };
    if base.is_empty() {
        return false;
    }
    let Some(sufixo) = token.strip_prefix("moca_tok_") else {
        return false;
    };
    if sufixo.len() < 6
        || sufixo.len() > 128
        || !sufixo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return false;
    }
    let Some((esquema, resto)) = base.split_once("://") else {
        return false;
    };
    if esquema != "http" && esquema != "https" {
        return false;
    }
    let host = resto.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return false;
    }
    url == format!("{base}/api/internal/stream/{token}")
}

/// Os endpoints `api/mocambo/*`: validação primeiro, sempre.
fn tratar_api_mocambo(
    st: &Arc<Estado>,
    endpoint: &str,
    method: &Method,
    headers: &HeaderMap,
    corpo: &[u8],
) -> Response {
    match validacao_mocambo(&st.cfg, headers) {
        503 => {
            return json_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                json_erro(
                    "Service Unavailable",
                    "Integração com o Mocambo não configurada (FUXICO_MOCAMBO_SECRET ausente).",
                ),
                true,
            );
        }
        401 => {
            return json_resp(
                StatusCode::UNAUTHORIZED,
                json_erro(
                    "Unauthorized",
                    "Token de validação do Mocambo ausente ou inválido.",
                ),
                true,
            );
        }
        _ => {}
    }
    if endpoint == "mocambo/share" && *method == Method::POST {
        return criar_share_mocambo(st, headers, corpo);
    }
    if *method == Method::DELETE {
        if let Some(slug) = endpoint.strip_prefix("mocambo/share/") {
            if !slug.is_empty() && !slug.contains('/') {
                return excluir_share_mocambo(st, slug);
            }
        }
    }
    json_resp(
        StatusCode::NOT_FOUND,
        "{\"error\":\"Not Found\"}".into(),
        true,
    )
}

/// `POST /api/mocambo/share` do PHP.
fn criar_share_mocambo(st: &Estado, headers: &HeaderMap, corpo: &[u8]) -> Response {
    let db = &st.db;
    let corpo_api = CorpoApi::novo(headers, corpo, RegraCorpo::SomenteJson);
    let tipo = if corpo_api.campo("type").texto() == "folder" {
        "folder"
    } else {
        "file"
    };
    let eh_pasta = tipo == "folder";
    let texto_opcional = |nome: &str| -> Option<String> {
        match corpo_api.campo(nome) {
            Campo::Json(proto::JsonVal::Str(s)) => Some(s),
            _ => None,
        }
    };
    let token = texto_opcional("mocambo_token");
    let stream_url = texto_opcional("mocambo_stream_url");
    if !eh_pasta && (token.is_none() || stream_url.is_none()) {
        return json_resp(
            StatusCode::UNPROCESSABLE_ENTITY,
            json_erro(
                "Unprocessable Entity",
                "Share de arquivo exige mocambo_token e mocambo_stream_url.",
            ),
            true,
        );
    }
    if stream_url.is_some() {
        if st.cfg.mocambo_stream_base.is_empty() {
            return json_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                json_erro(
                    "Service Unavailable",
                    "Base do stream do Mocambo não configurada (FUXICO_MOCAMBO_STREAM_BASE_URL ausente).",
                ),
                true,
            );
        }
        if !url_stream_valida(
            &st.cfg.mocambo_stream_base,
            stream_url.as_deref(),
            token.as_deref(),
        ) {
            return json_resp(
                StatusCode::UNPROCESSABLE_ENTITY,
                json_erro(
                    "Unprocessable Entity",
                    "mocambo_stream_url fora da base esperada do Mocambo ou divergente do mocambo_token.",
                ),
                true,
            );
        }
    }
    let campo_slug = corpo_api.campo("slug");
    let slug = if campo_slug.nao_vazio() {
        campo_slug.texto()
    } else {
        gerar_slug(db, false, &st.cfg)
    };
    if slug.is_empty()
        || !slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return json_resp(
            StatusCode::UNPROCESSABLE_ENTITY,
            json_erro("Unprocessable Entity", "slug inválido."),
            true,
        );
    }
    if db.slug_taken(&slug) {
        return json_resp(
            StatusCode::CONFLICT,
            json_erro("Conflict", "slug já ocupado."),
            true,
        );
    }
    let agora = agora();
    let mocambo_exp = campo_numerico(&corpo_api.campo("expires_at"));
    if let Some(exp) = mocambo_exp {
        if exp <= agora {
            return json_resp(
                StatusCode::UNPROCESSABLE_ENTITY,
                json_erro("Unprocessable Entity", "expires_at do Mocambo já vencido."),
                true,
            );
        }
    }
    let campo_ttl = corpo_api.campo("ttl");
    let ttl_exp = if campo_ttl.isset() {
        proto::parse_expiration(Some(&campo_ttl.texto()), agora)
    } else {
        None
    };
    let expires_at = match (ttl_exp, mocambo_exp) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let nome_padrao = if eh_pasta {
        "Pasta Mocambo"
    } else {
        "arquivo_mocambo"
    };
    let original_name = {
        let fnome = corpo_api.campo("file_name");
        let nome = corpo_api.campo("name");
        if fnome.isset() {
            fnome.texto()
        } else if nome.isset() {
            nome.texto()
        } else {
            nome_padrao.to_string()
        }
    };
    let campo_mime = corpo_api.campo("mime_type");
    let mime = if campo_mime.isset() {
        campo_mime.texto()
    } else if eh_pasta {
        "application/x-directory".to_string()
    } else {
        "application/octet-stream".to_string()
    };
    let campo_fs = corpo_api.campo("file_size");
    let campo_sz = corpo_api.campo("size");
    let tamanho = if campo_fs.isset() {
        campo_fs.inteiro()
    } else if campo_sz.isset() {
        campo_sz.inteiro()
    } else {
        0
    };
    let meta = proto::JsonVal::Obj(vec![
        (
            "mocambo_token".into(),
            match &token {
                Some(t) => proto::JsonVal::Str(t.clone()),
                None => proto::JsonVal::Null,
            },
        ),
        (
            "stream_url".into(),
            match &stream_url {
                Some(u) => proto::JsonVal::Str(u.clone()),
                None => proto::JsonVal::Null,
            },
        ),
        (
            "mocambo_expires_at".into(),
            match mocambo_exp {
                Some(e) => proto::JsonVal::Num(e.to_string(), e as f64),
                None => proto::JsonVal::Null,
            },
        ),
    ])
    .php_encode();
    let campo_files = corpo_api.campo("files");
    let dados = if campo_files.nao_vazio() {
        campo_files
            .json()
            .map(|v| proto::JsonVal::Obj(vec![("files".into(), v.clone())]).php_encode())
    } else {
        None
    };
    let x_token = hex_aleatorio(16);
    db.create_item_mocambo(
        &hex_aleatorio(8),
        &slug,
        &original_name,
        &mime,
        tamanho,
        &x_token,
        expires_at,
        agora,
        tipo,
        &meta,
        dados.as_deref(),
    );
    json_resp(
        StatusCode::CREATED,
        format!(
            "{{\"slug\":\"{}\",\"url\":\"{}\",\"x_token\":\"{}\"}}",
            proto::json_escape(&slug),
            proto::json_escape(&format!("{}/{}", base_url(&st.cfg, headers), slug)),
            proto::json_escape(&x_token)
        ),
        true,
    )
}

/// `DELETE /api/mocambo/share/{slug}` do PHP.
fn excluir_share_mocambo(st: &Estado, slug: &str) -> Response {
    let item = st.db.find_by_slug(slug);
    match item {
        Some(i) if i.source == "mocambo" => {
            st.db.delete_by_slug(slug);
            json_resp(
                StatusCode::OK,
                format!(
                    "{{\"success\":true,\"slug\":\"{}\"}}",
                    proto::json_escape(slug)
                ),
                true,
            )
        }
        _ => json_resp(
            StatusCode::NOT_FOUND,
            format!(
                "{{\"success\":false,\"slug\":\"{}\"}}",
                proto::json_escape(slug)
            ),
            true,
        ),
    }
}

/// A faixa Range do stream reverso: regex ancorada do PHP
/// (`/^bytes=(\d*)-(\d*)$/`), diferente da do arquivo nativo.
enum FaixaStream {
    Sufixo(i64),
    DeAte(i64, Option<i64>),
}

impl FaixaStream {
    /// O cabeçalho reconstruído que o PHP repassa ao Mocambo.
    fn cabecalho(&self) -> String {
        match self {
            FaixaStream::Sufixo(n) => format!("bytes=-{n}"),
            FaixaStream::DeAte(ini, Some(fim)) => format!("bytes={ini}-{fim}"),
            FaixaStream::DeAte(ini, None) => format!("bytes={ini}-"),
        }
    }
}

fn faixa_stream(valor: &str) -> Option<FaixaStream> {
    let spec = valor.trim().strip_prefix("bytes=")?;
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() && b.is_empty() {
        return None;
    }
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if a.is_empty() {
        Some(FaixaStream::Sufixo(b.parse().ok()?))
    } else {
        Some(FaixaStream::DeAte(
            a.parse().ok()?,
            if b.is_empty() {
                None
            } else {
                Some(b.parse().ok()?)
            },
        ))
    }
}

/// `^bytes \*/(\d+|\*)$` do ramo 416 do stream reverso.
fn content_range_estrela_valido(valor: &str) -> bool {
    let Some(resto) = valor.strip_prefix("bytes */") else {
        return false;
    };
    resto == "*" || (!resto.is_empty() && resto.chars().all(|c| c.is_ascii_digit()))
}

/// `^bytes (\d+)-(\d+)/(\d+|\*)$`: (início, fim) do 206 do Mocambo.
fn content_range_206(valor: &str) -> Option<(i64, i64)> {
    let resto = valor.strip_prefix("bytes ")?;
    let (faixa, _) = resto.split_once('/')?;
    let (a, b) = faixa.split_once('-')?;
    if a.is_empty()
        || b.is_empty()
        || !a.chars().all(|c| c.is_ascii_digit())
        || !b.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

struct RespostaMocambo {
    status: u16,
    content_range: Option<String>,
    content_length: Option<i64>,
    corpo: Vec<u8>,
}

/// A busca ao Mocambo do `streamRawFileItem`: GET sem seguir
/// redirects, timeout de 60s, Range repassado quando válido. `None`
/// = o Mocambo não respondeu (o PHP lê status 0).
fn buscar_no_mocambo(url: &str, range: Option<String>) -> Option<RespostaMocambo> {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build();
    let agente = ureq::Agent::new_with_config(config);
    let mut pedido = agente.get(url);
    if let Some(r) = &range {
        pedido = pedido.header("Range", r);
    }
    let mut resp = pedido.call().ok()?;
    let status = resp.status().as_u16();
    let content_range = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let content_length = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            let t = s.trim();
            if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
                t.parse().ok()
            } else {
                None
            }
        });
    // O `read_to_vec` cru do ureq 3 corta em 10 MiB (MAX_BODY_SIZE
    // dele); o stream do Mocambo serve arquivos até o teto de
    // upload da instância — teto explícito acima dele, como no PHP,
    // que lê o corpo inteiro sem esse limite (#79, ph7).
    let corpo = resp
        .body_mut()
        .with_config()
        .limit(600 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    Some(RespostaMocambo {
        status,
        content_range,
        content_length,
        corpo,
    })
}

/// O `App::renderSpreadsheetPage` do PHP (#79): a página de
/// planilha compartilhada. `Some` = a resposta foi entregue (a
/// página, ou o 410 de share revogado); `None` = degradar para o
/// pré-download, como o `false` do PHP. O fragmento vem do ponto
/// tipado do #80 (`RenderizadorBiblioteca`, biblioteca interna —
/// a divergência de meio contra o binário externo do PHP é a
/// decisão do #80). Ver a página não conta view nem queima.
async fn pagina_planilha_compartilhada(st: &Arc<Estado>, item: &Item) -> Option<Response> {
    use render::PlanilhaRenderer;
    if item.size > render::MAX_RENDER_BYTES as i64 {
        return None;
    }
    let bytes: Vec<u8> = if item.source == "mocambo" {
        let meta = item
            .mocambo_meta
            .as_deref()
            .and_then(|m| proto::json_parse(m.as_bytes()));
        let campo_meta = |nome: &str| -> Option<String> {
            match meta.as_ref().and_then(|m| m.get(nome)) {
                Some(proto::JsonVal::Str(s)) => Some(s.clone()),
                _ => None,
            }
        };
        // Mesmas proteções do stream reverso (#64): URL fora da
        // base esperada nunca é buscada, redirect nunca é seguido.
        if !url_stream_valida(
            &st.cfg.mocambo_stream_base,
            campo_meta("stream_url").as_deref(),
            campo_meta("mocambo_token").as_deref(),
        ) {
            st.db.delete_by_slug(&item.slug);
            return Some(plain(
                StatusCode::GONE,
                "410 Gone: compartilhamento do Mocambo indisponível.\n",
            ));
        }
        let stream_url = campo_meta("stream_url").unwrap();
        let resposta =
            tokio::task::spawn_blocking(move || buscar_no_mocambo(&stream_url, None)).await;
        let up = resposta.ok().flatten()?;
        if up.status == 404 || up.status == 410 {
            st.db.delete_by_slug(&item.slug);
            return Some(plain(
                StatusCode::GONE,
                "410 Gone: compartilhamento revogado ou expirado no Mocambo.\n",
            ));
        }
        if up.status != 200 {
            return None;
        }
        // O PHP lê no máximo o teto + 1 para detectar excesso; aqui
        // o corpo já veio inteiro da busca e o excesso degrada.
        if up.corpo.len() > render::MAX_RENDER_BYTES {
            return None;
        }
        up.corpo
    } else {
        let nome_arquivo = item
            .file_path
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| item.slug.clone());
        let caminho = st.cfg.files_dir.join(&nome_arquivo);
        let Ok(meta) = std::fs::metadata(&caminho) else {
            return None;
        };
        if !meta.is_file() || meta.len() > render::MAX_RENDER_BYTES as u64 {
            return None;
        }
        std::fs::read(&caminho).ok()?
    };
    // O `renderFragment` do PHP devolve null com
    // FUXICO_DISABLE_PLANILHA=1; a biblioteca devolve erro onde o
    // binário falharia — os dois degradam para o pré-download.
    if std::env::var("FUXICO_DISABLE_PLANILHA").as_deref() == Ok("1") {
        return None;
    }
    let fragmento = render::RenderizadorBiblioteca
        .render_fragment(&bytes)
        .ok()?;
    Some(html(
        StatusCode::OK,
        render::pagina_planilha(
            &item.slug,
            item.original_name.as_deref(),
            item.size,
            &fragmento,
        ),
    ))
}

/// O ramo Mocambo do `App::streamRawFileItem` do PHP: revalida a URL
/// gravada, busca no Mocambo e serve — fatiando na borda quando o
/// Mocambo ignora o Range, e apagando o item quando ele revoga.
async fn stream_mocambo(
    st: &Arc<Estado>,
    item: &Item,
    partes: &[&str],
    headers: &HeaderMap,
) -> Response {
    let db = &st.db;
    let meta = item
        .mocambo_meta
        .as_deref()
        .and_then(|m| proto::json_parse(m.as_bytes()));
    let campo_meta = |nome: &str| -> Option<String> {
        match meta.as_ref().and_then(|m| m.get(nome)) {
            Some(proto::JsonVal::Str(s)) => Some(s.clone()),
            _ => None,
        }
    };
    if !url_stream_valida(
        &st.cfg.mocambo_stream_base,
        campo_meta("stream_url").as_deref(),
        campo_meta("mocambo_token").as_deref(),
    ) {
        db.delete_by_slug(&item.slug);
        return plain(
            StatusCode::GONE,
            "410 Gone: compartilhamento do Mocambo indisponível.\n",
        );
    }
    let stream_url = campo_meta("stream_url").unwrap();
    let range_bruto: Option<String> = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let faixa = range_bruto.as_deref().and_then(faixa_stream);
    let repassar = faixa.as_ref().map(|f| f.cabecalho());
    let url_busca = stream_url.clone();
    let resposta =
        tokio::task::spawn_blocking(move || buscar_no_mocambo(&url_busca, repassar)).await;
    let Some(up) = resposta.ok().flatten() else {
        return plain(
            StatusCode::BAD_GATEWAY,
            "502 Bad Gateway: Mocambo inacessível.\n",
        );
    };
    if up.status == 404 || up.status == 410 {
        db.delete_by_slug(&item.slug);
        return plain(
            StatusCode::GONE,
            "410 Gone: compartilhamento revogado ou expirado no Mocambo.\n",
        );
    }
    let item_size = if item.size != 0 {
        Some(item.size)
    } else {
        None
    };
    if up.status == 416 {
        let cr = match &up.content_range {
            Some(cr) if content_range_estrela_valido(cr) => cr.clone(),
            _ => format!(
                "bytes */{}",
                item_size
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "*".into())
            ),
        };
        let mut resp = Resp::texto(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "416 Range Not Satisfiable\n",
        );
        resp.headers.push(("content-range".into(), cr));
        resp.headers.push(("accept-ranges".into(), "bytes".into()));
        return resp.into_response();
    }
    if up.status != 200 && up.status != 206 {
        return plain(
            StatusCode::BAD_GATEWAY,
            &format!("502 Bad Gateway: Mocambo respondeu {}.\n", up.status),
        );
    }
    let mime = item
        .mime_type
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());
    let inline = mime.starts_with("image/")
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime.starts_with("text/")
        || mime == "application/pdf";
    let display = if partes.len() > 2 {
        partes[partes.len() - 1].to_string()
    } else {
        item.original_name
            .clone()
            .filter(|n| !n.is_empty())
            .or_else(|| item.file_path.clone())
            .unwrap_or_else(|| item.slug.clone())
    };
    let disposicao = format!(
        "{}; filename=\"{}\"",
        if inline { "inline" } else { "attachment" },
        display
    );
    let views_depois = item.views + 1;
    let queima = item.is_oneshot
        || item
            .max_downloads
            .map(|max| views_depois >= max)
            .unwrap_or(false);
    let conta_view_e_queima = |db: &Db| {
        db.increment_views(&item.slug);
        if queima {
            db.delete_by_slug(&item.slug);
        }
    };
    if up.status == 206 {
        let Some(cr) = &up.content_range else {
            return plain(
                StatusCode::BAD_GATEWAY,
                "502 Bad Gateway: Mocambo respondeu 206 sem Content-Range válido.\n",
            );
        };
        let Some((ini, fim)) = content_range_206(cr) else {
            return plain(
                StatusCode::BAD_GATEWAY,
                "502 Bad Gateway: Mocambo respondeu 206 sem Content-Range válido.\n",
            );
        };
        if ini == 0 {
            conta_view_e_queima(db);
        }
        let mut resp = Resp::nova(StatusCode::PARTIAL_CONTENT, &mime, up.corpo);
        resp.headers.push(("content-range".into(), cr.clone()));
        resp.headers.push((
            "content-length".into(),
            up.content_length
                .unwrap_or_else(|| (fim - ini + 1).max(0))
                .to_string(),
        ));
        resp.headers.push(("accept-ranges".into(), "bytes".into()));
        resp.headers
            .push(("content-disposition".into(), disposicao));
        return resp.into_response();
    }
    // 200 do Mocambo: com Range válido do cliente, fatia na borda.
    let total = up.content_length.or(item_size);
    if let Some(bruto) = &range_bruto {
        match &faixa {
            Some(f) => {
                if let Some(total) = total {
                    if total > 0 {
                        let (ini, fim) = match f {
                            FaixaStream::Sufixo(n) => {
                                if *n <= 0 {
                                    (total, total - 1)
                                } else {
                                    ((total - n).max(0), total - 1)
                                }
                            }
                            FaixaStream::DeAte(ini, fim) => {
                                (*ini, fim.map(|e| e.min(total - 1)).unwrap_or(total - 1))
                            }
                        };
                        if ini >= total || ini > fim {
                            let mut resp = Resp::texto(
                                StatusCode::RANGE_NOT_SATISFIABLE,
                                "416 Range Not Satisfiable\n",
                            );
                            resp.headers
                                .push(("content-range".into(), format!("bytes */{total}")));
                            resp.headers.push(("accept-ranges".into(), "bytes".into()));
                            return resp.into_response();
                        }
                        if ini == 0 {
                            conta_view_e_queima(db);
                        }
                        let fatia = up
                            .corpo
                            .get(ini as usize..=(fim as usize))
                            .unwrap_or(&[])
                            .to_vec();
                        let mut resp = Resp::nova(StatusCode::PARTIAL_CONTENT, &mime, fatia);
                        resp.headers
                            .push(("content-range".into(), format!("bytes {ini}-{fim}/{total}")));
                        resp.headers
                            .push(("content-length".into(), (fim - ini + 1).to_string()));
                        resp.headers.push(("accept-ranges".into(), "bytes".into()));
                        resp.headers
                            .push(("content-disposition".into(), disposicao.clone()));
                        return resp.into_response();
                    }
                }
            }
            None => {
                let _ = bruto;
                let mut resp = Resp::texto(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "416 Range Not Satisfiable\n",
                );
                resp.headers.push((
                    "content-range".into(),
                    format!(
                        "bytes */{}",
                        total.map(|t| t.to_string()).unwrap_or_else(|| "*".into())
                    ),
                ));
                resp.headers.push(("accept-ranges".into(), "bytes".into()));
                return resp.into_response();
            }
        }
    }
    conta_view_e_queima(db);
    let mut resp = Resp::nova(StatusCode::OK, &mime, up.corpo);
    if let Some(total) = total {
        resp.headers
            .push(("content-length".into(), total.to_string()));
    }
    resp.headers.push(("accept-ranges".into(), "bytes".into()));
    resp.headers
        .push(("content-disposition".into(), disposicao));
    resp.into_response()
}

/// `Views::renderFolderView` do PHP: a página de uma pasta (item
/// `folder` com a lista em `data.files`), transcrita do heredoc.
fn pagina_pasta(item: &Item) -> String {
    let dados = item
        .data
        .as_deref()
        .and_then(|d| proto::json_parse(d.as_bytes()));
    let arquivos: Vec<(String, i64)> = match dados.as_ref().and_then(|d| d.get("files")) {
        Some(proto::JsonVal::Arr(lista)) => lista
            .iter()
            .map(|f| {
                let caminho = match f.get("path") {
                    Some(proto::JsonVal::Str(s)) => s.clone(),
                    _ => "arquivo".to_string(),
                };
                let tamanho = f.get("size").map(|v| v.php_int()).unwrap_or(0);
                (caminho, tamanho)
            })
            .collect(),
        _ => Vec::new(),
    };
    let total: i64 = arquivos.iter().map(|(_, t)| t).sum();
    let mut linhas = String::new();
    for (caminho, tamanho) in &arquivos {
        let fmt = if *tamanho >= 1_048_576 {
            format!("{} MB", proto::numero_format_2(*tamanho as f64 / 1048576.0))
        } else if *tamanho >= 1024 {
            format!("{} KB", proto::numero_format_2(*tamanho as f64 / 1024.0))
        } else {
            format!("{tamanho} B")
        };
        linhas.push_str(&format!(
            "            <tr>\n                <td class=\"file-icon\">📄</td>\n                <td class=\"file-name\">{}</td>\n                <td class=\"file-size\">{}</td>\n            </tr>",
            proto::htmlspecialchars(caminho),
            fmt
        ));
    }
    let badge = if item.source == "mocambo" {
        "<span class=\"badge badge-mocambo\">🏰 Pasta do Mocambo</span>"
    } else {
        "<span class=\"badge badge-native\">📁 Pasta Compartilhada</span>"
    };
    let nome = item
        .original_name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| item.slug.clone());
    PASTA_HTML
        .replace("{{NOME}}", &proto::htmlspecialchars(&nome))
        .replace("{{SLUG}}", &proto::htmlspecialchars(&item.slug))
        .replace("{{BADGE}}", badge)
        .replace("{{COUNT}}", &arquivos.len().to_string())
        .replace("{{TOTAL}}", &proto::formato_tamanho(total))
        .replace("{{ROWS}}", &linhas)
}

/// O corpo da página de pasta do PHP, com os pontos dinâmicos como
/// marcadores (o CSS vai cru, sem passar por `format!`).
const PASTA_HTML: &str = r##"<!DOCTYPE html>
<html lang="pt">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>{{NOME}} - Fuxico Pasta</title>
    <meta property="og:type" content="website">
    <meta property="og:title" content="{{NOME}} — Pasta Fuxico">
    <meta property="og:description" content="Pasta compartilhada via Fuxico">
    <meta property="og:image" content="/{{SLUG}}/og.png">
    <meta property="og:image:width" content="1200">
    <meta property="og:image:height" content="630">
    <meta name="twitter:card" content="summary_large_image">
    <meta name="twitter:title" content="{{NOME}} — Pasta Fuxico">
    <meta name="twitter:description" content="Pasta compartilhada via Fuxico">
    <meta name="twitter:image" content="/{{SLUG}}/og.png">
    <link href="https://fonts.googleapis.com/css2?family=Anton&family=Space+Mono:wght@400;700&family=Space+Grotesk:wght@500;700&display=swap" rel="stylesheet">
    <style>
        :root {
            --bg-color: #121016;
            --card-bg: #1a1622;
            --text-main: #f5f4ef;
            --text-muted: #9f97ad;
            --acid-yellow: #e2f835;
            --acid-yellow-hover: #ccee22;
            --electric-pink: #ff2a85;
            --shadow-hard: 6px 6px 0px #0a080d;
            --font-display: 'Anton', sans-serif;
            --font-mono: 'Space Mono', monospace;
            --font-heading: 'Space Grotesk', sans-serif;
        }
        * { box-sizing: border-box; margin: 0; padding: 0; }
        body {
            background-color: var(--bg-color);
            background-image: radial-gradient(circle, rgba(226, 248, 53, 0.05) 1.5px, transparent 1.5px);
            background-size: 20px 20px;
            color: var(--text-main);
            font-family: var(--font-mono);
            min-height: 100vh;
            display: flex;
            align-items: center;
            justify-content: center;
            padding: 24px 16px;
        }
        .container.folder-view {
            background: var(--card-bg);
            border: 2px solid var(--acid-yellow);
            box-shadow: var(--shadow-hard);
            max-width: 720px;
            width: 100%;
            padding: 32px 24px;
            position: relative;
        }
        .trans-stripe {
            display: flex;
            flex-direction: column;
            width: 100%;
            height: 12px;
            margin-bottom: 24px;
            border-bottom: 2px solid #000;
        }
        .trans-stripe-line { flex: 1; width: 100%; }
        .trans-stripe-line.blue { background-color: #5BCEFA; }
        .trans-stripe-line.pink { background-color: #F5A9B8; }
        .trans-stripe-line.white { background-color: #FFFFFF; }
        .header {
            display: flex;
            justify-content: space-between;
            align-items: center;
            flex-wrap: wrap;
            gap: 12px;
            margin-bottom: 20px;
        }
        .title {
            font-family: var(--font-display);
            font-size: 2rem;
            color: var(--acid-yellow);
            text-shadow: 2px 2px 0px #000;
        }
        .badge {
            display: inline-block;
            font-size: 0.75rem;
            padding: 4px 10px;
            border-radius: 2px;
            font-weight: bold;
            text-transform: uppercase;
        }
        .badge-mocambo {
            background: #2a1538;
            color: #d175ff;
            border: 1px solid #ff2a85;
        }
        .badge-native {
            background: #1c2e1f;
            color: #55f385;
            border: 1px solid #55f385;
        }
        .folder-meta {
            color: var(--text-muted);
            font-size: 0.85rem;
            margin-bottom: 20px;
        }
        .table-wrap {
            background: #121016;
            border: 1px solid #383047;
            max-height: 420px;
            overflow-y: auto;
            margin-bottom: 24px;
        }
        table {
            width: 100%;
            border-collapse: collapse;
            font-size: 0.85rem;
        }
        th, td {
            padding: 10px 14px;
            text-align: left;
            border-bottom: 1px solid #221c2e;
        }
        th {
            background: #191422;
            color: var(--acid-yellow);
            font-family: var(--font-heading);
            text-transform: uppercase;
            font-size: 0.75rem;
        }
        .file-icon { width: 24px; text-align: center; }
        .file-name { word-break: break-all; color: var(--text-main); }
        .file-size { text-align: right; color: var(--text-muted); white-space: nowrap; }
        .actions {
            display: flex;
            justify-content: flex-end;
        }
        .btn {
            display: inline-block;
            text-decoration: none;
            font-family: var(--font-heading);
            font-size: 1.05rem;
            font-weight: bold;
            padding: 14px 24px;
            cursor: pointer;
            transition: all 0.15s ease;
            text-transform: uppercase;
            box-shadow: 3px 3px 0px #0a080d;
        }
        .btn-download-zip {
            background: var(--electric-pink);
            color: #fff;
            border: 2px solid #000;
        }
        .btn-download-zip:hover {
            opacity: 0.92;
            transform: translate(-1px, -1px);
            box-shadow: 4px 4px 0px #0a080d;
        }
    </style>
</head>
<body>
    <div class="container folder-view">
        <div class="trans-stripe">
            <div class="trans-stripe-line blue"></div>
            <div class="trans-stripe-line pink"></div>
            <div class="trans-stripe-line white"></div>
            <div class="trans-stripe-line pink"></div>
            <div class="trans-stripe-line blue"></div>
        </div>

        <div class="header">
            <h1 class="title">📁 {{NOME}}</h1>
            <div>{{BADGE}}</div>
        </div>

        <div class="folder-meta">
            Contém <strong>{{COUNT}}</strong> arquivo(s) &bull; Tamanho total estimado: <strong>{{TOTAL}}</strong>
        </div>

        <div class="table-wrap">
            <table>
                <thead>
                    <tr>
                        <th colspan="2">Nome / Caminho do Arquivo</th>
                        <th style="text-align: right;">Tamanho</th>
                    </tr>
                </thead>
                <tbody>
                    {{ROWS}}
                </tbody>
            </table>
        </div>

        <div class="actions">
            <a href="/{{SLUG}}/zip" class="btn btn-download-zip">📦 Baixar Pasta Completa (.zip)</a>
        </div>
    </div>
</body>
</html>"##;

/// Data/hora DOS de um instante Unix (UTC), como o `date()` do PHP
/// no `SimpleZip`: (data, hora) nos campos do ZIP.
fn dos_tempo(agora: i64) -> (u16, u16) {
    let dias = agora.div_euclid(86400);
    let segs = agora.rem_euclid(86400);
    let (hora, min, seg) = (segs / 3600, (segs % 3600) / 60, segs % 60);
    let z = dias + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dia = doy - (153 * mp + 2) / 5 + 1;
    let mes = if mp < 10 { mp + 3 } else { mp - 9 };
    let ano = if mes <= 2 { y + 1 } else { y };
    let dos_data = (((ano - 1980).max(0) as u16) << 9) | ((mes as u16) << 5) | (dia as u16);
    let dos_hora = ((hora as u16) << 11) | ((min as u16) << 5) | ((seg / 2) as u16);
    (dos_data, dos_hora)
}

/// O `SimpleZip` do PHP, com STORE em vez de DEFLATE: mesmas
/// entradas, mesmos conteúdos e mesmos metadados estruturais; o
/// método de compressão de cada entrada pode divergir do PHP (que
/// usa DEFLATE quando o conteúdo comprime), como declarado no
/// contrato da fatia.
fn montar_zip(arquivos: &[(String, Vec<u8>)], agora: i64) -> Vec<u8> {
    // Limpeza e deduplicação do SimpleZip: `\` vira `/`, sem `/`
    // inicial; nome repetido sobrescreve na posição original.
    let mut nomes: Vec<String> = Vec::new();
    let mut conteudos: Vec<Vec<u8>> = Vec::new();
    for (nome, conteudo) in arquivos {
        let limpo = nome.replace('\\', "/");
        let limpo = limpo.trim_start_matches('/').to_string();
        match nomes.iter().position(|n| n == &limpo) {
            Some(i) => conteudos[i] = conteudo.clone(),
            None => {
                nomes.push(limpo);
                conteudos.push(conteudo.clone());
            }
        }
    }
    let (dos_data, dos_hora) = dos_tempo(agora);
    let mut saida: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (nome, conteudo) in nomes.iter().zip(conteudos.iter()) {
        let crc = proto::crc32(conteudo);
        let offset = saida.len() as u32;
        let nome_b = nome.as_bytes();
        saida.extend_from_slice(&0x04034b50u32.to_le_bytes());
        saida.extend_from_slice(&20u16.to_le_bytes());
        saida.extend_from_slice(&0u16.to_le_bytes());
        saida.extend_from_slice(&0u16.to_le_bytes());
        saida.extend_from_slice(&dos_hora.to_le_bytes());
        saida.extend_from_slice(&dos_data.to_le_bytes());
        saida.extend_from_slice(&crc.to_le_bytes());
        saida.extend_from_slice(&(conteudo.len() as u32).to_le_bytes());
        saida.extend_from_slice(&(conteudo.len() as u32).to_le_bytes());
        saida.extend_from_slice(&(nome_b.len() as u16).to_le_bytes());
        saida.extend_from_slice(&0u16.to_le_bytes());
        saida.extend_from_slice(nome_b);
        saida.extend_from_slice(conteudo);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&dos_hora.to_le_bytes());
        central.extend_from_slice(&dos_data.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(conteudo.len() as u32).to_le_bytes());
        central.extend_from_slice(&(conteudo.len() as u32).to_le_bytes());
        central.extend_from_slice(&(nome_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&32u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nome_b);
    }
    let inicio_central = saida.len() as u32;
    let tamanho_central = central.len() as u32;
    saida.extend_from_slice(&central);
    saida.extend_from_slice(&0x06054b50u32.to_le_bytes());
    saida.extend_from_slice(&0u16.to_le_bytes());
    saida.extend_from_slice(&0u16.to_le_bytes());
    saida.extend_from_slice(&(nomes.len() as u16).to_le_bytes());
    saida.extend_from_slice(&(nomes.len() as u16).to_le_bytes());
    saida.extend_from_slice(&tamanho_central.to_le_bytes());
    saida.extend_from_slice(&inicio_central.to_le_bytes());
    saida.extend_from_slice(&0u16.to_le_bytes());
    saida
}

/// Os arquivos de uma pasta para o ZIP: `(caminho, conteúdo)` do
/// `data.files`, como o `handleFolderZipDownload` do PHP monta.
fn arquivos_da_pasta(item: &Item) -> Vec<(String, Vec<u8>)> {
    let dados = item
        .data
        .as_deref()
        .and_then(|d| proto::json_parse(d.as_bytes()));
    match dados.as_ref().and_then(|d| d.get("files")) {
        Some(proto::JsonVal::Arr(lista)) => lista
            .iter()
            .map(|f| {
                let caminho = match f.get("path") {
                    Some(proto::JsonVal::Str(s)) => s.clone(),
                    _ => "arquivo".to_string(),
                };
                let conteudo = match f.get("content") {
                    Some(proto::JsonVal::Str(s)) => s.clone().into_bytes(),
                    _ => Vec::new(),
                };
                (caminho, conteudo)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// O nome do ZIP de uma pasta: `preg_replace('/[^\w\-]/', '_',
/// original_name ?: slug)` do PHP (byte a byte, sem modificador /u).
fn nome_zip_pasta(item: &Item) -> String {
    let base = item
        .original_name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| item.slug.clone());
    let limpo: Vec<u8> = base
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                b
            } else {
                b'_'
            }
        })
        .collect();
    format!("{}.zip", String::from_utf8_lossy(&limpo))
}

// ---------- rota de item ----------

/// Content-Type pela extensão dos arquivos do site sob
/// `/page` (#107): o mapa do contrato da fatia; fora dele,
/// `application/octet-stream`.
fn content_type_pagina(caminho: &std::path::Path) -> &'static str {
    match mime::extensao(&caminho.to_string_lossy()).as_str() {
        "html" | "htm" => "text/html; charset=UTF-8",
        "css" => "text/css; charset=UTF-8",
        "js" | "mjs" => "text/javascript; charset=UTF-8",
        "json" => "application/json; charset=UTF-8",
        "txt" => "text/plain; charset=UTF-8",
        "md" | "markdown" => "text/markdown; charset=UTF-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// `/page[/<caminho>]` do #107: serve a pasta do site da
/// operadora (`Config::page_dir`). Diretório é o `index.html`
/// dele; segmento `.` ou `..`, arquivo ausente ou ilegível é o
/// 404 da casa — nada fora da pasta vaza.
fn servir_pagina_site(st: &Arc<Estado>, path: &str, lang: Lang, headers: &HeaderMap) -> Response {
    let resto = path.strip_prefix("page").unwrap_or("");
    let mut alvo = st.cfg.page_dir.clone();
    for seg in resto.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return item_404(lang, headers);
        }
        alvo.push(seg);
    }
    if alvo.is_dir() {
        alvo.push("index.html");
    }
    match std::fs::read(&alvo) {
        Ok(bytes) => Resp::nova(StatusCode::OK, content_type_pagina(&alvo), bytes).into_response(),
        Err(_) => item_404(lang, headers),
    }
}

async fn fallback(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    uri: OriginalUri,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
    corpo: Bytes,
) -> Response {
    st.purgar_expirados();
    let path = uri.path().trim_matches('/');
    let lang = detect_lang(&q, &headers, &st.cfg);

    // Raiz com método fora de GET/POST: o 405 do PHP.
    if path.is_empty() {
        if method == Method::POST {
            return upload(&st, &q, &headers, &corpo).await;
        }
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
    }

    // Painel e APIs do dashboard (#78); o PHP reescreve HEAD como
    // GET no despacho inteiro. Git HTTP é a fatia #81.
    if path == "painel" {
        let metodo = if method == Method::HEAD {
            Method::GET
        } else {
            method.clone()
        };
        if metodo != Method::GET {
            return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
        }
        return html(StatusCode::OK, painel_html(lang, &st.cfg));
    }
    if let Some(endpoint) = path.strip_prefix("api/") {
        let metodo = if method == Method::HEAD {
            Method::GET
        } else {
            method.clone()
        };
        return tratar_api(&st, endpoint, &metodo, &q, &headers, &corpo).await;
    }
    // Site na raiz (#107): com o modo ligado (`FUXICO_SITE_HTML`
    // configurada), a Web UI monta em `/fux` e o conteúdo do site
    // resolve sob `/page`. Desligado, os dois caminhos seguem o
    // fluxo comum de slug (404: nenhum item nasce com nome
    // reservado). As rotas da casa vêm antes do casamento git e
    // da busca de item, como `painel` e `api/` acima.
    if st.cfg.site_html.is_some() {
        if path == "fux" {
            if method == Method::GET || method == Method::HEAD {
                if wants_html(&headers) {
                    return html(StatusCode::OK, webui(lang, &st.cfg));
                }
                return plain(StatusCode::OK, &banner(lang, &base_url(&st.cfg, &headers)));
            }
            return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
        }
        if path == "page" || path.starts_with("page/") {
            if method != Method::GET && method != Method::HEAD {
                return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
            }
            return servir_pagina_site(&st, path, lang, &headers);
        }
    }
    // Git HTTP (#81): a regex do despacho do PHP sobre o
    // caminho — `<slug>[.git]/<ação>`, slug de um segmento só
    // (a ação `info/refs` tem dois segmentos).
    {
        let (prefixo, acao) = if let Some(p) = path.strip_suffix("/info/refs") {
            (p, "info/refs")
        } else if let Some(p) = path.strip_suffix("/git-upload-pack") {
            (p, "git-upload-pack")
        } else if let Some(p) = path.strip_suffix("/git-receive-pack") {
            (p, "git-receive-pack")
        } else {
            ("", "")
        };
        if !acao.is_empty() && !prefixo.is_empty() && !prefixo.contains('/') {
            let slug_git = match prefixo.strip_suffix(".git") {
                Some(s) if !s.is_empty() => s,
                _ => prefixo,
            };
            if prefixo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                let metodo = if method == Method::HEAD {
                    Method::GET
                } else {
                    method.clone()
                };
                return tratar_git_http(&st, slug_git, acao, &metodo, &q, &headers, &corpo);
            }
        }
    }

    let partes: Vec<&str> = path.split('/').collect();
    let primeiro = partes[0];
    let slug = primeiro.split('.').next().unwrap_or("").to_string();

    // Card OG: sem item, o 404 exato do PHP; com item, a geração do PNG
    // segue fora desta fatia (501 honesto).
    if method == Method::GET && path.starts_with("og/") {
        let og_slug = path[3..].split('.').next().unwrap_or("").to_string();
        if st.db.find_by_slug(&og_slug).is_none() {
            return plain(
                StatusCode::NOT_FOUND,
                "404 Not Found: Card não encontrado ou expirado.\n",
            );
        }
        return nao_portada();
    }

    let Some(item) = st.db.find_by_slug(&slug) else {
        return item_404(lang, &headers);
    };

    // Sub-rotas de arquivo: /<slug>/raw e /<slug>/r (tipo file).
    if partes.len() > 1 {
        let acao = partes[1];
        if (acao == "raw" || acao == "r") && item.tipo == "file" {
            if item.source == "mocambo" {
                return stream_mocambo(&st, &item, &partes, &headers).await;
            }
            if item.source != "native" {
                return nao_portada();
            }
            return stream_arquivo(&st, &item, &partes, &headers);
        }
        if acao == "zip" && item.tipo == "folder" {
            let arquivos = arquivos_da_pasta(&item);
            let zip = montar_zip(&arquivos, agora());
            let mut r = Resp::nova(StatusCode::OK, "application/zip", zip);
            r.headers.push((
                "content-disposition".into(),
                format!("attachment; filename=\"{}\"", nome_zip_pasta(&item)),
            ));
            r.headers
                .push(("content-length".into(), r.body.len().to_string()));
            return r.into_response();
        }
        // Sub-rotas de gist (#79): embed.js, raw/r e zip, na ordem
        // do PHP. Raw de nome inexistente e zip nulo não retornam
        // aqui — caem pro fluxo GET normal, como no PHP.
        if item.tipo == "gist" {
            if acao == "embed.js" {
                return embed_gist(&st, &item, &q, &headers);
            }
            if acao == "raw" || acao == "r" {
                let pedido_nome = partes[2..].join("/");
                let (nome_ref, conteudo) = if pedido_nome.is_empty() {
                    let arquivos = ler_arquivos_gist(&st, &slug);
                    let primeiro = arquivos.first().map(|(n, _)| n.clone()).unwrap_or_default();
                    let c = ler_arquivo_gist(&st, &slug, &primeiro);
                    (primeiro, c)
                } else {
                    let c = ler_arquivo_gist(&st, &slug, &pedido_nome);
                    (pedido_nome, c)
                };
                if let Some(bytes) = conteudo {
                    let mime = match mime::extensao(&nome_ref).as_str() {
                        "md" | "markdown" => "text/markdown; charset=UTF-8",
                        "json" => "application/json; charset=UTF-8",
                        "html" => "text/html; charset=UTF-8",
                        "css" => "text/css; charset=UTF-8",
                        _ => "text/plain; charset=UTF-8",
                    };
                    return Resp::nova(StatusCode::OK, mime, bytes).into_response();
                }
            }
            if acao == "zip" {
                if let Some(zip) = zip_gist(&st, &slug) {
                    let mut r = Resp::nova(StatusCode::OK, "application/zip", zip);
                    r.headers.push((
                        "content-disposition".into(),
                        format!("attachment; filename=\"{}\"", nome_zip_pasta(&item)),
                    ));
                    r.headers
                        .push(("content-length".into(), r.body.len().to_string()));
                    return r.into_response();
                }
            }
        }
        // Sub-rotas de git (#81): raw/r e zip pelo processo git;
        // conteúdo nulo e zip nulo não retornam aqui — caem pro
        // fluxo GET normal, como no PHP. O embed.js é o 404 dele.
        if item.tipo == "git" {
            if acao == "embed.js" {
                return Resp::texto(
                    StatusCode::NOT_FOUND,
                    "404 Not Found: embed.js só disponível para gists e arquivos.\n",
                )
                .into_response();
            }
            let repo_git = st.cfg.data_dir.join("repos").join(format!("{slug}.git"));
            if acao == "raw" || acao == "r" {
                let pedido_nome = if partes.len() > 2 {
                    partes[2..].join("/")
                } else {
                    "README.md".to_string()
                };
                if let Some(bytes) = git::conteudo_arquivo(&repo_git, &pedido_nome) {
                    let mime = match mime::extensao(&pedido_nome).as_str() {
                        "md" | "markdown" => "text/markdown; charset=UTF-8",
                        "json" => "application/json; charset=UTF-8",
                        "html" => "text/html; charset=UTF-8",
                        "css" => "text/css; charset=UTF-8",
                        _ => "text/plain; charset=UTF-8",
                    };
                    return Resp::nova(StatusCode::OK, mime, bytes).into_response();
                }
            }
            if acao == "zip" {
                if let Some(zip) = git::arquivo_zip(&repo_git) {
                    let mut r = Resp::nova(StatusCode::OK, "application/zip", zip);
                    r.headers.push((
                        "content-disposition".into(),
                        format!("attachment; filename=\"{}\"", nome_zip_git(&item)),
                    ));
                    r.headers
                        .push(("content-length".into(), r.body.len().to_string()));
                    return r.into_response();
                }
            }
        }
        if acao == "og" || acao == "og.png" || acao == "embed.js" || acao == "zip" {
            // Em item doc, o PHP responde o embed.js com o 404
            // dele (o widget é de gist e de arquivo) e deixa o zip
            // cair pro GET do doc (o `getGistZip` de doc é nulo).
            if item.tipo == "doc" && acao == "embed.js" {
                return Resp::texto(
                    StatusCode::NOT_FOUND,
                    "404 Not Found: embed.js só disponível para gists e arquivos.\n",
                )
                .into_response();
            }
            if item.tipo == "file" && acao == "embed.js" {
                // O PHP chama `Storage::getFileContent`, método que
                // não existe: o embed.js de arquivo é um fatal do
                // PHP (500 de corpo vazio), replicado e declarado.
                return Resp::nova(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "text/html; charset=UTF-8",
                    Vec::new(),
                )
                .into_response();
            }
            if !((item.tipo == "doc" || item.tipo == "gist" || item.tipo == "git") && acao == "zip")
            {
                return nao_portada();
            }
        }
        // Asset de documento: /<slug>/.../<arquivo> em <slug>_assets.
        let nome_asset = partes[partes.len() - 1];
        let caminho_asset = st
            .cfg
            .files_dir
            .join(format!("{}_assets", slug))
            .join(nome_asset);
        if caminho_asset.is_file() {
            let bytes = std::fs::read(&caminho_asset).unwrap_or_default();
            let mime_asset = mime::detectar_mime(&bytes);
            let mut r = Resp::nova(StatusCode::OK, &mime_asset, bytes);
            r.headers
                .push(("content-length".into(), r.body.len().to_string()));
            r.headers
                .push(("cache-control".into(), "public, max-age=86400".into()));
            return r.into_response();
        }
        // PDF compilado via Joaju: /<slug>/pdf (depois do asset,
        // como no PHP; vale pra qualquer item com fonte).
        if acao == "pdf" {
            return match servir_pdf(&st, &item) {
                Some(r) => r,
                None => Resp::texto_charset(
                    StatusCode::BAD_GATEWAY,
                    "Erro ao compilar PDF via Joaju.\n",
                )
                .into_response(),
            };
        }
        if item.tipo != "file" && item.tipo != "doc" && item.tipo != "gist" && item.tipo != "git" {
            return nao_portada();
        }
    }

    // DELETE rustypaste: X-Token do item, ficha mestre ou usuária dona.
    if method == Method::DELETE {
        let form = Formulario::default();
        let rota_auth = format!("DELETE /{slug}");
        let auth = st.resolve_auth(&headers, &form, &q, &rota_auth);
        let token_cru = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(|t| {
                let t = t.trim();
                t.strip_prefix("Bearer ").unwrap_or(t).to_string()
            })
            .unwrap_or_default();
        let eh_mestre = auth.as_ref().map(|a| a.role == "admin").unwrap_or(false);
        let eh_dona_usuaria = auth
            .as_ref()
            .map(|a| item.user_id.is_some() && a.user_id.is_some() && item.user_id == a.user_id)
            .unwrap_or(false);
        let eh_dona = (!token_cru.is_empty() && token_cru == item.x_token) || eh_dona_usuaria;
        if !eh_mestre && !eh_dona {
            return Resp::texto(StatusCode::UNAUTHORIZED, "Unauthorized\n").into_response();
        }
        st.apagar_arquivos_item(&item);
        st.db.delete_by_slug(&slug);
        return Resp::texto(StatusCode::OK, "File deleted.\n").into_response();
    }

    // Gestão 0x0: POST /<slug> com o token do item (delete/expires).
    if method == Method::POST {
        let form = proto::parse_corpo(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            &corpo,
        );
        let token = form.get("token").unwrap_or("");
        if token.is_empty() || token != item.x_token {
            return Resp::texto(StatusCode::UNAUTHORIZED, "Invalid management token.\n")
                .into_response();
        }
        if form.tem("delete") {
            st.apagar_arquivos_item(&item);
            st.db.delete_by_slug(&slug);
            return Resp::texto(StatusCode::OK, "File deleted.\n").into_response();
        }
        if form.tem("expires") {
            let novo = proto::parse_expiration(form.get("expires"), agora());
            st.db.update_expires(&slug, novo);
            return Resp::texto(StatusCode::OK, "Expiration updated.\n").into_response();
        }
        return Resp::texto(
            StatusCode::BAD_REQUEST,
            "Bad Request: specify 'delete' or 'expires'.\n",
        )
        .into_response();
    }

    if method == Method::GET || method == Method::HEAD {
        if q.contains_key("og") {
            return nao_portada();
        }
        match item.tipo.as_str() {
            "url" => {
                st.db.increment_views(&slug);
                let views_depois = item.views + 1;
                let queima = item.is_oneshot
                    || item
                        .max_downloads
                        .map(|max| views_depois >= max)
                        .unwrap_or(false);
                if queima {
                    st.db.delete_by_slug(&slug);
                }
                let alvo = item.target_url.clone().unwrap_or_default();
                let mut r = Resp {
                    status: StatusCode::FOUND,
                    headers: vec![("location".into(), alvo)],
                    body: Vec::new(),
                };
                r.headers.push(("content-length".into(), "0".into()));
                return r.into_response();
            }
            "folder" => {
                st.db.increment_views(&slug);
                return html(StatusCode::OK, pagina_pasta(&item));
            }
            "doc" => {
                // Pedido direto de PDF (`/<slug>.pdf`): compila e
                // serve sem contar view; a falha cai pro fluxo
                // normal do doc, como no PHP.
                if primeiro.ends_with(".pdf") {
                    if let Some(r) = servir_pdf(&st, &item) {
                        return r;
                    }
                }
                st.db.increment_views(&slug);
                let views_depois = item.views + 1;
                let queima = item.is_oneshot
                    || item
                        .max_downloads
                        .map(|max| views_depois >= max)
                        .unwrap_or(false);
                if queima {
                    // O PHP apaga arquivos e item ANTES de servir:
                    // o stream abaixo responde então o 404 do
                    // `Storage::streamFile` (quirk provado na
                    // suíte).
                    st.apagar_arquivos_item(&item);
                    st.db.delete_by_slug(&slug);
                }
                let aceita = headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let bruto = q.contains_key("raw") || !aceita.contains("text/html");
                let fp = item.file_path.clone().unwrap_or_default();
                if bruto {
                    let nome = item
                        .original_name
                        .clone()
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("{slug}.md"));
                    return stream_puro(
                        &st,
                        &fp,
                        "text/plain; charset=UTF-8",
                        &nome,
                        true,
                        &headers,
                    );
                }
                // Rebake só por ausência do assado, com o
                // `created_at` e o tema gravados no item.
                let html_nome = format!("{slug}.html");
                if !st.caminho_arquivo(&html_nome).is_file() {
                    let tema = match tema_gravado(&item).as_deref() {
                        Some("acad") => "acad",
                        _ => "zine",
                    };
                    assar_doc(&st, &item, tema);
                }
                let display = match item.original_name.as_deref().filter(|n| !n.is_empty()) {
                    Some(n) => format!("{}.html", mime::nome_sem_extensao(n)),
                    None => html_nome.clone(),
                };
                return stream_puro(
                    &st,
                    &html_nome,
                    "text/html; charset=UTF-8",
                    &display,
                    true,
                    &headers,
                );
            }
            "gist" => {
                st.db.increment_views(&slug);
                let views_depois = item.views + 1;
                let queima = item.is_oneshot
                    || item
                        .max_downloads
                        .map(|max| views_depois >= max)
                        .unwrap_or(false);
                if queima {
                    // O PHP apaga arquivos e item ANTES de servir:
                    // o bruto sai vazio e o HTML sai a página
                    // reassada com zero arquivos (quirk provado
                    // na suíte).
                    st.apagar_arquivos_item(&item);
                    st.db.delete_by_slug(&slug);
                }
                let aceita = headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let bruto = q.contains_key("raw") || !aceita.contains("text/html");
                if bruto {
                    let arquivos = ler_arquivos_gist(&st, &slug);
                    let mut corpo: Vec<u8> = Vec::new();
                    if arquivos.len() == 1 {
                        corpo = arquivos[0].1.clone();
                    } else {
                        for (nome, conteudo) in &arquivos {
                            corpo.extend_from_slice(format!("=== File: {nome} ===\n").as_bytes());
                            corpo.extend_from_slice(conteudo);
                            corpo.extend_from_slice(b"\n\n");
                        }
                    }
                    return Resp::nova(StatusCode::OK, "text/plain; charset=UTF-8", corpo)
                        .into_response();
                }
                // Rebake só por ausência do assado, sem tema, com
                // o `created_at` gravado no item.
                let html_nome = format!("{slug}.html");
                if !st.caminho_arquivo(&html_nome).is_file() {
                    reassar_gist(&st, &item, &headers);
                }
                if queima {
                    // O `streamFile` com a queima serve o assado e
                    // o apaga ao fim do pedido (o parâmetro
                    // `$oneshot` dele é o `$shouldBurn`).
                    let caminho = st.caminho_arquivo(&html_nome);
                    let bytes = std::fs::read(&caminho).unwrap_or_default();
                    let resp = servir_stream(
                        bytes,
                        "text/html; charset=UTF-8",
                        &html_nome,
                        true,
                        &headers,
                    );
                    let _ = std::fs::remove_file(&caminho);
                    return resp;
                }
                return stream_puro(
                    &st,
                    &html_nome,
                    "text/html; charset=UTF-8",
                    &html_nome,
                    true,
                    &headers,
                );
            }
            "git" => {
                st.db.increment_views(&slug);
                let views_depois = item.views + 1;
                let queima = item.is_oneshot
                    || item
                        .max_downloads
                        .map(|max| views_depois >= max)
                        .unwrap_or(false);
                if queima {
                    // O PHP apaga arquivos e item ANTES de servir:
                    // o texto puro sai com os metadados do repo já
                    // apagado e o HTML sai a página reassada vazia.
                    st.apagar_arquivos_item(&item);
                    st.db.delete_by_slug(&slug);
                }
                let aceita = headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let bruto = q.contains_key("raw") || !aceita.contains("text/html");
                let repo_git = st.cfg.data_dir.join("repos").join(format!("{slug}.git"));
                if bruto {
                    let meta = git::metadados(&repo_git);
                    let mut texto = format!(
                        "Fuxico Git Repository: {slug}\nClone URL: {}/{slug}.git\nBranch: {} ({} commits)\n",
                        base_url(&st.cfg, &headers),
                        meta.branch_padrao,
                        meta.total_commits
                    );
                    if !meta.arquivos.is_empty() {
                        texto.push_str(&format!("Files ({}):\n", meta.arquivos.len()));
                        for arquivo in &meta.arquivos {
                            texto.push_str(&format!(
                                "  - {} ({} bytes)\n",
                                arquivo.nome, arquivo.tamanho
                            ));
                        }
                    }
                    return Resp::nova(
                        StatusCode::OK,
                        "text/plain; charset=UTF-8",
                        texto.into_bytes(),
                    )
                    .into_response();
                }
                // Rebake só por ausência do assado, com o título
                // `original_name ?: "<slug>.git"`, o `created_at`
                // do item e o tema zine.
                let html_nome = format!("{slug}.html");
                if !st.caminho_arquivo(&html_nome).is_file() {
                    let titulo = item
                        .original_name
                        .clone()
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| format!("{slug}.git"));
                    assar_pagina_repo(&st, &slug, &titulo, item.created_at, &headers);
                }
                if queima {
                    // O `streamFile` com a queima serve o assado e
                    // o apaga ao fim do pedido.
                    let caminho = st.caminho_arquivo(&html_nome);
                    let bytes = std::fs::read(&caminho).unwrap_or_default();
                    let resp = servir_stream(
                        bytes,
                        "text/html; charset=UTF-8",
                        &html_nome,
                        true,
                        &headers,
                    );
                    let _ = std::fs::remove_file(&caminho);
                    return resp;
                }
                return stream_puro(
                    &st,
                    &html_nome,
                    "text/html; charset=UTF-8",
                    &html_nome,
                    true,
                    &headers,
                );
            }
            "file" => {
                if item.source != "native" && item.source != "mocambo" {
                    return nao_portada();
                }
                let aceita = headers
                    .get(header::ACCEPT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let ua = headers
                    .get(header::USER_AGENT)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let bruto =
                    q.contains_key("raw") || q.contains_key("r") || q.contains_key("download");
                let terminal = ["curl", "wget", "httpie", "aria2", "fetch"]
                    .iter()
                    .any(|p| ua.to_lowercase().starts_with(p));
                let navegador_html = aceita.contains("text/html") && !terminal;
                if navegador_html && !bruto {
                    // Planilha compartilhada (#79): a página do
                    // `renderSpreadsheetPage` do PHP, com o fragmento
                    // do ponto tipado do #80; sem página, degrada
                    // para o pré-download. Ver a página não conta
                    // view nem queima oneshot.
                    if render::eh_planilha(item.mime_type.as_deref(), item.original_name.as_deref())
                    {
                        if let Some(pagina) = pagina_planilha_compartilhada(&st, &item).await {
                            return pagina;
                        }
                    }
                    return html(StatusCode::OK, pagina_pre_download(&item));
                }
                if item.source == "mocambo" {
                    return stream_mocambo(&st, &item, &partes, &headers).await;
                }
                return stream_arquivo(&st, &item, &partes, &headers);
            }
            _ => return nao_portada(),
        }
    }

    plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n")
}

/// `Storage::ensureDirectories` + `protectDirectory` do PHP:
/// as pastas de dados, de arquivos e de repos existem e ganham
/// `.htaccess` e `index.html` de proteção quando faltam.
fn garantir_estrutura(cfg: &Config) {
    const HTACCESS: &str = "# Fuxico Security Lockdown\n# Prevent direct web access to internal data and files\n<IfModule mod_authz_core.c>\n    Require all denied\n</IfModule>\n<IfModule !mod_authz_core.c>\n    Deny from all\n</IfModule>\n";
    const INDEX: &str = "<!DOCTYPE html><html><head><title>403 Forbidden</title></head><body><h1>403 Forbidden</h1><p>Direct access denied.</p></body></html>";
    for dir in [
        cfg.data_dir.clone(),
        cfg.files_dir.clone(),
        cfg.data_dir.join("repos"),
    ] {
        let _ = std::fs::create_dir_all(&dir);
        let ht = dir.join(".htaccess");
        if !ht.exists() {
            let _ = std::fs::write(&ht, HTACCESS);
        }
        let idx = dir.join("index.html");
        if !idx.exists() {
            let _ = std::fs::write(&idx, INDEX);
        }
    }
}

pub fn app(cfg: Config) -> Router {
    garantir_estrutura(&cfg);
    let db = Db::new(cfg.db_path.clone());
    // Cara-Crachá (#91): duas instâncias do núcleo sobre a mesma
    // loja — uma para o adaptador axum da gestão (rotas do contrato
    // e página `/tokens`, montadas na raiz por merge), outra para a
    // validação local no `resolve_auth`.
    let loja = LojaSqlite::abrir(&cfg.tokens_db_path)
        .expect("server-rs: abrindo a loja de tokens Cara-Crachá");
    let gestao = ConfigGestao::nova(IDENTIDADES_SERVICO.iter().map(|s| s.to_string()).collect());
    let rotas_tokens = axum_adapter::rotas(gestao, novo_servico(loja.clone()));
    let estado = Arc::new(Estado {
        cfg,
        db,
        tokens: Mutex::new(novo_servico(loja)),
    });
    // O merge pede os dois lados sem estado pendente: o roteador
    // principal recebe o estado antes, e o das rotas da crate já
    // traz o dele do adaptador.
    let principal = Router::new()
        .route("/", axum::routing::any(raiz_any))
        .route("/list", axum::routing::any(list_any))
        .fallback(fallback)
        // O teto de corpo é o `max_upload_size` da configuração
        // (500 MiB, como no PHP), aplicado na validação do upload —
        // sem isto o limite padrão de 2 MiB do extrator `Bytes`
        // rejeitava com 413 qualquer arquivo maior (#79, ph7).
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(estado);
    principal.merge(rotas_tokens)
}

/// CLI de emergência de tokens de serviço (#91, regra 10 do
/// contrato): roda no binário do servidor, sem subir o HTTP, sobre
/// a mesma loja e o mesmo catálogo da gestão web. Devolve o código
/// de saída do processo.
///
/// - `tokens list <dona>` — metadados dos tokens da dona.
/// - `tokens create <dona> <nome> <escopos-csv> <validade_dias>` —
///   cria e imprime o token em claro **uma única vez**, nesta saída.
/// - `tokens revoke <dona> <id>` — revoga (idempotente).
pub fn tokens_cli(cfg: &Config, args: &[String]) -> i32 {
    let loja = match LojaSqlite::abrir(&cfg.tokens_db_path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("tokens: {e}");
            return 1;
        }
    };
    let mut servico = novo_servico(loja);
    let args: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    match args.as_slice() {
        ["list", dona] => match servico.listar(dona) {
            Ok(lista) => {
                for info in &lista {
                    println!(
                        "id: {} nome: {} escopos: {} criado_em: {} expira_em: {} revogado: {}",
                        info.id,
                        info.nome,
                        info.escopos.join(","),
                        info.criado_em,
                        info.expira_em,
                        info.revogado
                    );
                }
                0
            }
            Err(e) => {
                eprintln!("tokens list: {e}");
                1
            }
        },
        ["create", dona, nome, escopos, dias] => {
            let Some(dias) = dias.parse::<u32>().ok().filter(|d| *d > 0) else {
                eprintln!("tokens create: validade_dias deve ser um inteiro positivo");
                return 2;
            };
            let escopos: Vec<String> = escopos
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            match servico.criar(CriarToken {
                dona: dona.to_string(),
                nome: nome.to_string(),
                escopos,
                restricoes: Vec::new(),
                validade_dias: dias,
            }) {
                Ok(criado) => {
                    println!("id: {}", criado.info.id);
                    println!("token: {}", criado.token);
                    0
                }
                Err(e) => {
                    eprintln!("tokens create: {e}");
                    1
                }
            }
        }
        ["revoke", dona, id] => match servico.revogar(dona, id) {
            Ok(()) => {
                println!("revogado: {id}");
                0
            }
            Err(e) => {
                eprintln!("tokens revoke: {e}");
                1
            }
        },
        _ => {
            eprintln!(
                "uso: fuxico-server-rs tokens <list <dona> | create <dona> <nome> \
                 <escopos-csv> <validade_dias> | revoke <dona> <id>>"
            );
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config {
            public_mode: false,
            max_upload_size: 524_288_000,
            lang_env: None,
            auth_tokens: vec![],
            addr: "127.0.0.1:0".to_string(),
            data_dir: PathBuf::from("/tmp/fuxico-rs-testes"),
            db_path: PathBuf::from("/tmp/fuxico-rs-testes/fuxico.sqlite"),
            tokens_db_path: PathBuf::from("/tmp/fuxico-rs-testes/fuxico.sqlite"),
            files_dir: PathBuf::from("/tmp/fuxico-rs-testes/files"),
            base_url: None,
            slug_len: 5,
            secret_slug_len: 16,
            mocambo_secret: String::new(),
            mocambo_stream_base: String::new(),
            joaju_url: "http://joaju:3000".to_string(),
            site_html: None,
            page_dir: PathBuf::from("/tmp/fuxico-rs-testes/page"),
        }
    }

    #[test]
    fn dos_tempo_bateria_calendario() {
        // Esperados calculados por calendário gregoriano proléptico
        // independente (não pelo algoritmo sob teste): data DOS =
        // (max(ano-1980,0)<<9)|(mês<<5)|dia; hora DOS =
        // (hora<<11)|(min<<5)|(seg/2). Inclui fronteiras de era/ano
        // bissexto (1900 e 2100 não bissextos, 2000 bissexto), o
        // clamp pré-1980, segundos ímpares e o ano 0 (z < 0 e z = 0
        // no quadro deslocado, conferidos à mão).
        let casos: &[(i64, u16, u16)] = &[
            (0, 33, 0),
            (-1, 415, 49021),
            (-86400, 415, 0),
            (315532800, 33, 0),
            (315532799, 415, 49021),
            (951782400, 10333, 0),
            (951868800, 10337, 0),
            (-2203891200, 97, 0),
            (-2203977600, 92, 0),
            (4102444800, 61473, 0),
            (4354819198, 65439, 49021),
            (4354819199, 65439, 49021),
            (-11676096000, 33, 0),
            (1234567890, 14925, 48111),
            (1700000000, 22382, 45482),
            (86399, 33, 49021),
            (86400, 34, 0),
            (3600, 33, 2048),
            (60, 33, 32),
            (61, 33, 32),
            (3599, 33, 1917),
            (45296, 33, 25692),
            (31535999, 415, 49021),
            (31536000, 33, 0),
            (68169600, 93, 0),
            (68256000, 97, 0),
            (1672580261, 22049, 27828),
            (1675172261, 22079, 27828),
            (1675258661, 22081, 27828),
            (1677591461, 22108, 27828),
            (1677677861, 22113, 27828),
            (1680269861, 22143, 27828),
            (1680356261, 22145, 27828),
            (1682861861, 22174, 27828),
            (1682948261, 22177, 27828),
            (1685540261, 22207, 27828),
            (1685626661, 22209, 27828),
            (1688132261, 22238, 27828),
            (1688218661, 22241, 27828),
            (1690810661, 22271, 27828),
            (1690897061, 22273, 27828),
            (1693489061, 22303, 27828),
            (1693575461, 22305, 27828),
            (1696081061, 22334, 27828),
            (1696167461, 22337, 27828),
            (1698759461, 22367, 27828),
            (1698845861, 22369, 27828),
            (1701351461, 22398, 27828),
            (1701437861, 22401, 27828),
            (1704029861, 22431, 27828),
            (1704116261, 22561, 27828),
            (1706708261, 22591, 27828),
            (1706794661, 22593, 27828),
            (1709213861, 22621, 27828),
            (1709300261, 22625, 27828),
            (1711892261, 22655, 27828),
            (1711978661, 22657, 27828),
            (1714484261, 22686, 27828),
            (1714570661, 22689, 27828),
            (1717162661, 22719, 27828),
            (1717249061, 22721, 27828),
            (1719754661, 22750, 27828),
            (1719841061, 22753, 27828),
            (1722433061, 22783, 27828),
            (1722519461, 22785, 27828),
            (1725111461, 22815, 27828),
            (1725197861, 22817, 27828),
            (1727703461, 22846, 27828),
            (1727789861, 22849, 27828),
            (1730381861, 22879, 27828),
            (1730468261, 22881, 27828),
            (1732973861, 22910, 27828),
            (1733060261, 22913, 27828),
            (1735652261, 22943, 27828),
            (939746861, 10060, 34292),
            (2194594957, 30450, 19794),
            (1816672209, 24315, 14660),
            (2874716744, 41540, 9014),
            (1015336873, 11365, 28710),
            (1350235280, 16718, 35498),
            (1371636082, 17107, 20523),
            (3423878927, 50401, 11159),
            (3289285603, 48250, 21333),
            (2439259455, 34451, 8327),
            (981341529, 10821, 5764),
            (599680996, 4641, 36968),
            (1822718164, 24389, 13442),
            (443246106, 2098, 7907),
            (1176864336, 13970, 5554),
            (787534182, 7567, 48053),
            (3432650355, 50506, 36711),
            (2424687168, 34145, 24984),
            (3396784177, 49941, 31026),
            (1642916367, 21559, 11501),
            (1057318626, 12004, 23715),
            (2076375970, 28499, 6341),
            (2382347895, 33501, 23111),
            (3872007016, 57643, 43976),
            (3272332996, 47915, 10984),
            (1895324174, 25654, 30471),
            (2972090413, 43111, 9478),
            (3827479502, 56975, 26017),
            (710545253, 6375, 44314),
            (1956750952, 26659, 28410),
            (772219723, 7381, 35733),
            (1430998070, 18087, 23417),
            (3664523811, 54350, 23065),
            (4194202023, 62845, 225),
            (2403074201, 33880, 17556),
            (491808851, 2818, 11333),
            (3356244663, 49321, 20833),
            (4233901535, 63586, 23985),
            (3296956103, 48343, 10507),
            (1740846725, 23137, 33794),
            (-62162121600, 93, 0),
            (-62162035200, 97, 0),
        ];
        for &(ts, data, hora) in casos {
            assert_eq!(dos_tempo(ts), (data, hora), "ts={ts}");
        }
    }

    #[test]
    fn banner_confere_com_o_php() {
        let b = banner(Lang::En, "http://x.local");
        assert!(b.starts_with("  ___ _   ___  _____ ___  ___ \n"));
        assert!(b.contains("Word-of-mouth street mischief\n"));
        assert!(b.contains("curl -F 'file=@yourfile.png' http://x.local/\n"));
        assert!(b.ends_with("cat dump.sql | ./bin/fux -q\n"));
        let b = banner(Lang::Pt, "http://x.local");
        assert!(b.contains("A malícia popular do boca a boca\n"));
    }

    #[test]
    fn deteccao_de_idioma_igual_ao_php() {
        let mut h = HeaderMap::new();
        let q = HashMap::new();
        assert_eq!(detect_lang(&q, &h, &cfg()), Lang::En);
        h.insert(header::ACCEPT_LANGUAGE, "pt-BR,pt;q=0.9".parse().unwrap());
        assert_eq!(detect_lang(&q, &h, &cfg()), Lang::Pt);
        let mut q2 = HashMap::new();
        q2.insert("lang".to_string(), "en".to_string());
        assert_eq!(detect_lang(&q2, &h, &cfg()), Lang::En);
    }

    #[test]
    fn ficha_sem_configuracao_nao_autentica() {
        // #84 (fail-closed): lista vazia não aceita ficha nenhuma.
        let nenhuma: Vec<String> = vec![];
        assert!(!ficha_aceita(&nenhuma, "qualquer-ficha"));
        assert!(!ficha_aceita(&nenhuma, ""));
        // Com fichas configuradas, só as que conferem.
        let fichas = vec!["ficha-certa".to_string()];
        assert!(ficha_aceita(&fichas, "ficha-certa"));
        assert!(!ficha_aceita(&fichas, "ficha-errada"));
        assert!(!ficha_aceita(&fichas, ""));
    }

    #[test]
    fn webui_substitui_os_marcadores() {
        let out = webui(Lang::Pt, &cfg());
        assert!(!out.contains("{{"));
        assert!(out.contains("const IS_PUBLIC_MODE = false;"));
        assert!(out.contains("MAX: 500 MB"));
        let mut c = cfg();
        c.public_mode = true;
        let out = webui(Lang::Pt, &c);
        assert!(out.contains("const IS_PUBLIC_MODE = true;"));
        assert!(out.contains("Modo público ativo: qualquer um pode fuxicar sem token!"));
    }

    #[test]
    fn url_stream_valida_como_o_php() {
        let base = "http://127.0.0.1:9999";
        let tok = "moca_tok_abc123";
        let url = format!("{base}/api/internal/stream/{tok}");
        assert!(url_stream_valida(base, Some(&url), Some(tok)));
        assert!(!url_stream_valida(
            base,
            Some(&url),
            Some("moca_tok_outro1")
        ));
        assert!(!url_stream_valida(base, Some("http://evil/x"), Some(tok)));
        assert!(!url_stream_valida("", Some(&url), Some(tok)));
        assert!(!url_stream_valida(base, None, Some(tok)));
        assert!(!url_stream_valida(base, Some(&url), None));
        assert!(!url_stream_valida(base, Some(&url), Some("moca_tok_curto")));
    }

    #[test]
    fn faixa_stream_ancorada() {
        assert!(matches!(
            faixa_stream("bytes=2-5"),
            Some(FaixaStream::DeAte(2, Some(5)))
        ));
        assert!(matches!(
            faixa_stream("bytes=-4"),
            Some(FaixaStream::Sufixo(4))
        ));
        assert!(matches!(
            faixa_stream("bytes=7-"),
            Some(FaixaStream::DeAte(7, None))
        ));
        assert!(faixa_stream("bytes=-").is_none());
        assert!(faixa_stream("bytes=0-4,6-8").is_none());
        assert!(faixa_stream("items=0-4").is_none());
        assert_eq!(
            faixa_stream("bytes=-4").map(|f| f.cabecalho()),
            Some("bytes=-4".to_string())
        );
    }

    #[test]
    fn zip_store_le_de_volta() {
        let zip = montar_zip(
            &[
                ("a.txt".into(), b"ola".to_vec()),
                ("sub/b.txt".into(), b"mundo".to_vec()),
            ],
            1_700_000_000,
        );
        // Assinaturas e EOCD coerentes.
        assert_eq!(&zip[0..4], b"PK\x03\x04");
        let eocd = &zip[zip.len() - 22..];
        assert_eq!(&eocd[0..4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([eocd[10], eocd[11]]), 2);
        // O conteúdo aparece armazenado (STORE).
        assert!(zip.windows(3).any(|w| w == b"ola"));
        assert!(zip.windows(5).any(|w| w == b"mundo"));
    }

    #[test]
    fn ts_filtro_datas() {
        assert_eq!(ts_filtro("2023-11-14", false), Some(1_699_920_000));
        assert_eq!(ts_filtro("2023-11-14", true), Some(1_700_006_399));
        assert_eq!(ts_filtro("1700000000", false), Some(1_700_000_000));
        assert_eq!(ts_filtro("banana", false), None);
        assert_eq!(ts_filtro("", false), None);
    }

    #[test]
    fn faixa_range_como_a_regex_do_php() {
        assert_eq!(faixa_range("bytes=0-4"), Some(("0".into(), "4".into())));
        assert_eq!(faixa_range("bytes=4-"), Some(("4".into(), "".into())));
        assert_eq!(faixa_range("bytes=-4"), Some(("".into(), "4".into())));
        assert_eq!(faixa_range("bytes=banana"), None);
        assert_eq!(faixa_range("items=0-4"), None);
    }

    #[test]
    fn pre_download_substitui_os_marcadores() {
        let item = Item {
            id: "0123456789abcdef".into(),
            slug: "abcde".into(),
            original_name: Some("hello.txt".into()),
            tipo: "file".into(),
            target_url: None,
            file_path: Some("abcde.txt".into()),
            mime_type: Some("text/plain".into()),
            size: 19,
            x_token: "tok".into(),
            is_oneshot: false,
            max_downloads: None,
            hash: None,
            expires_at: None,
            created_at: 0,
            views: 0,
            user_id: None,
            source: "native".into(),
            mocambo_meta: None,
            data: None,
        };
        let out = pagina_pre_download(&item);
        assert!(!out.contains("{{"), "sobrou marcador: {out}");
        assert!(out.contains("<title>hello.txt - Fuxico Pré-Download</title>"));
        assert!(out.contains("(19 B, text/plain)"));
        assert!(out.contains("/abcde/r"));
    }
    // ---------- baterias da rodada 4 da ph7 (lib.rs) ----------

    #[test]
    fn php_filter_bool_bateria() {
        for v in [
            "1", "true", "TRUE", " True ", "on", "ON", "yes", "YES", "oN",
        ] {
            assert!(php_filter_bool(v), "{v:?} devia ser true");
        }
        for v in ["0", "false", "off", "no", "", "2", "sim", "verdade", " "] {
            assert!(!php_filter_bool(v), "{v:?} devia ser false");
        }
    }

    #[test]
    fn config_from_env_bateria() {
        // Limpa antes e depois: nenhum outro teste desta suíte lê o
        // ambiente, e o `from_env` é o único leitor.
        let vars = [
            "FUXICO_PUBLIC_MODE",
            "FUXICO_MAX_UPLOAD_SIZE",
            "FUXICO_LANG",
            "FUXICO_AUTH_TOKENS",
            "FUXICO_RS_ADDR",
            "FUXICO_DATA_DIR",
            "FUXICO_TOKENS_DB_PATH",
            "FUXICO_BASE_URL",
            "FUXICO_SLUG_LENGTH",
            "FUXICO_SECRET_SLUG_LENGTH",
            "FUXICO_MOCAMBO_SECRET",
            "FUXICO_MOCAMBO_STREAM_BASE_URL",
            "FUXICO_JOAJU_URL",
            "FUXICO_SITE_HTML",
            "FUXICO_PAGE_DIR",
        ];
        for v in vars {
            std::env::remove_var(v);
        }
        std::env::set_var("FUXICO_LANG", "PT");
        assert_eq!(Config::from_env().lang_env.as_deref(), Some("pt"));
        std::env::set_var("FUXICO_LANG", "en");
        assert_eq!(Config::from_env().lang_env.as_deref(), Some("en"));
        std::env::set_var("FUXICO_LANG", "fr");
        assert_eq!(Config::from_env().lang_env, None);
        std::env::remove_var("FUXICO_LANG");
        std::env::set_var("FUXICO_AUTH_TOKENS", " alfa ,, beta ,");
        assert_eq!(
            Config::from_env().auth_tokens,
            vec!["alfa".to_string(), "beta".to_string()]
        );
        std::env::remove_var("FUXICO_AUTH_TOKENS");
        std::env::set_var("FUXICO_TOKENS_DB_PATH", "");
        let c = Config::from_env();
        assert_eq!(c.tokens_db_path, c.db_path);
        std::env::set_var("FUXICO_TOKENS_DB_PATH", "/tmp/fuxico-tokens-x.sqlite");
        assert_eq!(
            Config::from_env().tokens_db_path,
            PathBuf::from("/tmp/fuxico-tokens-x.sqlite")
        );
        std::env::remove_var("FUXICO_TOKENS_DB_PATH");
        std::env::set_var("FUXICO_BASE_URL", "");
        assert_eq!(Config::from_env().base_url, None);
        std::env::set_var("FUXICO_BASE_URL", "https://exemplo.com");
        assert_eq!(
            Config::from_env().base_url.as_deref(),
            Some("https://exemplo.com")
        );
        std::env::remove_var("FUXICO_BASE_URL");
        std::env::set_var("FUXICO_PUBLIC_MODE", "yes");
        assert!(Config::from_env().public_mode);
        std::env::set_var("FUXICO_PUBLIC_MODE", "0");
        assert!(!Config::from_env().public_mode);
        std::env::remove_var("FUXICO_PUBLIC_MODE");
        std::env::set_var("FUXICO_JOAJU_URL", "");
        assert_eq!(Config::from_env().joaju_url, "http://joaju:3000");
        std::env::set_var("FUXICO_JOAJU_URL", "http://joaju.local:9000/");
        assert_eq!(Config::from_env().joaju_url, "http://joaju.local:9000");
        std::env::remove_var("FUXICO_JOAJU_URL");
        // #107: FUXICO_SITE_HTML vazia = desligado; caminho = ligado.
        std::env::set_var("FUXICO_SITE_HTML", "");
        assert_eq!(Config::from_env().site_html, None);
        std::env::set_var("FUXICO_SITE_HTML", "/tmp/site-da-operadora.html");
        assert_eq!(
            Config::from_env().site_html,
            Some(PathBuf::from("/tmp/site-da-operadora.html"))
        );
        std::env::remove_var("FUXICO_SITE_HTML");
        // #107: FUXICO_PAGE_DIR configurada vale; sem ela, a
        // convenção é <dados>/page.
        std::env::set_var("FUXICO_PAGE_DIR", "/tmp/paginas-do-site");
        assert_eq!(
            Config::from_env().page_dir,
            PathBuf::from("/tmp/paginas-do-site")
        );
        std::env::set_var("FUXICO_PAGE_DIR", "");
        let c = Config::from_env();
        assert_eq!(c.page_dir, c.data_dir.join("page"));
        std::env::remove_var("FUXICO_PAGE_DIR");
        for v in vars {
            std::env::remove_var(v);
        }
    }

    #[test]
    fn content_type_pagina_mapa_completo_do_107() {
        // #107 (reforço da ph7): o mapa inteiro do contrato,
        // extensão por extensão, mais a caída fora do mapa.
        let casos = [
            ("index.html", "text/html; charset=UTF-8"),
            ("legado.htm", "text/html; charset=UTF-8"),
            ("estilo.css", "text/css; charset=UTF-8"),
            ("app.js", "text/javascript; charset=UTF-8"),
            ("modulo.mjs", "text/javascript; charset=UTF-8"),
            ("dados.json", "application/json; charset=UTF-8"),
            ("notas.txt", "text/plain; charset=UTF-8"),
            ("guia.md", "text/markdown; charset=UTF-8"),
            ("guia.markdown", "text/markdown; charset=UTF-8"),
            ("logo.svg", "image/svg+xml"),
            ("foto.png", "image/png"),
            ("foto.jpg", "image/jpeg"),
            ("foto.jpeg", "image/jpeg"),
            ("anim.gif", "image/gif"),
            ("foto.webp", "image/webp"),
            ("favicon.ico", "image/x-icon"),
            ("fonte.woff", "font/woff"),
            ("fonte.woff2", "font/woff2"),
            ("manual.pdf", "application/pdf"),
            ("arquivo.bin", "application/octet-stream"),
            ("sem-extensao", "application/octet-stream"),
        ];
        for (nome, esperado) in casos {
            assert_eq!(
                content_type_pagina(std::path::Path::new(nome)),
                esperado,
                "{nome}"
            );
        }
    }

    #[test]
    fn detect_lang_bateria() {
        let h = HeaderMap::new();
        let q = HashMap::new();
        let mut c = cfg();
        let mut q1 = HashMap::new();
        q1.insert("lang".to_string(), "pt".to_string());
        assert_eq!(detect_lang(&q1, &h, &c), Lang::Pt);
        q1.insert("lang".to_string(), "PT".to_string());
        assert_eq!(detect_lang(&q1, &h, &c), Lang::Pt);
        q1.insert("lang".to_string(), "en".to_string());
        assert_eq!(detect_lang(&q1, &h, &c), Lang::En);
        q1.insert("lang".to_string(), "fr".to_string());
        assert_eq!(detect_lang(&q1, &h, &c), Lang::En);
        c.lang_env = Some("pt".to_string());
        assert_eq!(detect_lang(&q, &h, &c), Lang::Pt);
        c.lang_env = Some("en".to_string());
        assert_eq!(detect_lang(&q, &h, &c), Lang::En);
        c.lang_env = None;
        let mut h1 = HeaderMap::new();
        h1.insert(
            header::ACCEPT_LANGUAGE,
            "en-US,en;q=0.9,pt;q=0.5".parse().unwrap(),
        );
        assert_eq!(detect_lang(&q, &h1, &c), Lang::Pt);
        h1.insert(header::ACCEPT_LANGUAGE, "fr-FR,de;q=0.8".parse().unwrap());
        assert_eq!(detect_lang(&q, &h1, &c), Lang::En);
        h1.insert(header::ACCEPT_LANGUAGE, "pt-BR".parse().unwrap());
        assert_eq!(detect_lang(&q, &h1, &c), Lang::Pt);
        h1.insert(header::ACCEPT_LANGUAGE, "es,pt;q=0.9".parse().unwrap());
        assert_eq!(detect_lang(&q, &h1, &c), Lang::Pt);
    }

    #[test]
    fn base_url_bateria() {
        let mut c = cfg();
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "exemplo.com".parse().unwrap());
        assert_eq!(base_url(&c, &h), "http://exemplo.com");
        h.insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(base_url(&c, &h), "https://exemplo.com");
        h.insert("x-forwarded-proto", "http".parse().unwrap());
        assert_eq!(base_url(&c, &h), "http://exemplo.com");
        let h2 = HeaderMap::new();
        assert_eq!(base_url(&c, &h2), "http://localhost");
        c.base_url = Some("https://fixo.com/".to_string());
        assert_eq!(base_url(&c, &h), "https://fixo.com");
    }

    #[test]
    fn wants_html_e_nao_portada() {
        let mut h = HeaderMap::new();
        assert!(!wants_html(&h));
        h.insert(header::ACCEPT, "application/json".parse().unwrap());
        assert!(!wants_html(&h));
        h.insert(
            header::ACCEPT,
            "text/html,application/xhtml+xml".parse().unwrap(),
        );
        assert!(wants_html(&h));
        assert_eq!(nao_portada().status(), StatusCode::NOT_IMPLEMENTED);
    }

    #[test]
    fn gerar_slug_propriedades() {
        let dir = std::env::temp_dir().join("fuxico-rs-slug-test");
        let db = Db::new(dir.join("fuxico.sqlite"));
        let c = cfg();
        let mut vistos = std::collections::HashSet::new();
        for _ in 0..50 {
            let s = gerar_slug(&db, false, &c);
            assert_eq!(s.len(), 5);
            assert!(s.bytes().all(|b| CHARS_SLUG.contains(&b)));
            vistos.insert(s);
        }
        assert!(vistos.len() > 1, "slugs devem variar: {vistos:?}");
        assert_eq!(gerar_slug(&db, true, &c).len(), 16);
    }

    fn estado_temp(rotulo: &str) -> (Estado, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("fuxico-rs-estado-{rotulo}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mut c = cfg();
        c.data_dir = base.clone();
        c.files_dir = base.join("files");
        c.db_path = base.join("fuxico.sqlite");
        c.tokens_db_path = base.join("tokens.sqlite");
        std::fs::create_dir_all(&c.files_dir).unwrap();
        let loja = LojaSqlite::abrir(&c.tokens_db_path).unwrap();
        let st = Estado {
            db: Db::new(base.join("fuxico.sqlite")),
            cfg: c,
            tokens: Mutex::new(novo_servico(loja)),
        };
        (st, base)
    }

    fn item_base(slug: &str) -> Item {
        Item {
            id: "1".into(),
            slug: slug.into(),
            original_name: None,
            tipo: "file".into(),
            target_url: None,
            file_path: Some("arq.bin".into()),
            mime_type: None,
            size: 1,
            x_token: "tok".into(),
            is_oneshot: false,
            max_downloads: None,
            hash: None,
            expires_at: None,
            created_at: 0,
            views: 0,
            user_id: None,
            source: "native".into(),
            mocambo_meta: None,
            data: None,
        }
    }

    #[test]
    fn apagar_arquivos_item_remove_tudo() {
        let (st, base) = estado_temp("apagar");
        let files = st.cfg.files_dir.clone();
        for nome in ["arq.bin", "abc.html", "abc.pdf", "abc.zip"] {
            std::fs::write(files.join(nome), b"x").unwrap();
        }
        for dir in ["abc_assets", "abc_gist"] {
            std::fs::create_dir_all(files.join(dir)).unwrap();
            std::fs::write(files.join(dir).join("dentro.txt"), b"x").unwrap();
        }
        let repo = st.cfg.data_dir.join("repos").join("abc.git");
        std::fs::create_dir_all(&repo).unwrap();
        st.apagar_arquivos_item(&item_base("abc"));
        for nome in ["arq.bin", "abc.html", "abc.pdf", "abc.zip"] {
            assert!(!files.join(nome).exists(), "{nome} devia sumir");
        }
        for dir in ["abc_assets", "abc_gist"] {
            assert!(!files.join(dir).exists(), "{dir} devia sumir");
        }
        assert!(!repo.exists(), "repo devia sumir");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn purgar_expirados_remove_so_os_vencidos() {
        let (st, base) = estado_temp("purgar");
        let files = st.cfg.files_dir.clone();
        std::fs::write(files.join("arq.bin"), b"x").unwrap();
        let vencido = NovoItem {
            slug: "velho".into(),
            original_name: None,
            tipo: "file".into(),
            target_url: None,
            file_path: Some("arq.bin".into()),
            mime_type: None,
            size: 1,
            x_token: "tok".into(),
            is_oneshot: false,
            expires_at: Some(agora() - 10),
            user_id: None,
            data: None,
        };
        let vivo = NovoItem {
            slug: "novo".into(),
            original_name: None,
            tipo: "file".into(),
            target_url: None,
            file_path: None,
            mime_type: None,
            size: 1,
            x_token: "tok".into(),
            is_oneshot: false,
            expires_at: Some(agora() + 100_000),
            user_id: None,
            data: None,
        };
        assert!(st.db.create_item(&vencido, "1", agora()));
        assert!(st.db.create_item(&vivo, "2", agora()));
        st.purgar_expirados();
        assert!(st.db.find_by_slug("velho").is_none(), "vencido some");
        assert!(st.db.find_by_slug("novo").is_some(), "vivo fica");
        assert!(!files.join("arq.bin").exists(), "arquivo do vencido some");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn url_stream_valida_bateria() {
        let base = "https://moca.exemplo.com";
        let tok = "moca_tok_abc123";
        let url = format!("{base}/api/internal/stream/{tok}");
        assert!(url_stream_valida(base, Some(&url), Some(tok)));
        assert!(!url_stream_valida(base, None, Some(tok)));
        assert!(!url_stream_valida(base, Some(&url), None));
        assert!(!url_stream_valida("", Some(&url), Some(tok)));
        assert!(!url_stream_valida(base, Some(&url), Some("abc123")));
        assert!(!url_stream_valida(base, Some(&url), Some("moca_tok_abcde")));
        let t6 = "moca_tok_abcdef";
        let u6 = format!("{base}/api/internal/stream/{t6}");
        assert!(url_stream_valida(base, Some(&u6), Some(t6)));
        let t128 = format!("moca_tok_{}", "a".repeat(128));
        let u128 = format!("{base}/api/internal/stream/{t128}");
        assert!(url_stream_valida(base, Some(&u128), Some(&t128)));
        let t129 = format!("moca_tok_{}", "a".repeat(129));
        let u129 = format!("{base}/api/internal/stream/{t129}");
        assert!(!url_stream_valida(base, Some(&u129), Some(&t129)));
        assert!(!url_stream_valida(
            base,
            Some(&url),
            Some("moca_tok_abc.123")
        ));
        assert!(!url_stream_valida(
            base,
            Some(&url),
            Some("moca_tok_abc/123")
        ));
        let tok_ok = "moca_tok_aB3-_x";
        let u_ok = format!("{base}/api/internal/stream/{tok_ok}");
        assert!(url_stream_valida(base, Some(&u_ok), Some(tok_ok)));
        assert!(!url_stream_valida(
            "moca.exemplo.com",
            Some(&url),
            Some(tok)
        ));
        let base_ftp = "ftp://moca.exemplo.com";
        let u_ftp = format!("{base_ftp}/api/internal/stream/{tok}");
        assert!(!url_stream_valida(base_ftp, Some(&u_ftp), Some(tok)));
        assert!(!url_stream_valida(
            "http://",
            Some("http:///api/internal/stream/moca_tok_abc123"),
            Some(tok)
        ));
        assert!(!url_stream_valida(
            base,
            Some("https://moca.exemplo.com/api/internal/stream/moca_tok_outro1"),
            Some(tok)
        ));
        assert!(!url_stream_valida(
            base,
            Some(&format!("{url}/")),
            Some(tok)
        ));
    }

    #[test]
    fn content_range_baterias() {
        assert!(content_range_estrela_valido("bytes */123"));
        assert!(content_range_estrela_valido("bytes */*"));
        assert!(!content_range_estrela_valido("bytes */"));
        assert!(!content_range_estrela_valido("bytes */12a"));
        assert!(!content_range_estrela_valido("bytes */ 12"));
        assert!(!content_range_estrela_valido("bytes * /12"));
        assert!(!content_range_estrela_valido("bytes 0-1/12"));
        assert!(!content_range_estrela_valido(""));
        assert_eq!(content_range_206("bytes 0-99/200"), Some((0, 99)));
        assert_eq!(content_range_206("bytes 0-99/*"), Some((0, 99)));
        assert_eq!(content_range_206("bytes 0-99/"), Some((0, 99)));
        assert_eq!(content_range_206("bytes 00-09/10"), Some((0, 9)));
        assert_eq!(content_range_206("bytes 1-2/3/4"), Some((1, 2)));
        assert_eq!(content_range_206("bytes -99/200"), None);
        assert_eq!(content_range_206("bytes 0-/200"), None);
        assert_eq!(content_range_206("bytes 0-99"), None);
        assert_eq!(content_range_206("bytes 0 -99/200"), None);
        assert_eq!(content_range_206("bytes 0-9a/200"), None);
        assert_eq!(content_range_206("bytes 99999999999999999999-1/2"), None);
        assert_eq!(content_range_206(""), None);
        // O sinal `+` passa no parse::<i64> mas não no dígito ASCII:
        // a guarda de dígitos é quem barra.
        assert_eq!(content_range_206("bytes +5-99/200"), None);
        assert_eq!(content_range_206("bytes 5-+99/200"), None);
    }

    #[test]
    fn faixa_stream_sinais_e_cabecalho() {
        assert!(faixa_stream("bytes=+5-10").is_none());
        assert!(faixa_stream("bytes=5-+10").is_none());
        assert!(matches!(
            faixa_stream("bytes=-5"),
            Some(FaixaStream::Sufixo(5))
        ));
        assert_eq!(
            faixa_stream("bytes=-5").map(|f| f.cabecalho()),
            Some("bytes=-5".to_string())
        );
        assert_eq!(
            faixa_stream("bytes=5-").map(|f| f.cabecalho()),
            Some("bytes=5-".to_string())
        );
        assert_eq!(
            faixa_stream("bytes=5-9").map(|f| f.cabecalho()),
            Some("bytes=5-9".to_string())
        );
    }

    #[test]
    fn faixa_range_deslocada() {
        assert_eq!(
            faixa_range("xbytes=1-2"),
            Some(("1".to_string(), "2".to_string()))
        );
        assert_eq!(
            faixa_range("bytes=abc bytes=3-7"),
            Some(("3".to_string(), "7".to_string()))
        );
        assert_eq!(
            faixa_range("prefixo bytes= 10-20 fim"),
            Some(("10".to_string(), "20".to_string()))
        );
        assert_eq!(
            faixa_range("BYTES=3-4"),
            Some(("3".to_string(), "4".to_string()))
        );
    }

    #[test]
    fn campo_e_filtro_baterias() {
        use proto::JsonVal;
        assert!(!Campo::Ausente.existe());
        assert!(Campo::Json(JsonVal::Null).existe());
        assert!(Campo::Texto(String::new()).existe());
        assert!(!Campo::Ausente.isset());
        assert!(!Campo::Json(JsonVal::Null).isset());
        assert!(Campo::Json(JsonVal::Bool(false)).isset());
        assert!(Campo::Texto("".to_string()).isset());
        assert_eq!(Campo::Ausente.texto(), "");
        assert_eq!(Campo::Json(JsonVal::Bool(true)).texto(), "1");
        assert_eq!(Campo::Json(JsonVal::Bool(false)).texto(), "");
        assert_eq!(Campo::Json(JsonVal::Str("x".into())).texto(), "x");
        assert_eq!(Campo::Texto("y".to_string()).texto(), "y");
        assert_eq!(Campo::Ausente.inteiro(), 0);
        assert_eq!(Campo::Texto("42".to_string()).inteiro(), 42);
        assert_eq!(Campo::Texto("-7".to_string()).inteiro(), -7);
        assert_eq!(Campo::Json(JsonVal::Bool(true)).inteiro(), 1);
        assert_eq!(Campo::Json(JsonVal::Num("3.9".into(), 3.9)).inteiro(), 3);
        assert!(!Campo::Ausente.nao_vazio());
        assert!(!Campo::Texto("".to_string()).nao_vazio());
        assert!(!Campo::Texto("0".to_string()).nao_vazio());
        assert!(Campo::Texto("00".to_string()).nao_vazio());
        assert!(Campo::Texto("x".to_string()).nao_vazio());
        assert!(!Campo::Json(JsonVal::Num("0".into(), 0.0)).nao_vazio());
        assert!(Campo::Json(JsonVal::Num("2".into(), 2.0)).nao_vazio());
        assert!(Campo::Ausente.json().is_none());
        assert!(Campo::Texto("x".to_string()).json().is_none());
        assert!(matches!(
            Campo::Json(JsonVal::Null).json(),
            Some(JsonVal::Null)
        ));
        assert!(filtro_bool(&Campo::Json(JsonVal::Bool(true))));
        assert!(!filtro_bool(&Campo::Json(JsonVal::Bool(false))));
        assert!(filtro_bool(&Campo::Json(JsonVal::Num("1".into(), 1.0))));
        assert!(!filtro_bool(&Campo::Json(JsonVal::Num("2".into(), 2.0))));
        assert!(!filtro_bool(&Campo::Json(JsonVal::Num("0".into(), 0.0))));
        assert!(filtro_bool(&Campo::Json(JsonVal::Str("yes".into()))));
        assert!(filtro_bool(&Campo::Texto("ON".to_string())));
        assert!(!filtro_bool(&Campo::Texto("off".to_string())));
        assert!(!filtro_bool(&Campo::Texto("".to_string())));
        assert!(!filtro_bool(&Campo::Json(JsonVal::Null)));
        assert!(!filtro_bool(&Campo::Ausente));
        assert_eq!(
            campo_numerico(&Campo::Json(JsonVal::Num("3.9".into(), 3.9))),
            Some(3)
        );
        assert_eq!(campo_numerico(&Campo::Texto("42".to_string())), Some(42));
        assert_eq!(
            campo_numerico(&Campo::Json(JsonVal::Str("4.9".into()))),
            Some(4)
        );
        assert_eq!(campo_numerico(&Campo::Texto("abc".to_string())), None);
        assert_eq!(campo_numerico(&Campo::Texto("".to_string())), None);
        assert_eq!(campo_numerico(&Campo::Json(JsonVal::Bool(true))), None);
        assert_eq!(campo_numerico(&Campo::Ausente), None);
    }

    #[test]
    fn ts_filtro_fronteiras() {
        assert_eq!(ts_filtro("1980-01-01", false), Some(315_532_800));
        assert_eq!(ts_filtro("1970-01-01", false), Some(0));
        assert_eq!(ts_filtro("1969-12-31", false), Some(-86_400));
        assert_eq!(ts_filtro("1969-12-31", true), Some(-1));
        assert_eq!(ts_filtro("2000-02-29", false), Some(951_782_400));
        assert_eq!(ts_filtro("1900-03-01", false), Some(-2_203_891_200));
        assert_eq!(ts_filtro("0001-01-01", false), Some(-62_135_596_800));
        assert_eq!(ts_filtro("2023-01-15", false), Some(1_673_740_800));
        assert_eq!(ts_filtro("0000-01-15", false), Some(-62_166_009_600));
        assert_eq!(ts_filtro("2100-03-01", false), Some(4_107_542_400));
        // 31 de fevereiro rola para 3 de março, como no `strtotime`.
        assert_eq!(ts_filtro("2023-02-31", false), Some(1_677_801_600));
        assert_eq!(ts_filtro("2023-13-01", false), None);
        assert_eq!(ts_filtro("2023-00-01", false), None);
        assert_eq!(ts_filtro("2023-01-00", false), None);
        assert_eq!(ts_filtro("2023-01-32", false), None);
        assert_eq!(ts_filtro("2023/11/14", false), None);
        assert_eq!(ts_filtro("2023-1-14", false), None);
        assert_eq!(ts_filtro("2023-11-144", false), None);
        assert_eq!(ts_filtro("2023/11-14", false), None);
        assert_eq!(ts_filtro("20231114", false), Some(20_231_114));
        assert_eq!(ts_filtro(" 2023-11-14 ", false), Some(1_699_920_000));
        assert_eq!(ts_filtro(" +42 ", false), Some(42));
        assert_eq!(ts_filtro("1e3", false), Some(1));
    }

    #[test]
    fn segmento_usuario_bateria() {
        assert_eq!(segmento_usuario("users/abc", ""), Some("abc".to_string()));
        assert_eq!(
            segmento_usuario("users/abc/token", "token"),
            Some("abc".to_string())
        );
        assert_eq!(segmento_usuario("users/abc", "token"), None);
        assert_eq!(segmento_usuario("users/", ""), None);
        assert_eq!(segmento_usuario("users/a.b", ""), None);
        assert_eq!(
            segmento_usuario("users/a_b-c", ""),
            Some("a_b-c".to_string())
        );
        assert_eq!(segmento_usuario("users/abc/token", ""), None);
        assert_eq!(segmento_usuario("outros/abc", ""), None);
        assert_eq!(segmento_usuario("users/abc/", "token"), None);
        assert_eq!(segmento_usuario("users/é", ""), None);
    }

    #[test]
    fn url_valida_bateria() {
        assert!(url_valida("https://exemplo.com"));
        assert!(url_valida("http://a"));
        assert!(url_valida("a+b-c.d://h"));
        assert!(url_valida("ftp://h/p?q#f"));
        assert!(!url_valida("exemplo.com"));
        assert!(!url_valida("://x"));
        assert!(!url_valida("1http://x"));
        assert!(!url_valida("ht tp://x"));
        assert!(!url_valida("http://"));
        assert!(!url_valida("http:///p"));
        assert!(!url_valida(""));
        assert!(!url_valida("http://h "));
        assert!(!url_valida("http://ho st/"));
    }
}

#[cfg(test)]
mod testes_git81 {
    use super::*;

    #[test]
    fn base64_alfabeto_completo() {
        // Os sextetos 62 (`+`) e 63 (`/`) do alfabeto padrão:
        // sem os dois braços, a decodificação pula os caracteres
        // e os bytes saem errados.
        assert_eq!(decodificar_base64("Pj4+"), vec![0x3e, 0x3e, 0x3e]);
        assert_eq!(decodificar_base64("Pz8/"), vec![0x3f, 0x3f, 0x3f]);
        assert_eq!(decodificar_base64("+/8="), vec![0xfb, 0xff]);
        assert_eq!(decodificar_base64("eDpzZWdyZWRv"), b"x:segredo".to_vec());
        assert_eq!(decodificar_base64(""), Vec::<u8>::new());
        // Fora do alfabeto é ignorado (o base64_decode sem
        // estrito do PHP).
        assert_eq!(decodificar_base64("####"), Vec::<u8>::new());
    }

    #[test]
    fn slug_git_preserva_underscore_e_traco() {
        assert_eq!(higienizar_slug_git("ola_mundo-x y.z"), "ola_mundo-x-y-z");
        // Byte a byte: cada byte UTF-8 fora de [\w-] vira `-`.
        assert_eq!(higienizar_slug_git("Acentuação"), "Acentua----o");
        assert_eq!(higienizar_slug_git(""), "");
    }

    #[test]
    fn estrutura_nasce_protegida_e_nao_sobrescreve() {
        let raiz = std::env::temp_dir().join(format!("fuxico-rs-estrutura-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz);
        let mut cfg = Config {
            public_mode: false,
            max_upload_size: 524_288_000,
            lang_env: None,
            auth_tokens: vec![],
            addr: "127.0.0.1:0".to_string(),
            data_dir: raiz.clone(),
            db_path: raiz.join("fuxico.sqlite"),
            tokens_db_path: raiz.join("fuxico.sqlite"),
            files_dir: raiz.join("files"),
            base_url: None,
            slug_len: 5,
            secret_slug_len: 16,
            mocambo_secret: String::new(),
            mocambo_stream_base: String::new(),
            joaju_url: "http://joaju:3000".to_string(),
            site_html: None,
            page_dir: raiz.join("page"),
        };
        cfg.data_dir = raiz.clone();
        garantir_estrutura(&cfg);
        for dir in [raiz.clone(), raiz.join("files"), raiz.join("repos")] {
            let ht = std::fs::read_to_string(dir.join(".htaccess")).unwrap();
            assert!(ht.contains("Require all denied"), ".htaccess: {ht}");
            let idx = std::fs::read_to_string(dir.join("index.html")).unwrap();
            assert!(idx.contains("403 Forbidden"), "index: {idx}");
        }
        // O protectDirectory do PHP só escreve quando falta:
        // conteúdo existente fica.
        let alvo = raiz.join("repos").join("index.html");
        std::fs::write(&alvo, "meu").unwrap();
        garantir_estrutura(&cfg);
        assert_eq!(std::fs::read_to_string(&alvo).unwrap(), "meu");
        let _ = std::fs::remove_dir_all(&raiz);
    }
}
