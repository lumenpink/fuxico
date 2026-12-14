//! Fuxico em Rust — esqueleto (fatia 1, ticket #76).
//!
//! Porto do servidor PHP (`server-php/`) com a interface intacta: mesmas
//! rotas, mesmos corpos, mesmos status. O contrato é o comportamento do
//! PHP, provado pelos testes de paridade em `tests/parity_test.rs`.
//!
//! Rotas desta fatia: raiz (banner e Web UI), `/list` sem ficha (401),
//! 404 de item e de card OG, e 405 na raiz. Rotas ainda não portadas
//! respondem 501 com texto próprio — ver os tickets #77 (uploads/downloads),
//! #78 (painel e APIs), #79 (gist/zine/planilhas) e #81 (Git HTTP).

pub mod render;

use axum::{
    extract::{OriginalUri, Query},
    http::{header, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    Router,
};
use std::collections::HashMap;
use std::sync::Arc;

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
        Config {
            public_mode,
            max_upload_size,
            lang_env,
            auth_tokens,
            addr,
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

/// URL base como o `App::getBaseUrl` do PHP: `FUXICO_BASE_URL` não é usado
/// nesta fatia; vale o esquema do `X-Forwarded-Proto` e o `Host` do pedido.
fn base_url(headers: &HeaderMap) -> String {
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

fn plain(status: StatusCode, body: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        body.to_string(),
    )
        .into_response()
}

fn html(status: StatusCode, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=UTF-8")],
        body,
    )
        .into_response()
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

struct Estado {
    cfg: Config,
}

async fn raiz_any(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    // O PHP trata HEAD como GET no roteador.
    if method == Method::GET || method == Method::HEAD {
        let lang = detect_lang(&q, &headers, &st.cfg);
        if wants_html(&headers) {
            return html(StatusCode::OK, webui(lang, &st.cfg));
        }
        return plain(StatusCode::OK, &banner(lang, &base_url(&headers)));
    }
    if method == Method::POST {
        // Upload é a fatia do #77.
        return nao_portada();
    }
    plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n")
}

/// Aceite de ficha mestre, espelho do `Config::isAuthorized` do PHP.
/// Fail-closed (#84): sem nenhuma ficha configurada, nenhuma ficha
/// autentica; com fichas, só as que conferem. O modo público do PHP
/// (`FUXICO_PUBLIC_MODE`) é outra chave e não passa por aqui.
fn ficha_aceita(fichas: &[String], token: &str) -> bool {
    !token.is_empty() && fichas.iter().any(|t| t == token)
}

/// `GET /list` sem ficha válida: o 401 exato do PHP (`App::handleList`),
/// incluindo os escapes `\uXXXX` do `json_encode` padrão.
const LIST_401_BODY: &str = "{\"error\":\"Unauthorized\",\"message\":\"Ficha ou token de acesso inv\\u00e1lido ou ausente. Forne\\u00e7a o token via Authorization: Bearer <token> ou use a flag -t no fux.\"}";

async fn list_any(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        // Gestão via /<slug> é a fatia do #77.
        return nao_portada();
    }
    // Resolve a ficha como o PHP: cabeçalho Authorization ou ?token=.
    let mut token: Option<String> = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string());
    if token.as_deref().map(|t| t.is_empty()).unwrap_or(true) {
        token = q.get("token").cloned();
    }
    let token = token
        .map(|t| {
            t.strip_prefix("Bearer ")
                .map(|r| r.trim().to_string())
                .unwrap_or(t)
        })
        .unwrap_or_default();
    let aceita = ficha_aceita(&st.cfg.auth_tokens, &token);
    if aceita {
        // Estado vazio: a lista autenticada do PHP é `[]`. Com itens no
        // banco, a listagem de verdade é a fatia do #77.
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            "[]",
        )
            .into_response();
    }
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json; charset=UTF-8")],
        LIST_401_BODY,
    )
        .into_response()
}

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

async fn fallback(
    axum::extract::State(st): axum::extract::State<Arc<Estado>>,
    method: Method,
    uri: OriginalUri,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = uri.path().trim_matches('/');
    let lang = detect_lang(&q, &headers, &st.cfg);

    // Raiz com método fora de GET/POST: o 405 do PHP. (POST / é upload, #77.)
    if path.is_empty() {
        if method == Method::POST {
            return nao_portada();
        }
        return plain(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed\n");
    }

    // Card OG de slug inexistente: 404 de texto exato do PHP.
    if method == Method::GET && path.starts_with("og/") {
        return plain(
            StatusCode::NOT_FOUND,
            "404 Not Found: Card não encontrado ou expirado.\n",
        );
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

    // Qualquer outro GET cai na rota de item: sem o item, é o 404 do PHP.
    // Métodos com estado (POST/DELETE de gestão) são a fatia do #77.
    if method == Method::GET || method == Method::HEAD {
        return item_404(lang, &headers);
    }
    nao_portada()
}

pub fn app(cfg: Config) -> Router {
    let estado = Arc::new(Estado { cfg });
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
}
