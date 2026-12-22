//! Peças de protocolo espelhadas do PHP: parsing de formulários
//! (multipart e urlencoded), `parseExpiration`, geração de slug,
//! escape JSON do `json_encode` padrão e `htmlspecialchars` ENT_QUOTES.

use std::collections::HashMap;

/// Uma parte de um corpo multipart.
#[derive(Debug, Clone)]
pub struct Parte {
    pub name: String,
    pub filename: Option<String>,
    pub data: Vec<u8>,
}

/// Formulário de um pedido POST, vindo de multipart ou urlencoded —
/// o `$_POST`/`$_FILES` do PHP, unificados.
#[derive(Debug, Default, Clone)]
pub struct Formulario {
    pub campos: HashMap<String, String>,
    pub partes: Vec<Parte>,
}

impl Formulario {
    pub fn get(&self, nome: &str) -> Option<&str> {
        self.campos.get(nome).map(|s| s.as_str())
    }

    pub fn tem(&self, nome: &str) -> bool {
        self.campos.contains_key(nome)
    }

    /// Arquivo de um campo (`$_FILES[campo]` com `tmp_name` não vazio):
    /// parte com `filename` não vazio.
    pub fn arquivo(&self, campo: &str) -> Option<&Parte> {
        self.partes.iter().find(|p| {
            p.name == campo
                && p.filename
                    .as_deref()
                    .map(|f| !f.is_empty())
                    .unwrap_or(false)
        })
    }

    /// Alguma parte (arquivo ou campo) com este nome — o `isset($_FILES[x])`
    /// com tmp_name, ou `isset($_POST[x])`.
    pub fn tem_parte(&self, nome: &str) -> bool {
        self.partes.iter().any(|p| p.name == nome)
    }
}

