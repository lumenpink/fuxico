//! Ponto de integração tipado do render de planilhas (ticket #80).
//!
//! No PHP, o render da página de planilha compartilhada chama um
//! processo externo (o binário `joaju-planilhas`, via
//! `FUXICO_PLANILHA_BIN`). O ganho estrutural do desenho do #74 é que,
//! no server-rs, esse render é **biblioteca interna**: a crate
//! `joaju-planilhas`, consumida só do registro local da Gambi
//! (registro `lumen` em `.cargo/config.toml`) — nunca do crates.io.
//!
//! Este módulo é o ponto tipado: a trait [`PlanilhaRenderer`] e a
//! implementação [`RenderizadorBiblioteca`]. A página de planilha
//! compartilhada que chama este ponto é a fatia #79; aqui nenhuma
//! rota muda. O comportamento observável é o do `SpreadsheetRenderer`
//! do PHP (#67): mesmos tetos, mesmo fragmento escapado, e erro onde
//! o PHP devolve `null` (quem chama degrada para o pré-download).

use joaju_planilhas::{renderizar_html, LimitesRender, Planilha};

/// Teto de bytes da entrada para renderizar
/// (`SpreadsheetRenderer::MAX_RENDER_BYTES` do PHP): acima, só
/// pré-download.
pub const MAX_RENDER_BYTES: usize = 25 * 1024 * 1024;

/// Teto de bytes do fragmento aceito (`MAX_FRAGMENT_BYTES` do PHP).
pub const MAX_FRAGMENT_BYTES: usize = 8 * 1024 * 1024;

/// Erros possíveis do render de planilhas.
#[derive(Debug)]
pub enum RenderError {
    /// A planilha não pôde ser interpretada, ou a entrada/fragmento
    /// estourou os tetos do PHP. É o `null` do `renderFragment` do
    /// PHP: quem chama degrada para a página de pré-download.
    PlanilhaInvalida(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::PlanilhaInvalida(msg) => write!(f, "planilha inválida: {msg}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<joaju_planilhas::Erro> for RenderError {
    fn from(erro: joaju_planilhas::Erro) -> Self {
        RenderError::PlanilhaInvalida(erro.to_string())
    }
}

/// O mime XLSX do `SpreadsheetRenderer::MIME_XLSX` do PHP.
pub const MIME_XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// `SpreadsheetRenderer::isSpreadsheet` do PHP: é planilha quando o
/// mime é o XLSX ou o nome original termina em `.xlsx`
/// (comparações em minúsculas, com o mime aparado).
pub fn eh_planilha(mime: Option<&str>, original_name: Option<&str>) -> bool {
    let mime = mime.unwrap_or("").trim().to_lowercase();
    if mime == MIME_XLSX {
        return true;
    }
    let nome = original_name.unwrap_or("");
    let ext = nome.rsplit('.').next().unwrap_or("");
    nome.contains('.') && ext.to_lowercase() == "xlsx"
}

/// Escape do `htmlspecialchars(..., ENT_QUOTES, 'UTF-8')` do PHP.
pub(crate) fn escapar_html(texto: &str) -> String {
    let mut out = String::with_capacity(texto.len());
    for c in texto.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#039;"),
            _ => out.push(c),
        }
    }
    out
}

/// O `number_format($v, 2)` do PHP: duas casas, `.` decimal e `,`
/// como separador de milhar.
fn numero_formatado(valor: f64) -> String {
    let bruto = format!("{:.2}", valor);
    let (inteiro, casas) = bruto.split_once('.').unwrap_or((&bruto, "00"));
    let (sinal, digitos) = match inteiro.strip_prefix('-') {
        Some(resto) => ("-", resto),
        None => ("", inteiro),
    };
    let mut agrupado = String::new();
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i) % 3 == 0 {
            agrupado.push(',');
        }
        agrupado.push(c);
    }
    format!("{sinal}{agrupado}.{casas}")
}

