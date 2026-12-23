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

/// Valor JSON mínimo, com a ordem dos objetos preservada — o que o
/// `json_decode(..., true)` do PHP enxerga dos corpos das APIs (#78).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    /// (literal original, valor) — o PHP distingue int de float.
    Num(String, f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn get(&self, chave: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(pares) => pares.iter().find(|(k, _)| k == chave).map(|(_, v)| v),
            _ => None,
        }
    }

    /// O `(string)` do PHP sobre o valor decodificado.
    pub fn php_string(&self) -> String {
        match self {
            JsonVal::Null => String::new(),
            JsonVal::Bool(b) => {
                if *b {
                    "1".into()
                } else {
                    String::new()
                }
            }
            JsonVal::Num(raw, v) => {
                if raw.chars().any(|c| matches!(c, '.' | 'e' | 'E')) {
                    if v.fract() == 0.0 && v.abs() < 1e15 {
                        format!("{}", *v as i64)
                    } else {
                        format!("{v}")
                    }
                } else {
                    raw.clone()
                }
            }
            JsonVal::Str(s) => s.clone(),
            JsonVal::Arr(_) | JsonVal::Obj(_) => "Array".into(),
        }
    }

    /// O `(int)` do PHP sobre o valor decodificado.
    pub fn php_int(&self) -> i64 {
        match self {
            JsonVal::Null => 0,
            JsonVal::Bool(b) => {
                if *b {
                    1
                } else {
                    0
                }
            }
            JsonVal::Num(_, v) => *v as i64,
            JsonVal::Str(s) => php_int_str(s),
            JsonVal::Arr(_) | JsonVal::Obj(_) => 0,
        }
    }

    /// O `!empty($v)` do PHP.
    pub fn php_nao_vazio(&self) -> bool {
        match self {
            JsonVal::Null => false,
            JsonVal::Bool(b) => *b,
            JsonVal::Num(_, v) => *v != 0.0,
            JsonVal::Str(s) => !s.is_empty() && s != "0",
            JsonVal::Arr(a) => !a.is_empty(),
            JsonVal::Obj(o) => !o.is_empty(),
        }
    }

    /// `json_encode` padrão do PHP (sem flags): escapa barra e
    /// não-ASCII, objetos na ordem de inserção.
    pub fn php_encode(&self) -> String {
        match self {
            JsonVal::Null => "null".into(),
            JsonVal::Bool(b) => {
                if *b {
                    "true".into()
                } else {
                    "false".into()
                }
            }
            JsonVal::Num(raw, v) => {
                if raw.chars().any(|c| matches!(c, '.' | 'e' | 'E')) {
                    // Float do PHP: 100.0 vira "100.0".
                    if v.fract() == 0.0 && v.abs() < 1e15 {
                        format!("{v:.1}")
                    } else {
                        format!("{v}")
                    }
                } else {
                    raw.clone()
                }
            }
            JsonVal::Str(s) => format!("\"{}\"", json_escape(s)),
            JsonVal::Arr(itens) => {
                let partes: Vec<String> = itens.iter().map(|i| i.php_encode()).collect();
                format!("[{}]", partes.join(","))
            }
            JsonVal::Obj(pares) => {
                let partes: Vec<String> = pares
                    .iter()
                    .map(|(k, v)| format!("\"{}\":{}", json_escape(k), v.php_encode()))
                    .collect();
                format!("{{{}}}", partes.join(","))
            }
        }
    }
}

/// O `(int)` do PHP sobre uma string: sinal e dígitos iniciais,
/// parando no primeiro caractere fora do número (`"5x"` → 5,
/// `"1e3"` → 1, `"abc"` → 0).
pub fn php_int_str(s: &str) -> i64 {
    let t = s.trim_start();
    let mut i = 0;
    let b = t.as_bytes();
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let ini_digitos = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == ini_digitos {
        return 0;
    }
    t[..i].parse().unwrap_or(if t.starts_with('-') {
        i64::MIN
    } else {
        i64::MAX
    })
}