fn urldecode(s: &[u8]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < s.len() => {
                let hex = std::str::from_utf8(&s[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(s[i]);
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_urlencoded(body: &[u8], form: &mut Formulario) {
    for par in body.split(|&c| c == b'&') {
        if par.is_empty() {
            continue;
        }
        let (k, v) = match par.iter().position(|&c| c == b'=') {
            Some(i) => (&par[..i], &par[i + 1..]),
            None => (par, &b""[..]),
        };
        form.campos.insert(urldecode(k), urldecode(v));
    }
}

fn parametro_disposition(linha: &str, chave: &str) -> Option<String> {
    for parte in linha.split(';') {
        let parte = parte.trim();
        if let Some(v) = parte.strip_prefix(&format!("{chave}=")) {
            let v = v.trim();
            if v.starts_with('"') && v.ends_with('"') && v.len() >= 2 {
                return Some(
                    v[1..v.len() - 1]
                        .replace("\\\"", "\"")
                        .replace("\\\\", "\\"),
                );
            }
            return Some(v.to_string());
        }
    }
    None
}

fn parse_multipart(boundary: &str, body: &[u8], form: &mut Formulario) {
    let pat = format!("--{boundary}").into_bytes();
    let mut posicoes = Vec::new();
    if body.len() >= pat.len() {
        for i in 0..=(body.len() - pat.len()) {
            if &body[i..i + pat.len()] == pat.as_slice() {
                posicoes.push(i);
            }
        }
    }
    for j in 0..posicoes.len() {
        let inicio = posicoes[j] + pat.len();
        let fim = if j + 1 < posicoes.len() {
            posicoes[j + 1]
        } else {
            body.len()
        };
        let mut seg = &body[inicio..fim];
        if seg.starts_with(b"--") {
            break;
        }
        if seg.starts_with(b"\r\n") {
            seg = &seg[2..];
        }
        if seg.ends_with(b"\r\n") {
            seg = &seg[..seg.len() - 2];
        }
        let Some(sep) = seg.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let cab = String::from_utf8_lossy(&seg[..sep]).into_owned();
        let dados = &seg[sep + 4..];
        let mut nome = None;
        let mut filename = None;
        for linha in cab.lines() {
            let baixo = linha.to_lowercase();
            if baixo.starts_with("content-disposition:") {
                nome = parametro_disposition(linha, "name");
                filename = parametro_disposition(linha, "filename");
            }
        }
        let Some(nome) = nome else { continue };
        match &filename {
            Some(_) => form.partes.push(Parte {
                name: nome,
                filename,
                data: dados.to_vec(),
            }),
            None => {
                form.campos
                    .insert(nome, String::from_utf8_lossy(dados).into_owned());
            }
        }
    }
}

/// Interpreta o corpo de um POST conforme o Content-Type, como o PHP
/// preenche `$_POST`/`$_FILES`.
pub fn parse_corpo(content_type: Option<&str>, body: &[u8]) -> Formulario {
    let mut form = Formulario::default();
    let ct = content_type.unwrap_or("");
    if ct.starts_with("multipart/form-data") {
        if let Some(b) = ct.split(';').find_map(|p| {
            let p = p.trim();
            p.strip_prefix("boundary=")
                .map(|v| v.trim_matches('"').to_string())
        }) {
            parse_multipart(&b, body, &mut form);
        }
    } else if ct.starts_with("application/x-www-form-urlencoded") {
        parse_urlencoded(body, &mut form);
    }
    form
}

/// `App::parseExpiration` do PHP: durações relativas (rustypaste),
/// milissegundos/segundos desde a época e horas (0x0.st).
pub fn parse_expiration(valor: Option<&str>, agora: i64) -> Option<i64> {
    let val = valor.map(|v| v.trim()).filter(|v| !v.is_empty())?;

    // Duração relativa: ^(\d+)\s*(unidade)s?$
    if let Some(ts) = parse_duracao(val) {
        return Some(agora + ts);
    }

    if eh_numerico(val) {
        let num: f64 = val.parse().ok()?;
        if num > 1_000_000_000_000.0 {
            return Some((num / 1000.0).round() as i64);
        }
        if num > 1_000_000_000.0 {
            return Some(num as i64);
        }
        if num > 0.0 {
            return Some(agora + (num * 3600.0).round() as i64);
        }
    }
    None
}

fn parse_duracao(val: &str) -> Option<i64> {
    let bytes = val.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    let num: i64 = val[..i].parse().ok()?;
    let unidade_bruta = val[i..].trim().to_lowercase();
    let mut unidade = unidade_bruta.as_str();
    if unidade.len() > 1 && unidade.ends_with('s') {
        unidade = &unidade[..unidade.len() - 1];
    }
    let mult = match unidade {
        "s" | "sec" => 1,
        "m" | "min" => 60,
        "h" | "hr" => 3600,
        "d" | "day" => 86_400,
        "w" | "week" => 86_400 * 7,
        "y" | "year" => 86_400 * 365,
        _ => return None,
    };
    Some(num * mult)
}

fn eh_numerico(val: &str) -> bool {
    !val.is_empty()
        && val
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        && val.parse::<f64>().is_ok()
}

/// Escape de string do `json_encode` padrão do PHP (sem
/// JSON_UNESCAPED_SLASHES/UNICODE): `/` vira `\/` e não-ASCII vira
/// `\uXXXX` com pares de substituição.
pub fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out
}

/// Variante do `handleList`: `json_encode` com
/// `JSON_UNESCAPED_SLASHES` — a barra não é escapada.
pub fn json_escape_sem_barra(s: &str) -> String {
    json_escape(s).replace("\\/", "/")
}

/// `htmlspecialchars($s, ENT_QUOTES, 'UTF-8')` do PHP.
pub fn htmlspecialchars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Formatação de tamanho do `Views::renderPreDownload`:
/// `number_format(x, 2)` (vírgula nos milhares, ponto decimal).
pub fn formato_tamanho(size: i64) -> String {
    let numero2 = |v: f64| -> String {
        let texto = format!("{v:.2}");
        let (inteiro, dec) = texto.split_once('.').unwrap_or((&texto, "00"));
        let sinal = if inteiro.starts_with('-') { "-" } else { "" };
        let digitos = inteiro.trim_start_matches('-');
        let mut agrupado = String::new();
        for (i, c) in digitos.chars().enumerate() {
            if i > 0 && (digitos.len() - i) % 3 == 0 {
                agrupado.push(',');
            }
            agrupado.push(c);
        }
        format!("{sinal}{agrupado}.{dec}")
    };
    if size >= 1_073_741_824 {
        format!("{} GB", numero2(size as f64 / 1_073_741_824.0))
    } else if size >= 1_048_576 {
        format!("{} MB", numero2(size as f64 / 1_048_576.0))
    } else if size >= 1024 {
        format!("{} KB", numero2(size as f64 / 1024.0))
    } else {
        format!("{size} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiracao_espelha_o_php() {
        let agora = 1_700_000_000;
        assert_eq!(parse_expiration(Some("24"), agora), Some(agora + 24 * 3600));
        assert_eq!(parse_expiration(Some("10m"), agora), Some(agora + 600));
        assert_eq!(
            parse_expiration(Some("7d"), agora),
            Some(agora + 7 * 86_400)
        );
        assert_eq!(parse_expiration(Some("2h"), agora), Some(agora + 7200));
        assert_eq!(parse_expiration(Some("2hrs"), agora), Some(agora + 7200));
        // Quirk do PHP: "hours" por extenso não casa a regex de unidades
        // (só h|hr) nem é numérico — expiração nula, como lá.
        assert_eq!(parse_expiration(Some("2 hours"), agora), None);
        assert_eq!(
            parse_expiration(Some("1700003600000"), agora),
            Some(1_700_003_600)
        );
        assert_eq!(
            parse_expiration(Some("1700003600"), agora),
            Some(1_700_003_600)
        );
        assert_eq!(parse_expiration(Some("0"), agora), None);
        assert_eq!(parse_expiration(Some("banana"), agora), None);
        assert_eq!(parse_expiration(Some(""), agora), None);
        assert_eq!(parse_expiration(None, agora), None);
    }

    #[test]
    fn json_e_html_escapes_do_php() {
        assert_eq!(json_escape("a/b\"c"), "a\\/b\\\"c");
        assert_eq!(json_escape("inválido"), "inv\\u00e1lido");
        assert_eq!(
            htmlspecialchars("<a b=\"c\">&'"),
            "&lt;a b=&quot;c&quot;&gt;&amp;&#039;"
        );
    }

    #[test]
    fn tamanhos_do_pre_download() {
        assert_eq!(formato_tamanho(19), "19 B");
        assert_eq!(formato_tamanho(2048), "2.00 KB");
        assert_eq!(formato_tamanho(1_500_000), "1.43 MB");
        assert_eq!(formato_tamanho(2_500_000_000), "2.33 GB");
    }

    #[test]
    fn expiracao_unidades_e_bordas() {
        let agora = 1_700_000_000;
        assert_eq!(parse_expiration(Some("30s"), agora), Some(agora + 30));
        assert_eq!(parse_expiration(Some("3secs"), agora), Some(agora + 3));
        assert_eq!(parse_expiration(Some("5min"), agora), Some(agora + 300));
        assert_eq!(parse_expiration(Some("1w"), agora), Some(agora + 604_800));
        assert_eq!(
            parse_expiration(Some("2weeks"), agora),
            Some(agora + 1_209_600)
        );
        assert_eq!(
            parse_expiration(Some("1y"), agora),
            Some(agora + 31_536_000)
        );
        assert_eq!(parse_expiration(Some("1h30m"), agora), None);
        assert_eq!(parse_expiration(Some("-5"), agora), None);
        assert_eq!(parse_expiration(Some("0.5"), agora), Some(agora + 1800));
        assert_eq!(
            parse_expiration(Some("1e3"), agora),
            Some(agora + 3_600_000)
        );
        assert_eq!(parse_expiration(Some("12a"), agora), None);
        // Milissegundos com meio: round do PHP é metade pra longe de zero.
        assert_eq!(
            parse_expiration(Some("1700003600500"), agora),
            Some(1_700_003_601)
        );
        assert_eq!(parse_expiration(Some("  10m  "), agora), Some(agora + 600));
    }

    #[test]
    fn escapes_e_tamanhos_nas_bordas() {
        assert_eq!(json_escape("\u{1}\u{8}\u{c}"), "\\u0001\\b\\f");
        assert_eq!(json_escape("😀"), "\\ud83d\\ude00");
        assert_eq!(json_escape("a\\b"), "a\\\\b");
        assert_eq!(formato_tamanho(1023), "1023 B");
        assert_eq!(formato_tamanho(1024), "1.00 KB");
        assert_eq!(formato_tamanho(1_048_575), "1,024.00 KB");
        assert_eq!(formato_tamanho(1_073_741_824_000), "1,000.00 GB");
        assert_eq!(formato_tamanho(0), "0 B");
    }

    #[test]
    fn urlencoded_como_o_php() {
        let form = parse_corpo(
            Some("application/x-www-form-urlencoded"),
            "nome=Jo%C3%A3o+Silva&x=100%&y=%zz&vazio&token=abc%3D".as_bytes(),
        );
        assert_eq!(form.get("nome"), Some("João Silva"));
        assert_eq!(form.get("x"), Some("100%"));
        assert_eq!(form.get("y"), Some("%zz"));
        assert_eq!(form.get("vazio"), Some(""));
        assert_eq!(form.get("token"), Some("abc="));
    }

    #[test]
    fn multipart_basico() {
        let corpo = b"--abc\r\nContent-Disposition: form-data; name=\"expires\"\r\n\r\n48\r\n--abc\r\nContent-Disposition: form-data; name=\"file\"; filename=\"hello.txt\"\r\nContent-Type: text/plain\r\n\r\nconteudo\r\n--abc--\r\n";
        let form = parse_corpo(Some("multipart/form-data; boundary=abc"), corpo);
        assert_eq!(form.get("expires"), Some("48"));
        let arq = form.arquivo("file").unwrap();
        assert_eq!(arq.filename.as_deref(), Some("hello.txt"));
        assert_eq!(arq.data, b"conteudo");
    }
}
