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