/// Parser JSON mínimo (objetos, arrays, strings com escapes `\u`,
/// números, booleanos, null) — o subconjunto que os corpos das APIs
/// usam. Devolve `None` para o que o `json_decode` do PHP também
/// recusaria com `null`.
pub fn json_parse(dados: &[u8]) -> Option<JsonVal> {
    let texto = std::str::from_utf8(dados).ok()?;
    let mut p = JsonParser {
        b: texto.as_bytes(),
        i: 0,
    };
    p.espacos();
    let v = p.valor()?;
    p.espacos();
    if p.i != p.b.len() {
        return None;
    }
    Some(v)
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> JsonParser<'a> {
    fn espacos(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn valor(&mut self) -> Option<JsonVal> {
        self.espacos();
        match *self.b.get(self.i)? {
            b'{' => {
                self.i += 1;
                let mut pares = Vec::new();
                self.espacos();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Some(JsonVal::Obj(pares));
                }
                loop {
                    self.espacos();
                    let JsonVal::Str(chave) = self.valor()? else {
                        return None;
                    };
                    self.espacos();
                    if self.b.get(self.i) != Some(&b':') {
                        return None;
                    }
                    self.i += 1;
                    let v = self.valor()?;
                    pares.push((chave, v));
                    self.espacos();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Some(JsonVal::Obj(pares));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut itens = Vec::new();
                self.espacos();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Some(JsonVal::Arr(itens));
                }
                loop {
                    let v = self.valor()?;
                    itens.push(v);
                    self.espacos();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Some(JsonVal::Arr(itens));
                        }
                        _ => return None,
                    }
                }
            }
            b'"' => {
                let s = self.texto()?;
                Some(JsonVal::Str(s))
            }
            b't' => {
                if self.b[self.i..].starts_with(b"true") {
                    self.i += 4;
                    Some(JsonVal::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.b[self.i..].starts_with(b"false") {
                    self.i += 5;
                    Some(JsonVal::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.b[self.i..].starts_with(b"null") {
                    self.i += 4;
                    Some(JsonVal::Null)
                } else {
                    None
                }
            }
            c if c == b'-' || c.is_ascii_digit() => {
                let ini = self.i;
                if self.b.get(self.i) == Some(&b'-') {
                    self.i += 1;
                }
                // Zero à esquerda de outro dígito é JSON inválido
                // (`json_decode("01")` → null no PHP).
                if self.b.get(self.i) == Some(&b'0')
                    && self
                        .b
                        .get(self.i + 1)
                        .map(|d| d.is_ascii_digit())
                        .unwrap_or(false)
                {
                    return None;
                }
                while self.i < self.b.len()
                    && matches!(
                        self.b[self.i],
                        b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
                    )
                {
                    self.i += 1;
                }
                let raw = std::str::from_utf8(&self.b[ini..self.i]).ok()?.to_string();
                let v: f64 = raw.parse().ok()?;
                Some(JsonVal::Num(raw, v))
            }
            _ => None,
        }
    }

    fn texto(&mut self) -> Option<String> {
        if self.b.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = *self.b.get(self.i)?;
            match c {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.i += 1;
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = |p: &JsonParser| -> Option<u16> {
                                let s = std::str::from_utf8(p.b.get(p.i..p.i + 4)?).ok()?;
                                u16::from_str_radix(s, 16).ok()
                            };
                            let u1 = hex(self)?;
                            self.i += 4;
                            if (0xD800..0xDC00).contains(&(u1 as u32)) {
                                // Par de substituição: espera o \uXXXX baixo.
                                if self.b.get(self.i) == Some(&b'\\')
                                    && self.b.get(self.i + 1) == Some(&b'u')
                                {
                                    self.i += 2;
                                    let u2 = hex(self)?;
                                    self.i += 4;
                                    let alto = (u1 as u32 - 0xD800) << 10;
                                    let baixo = u2 as u32 - 0xDC00;
                                    let cp = 0x10000 + alto + baixo;
                                    out.push(char::from_u32(cp)?);
                                } else {
                                    return None;
                                }
                            } else {
                                out.push(char::from_u32(u1 as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Copia a sequência UTF-8 inteira.
                    let s = std::str::from_utf8(&self.b[self.i..]).ok()?;
                    let ch = s.chars().next()?;
                    out.push(ch);
                    self.i += ch.len_utf8();
                }
            }
        }
    }
}

/// `number_format($v, 2)` do PHP: vírgula nos milhares, ponto decimal.
pub fn numero_format_2(v: f64) -> String {
    // O `number_format` do PHP arredonda meio-para-fora sobre a
    // representação decimal corrigida (2.675 → "2.68"); o `{:.2}` do
    // Rust arredonda sobre o valor binário exato (→ "2.67"). Passar
    // por 10 casas e arredondar a string espelha o PHP nos valores
    // que as páginas exibem (tamanhos de arquivo).
    let bruto = format!("{:.10}", v.abs());
    let (inteiro_bruto, dec_bruto) = bruto.split_once('.').unwrap_or(("0", "0000000000"));
    let mut inteiro: i64 = inteiro_bruto.parse().unwrap_or(0);
    let dec = dec_bruto.as_bytes();
    let mut centesimos = (dec[0] - b'0') as i64 * 10 + (dec[1] - b'0') as i64;
    if dec[2] >= b'5' {
        centesimos += 1;
    }
    if centesimos >= 100 {
        centesimos -= 100;
        inteiro += 1;
    }
    let texto = format!("{inteiro}.{centesimos:02}");
    let (inteiro, dec) = texto.split_once('.').unwrap_or((&texto, "00"));
    // O PHP perde o sinal quando o valor arredonda para zero
    // (`number_format(-0.004, 2)` → "0.00").
    let sinal = if v < 0.0 && (inteiro != "0" || centesimos != 0) {
        "-"
    } else {
        ""
    };
    let digitos = inteiro;
    let mut agrupado = String::new();
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i) % 3 == 0 {
            agrupado.push(',');
        }
        agrupado.push(c);
    }
    format!("{sinal}{agrupado}.{dec}")
}

/// `number_format($v, 1)` do PHP: vírgula nos milhares, ponto
/// decimal — o mesmo algoritmo do `numero_format_2` com uma casa
/// (tamanhos em KB das páginas de gist).
pub fn numero_format_1(v: f64) -> String {
    let bruto = format!("{:.10}", v.abs());
    let (inteiro_bruto, dec_bruto) = bruto.split_once('.').unwrap_or(("0", "0000000000"));
    let mut inteiro: i64 = inteiro_bruto.parse().unwrap_or(0);
    let dec = dec_bruto.as_bytes();
    let mut decimos = (dec[0] - b'0') as i64;
    if dec[1] >= b'5' {
        decimos += 1;
    }
    if decimos >= 10 {
        decimos -= 10;
        inteiro += 1;
    }
    let sinal = if v < 0.0 && (inteiro != 0 || decimos != 0) {
        "-"
    } else {
        ""
    };
    let digitos = inteiro.to_string();
    let mut agrupado = String::new();
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i).is_multiple_of(3) {
            agrupado.push(',');
        }
        agrupado.push(c);
    }
    format!("{sinal}{agrupado}.{decimos}")
}