/// O tamanho formatado do `SpreadsheetRenderer::renderPage`:
/// GB/MB/KB com `number_format(..., 2)`, senão `{size} B`.
fn tamanho_formatado(size: i64) -> String {
    if size >= 1_073_741_824 {
        format!("{} GB", numero_formatado(size as f64 / 1_073_741_824.0))
    } else if size >= 1_048_576 {
        format!("{} MB", numero_formatado(size as f64 / 1_048_576.0))
    } else if size >= 1024 {
        format!("{} KB", numero_formatado(size as f64 / 1024.0))
    } else {
        format!("{size} B")
    }
}

/// O molde da página de planilha, capturado verbatim do heredoc do
/// `SpreadsheetRenderer::renderPage` do PHP com valores-sentinela
/// (`FXSLUG9`, `FXNOME9`, o tamanho de 2048 bytes = `2.00 KB` e o
/// fragmento `FXFRAG9`).
const PAGINA_PLANILHA: &str = include_str!("../assets/pagina_planilha.html");

/// `SpreadsheetRenderer::renderPage` do PHP: a página de exibição
/// da planilha compartilhada, com o fragmento já renderizado. Nome
/// e slug entram escapados; o tamanho segue o `match` do PHP.
pub fn pagina_planilha(
    slug: &str,
    original_name: Option<&str>,
    size: i64,
    fragmento: &str,
) -> String {
    let nome = original_name.filter(|n| !n.is_empty()).unwrap_or(slug);
    let (antes, depois) = PAGINA_PLANILHA
        .split_once("FXFRAG9")
        .expect("molde da página tem o sentinela do fragmento");
    let substituir = |parte: &str| {
        parte
            .replace("FXNOME9", &escapar_html(nome))
            .replace("FXSLUG9", &escapar_html(slug))
            .replace("2.00 KB", &tamanho_formatado(size))
    };
    let mut pagina = String::with_capacity(PAGINA_PLANILHA.len() + fragmento.len());
    pagina.push_str(&substituir(antes));
    pagina.push_str(fragmento);
    pagina.push_str(&substituir(depois));
    pagina
}

/// Contrato do render de planilhas: recebe os bytes do `.xlsx` e
/// devolve o fragmento HTML da tabela, igual ao que o PHP injeta na
/// página do share.
pub trait PlanilhaRenderer: Send + Sync {
    fn render_fragment(&self, xlsx: &[u8]) -> Result<String, RenderError>;
}

/// Implementação com a biblioteca `joaju-planilhas`: abre os bytes
/// com o nome `planilha` (como o CLI de referência) e renderiza com
/// os limites padrão da crate (500 linhas × 50 colunas por aba, com
/// aviso de truncamento) — o mesmo fragmento que o binário
/// `joaju-planilhas render` escreve no stdout.
pub struct RenderizadorBiblioteca;

impl PlanilhaRenderer for RenderizadorBiblioteca {
    fn render_fragment(&self, xlsx: &[u8]) -> Result<String, RenderError> {
        if xlsx.is_empty() {
            return Err(RenderError::PlanilhaInvalida("planilha vazia".to_string()));
        }
        if acima_do_teto(xlsx.len()) {
            return Err(RenderError::PlanilhaInvalida(format!(
                "planilha acima do teto de {MAX_RENDER_BYTES} bytes"
            )));
        }
        let planilha = Planilha::abrir_xlsx_bytes(xlsx, "planilha")?;
        let fragmento = renderizar_html(&planilha, &LimitesRender::default());
        confere_fragmento(fragmento)
    }
}

/// A entrada está acima do teto? No teto exato ainda renderiza —
/// o PHP só recusa `strlen($bytes) > MAX_RENDER_BYTES`.
fn acima_do_teto(tamanho: usize) -> bool {
    tamanho > MAX_RENDER_BYTES
}

