//! Espelho do `MimeValidator` do PHP (`server-php/src/MimeValidator.php`):
//! mesmas extensões perigosas, mesmo mapa extensão→MIMEs e as mesmas
//! mensagens de erro. A detecção de MIME substitui o `finfo` do PHP por
//! sniffing de assinatura + texto, cobrindo os tipos do mapa.

pub struct Validacao {
    pub valid: bool,
    pub mime: String,
    pub error: Option<String>,
}

const PERIGOSAS: &[&str] = &[
    "php", "phtml", "php3", "php4", "php5", "php7", "phps", "phar", "inc", "cgi", "pl", "py", "rb",
    "sh", "bash", "zsh", "exe", "bat", "cmd", "com", "vbs", "vbe", "jsf", "dll", "so", "bin",
    "msi", "jsp", "asp", "aspx", "htaccess",
];

fn mapa(ext: &str) -> Option<&'static [&'static str]> {
    Some(match ext {
        "jpg" | "jpeg" => &["image/jpeg"],
        "png" => &["image/png"],
        "gif" => &["image/gif"],
        "webp" => &["image/webp"],
        "svg" => &["image/svg+xml", "text/plain", "text/xml"],
        "ico" => &["image/x-icon", "image/vnd.microsoft.icon"],
        "bmp" => &["image/bmp", "image/x-ms-bmp"],
        "tiff" => &["image/tiff"],
        "avif" => &["image/avif"],
        "mp4" => &["video/mp4"],
        "webm" => &["video/webm"],
        "mkv" => &["video/x-matroska", "video/webm"],
        "avi" => &["video/x-msvideo", "video/avi"],
        "mov" => &["video/quicktime"],
        "wmv" => &["video/x-ms-wmv"],
        "flv" => &["video/x-flv"],
        "mp3" => &["audio/mpeg", "audio/mp3"],
        "wav" => &["audio/wav", "audio/x-wav", "audio/wave"],
        "ogg" => &["audio/ogg", "video/ogg", "application/ogg"],
        "flac" => &["audio/flac", "audio/x-flac"],
        "aac" => &["audio/aac", "audio/x-aac"],
        "m4a" => &["audio/mp4", "audio/x-m4a"],
        "opus" => &["audio/opus", "audio/ogg"],
        "pdf" => &["application/pdf"],
        "txt" => &["text/plain", "application/json"],
        "md" => &["text/plain", "text/markdown", "text/x-markdown"],
        "log" => &["text/plain"],
        "csv" => &["text/plain", "text/csv", "application/csv"],
        "rtf" => &["text/rtf", "application/rtf"],
        "json" => &["application/json", "text/plain"],
        "xml" => &["application/xml", "text/xml", "text/plain"],
        "yaml" | "yml" => &[
            "text/yaml",
            "text/x-yaml",
            "text/plain",
            "application/x-yaml",
        ],
        "html" => &["text/html", "text/plain"],
        "css" => &["text/css", "text/plain"],
        "js" => &["application/javascript", "text/javascript", "text/plain"],
        "r" => &[
            "text/plain",
            "text/x-r",
            "text/x-rsrc",
            "application/octet-stream",
        ],
        "rmd" => &["text/plain", "text/markdown", "text/x-markdown"],
        "zip" => &["application/zip", "application/x-zip-compressed"],
        "tar" => &["application/x-tar", "application/tar"],
        "gz" => &["application/gzip", "application/x-gzip"],
        "bz2" => &["application/x-bzip2", "application/bzip2"],
        "xz" => &["application/x-xz", "application/xz"],
        "7z" => &["application/x-7z-compressed"],
        "rar" => &[
            "application/x-rar-compressed",
            "application/vnd.rar",
            "application/x-rar",
        ],
        "zst" => &["application/zstd"],
        "doc" => &["application/msword"],
        "docx" => &[
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/zip",
        ],
        "xls" => &["application/vnd.ms-excel"],
        "xlsx" => &[
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/zip",
        ],
        "ppt" => &["application/vnd.ms-powerpoint"],
        "pptx" => &[
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/zip",
        ],
        "odt" => &["application/vnd.oasis.opendocument.text", "application/zip"],
        "ods" => &[
            "application/vnd.oasis.opendocument.spreadsheet",
            "application/zip",
        ],
        "odp" => &[
            "application/vnd.oasis.opendocument.presentation",
            "application/zip",
        ],
        "odg" => &[
            "application/vnd.oasis.opendocument.graphics",
            "application/zip",
        ],
        "odf" => &[
            "application/vnd.oasis.opendocument.formula",
            "application/zip",
        ],
        "gpg" => &[
            "application/octet-stream",
            "application/pgp-encrypted",
            "text/plain",
            "application/x-gpg",
        ],
        "asc" => &[
            "text/plain",
            "application/pgp-keys",
            "application/pgp-signature",
        ],
        "pgp" => &[
            "application/octet-stream",
            "application/pgp-encrypted",
            "text/plain",
        ],
        _ => return None,
    })
}