/// CRC-32 (IEEE) do `crc32()` do PHP, para o ZIP do `SimpleZip`.
pub fn crc32(dados: &[u8]) -> u32 {
    let mut tabela = [0u32; 256];
    for (n, entrada) in tabela.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB88320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *entrada = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in dados {
        crc = tabela[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// `is_numeric($v)` do PHP para strings (sinal, dígitos, fração e
/// expoente, com espaços ao redor).
pub fn is_numerico(s: &str) -> bool {
    eh_numerico(s.trim())
}

/// SHA-256 dos bytes, em hex minúsculo — o `hash('sha256', …)` e o
/// `hash_file('sha256', …)` do PHP.
pub fn sha256_hex(dados: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bits = (dados.len() as u64).wrapping_mul(8);
    let mut msg = dados.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for bloco in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                bloco[i * 4],
                bloco[i * 4 + 1],
                bloco[i * 4 + 2],
                bloco[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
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
    fn jsonval_get_e_casts_do_php() {
        let obj =
            json_parse(br#"{"a":1,"b":"x","c":null,"d":true,"e":[1,2],"f":{"g":0}}"#).unwrap();
        assert_eq!(obj.get("a"), Some(&JsonVal::Num("1".into(), 1.0)));
        assert_eq!(obj.get("zzz"), None);
        assert_eq!(JsonVal::Num("1".into(), 1.0).get("a"), None);
        assert_eq!(JsonVal::Arr(vec![]).get("a"), None);
        // php_string
        assert_eq!(JsonVal::Null.php_string(), "");
        assert_eq!(JsonVal::Bool(true).php_string(), "1");
        assert_eq!(JsonVal::Bool(false).php_string(), "");
        assert_eq!(JsonVal::Num("42".into(), 42.0).php_string(), "42");
        assert_eq!(JsonVal::Num("1.5".into(), 1.5).php_string(), "1.5");
        assert_eq!(JsonVal::Num("100.0".into(), 100.0).php_string(), "100");
        assert_eq!(JsonVal::Num("1e3".into(), 1000.0).php_string(), "1000");
        assert_eq!(JsonVal::Str("txt".into()).php_string(), "txt");
        assert_eq!(JsonVal::Arr(vec![]).php_string(), "Array");
        assert_eq!(JsonVal::Obj(vec![]).php_string(), "Array");
        // php_int
        assert_eq!(JsonVal::Null.php_int(), 0);
        assert_eq!(JsonVal::Bool(true).php_int(), 1);
        assert_eq!(JsonVal::Bool(false).php_int(), 0);
        assert_eq!(JsonVal::Num("3.9".into(), 3.9).php_int(), 3);
        assert_eq!(JsonVal::Num("-3.9".into(), -3.9).php_int(), -3);
        assert_eq!(JsonVal::Str("12x".into()).php_int(), 12);
        assert_eq!(JsonVal::Str("x".into()).php_int(), 0);
        assert_eq!(JsonVal::Arr(vec![JsonVal::Null]).php_int(), 0);
        // php_nao_vazio (!empty)
        assert!(!JsonVal::Null.php_nao_vazio());
        assert!(!JsonVal::Bool(false).php_nao_vazio());
        assert!(JsonVal::Bool(true).php_nao_vazio());
        assert!(!JsonVal::Num("0".into(), 0.0).php_nao_vazio());
        assert!(!JsonVal::Num("0.0".into(), 0.0).php_nao_vazio());
        assert!(JsonVal::Num("0.5".into(), 0.5).php_nao_vazio());
        assert!(!JsonVal::Str("".into()).php_nao_vazio());
        assert!(!JsonVal::Str("0".into()).php_nao_vazio());
        assert!(JsonVal::Str("00".into()).php_nao_vazio());
        assert!(JsonVal::Str("a".into()).php_nao_vazio());
        assert!(!JsonVal::Arr(vec![]).php_nao_vazio());
        assert!(JsonVal::Arr(vec![JsonVal::Null]).php_nao_vazio());
        assert!(!JsonVal::Obj(vec![]).php_nao_vazio());
        assert!(JsonVal::Obj(vec![("k".into(), JsonVal::Null)]).php_nao_vazio());
    }

    #[test]
    fn jsonval_encode_como_o_php() {
        assert_eq!(JsonVal::Null.php_encode(), "null");
        assert_eq!(JsonVal::Bool(true).php_encode(), "true");
        assert_eq!(JsonVal::Bool(false).php_encode(), "false");
        assert_eq!(JsonVal::Num("42".into(), 42.0).php_encode(), "42");
        assert_eq!(JsonVal::Num("100.0".into(), 100.0).php_encode(), "100.0");
        assert_eq!(JsonVal::Num("1.5".into(), 1.5).php_encode(), "1.5");
        assert_eq!(JsonVal::Num("2.25".into(), 2.25).php_encode(), "2.25");
        assert_eq!(JsonVal::Num("2.25".into(), 2.25).php_string(), "2.25");
        assert_eq!(JsonVal::Str("a/b\"c".into()).php_encode(), "\"a\\/b\\\"c\"");
        assert_eq!(
            JsonVal::Arr(vec![JsonVal::Num("1".into(), 1.0), JsonVal::Null]).php_encode(),
            "[1,null]"
        );
        let obj = JsonVal::Obj(vec![
            ("b".into(), JsonVal::Num("2".into(), 2.0)),
            ("a".into(), JsonVal::Str("é".into())),
        ]);
        assert_eq!(obj.php_encode(), "{\"b\":2,\"a\":\"\\u00e9\"}");
        assert_eq!(JsonVal::Obj(vec![]).php_encode(), "{}");
        assert_eq!(JsonVal::Arr(vec![]).php_encode(), "[]");
    }

    #[test]
    fn json_parse_aceita_e_recusa_como_o_php() {
        assert_eq!(
            json_parse(b"  { \"a\" : [1, 2.5, null, true, \"x\\u0041\"] } "),
            Some(JsonVal::Obj(vec![(
                "a".into(),
                JsonVal::Arr(vec![
                    JsonVal::Num("1".into(), 1.0),
                    JsonVal::Num("2.5".into(), 2.5),
                    JsonVal::Null,
                    JsonVal::Bool(true),
                    JsonVal::Str("xA".into()),
                ])
            )]))
        );
        assert_eq!(json_parse(b"[]"), Some(JsonVal::Arr(vec![])));
        assert_eq!(json_parse(b"{}"), Some(JsonVal::Obj(vec![])));
        assert_eq!(json_parse(b"\"solto\""), Some(JsonVal::Str("solto".into())));
        assert_eq!(json_parse(b"-12"), Some(JsonVal::Num("-12".into(), -12.0)));
        assert_eq!(json_parse(b"false"), Some(JsonVal::Bool(false)));
        assert_eq!(json_parse(b"null"), Some(JsonVal::Null));
        assert_eq!(
            json_parse(b"\"a\\nb\\t\\r\\f\\b\\/\\\\\\\"\\u00e9\\ud83d\\ude00\""),
            Some(JsonVal::Str("a\nb\t\r\u{c}\u{8}/\\\"é😀".into()))
        );
        assert_eq!(json_parse(b"\"a\\xb\""), None);
        assert_eq!(json_parse(b"01"), None);
        assert_eq!(json_parse(b"1e"), None);
        assert_eq!(json_parse(b".5"), None);
        assert_eq!(json_parse(b"+1"), None);
        assert_eq!(json_parse(b""), None);
        assert_eq!(json_parse(b"{"), None);
        assert_eq!(json_parse(b"[1,"), None);
        assert_eq!(json_parse(b"{'a':1}"), None);
        assert_eq!(json_parse(b"{\"a\":}"), None);
        assert_eq!(json_parse(b"{\"a\":1} resto"), None);
        assert_eq!(json_parse(b"nul"), None);
        assert_eq!(json_parse(b"[1 2]"), None);
    }

    #[test]
    fn php_int_str_nas_bordas() {
        assert_eq!(php_int_str("42"), 42);
        assert_eq!(php_int_str("  -17xyz"), -17);
        assert_eq!(php_int_str("+8"), 8);
        assert_eq!(php_int_str("abc"), 0);
        assert_eq!(php_int_str(""), 0);
        assert_eq!(php_int_str("-"), 0);
        assert_eq!(php_int_str("1e3"), 1);
        assert_eq!(php_int_str("007"), 7);
        assert_eq!(php_int_str("99999999999999999999"), i64::MAX);
        assert_eq!(php_int_str("-99999999999999999999"), i64::MIN);
    }

    #[test]
    fn numero_format_2_casos() {
        assert_eq!(numero_format_2(0.0), "0.00");
        assert_eq!(numero_format_2(1.5), "1.50");
        assert_eq!(numero_format_2(1024.0), "1,024.00");
        assert_eq!(numero_format_2(1234567.891), "1,234,567.89");
        assert_eq!(numero_format_2(2.675), "2.68");
        assert_eq!(numero_format_2(1.005), "1.01");
        assert_eq!(numero_format_2(0.125), "0.13");
        assert_eq!(numero_format_2(0.005), "0.01");
        assert_eq!(numero_format_2(999.999), "1,000.00");
        assert_eq!(numero_format_2(1000000.0), "1,000,000.00");
        assert_eq!(numero_format_2(-1.5), "-1.50");
        assert_eq!(numero_format_2(-0.004), "0.00");
        assert_eq!(numero_format_2(-0.5), "-0.50");
    }

    #[test]
    fn crc32_vetores_do_php() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"a"), 3904355907);
        assert_eq!(crc32(b"abc"), 891568578);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            1095738169
        );
    }

    #[test]
    fn sha256_vetores_conhecidos() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"conteudo editado"),
            "e2927a9a82864f9939c054bc068595824f6430ed42f52ebc3d37ffcc387d5f2a"
        );
        // Vetores longos (56 e 112 bytes): cruzam blocos e a borda do
        // preenchimento.
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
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
