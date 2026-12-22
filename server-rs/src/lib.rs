//! Fuxico em Rust — porto do servidor PHP (`server-php/`).
//!
//! A interface é a do PHP, intacta: mesmas rotas, mesmos corpos, mesmos
//! status. O contrato é o comportamento do PHP, provado pelos testes de
//! paridade em `tests/parity_test.rs` (fatia 1, #76) e
//! `tests/parity_uploads_test.rs` (fatia 2, #77).
//!
//! Fatias cobertas: raiz (banner e Web UI), uploads e downloads com
//! gestão 0x0/rustypaste e `/list` autenticada (#77). Painel e APIs são
//! o #78, gist/zine/planilhas o #79 e Git HTTP o #81 — essas rotas
//! respondem 501 até a sua fatia chegar.

pub mod db;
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
use db::{Db, Item, NovoItem};
use proto::Formulario;
use rand::Rng;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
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
    /// `data/files` dentro da pasta de dados.
    pub files_dir: PathBuf,
    /// `FUXICO_BASE_URL` — base fixa, quando configurada.
    pub base_url: Option<String>,
    /// `FUXICO_SLUG_LENGTH` — padrão 5.
    pub slug_len: usize,
    /// `FUXICO_SECRET_SLUG_LENGTH` — padrão 16.
    pub secret_slug_len: usize,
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
        Config {
            public_mode,
            max_upload_size,
            lang_env,
            auth_tokens,
            addr,
            data_dir,
            db_path,
            files_dir,
            base_url,
            slug_len,
            secret_slug_len,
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

/// Quem chamou, no formato do `App::resolveAuth` do PHP.
struct Quem {
    role: String,
    user_id: Option<String>,
    is_master: bool,
}

/// Espelho do `resolveAuth`: Authorization, ou `token` do formulário/
/// query quando o cabeçalho falta ou vem vazio; prefixo `Bearer `
/// removido; ficha mestre primeiro, depois a tabela `users`.
fn resolve_auth(
    cfg: &Config,
    db: &Db,
    headers: &HeaderMap,
    form: &Formulario,
    query: &HashMap<String, String>,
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
    let token = token.trim();
    let token = token
        .strip_prefix("Bearer ")
        .map(|r| r.trim())
        .unwrap_or(token);
    if token.is_empty() {
        return None;
    }
    if ficha_aceita(&cfg.auth_tokens, token) {
        return Some(Quem {
            role: "admin".into(),
            user_id: None,
            is_master: true,
        });
    }
    db.find_user_by_token(token).map(|u| Quem {
        role: u.role,
        user_id: Some(u.id),
        is_master: false,
    })
}

struct Estado {
    cfg: Config,
    db: Db,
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

    /// `App::purgeExpired` do PHP: roda no começo de todo pedido.
    fn purgar_expirados(&self) {
        for item in self.db.expired_items(agora()) {
            self.apagar_arquivos_item(&item);
            self.db.delete_by_slug(&item.slug);
        }
    }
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
/// Gist (`files[]`/`type=gist`), busca remota e resenha são fatias
/// próprias e respondem 501 aqui.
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
    let auth = resolve_auth(cfg, &st.db, headers, &form, query);
    if !cfg.public_mode && auth.is_none() {
        return Resp::texto_charset(
            StatusCode::UNAUTHORIZED,
            "401 Unauthorized: Ficha ou token de acesso inválido ou ausente. Esta instância é privada. Envie o token via 'Authorization: Bearer <token>' ou use 'fux -t <ficha>'.\n",
        )
        .into_response();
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

    // Gist multi-arquivo é a fatia #79.
    let eh_gist = form.tem_parte("files") || form.get("type") == Some("gist");
    if eh_gist {
        return nao_portada();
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
        let novo = NovoItem {
            slug: slug.clone(),
            original_name: Some(nome_arq.clone()),
            tipo: "file".into(),
            target_url: None,
            file_path: Some(alvo),
            mime_type: Some(validacao.mime.clone()),
            size: arq.data.len() as i64,
            x_token: x_token.clone(),
            is_oneshot: oneshot,
            expires_at,
            user_id,
        };
        st.db.create_item(&novo, &hex_aleatorio(8), agora());
        let url_ext = if ext.is_empty() {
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
    let auth = resolve_auth(&st.cfg, &st.db, &headers, &form, &q);
    let Some(auth) = auth else {
        return Resp::nova(
            StatusCode::UNAUTHORIZED,
            "application/json; charset=UTF-8",
            LIST_401_BODY.as_bytes().to_vec(),
        )
        .into_response();
    };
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
            ("content-type".into(), mime),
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

// ---------- rota de item ----------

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

    // Painel, APIs e Git HTTP têm fatias próprias (#78 e #81).
    if path == "painel" || path.starts_with("api/") {
        return nao_portada();
    }
    if path.contains("/info/refs")
        || path.contains("/git-upload-pack")
        || path.contains("/git-receive-pack")
    {
        return nao_portada();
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
            if item.source != "native" {
                return nao_portada();
            }
            return stream_arquivo(&st, &item, &partes, &headers);
        }
        if acao == "og" || acao == "og.png" || acao == "embed.js" || acao == "zip" || acao == "pdf"
        {
            return nao_portada();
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
        if item.tipo != "file" {
            return nao_portada();
        }
    }

    // DELETE rustypaste: X-Token do item, ficha mestre ou usuária dona.
    if method == Method::DELETE {
        let form = Formulario::default();
        let auth = resolve_auth(&st.cfg, &st.db, &headers, &form, &q);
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
            "file" => {
                if item.source != "native" {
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
                    return html(StatusCode::OK, pagina_pre_download(&item));
                }
                return stream_arquivo(&st, &item, &partes, &headers);
            }
            _ => return nao_portada(),
        }
    }

    plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n")
}

pub fn app(cfg: Config) -> Router {
    let db = Db::new(cfg.db_path.clone());
    let estado = Arc::new(Estado { cfg, db });
    Router::new()
        .route("/", axum::routing::any(raiz_any))
        .route("/list", axum::routing::any(list_any))
        .fallback(fallback)
        .with_state(estado)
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
            files_dir: PathBuf::from("/tmp/fuxico-rs-testes/files"),
            base_url: None,
            slug_len: 5,
            secret_slug_len: 16,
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
            expires_at: None,
            views: 0,
            user_id: None,
            source: "native".into(),
        };
        let out = pagina_pre_download(&item);
        assert!(!out.contains("{{"), "sobrou marcador: {out}");
        assert!(out.contains("<title>hello.txt - Fuxico Pré-Download</title>"));
        assert!(out.contains("(19 B, text/plain)"));
        assert!(out.contains("/abcde/r"));
    }
}