/// Detecção de MIME no espírito do `finfo`: assinaturas conhecidas,
/// JSON/XML/HTML/SVG por conteúdo, texto UTF-8 vira `text/plain` e o
/// resto `application/octet-stream`.
pub fn detectar_mime(bytes: &[u8]) -> String {
    let b = bytes;
    let comeca = |p: &[u8]| b.len() >= p.len() && &b[..p.len()] == p;
    if comeca(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".into();
    }
    if comeca(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        return "image/png".into();
    }
    if comeca(b"GIF8") {
        return "image/gif".into();
    }
    if comeca(b"%PDF-") {
        return "application/pdf".into();
    }
    if comeca(&[0x50, 0x4B, 0x03, 0x04]) {
        return "application/zip".into();
    }
    if comeca(&[0x1F, 0x8B]) {
        return "application/gzip".into();
    }
    if comeca(b"BZh") {
        return "application/x-bzip2".into();
    }
    if comeca(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return "application/x-xz".into();
    }
    if comeca(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return "application/x-7z-compressed".into();
    }
    if comeca(b"Rar!") {
        return "application/vnd.rar".into();
    }
    if comeca(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return "application/zstd".into();
    }
    if comeca(b"RIFF") && b.len() >= 12 && &b[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if comeca(b"RIFF") && b.len() >= 12 && &b[8..12] == b"WAVE" {
        return "audio/x-wav".into();
    }
    if comeca(b"RIFF") && b.len() >= 12 && &b[8..12] == b"AVI " {
        return "video/x-msvideo".into();
    }
    if comeca(&[0x00, 0x00, 0x01, 0x00]) {
        return "image/x-icon".into();
    }
    if comeca(b"BM") {
        return "image/x-ms-bmp".into();
    }
    if comeca(&[0x49, 0x49, 0x2A, 0x00]) || comeca(&[0x4D, 0x4D, 0x00, 0x2A]) {
        return "image/tiff".into();
    }
    if comeca(b"OggS") {
        return "application/ogg".into();
    }
    if comeca(b"fLaC") {
        return "audio/flac".into();
    }
    if comeca(b"ID3") || comeca(&[0xFF, 0xFB]) || comeca(&[0xFF, 0xF3]) || comeca(&[0xFF, 0xF2]) {
        return "audio/mpeg".into();
    }
    if b.len() >= 8 && &b[4..8] == b"ftyp" {
        let brand = if b.len() >= 12 {
            &b[8..12]
        } else {
            b"" as &[u8]
        };
        return match brand {
            b"avif" | b"avis" => "image/avif".into(),
            b"M4A " => "audio/x-m4a".into(),
            b"qt  " => "video/quicktime".into(),
            _ => "video/mp4".into(),
        };
    }
    if comeca(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return "video/x-matroska".into();
    }
    if comeca(&[0x46, 0x4C, 0x56]) {
        return "video/x-flv".into();
    }
    if b.len() >= 262 && &b[257..262] == b"ustar" {
        return "application/x-tar".into();
    }
    if comeca(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return "application/x-ole-storage".into();
    }
    // Texto: UTF-8 válido e sem NUL — como o finfo classifica o texto comum.
    let texto = std::str::from_utf8(b).is_ok() && !b.contains(&0);
    if texto {
        let t = std::str::from_utf8(b).unwrap().trim_start();
        if t.starts_with('{') || t.starts_with('[') {
            // O finfo classifica JSON como application/json quando parseia.
            if serde_json_valido(t) {
                return "application/json".into();
            }
            return "text/plain".into();
        }
        let baixo = t.to_lowercase();
        if baixo.starts_with("<?xml") || baixo.starts_with("<svg") {
            return if baixo.contains("<svg") && !baixo.starts_with("<?xml") {
                "image/svg+xml".into()
            } else {
                "text/xml".into()
            };
        }
        if baixo.starts_with("<!doctype html") || baixo.starts_with("<html") {
            return "text/html".into();
        }
        if t.starts_with("{\\rtf") {
            return "text/rtf".into();
        }
        return "text/plain".into();
    }
    "application/octet-stream".into()
}

/// JSON estrito mínimo (o `finfo` só classifica `application/json` para
/// documentos JSON de verdade): chaves/colchetes balanceados via parser
/// simples de validação estrutural.
fn serde_json_valido(t: &str) -> bool {
    // Validação estrutural leve: usa o mesmo critério prático dos testes
    // do PHP (documento JSON completo), sem dependência externa.
    let bytes = t.as_bytes();
    let mut prof = 0i32;
    let mut em_string = false;
    let mut esc = false;
    for &c in bytes {
        if em_string {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                em_string = false;
            }
            continue;
        }
        match c {
            b'"' => em_string = true,
            b'{' | b'[' => prof += 1,
            b'}' | b']' => {
                prof -= 1;
                if prof < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    prof == 0 && !em_string
}

pub fn validar(bytes: &[u8], nome_original: &str, max_size: i64) -> Validacao {
    let erro = |e: &str, mime: &str| Validacao {
        valid: false,
        mime: mime.to_string(),
        error: Some(e.to_string()),
    };
    if bytes.is_empty() {
        return erro("File is empty", "");
    }
    if bytes.len() as i64 > max_size {
        return erro("File exceeds maximum allowed size", "");
    }
    let mut ext = extensao(nome_original);
    if ext.is_empty() {
        ext = "txt".to_string();
    }
    if PERIGOSAS.contains(&ext.as_str()) {
        return erro(&format!("Disallowed file extension: .{ext}"), "");
    }
    let detectado = detectar_mime(bytes);
    if ["gpg", "asc", "pgp"].contains(&ext.as_str()) {
        return Validacao {
            valid: true,
            mime: detectado,
            error: None,
        };
    }
    let Some(permitidos) = mapa(&ext) else {
        return erro(&format!("Extension .{ext} is not supported"), &detectado);
    };
    if !permitidos.contains(&detectado.as_str()) {
        let eh_texto = detectado.starts_with("text/");
        let aceita_texto = permitidos.contains(&"text/plain");
        if !(eh_texto && aceita_texto) {
            return erro(
                &format!("MIME type mismatch for .{ext}: detected '{detectado}'"),
                &detectado,
            );
        }
    }
    Validacao {
        valid: true,
        mime: detectado,
        error: None,
    }
}

/// Extensão em minúsculas, como o `pathinfo(..., PATHINFO_EXTENSION)`.
pub fn extensao(nome: &str) -> String {
    let base = nome.rsplit('/').next().unwrap_or(nome);
    match base.rfind('.') {
        Some(0) | None => String::new(),
        Some(i) => base[i + 1..].to_lowercase(),
    }
}

/// Nome do arquivo sem o caminho, como o `pathinfo(..., PATHINFO_FILENAME)`
/// (sem a última extensão).
pub fn nome_sem_extensao(nome: &str) -> String {
    let base = nome.rsplit('/').next().unwrap_or(nome);
    match base.rfind('.') {
        Some(0) | None => base.to_string(),
        Some(i) => base[..i].to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validacao_espelha_o_php() {
        let ok = validar(b"Hello 0x0 protocol", "hello.txt", 1000);
        assert!(ok.valid);
        assert_eq!(ok.mime, "text/plain");

        let exe = validar(b"MZ", "mal.exe", 1000);
        assert!(!exe.valid);
        assert_eq!(
            exe.error.as_deref(),
            Some("Disallowed file extension: .exe")
        );

        let vazio = validar(b"", "vazio.txt", 1000);
        assert_eq!(vazio.error.as_deref(), Some("File is empty"));

        let grande = validar(b"12345", "a.txt", 4);
        assert_eq!(
            grande.error.as_deref(),
            Some("File exceeds maximum allowed size")
        );

        let png = validar(
            &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2],
            "foto.png",
            1000,
        );
        assert!(png.valid);
        assert_eq!(png.mime, "image/png");

        let mismatch = validar(b"texto", "foto.png", 1000);
        assert!(!mismatch.valid);
        assert_eq!(
            mismatch.error.as_deref(),
            Some("MIME type mismatch for .png: detected 'text/plain'")
        );

        let sem_suporte = validar(b"texto", "a.xyz", 1000);
        assert_eq!(
            sem_suporte.error.as_deref(),
            Some("Extension .xyz is not supported")
        );
    }
}
