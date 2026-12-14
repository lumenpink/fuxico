//! Ponto de integração tipado do render de planilhas (ticket #80).
//!
//! No PHP, o render da página de planilha compartilhada chama um processo
//! externo (o binário `joaju-planilhas`, via `FUXICO_PLANILHA_BIN`). O ganho
//! estrutural do desenho do #74 é que, no server-rs, esse render vira
//! **biblioteca interna**: a crate `joaju-planilhas`, consumida só do
//! registro local da Gambi — nunca do crates.io.
//!
//! Nesta fatia (esqueleto, #76) existe só o contrato tipado. A implementação
//! com a biblioteca chega na fatia de planilhas (#79/#80); até lá, qualquer
//! chamada recebe [`RenderError::NaoIntegrado`] — erro explícito, sem
//! gambiarra e sem cair para processo externo em silêncio.

/// Erros possíveis do render de planilhas.
#[derive(Debug)]
pub enum RenderError {
    /// A biblioteca joaju-planilhas ainda não foi integrada (ticket #80).
    NaoIntegrado,
    /// A planilha não pôde ser interpretada.
    PlanilhaInvalida(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::NaoIntegrado => {
                write!(
                    f,
                    "render de planilhas ainda não integrado ao server-rs (ticket #80)"
                )
            }
            RenderError::PlanilhaInvalida(msg) => write!(f, "planilha inválida: {msg}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Contrato do render de planilhas: recebe os bytes do `.xlsx` e devolve o
/// fragmento HTML da tabela, igual ao que o PHP injeta na página do share.
pub trait PlanilhaRenderer: Send + Sync {
    fn render_fragment(&self, xlsx: &[u8]) -> Result<String, RenderError>;
}

/// Implementação esqueleto: devolve sempre [`RenderError::NaoIntegrado`].
/// Será substituída pela biblioteca joaju-planilhas no ticket #80.
pub struct RenderizadorPendente;

impl PlanilhaRenderer for RenderizadorPendente {
    fn render_fragment(&self, _xlsx: &[u8]) -> Result<String, RenderError> {
        Err(RenderError::NaoIntegrado)
    }
}