/// Os tetos do fragmento do PHP: vazio (só espaço) ou acima de
/// [`MAX_FRAGMENT_BYTES`] é erro, como o `renderFragment` que
/// devolve `null` nos dois casos.
fn confere_fragmento(fragmento: String) -> Result<String, RenderError> {
    if fragmento.len() > MAX_FRAGMENT_BYTES {
        return Err(RenderError::PlanilhaInvalida(format!(
            "fragmento acima do teto de {MAX_FRAGMENT_BYTES} bytes"
        )));
    }
    if fragmento.trim().is_empty() {
        return Err(RenderError::PlanilhaInvalida("fragmento vazio".to_string()));
    }
    Ok(fragmento)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tetos_tem_os_valores_do_php() {
        // Os valores literais do SpreadsheetRenderer do PHP — a
        // asserção é contra o número, não contra a expressão, para o
        // teto não mudar em silêncio.
        assert_eq!(MAX_RENDER_BYTES, 26_214_400);
        assert_eq!(MAX_FRAGMENT_BYTES, 8_388_608);
    }

    #[test]
    fn acima_do_teto_so_acima_mesmo() {
        assert!(!acima_do_teto(0));
        assert!(!acima_do_teto(MAX_RENDER_BYTES - 1));
        assert!(!acima_do_teto(MAX_RENDER_BYTES));
        assert!(acima_do_teto(MAX_RENDER_BYTES + 1));
    }

    #[test]
    fn fragmento_no_teto_exato_passa() {
        let no_teto = "x".repeat(MAX_FRAGMENT_BYTES);
        assert!(confere_fragmento(no_teto).is_ok());
    }

    #[test]
    fn fragmento_dentro_do_teto_passa() {
        let ok = confere_fragmento("<div class=\"planilha\">\n</div>\n".to_string()).unwrap();
        assert!(ok.contains("planilha"));
    }

    #[test]
    fn fragmento_vazio_ou_so_espaco_e_erro() {
        assert!(matches!(
            confere_fragmento(String::new()),
            Err(RenderError::PlanilhaInvalida(_))
        ));
        assert!(matches!(
            confere_fragmento("  \n ".to_string()),
            Err(RenderError::PlanilhaInvalida(_))
        ));
    }

    #[test]
    fn fragmento_acima_do_teto_e_erro() {
        let grande = "x".repeat(MAX_FRAGMENT_BYTES + 1);
        match confere_fragmento(grande) {
            Err(RenderError::PlanilhaInvalida(msg)) => {
                assert!(msg.contains("fragmento acima do teto"));
            }
            outro => panic!("esperava PlanilhaInvalida, veio {outro:?}"),
        }
    }

    #[test]
    fn erro_da_crate_vira_planilha_invalida() {
        let erro = RenderError::from(joaju_planilhas::Erro::Csv("csv quebrado".to_string()));
        match erro {
            RenderError::PlanilhaInvalida(msg) => {
                assert!(
                    msg.contains("csv quebrado"),
                    "mensagem da crate preservada: {msg}"
                );
            }
        }
        assert_eq!(
            RenderError::PlanilhaInvalida("x".to_string()).to_string(),
            "planilha inválida: x"
        );
    }

    #[test]
    fn eh_planilha_pelo_mime_ou_pela_extensao() {
        assert!(eh_planilha(Some(MIME_XLSX), Some("contas.bin")));
        assert!(eh_planilha(
            Some(" Application/Vnd.Openxmlformats-Officedocument.Spreadsheetml.Sheet "),
            None
        ));
        assert!(eh_planilha(Some("application/zip"), Some("contas.XLSX")));
        assert!(eh_planilha(None, Some("contas.xlsx")));
        assert!(!eh_planilha(Some("text/plain"), Some("contas.csv")));
        assert!(!eh_planilha(None, Some("xlsx")));
        assert!(!eh_planilha(None, None));
    }

    #[test]
    fn tamanho_formatado_como_o_render_page() {
        assert_eq!(tamanho_formatado(0), "0 B");
        assert_eq!(tamanho_formatado(1023), "1023 B");
        assert_eq!(tamanho_formatado(1024), "1.00 KB");
        assert_eq!(tamanho_formatado(2048), "2.00 KB");
        assert_eq!(tamanho_formatado(1_048_576), "1.00 MB");
        assert_eq!(tamanho_formatado(1_500_000), "1.43 MB");
        assert_eq!(tamanho_formatado(1_073_741_824), "1.00 GB");
        assert_eq!(tamanho_formatado(2_684_354_560), "2.50 GB");
    }

    #[test]
    fn escapar_html_cobre_todos_os_bracos_do_match() {
        // Reforço da ph7 do #79: cada braço do match é o
        // `htmlspecialchars(..., ENT_QUOTES)` do PHP — apagar um
        // braço muda a saída e este teste tem que pegar.
        assert_eq!(escapar_html("a&b"), "a&amp;b");
        assert_eq!(escapar_html("a<b>c"), "a&lt;b&gt;c");
        assert_eq!(escapar_html("a\"b"), "a&quot;b");
        assert_eq!(escapar_html("a'b"), "a&#039;b");
        assert_eq!(escapar_html("&<>\"'"), "&amp;&lt;&gt;&quot;&#039;");
        assert_eq!(escapar_html("texto puro"), "texto puro");
    }

    #[test]
    fn numero_formatado_agrupa_em_todos_os_comprimentos() {
        // Reforço da ph7 do #79: a condição de agrupamento
        // `i > 0 && (len - i) % 3 == 0` só é distinguível das
        // mutações dela com comprimentos variados — em especial
        // comprimentos múltiplos de 3 (3 e 6 dígitos), onde a
        // vírgula NÃO pode sair na posição 0.
        assert_eq!(numero_formatado(0.0), "0.00");
        assert_eq!(numero_formatado(12.3), "12.30");
        assert_eq!(numero_formatado(123.4), "123.40");
        assert_eq!(numero_formatado(1234.5), "1,234.50");
        assert_eq!(numero_formatado(12345.0), "12,345.00");
        assert_eq!(numero_formatado(123456.0), "123,456.00");
        assert_eq!(numero_formatado(1234567.89), "1,234,567.89");
        assert_eq!(numero_formatado(12345678.0), "12,345,678.00");
        assert_eq!(numero_formatado(-1234.5), "-1,234.50");
        assert_eq!(numero_formatado(-123456.0), "-123,456.00");
    }

    #[test]
    fn pagina_planilha_substitui_e_escapa() {
        let pagina = pagina_planilha("abc", Some("a<b>.xlsx"), 2048, "<div>FRAG</div>");
        assert!(pagina.starts_with("<!DOCTYPE html>"));
        assert!(pagina.contains("<title>a&lt;b&gt;.xlsx - Fuxico</title>"));
        assert!(pagina.contains("href=\"/abc/r\""));
        assert!(pagina.contains("(2.00 KB)"));
        assert!(pagina.contains("<div>FRAG</div>\n    </div>"));
        assert!(!pagina.contains("FXSLUG9"));
        assert!(!pagina.contains("FXNOME9"));
        assert!(!pagina.contains("FXFRAG9"));
        // Sem nome original, cai para o slug, como o PHP.
        let sem_nome = pagina_planilha("xyz", None, 10, "F");
        assert!(sem_nome.contains("<title>xyz - Fuxico</title>"));
        assert!(sem_nome.contains("(10 B)"));
    }

    #[test]
    fn renderiza_planilha_simples_com_escape_e_formato() {
        let mut p = joaju_planilhas::Planilha::nova("contas").unwrap();
        p.definir_celula(0, 1, 1, "<b>negrito</b>").unwrap();
        p.definir_celula(0, 1, 2, "2.500,00").unwrap();
        let bytes = p.salvar_xlsx_bytes().unwrap();
        let fragmento = RenderizadorBiblioteca.render_fragment(&bytes).unwrap();
        assert!(fragmento.starts_with("<div class=\"planilha\">\n"));
        assert!(fragmento.contains("&lt;b&gt;negrito&lt;/b&gt;"));
        assert!(fragmento.contains("<td class=\"planilha-numero\">2.500,00</td>"));
    }

    #[test]
    fn entrada_vazia_acima_do_teto_e_lixo_sao_erros() {
        let renderer = RenderizadorBiblioteca;
        assert!(matches!(
            renderer.render_fragment(b""),
            Err(RenderError::PlanilhaInvalida(_))
        ));
        let grande = vec![0u8; MAX_RENDER_BYTES + 1];
        match renderer.render_fragment(&grande) {
            Err(RenderError::PlanilhaInvalida(msg)) => {
                assert!(msg.contains("acima do teto"), "teto nomeado: {msg}");
            }
            outro => panic!("esperava PlanilhaInvalida, veio {outro:?}"),
        }
        assert!(matches!(
            renderer.render_fragment(b"PK\x03\x04bytes-falsos"),
            Err(RenderError::PlanilhaInvalida(_))
        ));
    }
}
